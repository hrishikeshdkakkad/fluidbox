use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use fluidbox_core::device::{
    self, DeviceOperation, DeviceResult, DEVICE_TOKEN_PREFIX, MAX_RESULT_BYTES, PROTOCOL_VERSION,
};
use serde_json::{json, Value};
use uuid::Uuid;

use super::dispatch::{render_result, run_operation};
use super::enroll::{label, mint_token};
use super::http::digests_match;
use super::hub::Delivery;
use super::*;
use crate::broker::DispatchOutcome;

fn op_for(device_id: Uuid, tool: &str) -> DeviceOperation {
    let now = Utc::now();
    DeviceOperation {
        protocol: PROTOCOL_VERSION,
        operation_id: Uuid::now_v7(),
        device_id,
        session_id: Uuid::now_v7(),
        tool: tool.into(),
        arguments: json!({}),
        issued_at: now,
        expires_at: now + chrono::TimeDelta::seconds(40),
    }
}

fn ok(op_id: Uuid, output: Value) -> DeviceResult {
    DeviceResult {
        operation_id: op_id,
        ok: true,
        output: Some(output),
        error: None,
    }
}

fn spawn_dispatch(
    hub: &Arc<DeviceHub>,
    op: DeviceOperation,
) -> tokio::task::JoinHandle<DispatchOutcome> {
    let hub = hub.clone();
    tokio::spawn(async move { run_operation(&hub, op, PICKUP_TIMEOUT, RESULT_TIMEOUT).await })
}

#[test]
fn only_the_exact_string_one_enables_devices() {
    assert!(devices_enabled(Some("1")));
    assert!(devices_enabled(Some(" 1 ")));
    for off in [
        None,
        Some(""),
        Some("0"),
        Some("true"),
        Some("yes"),
        Some("11"),
    ] {
        assert!(!devices_enabled(off), "{off:?}");
    }
}

#[test]
fn timings_fit_the_claim_ttl() {
    let total = PICKUP_TIMEOUT + RESULT_TIMEOUT;
    assert!(total.as_secs() * 4 <= crate::internal::TOOL_EXECUTION_CLAIM_TTL_SECS as u64);
    assert!(
        POLL_HOLD > PICKUP_TIMEOUT,
        "a parked poll must outlive a pickup window"
    );
}

