use super::*;

/// The expiry decision site obeys the same rule: single-winner CAS, one pair
/// of events, and a loser (a human who decided first) writes nothing.
#[tokio::test]
async fn expiry_decision_is_single_winner_and_emits_once() {
    let Ok(url) = std::env::var("DATABASE_URL") else {
        eprintln!("skipping: DATABASE_URL not set");
        return;
    };
    let pool = test_connect(&url).await.expect("connect");
    let (tenant, session_id) = seed_tenant_session(&pool).await;
    let scope = TenantScope::assume(tenant);
    // Already past its deadline.
    let approval = seed_pending_approval(&pool, scope, session_id, "tc-decide", -60).await;

    // Tenant-less global scan too, but the ONE that needs no GLOBAL_SCAN guard
    // (see the module note): since Phase E it only READS — the decision moved
    // to the scoped, single-winner `expire_approval_tx` below — so a sibling's
    // scan cannot take this row away, and asking whether MY approval is in the
    // batch is already immune to whatever else is in it.
    let scanned = system_worker::expired_pending_approvals(&pool, 100)
        .await
        .unwrap();
    let seen = scanned.iter().any(|r| r.id == approval.id);

    let redactor = Redactor::default();
    let (a, b, late_human) = tokio::join!(
        expire_approval_tx(&pool, scope, approval.id, &redactor),
        expire_approval_tx(&pool, scope, approval.id, &redactor),
        decide_approval_tx(
            &pool,
            scope,
            approval.id,
            "approved_once",
            "human:alice",
            decision_events(session_id, approval.id, "approved_once", "alice"),
        ),
    );
    let winners = [a.unwrap(), b.unwrap()]
        .iter()
        .filter(|o| o.is_some())
        .count();
    let decided = count_events(&pool, scope, session_id, "approval.decided").await;
    let tool_dec = count_events(&pool, scope, session_id, "tool.decision").await;
    let row = get_approval(&pool, scope, approval.id)
        .await
        .unwrap()
        .unwrap();
    let ledger = events_after(&pool, scope, session_id, 0, 500)
        .await
        .unwrap();
    let approval_event = ledger
        .iter()
        .find(|event| event.r#type == "approval.decided")
        .unwrap();
    let decision = ledger
        .iter()
        .find(|event| event.r#type == "tool.decision")
        .unwrap();
    assert!(late_human.unwrap().is_none());
    assert_eq!(row.status, "expired");
    assert_eq!(row.decided_by.as_deref(), Some("timeout"));
    assert_eq!(approval_event.actor, "system");
    assert_eq!(decision.actor, "system");
    assert_eq!(decision.payload["data"]["source"], "timeout");
    assert_eq!(decision.payload["data"]["verdict"], "deny");
    // The post-wait terminal deny: one winner, and (review Minor A) the event
    // now rides the claim's OWN transaction, so "won the marker" and "the event
    // exists" can no longer diverge. Two waiters, two event vectors, one event.
    let deny_event = || {
        vec![Redactor::default().scrub(EventEnvelope::new(
            session_id,
            Actor::System,
            EventBody::ToolDecision {
                tool_call_id: "tc-decide".into(),
                tool: "Bash".into(),
                verdict: "deny".into(),
                source: "session_terminal".into(),
                original_verdict: Some("allow".into()),
                reason: Some("session stopped accepting work during the approval wait".into()),
            },
        ))]
    };
    let m1 = claim_terminal_deny_tx(&pool, scope, approval.id, deny_event())
        .await
        .unwrap();
    let m2 = claim_terminal_deny_tx(&pool, scope, approval.id, deny_event())
        .await
        .unwrap();
    let after_deny = count_events(&pool, scope, session_id, "tool.decision").await;
    cleanup_sw_tenant(&pool, tenant).await;

    assert!(
        seen,
        "the cross-tenant scan finds an over-deadline approval"
    );
    assert_eq!(winners, 1, "exactly one replica expires the row");
    assert_eq!(decided, 1, "expiry ledgers ONE approval.decided");
    assert_eq!(tool_dec, 1, "expiry ledgers ONE tool.decision");
    assert!(m1, "the first terminal-deny claim wins");
    assert!(!m2, "a second waiter's terminal-deny claim emits nothing");
    assert_eq!(
        after_deny,
        tool_dec + 1,
        "the winning claim appended EXACTLY ONE tool.decision, in its own \
         transaction; the loser appended none"
    );
}

#[tokio::test]
async fn finalization_closes_approvals_before_terminal_ledger_entries() {
    let Ok(url) = std::env::var("DATABASE_URL") else {
        eprintln!("skipping: DATABASE_URL not set");
        return;
    };
    let pool = test_connect(&url).await.expect("connect");
    let (tenant, session) = seed_tenant_session(&pool).await;
    let scope = TenantScope::assume(tenant);
    let (intent, _) = register_tool_intent(
        &pool,
        scope,
        session,
        "tc-decide",
        "Write",
        "write test",
        "digest",
    )
    .await
    .unwrap();
    let redactor = Redactor::default();
    let approval = promote_intent_to_pending_with_event(
        &pool,
        scope,
        intent.id,
        None,
        "once",
        "Write",
        600,
        Some(&redactor),
    )
    .await
    .unwrap()
    .unwrap();
    let pending = seed_pending_approval(&pool, scope, session, "always-cancelled", 600).await;
    let (human, finalization) = tokio::join!(
        decide_approval_tx(
            &pool,
            scope,
            approval.id,
            "approved_once",
            "human:alice",
            decision_events(session, approval.id, "approved_once", "alice"),
        ),
        begin_finalization(&pool, scope, session, "cancelled", None, None, false, 0),
    );
    assert!(matches!(
        finalization.unwrap(),
        BeginFinalization::Persisted { created: true, .. }
    ));
    assert!(pending_approvals(&pool, scope).await.unwrap().is_empty());
    assert!(decide_approval_tx(
        &pool,
        scope,
        pending.id,
        "approved_once",
        "human:alice",
        vec![]
    )
    .await
    .unwrap()
    .is_none());
    let closed = get_approval(&pool, scope, pending.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(closed.status, "cancelled");
    assert_eq!(closed.decided_by.as_deref(), Some("system"));
    let raced = get_approval(&pool, scope, approval.id)
        .await
        .unwrap()
        .unwrap();
    let expected = if human.unwrap().is_some() {
        "approved_once"
    } else {
        "cancelled"
    };
    assert_eq!(raced.status, expected);

    let result = redactor.scrub(EventEnvelope::new(
        session,
        Actor::Harness,
        EventBody::RunResult {
            outcome: "cancelled".into(),
            summary: None,
        },
    ));
    let terminal_seq = append_event(&pool, scope, result).await.unwrap();
    let ledger = events_after(&pool, scope, session, 0, 500).await.unwrap();
    let requested = ledger
        .iter()
        .find(|event| event.r#type == "approval.requested")
        .unwrap();
    let decisions: Vec<_> = ledger
        .iter()
        .filter(|event| event.r#type == "approval.decided")
        .collect();
    assert_eq!(decisions.len(), 2);
    assert!(decisions
        .iter()
        .all(|event| requested.seq < event.seq && event.seq < terminal_seq));
    assert!(decisions
        .iter()
        .any(|event| event.payload["data"]["decision"] == "cancelled" && event.actor == "system"));
    cleanup_sw_tenant(&pool, tenant).await;
}
