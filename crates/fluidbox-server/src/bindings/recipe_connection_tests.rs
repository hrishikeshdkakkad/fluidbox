use super::{
    inherit_revision_requirements, load_requirements, resolve_bindings,
    tests::{cleanup, inputs, req, seed_mcp_connection, seed_snapshot, seed_user, tool},
    to_new_binding_rows, BindingMode, ResolvedAuthority, TenantScope,
};
use fluidbox_core::spec::TrustTier;
use fluidbox_db::{
    append_agent_revision, connect, create_agent, create_policy, identity, recipes,
    recipes::ticket_connection::TICKET_INVESTIGATOR_RECIPE_ID, revoke_connection, scoped_tx,
    AgentRevisionRow, ConnectionOwner, NewPolicyVersion,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

async fn append_revision(
    pool: &PgPool,
    scope: TenantScope,
    agent_id: Uuid,
    policy_id: Uuid,
    requirements: Value,
) -> AgentRevisionRow {
    append_agent_revision(
        pool,
        scope,
        agent_id,
        "claude-agent-sdk",
        "test",
        "test",
        None,
        policy_id,
        &json!({}),
        None,
        &json!([]),
        &requirements,
        None,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn ticket_investigator_keeps_its_selected_org_grant_at_dispatch() {
    let Ok(url) = std::env::var("DATABASE_URL") else {
        eprintln!("skipping: DATABASE_URL not set");
        return;
    };
    let pool = connect(&url, None).await.unwrap();
    let org = identity::create_org(&pool, &format!("t-{}", Uuid::now_v7().simple()), None)
        .await
        .unwrap();
    let scope = TenantScope::assume(org.id);
    let uid = seed_user(&pool, scope, "member@test.dev").await;
    let base = "https://mcp.example.test/mcp";
    let first =
        seed_mcp_connection(&pool, scope, ConnectionOwner::Organization, "First", base).await;
    let selected = seed_mcp_connection(
        &pool,
        scope,
        ConnectionOwner::Organization,
        "Selected",
        base,
    )
    .await;
    let personal =
        seed_mcp_connection(&pool, scope, ConnectionOwner::User(uid), "Personal", base).await;
    for conn in [&first, &selected, &personal] {
        seed_snapshot(
            &pool,
            scope,
            conn,
            conn.authorization_generation,
            &[tool("read"), tool("extra")],
        )
        .await;
    }

    // Model an already deployed v1 whose first revision stored a URL only.
    let original = req("tickets", base, &["read"], BindingMode::Organization);
    let agent_id = create_agent(&pool, scope, "Ticket investigator", None)
        .await
        .unwrap()
        .id;
    let (policy, _) = create_policy(
        &pool,
        scope,
        "Ticket policy",
        NewPolicyVersion {
            content: &json!({"name": "Ticket policy"}),
            yaml_source: None,
            summary: None,
            author: "api",
            author_user_id: None,
        },
    )
    .await
    .unwrap();
    let original_requirements = json!([original]);
    let rev = append_revision(
        &pool,
        scope,
        agent_id,
        policy.id,
        original_requirements.clone(),
    )
    .await;
    let mut tx = scoped_tx(&pool, scope).await.unwrap();
    let instance = recipes::create_recipe_instance_tx(
        &mut tx,
        org.id,
        TICKET_INVESTIGATOR_RECIPE_ID,
        "ticket-investigator",
        1,
        "Existing deployment",
        &json!({"tickets_connection": selected.id}),
        "test",
        None,
    )
    .await
    .unwrap();
    recipes::insert_instance_object_tx(
        &mut tx,
        org.id,
        instance.id,
        "agent",
        agent_id,
        "investigator",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let revised = append_revision(
        &pool,
        scope,
        agent_id,
        policy.id,
        original_requirements.clone(),
    )
    .await;
    let requirements = load_requirements(&pool, scope, &revised).await.unwrap();
    let inherited = inherit_revision_requirements(&pool, scope, Some(&revised), None)
        .await
        .unwrap();
    let tweaked = req("tickets", base, &["extra"], BindingMode::Organization);
    let inherited_on_tools_edit =
        inherit_revision_requirements(&pool, scope, Some(&revised), Some(vec![tweaked]))
            .await
            .unwrap();
    let removed = inherit_revision_requirements(&pool, scope, Some(&revised), Some(vec![]))
        .await
        .unwrap();
    let retargeted = req(
        "tickets",
        "https://another.example.test/mcp",
        &["read"],
        BindingMode::Organization,
    );
    let retargeted =
        inherit_revision_requirements(&pool, scope, Some(&revised), Some(vec![retargeted]))
            .await
            .unwrap();
    let mut rebound = requirements[0].clone();
    rebound.organization_connection_id = Some(first.id);
    let rebound = inherit_revision_requirements(&pool, scope, Some(&revised), Some(vec![rebound]))
        .await
        .unwrap();
    append_revision(&pool, scope, agent_id, policy.id, json!([])).await;
    let readded = append_revision(&pool, scope, agent_id, policy.id, original_requirements).await;
    let readded = load_requirements(&pool, scope, &readded).await.unwrap();
    let initial = load_requirements(&pool, scope, &rev).await.unwrap();
    let explicit = HashMap::new();
    let trigger = inputs(
        &requirements,
        TrustTier::Trusted,
        "trigger",
        None,
        &explicit,
    );
    let resolved = resolve_bindings(&pool, scope, &trigger).await;
    let override_to_other = HashMap::from([("tickets".into(), first.id)]);
    let user = inputs(
        &requirements,
        TrustTier::Trusted,
        "user",
        Some(uid),
        &override_to_other,
    );
    let refused_override = resolve_bindings(&pool, scope, &user).await;
    let mut bad = requirements.clone();
    bad[0].organization_connection_id = Some(personal.id);
    let refuses_personal = inputs(&bad, TrustTier::Trusted, "user", Some(uid), &explicit);
    let refused_personal = resolve_bindings(&pool, scope, &refuses_personal).await;
    revoke_connection(&pool, scope, selected.id).await.unwrap();
    let refused_revoked = resolve_bindings(&pool, scope, &trigger).await;

    sqlx::query("delete from recipe_instances where id = $1")
        .bind(instance.id)
        .execute(&pool)
        .await
        .unwrap();
    cleanup(&pool, org.id).await;

    assert_eq!(initial[0].organization_connection_id, Some(selected.id));
    assert_eq!(inherited[0].organization_connection_id, Some(selected.id));
    assert_eq!(
        inherited_on_tools_edit[0].organization_connection_id,
        Some(selected.id)
    );
    assert_eq!(inherited_on_tools_edit[0].required_tools, vec!["extra"]);
    assert!(removed.is_empty());
    assert_eq!(retargeted[0].organization_connection_id, None);
    assert_eq!(rebound[0].organization_connection_id, Some(first.id));
    assert_eq!(readded[0].organization_connection_id, None);
    let bound = resolved.unwrap();
    assert_eq!(
        bound[0].authority,
        ResolvedAuthority::Connection {
            id: selected.id,
            generation: selected.authorization_generation,
            owner_type: "organization".into(),
            owner_user_id: None,
        }
    );
    assert_eq!(bound[0].mcp.as_ref().unwrap().tools, vec![tool("read")]);
    let rows = to_new_binding_rows(&bound, "trigger", None).unwrap();
    assert_eq!(rows[0].connection_id, Some(selected.id));
    assert!(refused_override
        .unwrap_err()
        .to_string()
        .contains("fixed organization"));
    assert!(refused_personal
        .unwrap_err()
        .to_string()
        .contains("not found"));
    assert!(refused_revoked.unwrap_err().to_string().contains("revoked"));
}

#[tokio::test]
async fn organization_mode_mcp_resolves_org_not_personal() {
    let Ok(url) = std::env::var("DATABASE_URL") else {
        eprintln!("skipping: DATABASE_URL not set");
        return;
    };
    let pool = connect(&url, None).await.expect("connect");
    let org = identity::create_org(&pool, &format!("t-{}", Uuid::now_v7().simple()), None)
        .await
        .unwrap();
    let scope = TenantScope::assume(org.id);
    let uid = seed_user(&pool, scope, "member@test.dev").await;
    let base = "https://mcp.example.test";
    let org_conn = seed_mcp_connection(
        &pool,
        scope,
        ConnectionOwner::Organization,
        "Org shared",
        base,
    )
    .await;
    seed_snapshot(
        &pool,
        scope,
        &org_conn,
        org_conn.authorization_generation,
        &[tool("get_pull_request")],
    )
    .await;
    // A personal connection matching the SAME connector must NOT be an
    // organization-mode candidate — else this would go ambiguous, not resolve.
    let personal = seed_mcp_connection(
        &pool,
        scope,
        ConnectionOwner::User(uid),
        "My personal",
        base,
    )
    .await;
    seed_snapshot(
        &pool,
        scope,
        &personal,
        personal.authorization_generation,
        &[tool("get_pull_request")],
    )
    .await;
    let reqs = vec![req(
        "github",
        "https://mcp.example.test/mcp",
        &["get_pull_request"],
        BindingMode::Organization,
    )];
    let explicit = HashMap::new();
    let inp = inputs(&reqs, TrustTier::Trusted, "user", Some(uid), &explicit);

    let resolved = resolve_bindings(&pool, scope, &inp).await;
    cleanup(&pool, org.id).await;

    let b = resolved.expect("org resolves");
    assert_eq!(b.len(), 1);
    assert_eq!(b[0].binding_mode, "organization");
    match &b[0].authority {
        ResolvedAuthority::Connection { id, owner_type, .. } => {
            assert_eq!(
                *id, org_conn.id,
                "resolved the org connection, not personal"
            );
            assert_eq!(owner_type, "organization");
        }
        other => panic!("expected connection authority, got {other:?}"),
    }
}