#[tokio::test(start_paused = true)]
async fn submit_lease_complete_reaches_the_dispatcher() {
    let hub = Arc::new(DeviceHub::new(true));
    let dev = Uuid::now_v7();
    let task = spawn_dispatch(&hub, op_for(dev, "get_health"));
    let leased = hub.lease(dev, POLL_HOLD).await.expect("an op is waiting");
    assert_eq!(leased.tool, "get_health");
    assert!(hub.complete(
        dev,
        leased.operation_id,
        ok(leased.operation_id, json!({"cpu": 3}))
    ));
    match task.await.unwrap() {
        DispatchOutcome::Definitive {
            content,
            is_error,
            structured,
        } => {
            assert!(!is_error);
            assert_eq!(content[0]["text"], r#"{"cpu":3}"#);
            assert_eq!(structured, Some(json!({"cpu": 3})));
        }
        other => panic!("expected Definitive, got {other:?}"),
    }
    assert_eq!(hub.slot_count(), 0, "settled slot is garbage-collected");
}

#[tokio::test(start_paused = true)]
async fn nobody_polls_so_the_op_is_withdrawn_as_never_sent() {
    let hub = Arc::new(DeviceHub::new(true));
    let dev = Uuid::now_v7();
    let outcome = spawn_dispatch(&hub, op_for(dev, "get_health"))
        .await
        .unwrap();
    assert!(
        matches!(outcome, DispatchOutcome::NeverSent(_)),
        "{outcome:?}"
    );
    // Withdrawn: a poll arriving now finds nothing.
    assert!(hub.lease(dev, Duration::ZERO).await.is_none());
    assert_eq!(hub.slot_count(), 0);
}

#[tokio::test(start_paused = true)]
async fn leased_without_answer_is_ambiguous_and_a_late_result_is_refused() {
    let hub = Arc::new(DeviceHub::new(true));
    let dev = Uuid::now_v7();
    let task = spawn_dispatch(&hub, op_for(dev, "get_health"));
    let leased = hub.lease(dev, POLL_HOLD).await.unwrap();
    let outcome = task.await.unwrap();
    assert!(
        matches!(outcome, DispatchOutcome::Ambiguous(_)),
        "{outcome:?}"
    );
    let id = leased.operation_id;
    assert!(!hub.complete(dev, id, ok(id, json!({}))), "late result");
    assert_eq!(hub.slot_count(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_result_under_another_device_is_refused_and_the_op_stays_in_flight() {
    let hub = Arc::new(DeviceHub::new(true));
    let (dev, other) = (Uuid::now_v7(), Uuid::now_v7());
    let task = spawn_dispatch(&hub, op_for(dev, "get_health"));
    let leased = hub.lease(dev, POLL_HOLD).await.unwrap();
    let id = leased.operation_id;
    assert!(!hub.complete(other, id, ok(id, json!({"forged": true}))));
    // Still in flight for its own device, which can still answer it.
    assert!(hub.complete(dev, id, ok(id, json!({"real": true}))));
    match task.await.unwrap() {
        DispatchOutcome::Definitive { structured, .. } => {
            assert_eq!(structured, Some(json!({"real": true})))
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn disconnect_resolves_pending_inflight_and_wakes_a_parked_poller() {
    let hub = Arc::new(DeviceHub::new(true));
    let dev = Uuid::now_v7();
    // In flight: dispatched + leased.
    let inflight = spawn_dispatch(&hub, op_for(dev, "get_health"));
    hub.lease(dev, POLL_HOLD).await.unwrap();
    // Pending: dispatched, not leased.
    let pending = spawn_dispatch(&hub, op_for(dev, "get_disk_usage"));
    tokio::task::yield_now().await;
    hub.disconnect(dev);
    assert!(matches!(
        pending.await.unwrap(),
        DispatchOutcome::NeverSent(_)
    ));
    assert!(matches!(
        inflight.await.unwrap(),
        DispatchOutcome::Ambiguous(_)
    ));

    // A poller parked on an empty slot wakes immediately on disconnect.
    let poller = {
        let hub = hub.clone();
        tokio::spawn(async move {
            let t0 = tokio::time::Instant::now();
            (hub.lease(dev, POLL_HOLD).await, t0.elapsed())
        })
    };
    tokio::time::sleep(Duration::from_secs(1)).await;
    hub.disconnect(dev);
    let (got, waited) = poller.await.unwrap();
    assert!(got.is_none());
    assert!(waited < POLL_HOLD, "woke early ({waited:?})");
    assert_eq!(hub.slot_count(), 0);
}

#[tokio::test(start_paused = true)]
async fn an_expired_pending_op_is_never_leased() {
    let hub = DeviceHub::new(true);
    let dev = Uuid::now_v7();
    let mut stale = op_for(dev, "get_health");
    stale.expires_at = Utc::now() - chrono::TimeDelta::seconds(1);
    let mut rx = hub.submit(stale);
    assert!(hub.lease(dev, Duration::ZERO).await.is_none());
    assert!(matches!(rx.try_recv(), Ok(Delivery::NeverSent(_))));
    assert_eq!(hub.slot_count(), 0);
}

#[tokio::test(start_paused = true)]
async fn fifo_and_concurrent_pollers_get_distinct_ops() {
    let hub = Arc::new(DeviceHub::new(true));
    let dev = Uuid::now_v7();
    let (a, b) = (op_for(dev, "get_system_info"), op_for(dev, "get_health"));
    let (a_id, b_id) = (a.operation_id, b.operation_id);
    let _ra = hub.submit(a);
    let _rb = hub.submit(b);
    assert_eq!(hub.lease(dev, POLL_HOLD).await.unwrap().operation_id, a_id);
    assert_eq!(hub.lease(dev, POLL_HOLD).await.unwrap().operation_id, b_id);
    hub.abandon(dev, a_id);
    hub.abandon(dev, b_id);
    assert_eq!(hub.slot_count(), 0);

    // Two pollers parked BEFORE any work arrives each get a different op.
    let poll = |hub: Arc<DeviceHub>| tokio::spawn(async move { hub.lease(dev, POLL_HOLD).await });
    let (p1, p2) = (poll(hub.clone()), poll(hub.clone()));
    tokio::time::sleep(Duration::from_secs(1)).await;
    let _r1 = hub.submit(op_for(dev, "get_health"));
    let _r2 = hub.submit(op_for(dev, "get_disk_usage"));
    let (o1, o2) = (p1.await.unwrap().unwrap(), p2.await.unwrap().unwrap());
    assert_ne!(o1.operation_id, o2.operation_id);
    hub.abandon(dev, o1.operation_id);
    hub.abandon(dev, o2.operation_id);
    assert_eq!(hub.slot_count(), 0, "slots are garbage-collected");
}

#[tokio::test(start_paused = true)]
async fn an_idle_poll_times_out_and_leaves_no_slot() {
    let hub = DeviceHub::new(true);
    let dev = Uuid::now_v7();
    assert!(hub.lease(dev, POLL_HOLD).await.is_none());
    assert_eq!(hub.slot_count(), 0);
}

#[test]
fn rendering_classifies_device_results() {
    let id = Uuid::now_v7();
    // ok + object → structured present.
    match render_result(ok(id, json!({"a": 1}))) {
        DispatchOutcome::Definitive {
            is_error: false,
            structured: Some(s),
            ..
        } => assert_eq!(s, json!({"a": 1})),
        other => panic!("{other:?}"),
    }
    // ok + non-object → structured None; missing output = {}.
    assert!(matches!(
        render_result(ok(id, json!([1, 2]))),
        DispatchOutcome::Definitive {
            is_error: false,
            structured: None,
            ..
        }
    ));
    let empty = DeviceResult {
        operation_id: id,
        ok: true,
        output: None,
        error: None,
    };
    match render_result(empty) {
        DispatchOutcome::Definitive { content, .. } => assert_eq!(content[0]["text"], "{}"),
        other => panic!("{other:?}"),
    }
    // error → is_error, bounded text.
    let refused = DeviceResult {
        operation_id: id,
        ok: false,
        output: None,
        error: Some("x".repeat(5000)),
    };
    match render_result(refused) {
        DispatchOutcome::Definitive {
            content,
            is_error: true,
            structured: None,
        } => assert_eq!(content[0]["text"].as_str().unwrap().len(), MAX_ERROR_CHARS),
        other => panic!("{other:?}"),
    }
    // oversize ok → error.
    let huge = ok(id, json!({ "blob": "y".repeat(MAX_RESULT_BYTES) }));
    assert!(matches!(
        render_result(huge),
        DispatchOutcome::Definitive {
            is_error: true,
            structured: None,
            ..
        }
    ));
}

#[test]
fn connector_matching_never_crosses_providers() {
    use crate::bindings::connection_matches_connector as matches_connector;
    let conn =
        |provider: &str, status: &str, metadata: Value| fluidbox_db::IntegrationConnectionRow {
            id: Uuid::now_v7(),
            tenant_id: Uuid::now_v7(),
            provider: provider.into(),
            external_account_id: "x".into(),
            display_name: "x".into(),
            granted_scopes: json!([]),
            resource_selection: json!({}),
            status: status.into(),
            metadata,
            auth_kind: "static".into(),
            oauth: None,
            registration_id: None,
            owner_type: "organization".into(),
            owner_user_id: None,
            created_by_user_id: None,
            authorization_generation: 1,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
    let dev_url = device::DEVICE_CONNECTOR_URL;
    let http = "https://mcp.example.test/mcp";
    let dev = conn("device", "active", json!({"device": {}}));
    assert!(matches_connector(&dev, dev_url));
    assert!(
        !matches_connector(&dev, http),
        "a device never serves an http url"
    );
    assert!(!matches_connector(
        &conn("device", "revoked", json!({})),
        dev_url
    ));
    let mcp = conn(
        "mcp_http",
        "active",
        json!({"base_url": "https://mcp.example.test"}),
    );
    assert!(matches_connector(&mcp, http));
    assert!(
        !matches_connector(&mcp, dev_url),
        "mcp_http never serves the device connector"
    );
    // Even an mcp_http row whose base is (somehow) the device url.
    let odd = conn("mcp_http", "active", json!({"base_url": dev_url}));
    assert!(!matches_connector(&odd, dev_url));
    assert!(!matches_connector(
        &conn("github", "active", json!({})),
        dev_url
    ));
}

#[test]
fn digest_comparison_and_labels() {
    assert!(digests_match("abcd", "abcd"));
    assert!(!digests_match("abcd", "abce"));
    assert!(!digests_match("abcd", "abc"));
    assert_eq!(
        label(Some(" macos "), "platform").unwrap().as_deref(),
        Some("macos")
    );
    assert_eq!(label(Some("  "), "platform").unwrap(), None);
    assert!(label(Some("mac os"), "platform").is_err());
    assert!(label(Some(&"a".repeat(65)), "platform").is_err());
    let t = mint_token();
    assert!(t.starts_with(DEVICE_TOKEN_PREFIX));
    assert_eq!(t.len(), DEVICE_TOKEN_PREFIX.len() + 64);
}
