use super::*;
#[tokio::test]
async fn output_claim_checkpoint_publication_and_expiry() {
    let Ok(url) = std::env::var("DATABASE_URL") else {
        return;
    };
    let pool = test_connect(&url).await.unwrap();
    let (tenant, session) = seed_tenant_session(&pool).await;
    let scope = TenantScope::assume(tenant);
    let id = Uuid::now_v7();
    sqlx::query("insert into workspace_outputs (id,tenant_id,session_id,representation) values ($1,$2,$3,'capture')")
            .bind(id).bind(tenant).bind(session).execute(&pool).await.unwrap();
    let runtime = connect(&url, Some("fluidbox_runtime")).await.unwrap();
    assert!(
        outputs::list(&runtime, TenantScope::assume(Uuid::now_v7()), session)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(outputs::list(&runtime, scope, Uuid::now_v7())
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        outputs::list(&runtime, scope, session).await.unwrap()[0].status,
        "pending"
    );
    let invisible: i64 = sqlx::query_scalar("select count(*) from workspace_outputs where id=$1")
        .bind(id)
        .fetch_one(&runtime)
        .await
        .unwrap();
    assert_eq!(invisible, 0);
    begin_finalization(&pool, scope, session, "completed", None, None, false, 0)
        .await
        .unwrap();
    force_session_status(&pool, session, "finalizing").await;
    let epoch = acquire_session_lease(&pool, scope, session, Uuid::now_v7(), 300)
        .await
        .unwrap()
        .unwrap();
    let claim = claim_finalization(&pool, scope, session, 420)
        .await
        .unwrap()
        .unwrap()
        .attempts;
    let old = outputs::Driver {
        scope,
        session,
        epoch,
        claim,
    };
    old.begin(&runtime, "capture", "stable").await.unwrap();
    let b = outputs::Block {
        object_id: Uuid::now_v7(),
        sha256: "a".repeat(64),
        size: 4,
    };
    old.reserve(&runtime, id, 0, &b).await.unwrap();
    old.checkpoint(&runtime, id, 0, &b).await.unwrap();
    assert!(old
        .failure(&runtime, "capture", "worker_lost", true)
        .await
        .unwrap());
    let claim = claim_finalization(&pool, scope, session, 420)
        .await
        .unwrap()
        .unwrap()
        .attempts;
    let current = outputs::Driver { claim, ..old };
    assert!(old
        .publish(&runtime, id, 4, "test", false, 60)
        .await
        .is_err());
    assert!(current.begin(&runtime, "capture", "changed").await.is_err());
    assert_eq!(
        current
            .begin(&runtime, "capture", "stable")
            .await
            .unwrap()
            .verified,
        1
    );
    let child = serde_json::json!({"id":"child","meta":{"parent":"parent","kind":"file"},"pos":0});
    current
        .entries(&runtime, id, false, std::slice::from_ref(&child))
        .await
        .unwrap();
    assert!(current
        .publish(&runtime, id, 4, "test", false, 60)
        .await
        .is_err());
    assert!(outputs::page(&runtime, scope, session, "", 10, None)
        .await
        .unwrap()
        .is_empty());
    assert!(current
        .entries(&runtime, id, false, &[child])
        .await
        .is_err());
    current
        .entries(
            &runtime,
            id,
            false,
            &[serde_json::json!({"id":"parent","meta":{"parent":"","kind":"directory"},"pos":0})],
        )
        .await
        .unwrap();
    current
        .publish(&runtime, id, 4, "test", false, 60)
        .await
        .unwrap();
    assert!(current
        .publish(&runtime, id, 4, "test", false, 60)
        .await
        .is_err());
    assert_eq!(
        outputs::page(&runtime, scope, session, "", 1, None)
            .await
            .unwrap()
            .len(),
        1
    );
    // A late batch from the same lease cannot mutate a published manifest.
    assert!(current
        .entries(
            &runtime,
            id,
            false,
            &[serde_json::json!({"id":"late","meta":{"parent":"","kind":"file"},"pos":0})]
        )
        .await
        .is_err());
    assert!(outputs::block(&runtime, scope, Uuid::now_v7(), id, 0)
        .await
        .is_err());
    assert!(outputs::block(
        &runtime,
        TenantScope::assume(Uuid::now_v7()),
        session,
        id,
        0
    )
    .await
    .is_err());
    assert_eq!(
        outputs::block(&runtime, scope, session, id, 0)
            .await
            .unwrap()
            .object_id,
        b.object_id
    );
    for _ in 0..2 {
        outputs::expire(&runtime, scope, session).await.unwrap();
    }
    assert!(outputs::block(&runtime, scope, session, id, 0)
        .await
        .is_err());
    assert!(outputs::page(&runtime, scope, session, "", 10, None)
        .await
        .unwrap()
        .is_empty());
    cleanup_sw_tenant(&pool, tenant).await;
    system_worker::confirm_output_removal(&pool, b.object_id)
        .await
        .unwrap();
}
