use chrono::{TimeDelta, Utc};
use fluidbox_core::device::{
    DeviceOperation, PollResponse, CAPABILITIES, DEVICE_TOKEN_PREFIX, MAX_RESULT_BYTES,
    PROTOCOL_VERSION,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;

use super::admit::{audit_line, decide, failed, finish, Decision, ExecFailure, SeenOps};
use super::config::{exposed_on_network, load_config, write_config, DeviceToken, EndpointConfig};
use super::exec::{enabled_set, execute};
use super::serve::{classify_poll, idle_pause, Backoff, PollOutcome};
use super::MAX_DISKS;

fn all() -> Vec<String> {
    CAPABILITIES.iter().map(|c| c.name.to_string()).collect()
}

fn cfg() -> EndpointConfig {
    EndpointConfig {
        control_url: "http://127.0.0.1:8787".into(),
        device_id: Uuid::now_v7(),
        name: "dev-machine-01".into(),
        token: DeviceToken(format!("{DEVICE_TOKEN_PREFIX}{}", "ab".repeat(32))),
        capabilities: all(),
    }
}

fn op(device_id: Uuid, tool: &str) -> DeviceOperation {
    let now = Utc::now();
    DeviceOperation {
        protocol: PROTOCOL_VERSION,
        operation_id: Uuid::now_v7(),
        device_id,
        session_id: Uuid::now_v7(),
        tool: tool.into(),
        arguments: json!({}),
        issued_at: now,
        expires_at: now + TimeDelta::seconds(30),
    }
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fbx-endpoint-{tag}-{}", Uuid::now_v7()));
    dir.join("nested").join("endpoint.json")
}

// ── config ──

#[test]
fn config_round_trips_through_the_file() {
    let path = scratch("roundtrip");
    let c = cfg();
    write_config(&path, &c, false).unwrap();
    assert_eq!(load_config(&path, "fluidbox").unwrap(), c);
    let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
}

#[cfg(unix)]
#[test]
fn config_is_created_private_and_its_new_parent_too() {
    use std::os::unix::fs::PermissionsExt;
    let path = scratch("mode");
    write_config(&path, &cfg(), false).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let dir = std::fs::metadata(path.parent().unwrap()).unwrap();
    assert_eq!(dir.permissions().mode() & 0o777, 0o700);
    // --force replaces through a fresh private file, so the mode holds.
    write_config(&path, &cfg(), true).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
}

#[cfg(unix)]
#[test]
fn a_group_or_world_accessible_config_is_refused_with_the_fix() {
    use std::os::unix::fs::PermissionsExt;
    let path = scratch("loose");
    write_config(&path, &cfg(), false).unwrap();
    for mode in [0o640, 0o604, 0o660, 0o644] {
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        let err = load_config(&path, "fluidbox").unwrap_err().to_string();
        assert!(err.contains("chmod 600"), "{mode:o}: {err}");
    }
    let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
}

#[test]
fn an_existing_config_is_not_overwritten_without_force() {
    let path = scratch("force");
    let first = cfg();
    write_config(&path, &first, false).unwrap();
    let err = write_config(&path, &cfg(), false).unwrap_err().to_string();
    assert!(err.contains("--force"), "{err}");
    assert_eq!(load_config(&path, "fluidbox").unwrap(), first);
    let second = cfg();
    write_config(&path, &second, true).unwrap();
    assert_eq!(load_config(&path, "fluidbox").unwrap(), second);
    let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
}

#[test]
fn a_missing_config_says_how_to_enroll() {
    let err = load_config(Path::new("/nonexistent/fbx/endpoint.json"), "./fluidbox")
        .unwrap_err()
        .to_string();
    assert!(err.contains("./fluidbox endpoint enroll"), "{err}");
}

#[test]
fn the_token_never_appears_in_debug_or_display() {
    let c = cfg();
    let secret = c.token.expose().to_string();
    for shown in [format!("{c:?}"), format!("{c:#?}"), c.to_string()] {
        assert!(!shown.contains(&secret), "{shown}");
        assert!(!shown.contains(DEVICE_TOKEN_PREFIX), "{shown}");
    }
    // …but it is in the file, which is the point of the file.
    assert!(serde_json::to_string(&c).unwrap().contains(&secret));
}

#[test]
fn a_config_with_a_foreign_token_or_unknown_capability_is_refused() {
    let mut c = cfg();
    c.token = DeviceToken("fbx_pat_x".into());
    assert!(c.validate().is_err());
    let mut c = cfg();
    c.capabilities.push("run_shell".into());
    assert!(c.validate().is_err());
}

#[test]
fn plain_http_is_flagged_only_off_loopback() {
    for safe in [
        "http://127.0.0.1:8787",
        "http://localhost:8787",
        "http://[::1]:8787",
        "https://cp.example.com",
    ] {
        assert!(!exposed_on_network(safe), "{safe}");
    }
    for exposed in ["http://cp.example.com", "http://10.0.0.5:8787"] {
        assert!(exposed_on_network(exposed), "{exposed}");
    }
}

// ── decide ──

#[test]
fn a_well_formed_operation_executes() {
    let me = Uuid::now_v7();
    let mut seen = SeenOps::new(8);
    let o = op(me, "get_health");
    assert_eq!(
        decide(&o, me, &all(), &mut seen, Utc::now()),
        Decision::Execute
    );
    assert!(seen.contains(&o.operation_id));
}

#[test]
fn every_refusal_becomes_a_failed_result_with_its_message() {
    use fluidbox_core::device::Refusal;
    let me = Uuid::now_v7();
    let now = Utc::now();
    let mut cases: Vec<(DeviceOperation, Vec<String>, Refusal)> = Vec::new();
    let mut o = op(me, "get_health");
    o.protocol = PROTOCOL_VERSION + 1;
    cases.push((o, all(), Refusal::UnsupportedProtocol));
    cases.push((
        op(Uuid::now_v7(), "get_health"),
        all(),
        Refusal::WrongDevice,
    ));
    cases.push((op(me, "run_shell"), all(), Refusal::UnknownCapability));
    cases.push((
        op(me, "get_health"),
        vec!["get_system_info".into()],
        Refusal::CapabilityDisabled,
    ));
    let mut o = op(me, "get_health");
    o.arguments = json!({"path": "/"});
    cases.push((o, all(), Refusal::UnexpectedArguments));
    let mut o = op(me, "get_health");
    o.expires_at = now - TimeDelta::hours(1);
    cases.push((o, all(), Refusal::Expired));

    for (o, enabled, want) in cases {
        let mut seen = SeenOps::new(8);
        let d = decide(&o, me, &enabled, &mut seen, now);
        let Decision::Refuse { code, message } = d else {
            panic!("{want:?} executed");
        };
        assert_eq!(code, want.code());
        assert_eq!(message, want.to_string());
        assert!(
            !seen.contains(&o.operation_id),
            "a refusal is not remembered"
        );
        let r = failed(o.operation_id, &message);
        assert!(!r.ok);
        assert!(r.output.is_none());
        assert_eq!(r.error.as_deref(), Some(want.to_string().as_str()));
    }
}

#[test]
fn a_replayed_operation_is_refused() {
    let me = Uuid::now_v7();
    let mut seen = SeenOps::new(8);
    let o = op(me, "get_health");
    assert_eq!(
        decide(&o, me, &all(), &mut seen, Utc::now()),
        Decision::Execute
    );
    assert_eq!(
        decide(&o, me, &all(), &mut seen, Utc::now()),
        Decision::Refuse {
            code: "replayed",
            message: "operation already handled".into()
        }
    );
}

#[test]
fn a_disabled_capability_is_refused_locally() {
    let me = Uuid::now_v7();
    let enabled = enabled_set(&all(), &["get_health".into()]).unwrap();
    assert!(!enabled.contains(&"get_health".to_string()));
    let mut seen = SeenOps::new(8);
    let d = decide(&op(me, "get_health"), me, &enabled, &mut seen, Utc::now());
    assert!(
        matches!(
            d,
            Decision::Refuse {
                code: "capability_disabled",
                ..
            }
        ),
        "{d:?}"
    );
    assert!(enabled_set(&all(), &["get_helth".into()]).is_err(), "typo");
    assert!(enabled_set(&["get_health".into()], &["get_health".into()]).is_err());
}

#[test]
fn the_replay_cache_is_bounded() {
    let mut seen = SeenOps::new(3);
    let ids: Vec<Uuid> = (0..5).map(|_| Uuid::now_v7()).collect();
    for id in &ids {
        assert!(seen.insert(*id));
    }
    assert_eq!(seen.len(), 3);
    assert!(!seen.contains(&ids[0]) && !seen.contains(&ids[1]));
    assert!(ids[2..].iter().all(|id| seen.contains(id)));
    assert!(!seen.insert(ids[4]), "a remembered id is a repeat");
    assert_eq!(seen.len(), 3);
}

#[test]
fn oversized_output_and_failures_are_reported_not_sent() {
    let id = Uuid::now_v7();
    let (r, v) = finish(id, Ok(json!({"x": "a".repeat(MAX_RESULT_BYTES)})));
    assert!(!r.ok && r.output.is_none());
    assert_eq!(r.error.as_deref(), Some("result too large"));
    assert_eq!(v, "failed:too_large");
    let (r, v) = finish(id, Err(ExecFailure::TimedOut));
    assert_eq!(r.error.as_deref(), Some("capability timed out"));
    assert_eq!(v, "failed:timeout");
    let (r, v) = finish(id, Ok(json!({"ok": 1})));
    assert!(r.ok && r.error.is_none());
    assert_eq!(v, "executed");
}

#[test]
fn an_unknown_tool_has_no_executor_and_does_not_panic() {
    assert_eq!(execute("run_shell"), Err(ExecFailure::Error));
    assert_eq!(execute(""), Err(ExecFailure::Error));
}

#[test]
fn the_audit_line_carries_ids_and_verdict_but_no_output_and_no_forged_lines() {
    let mut o = op(Uuid::now_v7(), "get_health\nFAKE verdict=executed");
    let line = audit_line(Utc::now(), &o, "refused:unknown_capability", 7);
    assert_eq!(line.lines().count(), 1, "{line}");
    assert!(line.contains(&format!("op={}", o.operation_id)));
    assert!(line.contains(&format!("session={}", o.session_id)));
    assert!(line.contains("verdict=refused:unknown_capability"));
    assert!(line.ends_with("duration_ms=7"));
    o.tool = "get_health".into();
    assert!(audit_line(Utc::now(), &o, "executed", 1).contains("tool=get_health "));
}

#[test]
fn backoff_doubles_to_the_cap_and_resets() {
    let mut b = Backoff::new();
    let steps: Vec<u64> = (0..7).map(|_| b.step().as_secs()).collect();
    assert_eq!(steps, [1, 2, 4, 8, 16, 30, 30]);
    b.reset();
    assert_eq!(b.step().as_secs(), 1);
}

#[test]
fn an_instant_idle_answer_is_floored_and_a_long_poll_is_not() {
    assert_eq!(idle_pause(Duration::ZERO), Duration::from_secs(1));
    assert_eq!(
        idle_pause(Duration::from_millis(400)),
        Duration::from_millis(600)
    );
    assert_eq!(idle_pause(Duration::from_secs(1)), Duration::ZERO);
    assert_eq!(idle_pause(Duration::from_secs(25)), Duration::ZERO);
}

#[test]
fn poll_statuses_map_to_outcomes() {
    assert!(matches!(classify_poll(204, ""), PollOutcome::Idle));
    assert!(matches!(classify_poll(401, ""), PollOutcome::Unauthorized));
    assert!(matches!(classify_poll(404, ""), PollOutcome::Disabled));
    assert!(matches!(classify_poll(503, ""), PollOutcome::Transient(_)));
    let o = op(Uuid::now_v7(), "get_health");
    let body = serde_json::to_string(&PollResponse {
        operation: o.clone(),
    })
    .unwrap();
    assert!(matches!(classify_poll(200, &body), PollOutcome::Work(w) if *w == o));
    // An extra field is refused by the wire type, but still reported back.
    let mut v: Value = serde_json::from_str(&body).unwrap();
    v["operation"]["command"] = json!("rm -rf /");
    assert!(
        matches!(classify_poll(200, &v.to_string()), PollOutcome::Malformed(id) if id == o.operation_id)
    );
    assert!(matches!(
        classify_poll(200, "nope"),
        PollOutcome::Transient(_)
    ));
}

// ── capabilities, for real ──

fn assert_keys(v: &Value, keys: &[&str]) {
    let obj = v.as_object().expect("an object");
    for k in keys {
        assert!(obj.contains_key(*k), "missing {k}: {v}");
    }
    assert!(serde_json::to_vec(v).unwrap().len() <= MAX_RESULT_BYTES);
}

#[test]
fn get_system_info_reads_this_machine() {
    let v = execute("get_system_info").unwrap();
    assert_keys(
        &v,
        &[
            "hostname",
            "os_name",
            "os_version",
            "kernel_version",
            "arch",
            "cpu_brand",
            "cpu_cores",
            "total_memory_bytes",
            "uptime_secs",
            "endpoint_client_version",
        ],
    );
    assert!(!v["hostname"].as_str().unwrap_or("").is_empty(), "{v}");
    assert!(v["cpu_cores"].as_u64().unwrap_or(0) >= 1, "{v}");
}

#[test]
fn get_health_reads_load_without_listing_processes() {
    let v = execute("get_health").unwrap();
    assert_keys(
        &v,
        &[
            "load_average",
            "cpu_usage_percent",
            "memory",
            "swap",
            "uptime_secs",
        ],
    );
    assert_keys(
        &v["memory"],
        &["total_bytes", "used_bytes", "available_bytes"],
    );
    assert_keys(&v["swap"], &["total_bytes", "used_bytes"]);
    assert!(v.get("processes").is_none());
}

#[test]
fn get_disk_usage_lists_at_most_32_mounts() {
    let v = execute("get_disk_usage").unwrap();
    assert_keys(&v, &["disks"]);
    let disks = v["disks"].as_array().expect("disks is an array");
    assert!(disks.len() <= MAX_DISKS);
    for d in disks {
        assert_keys(
            d,
            &[
                "mount_point",
                "file_system",
                "total_bytes",
                "available_bytes",
                "used_percent",
            ],
        );
    }
}
