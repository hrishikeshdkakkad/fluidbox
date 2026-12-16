//! The remote-device contract: the wire shapes and the capability set shared by
//! the control plane (`fluidbox-server::devices`) and the endpoint client
//! (`fluidbox-cli endpoint`).
//!
//! A device is an explicitly enrolled computer — an `integration_connections`
//! row with `provider = "device"` — that long-polls the control plane for
//! brokered operations, executes them locally, and posts the result back. It is
//! a second dispatch target behind the same permission gate as a brokered MCP
//! server, so the gate decides first and the device decides again
//! ([`admit_operation`]) with no shared state between the two.
//!
//! The capability set is CLOSED, read-only, and argument-free in M0. It is DATA
//! (like `tools::CANONICAL`), not a registry: nothing registers a capability at
//! runtime, so what a device can be asked to do is exactly this table, and both
//! ends compile against the same copy of it. Widening it is a code change that
//! ships in both binaries, never a configuration change on one side.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::capability::ToolSnapshot;

pub use crate::event::DEVICE_TOKEN_PREFIX;

/// `integration_connections.provider` for an enrolled device.
pub const DEVICE_PROVIDER: &str = "device";

/// The connector url a requirement names to bind a device. The ONLY non-http(s)
/// connector url `capability::validate_requirements` accepts: a device dials
/// in, so there is no endpoint to name, only "a device".
pub const DEVICE_CONNECTOR_URL: &str = "fluidbox://device";

/// Bumped on any wire change; the device refuses an operation stamped with a
/// version it was not built for rather than guessing at its shape.
pub const PROTOCOL_VERSION: u32 = 1;

/// Tolerance the device applies to `expires_at`, so a device clock running a
/// little behind the control plane's does not refuse fresh work.
pub const CLOCK_SKEW_SECS: i64 = 60;

/// Cap on a serialized [`DeviceResult::output`]. Enforced on BOTH sides: the
/// device must not send more, and the control plane refuses a larger body
/// rather than trusting the client to have checked.
pub const MAX_RESULT_BYTES: usize = 64 * 1024;

/// One capability a device can execute. The description is written for the
/// model: it becomes the tool description the agent sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceCapability {
    pub name: &'static str,
    pub description: &'static str,
}

/// The closed capability set, in catalog order. Names are bare (no `mcp__…`
/// prefix) and restricted to `[A-Za-z0-9_-]` because model APIs reject dots.
pub const CAPABILITIES: &[DeviceCapability] = &[
    DeviceCapability {
        name: "get_system_info",
        description: "Read the static identity of the remote machine: hostname, operating \
system name and version, kernel version, CPU architecture, CPU brand and core count, total \
memory, and uptime. Read-only; changes nothing on the machine. Takes no arguments. Use it to \
learn what kind of machine you are inspecting before interpreting its health or disk usage.",
    },
    DeviceCapability {
        name: "get_health",
        description: "Read the current load of the remote machine: load averages, CPU usage \
percent, and memory and swap used and available. Read-only; changes nothing on the machine. \
Takes no arguments. Does not list processes. Use it to judge whether the machine is under \
CPU or memory pressure right now.",
    },
    DeviceCapability {
        name: "get_disk_usage",
        description: "Read disk usage per mounted volume on the remote machine: mount point, \
file system, total and available bytes, and used percent. Read-only; changes nothing on the \
machine. Takes no arguments. Does not list directory contents. Use it to find volumes that \
are full or nearly full.",
    },
];

/// Whether `name` is in the closed capability set.
pub fn is_capability(name: &str) -> bool {
    CAPABILITIES.iter().any(|c| c.name == name)
}

/// Whether `url` names the device connector. Exact equality — a scheme prefix
/// would turn one reserved value into an open namespace.
pub fn is_device_connector(url: &str) -> bool {
    url == DEVICE_CONNECTOR_URL
}

/// The input schema every M0 capability shares: an object with no members.
/// `additionalProperties: false` makes the gate's schema check refuse any
/// argument before the operation is ever queued.
pub fn empty_input_schema() -> Value {
    json!({"type": "object", "properties": {}, "additionalProperties": false})
}

/// The tool snapshot for a device that advertises `advertised`, in CATALOG
/// order (not advertisement order), so two devices with the same set photograph
/// identically and digest identically.
///
/// Errors on an empty list, an unknown name, or a duplicate: an advertisement
/// is a claim about what the client build can run, and a malformed one is
/// refused whole rather than silently trimmed to the part that parses.
pub fn catalog_tools(advertised: &[String]) -> Result<Vec<ToolSnapshot>, String> {
    if advertised.is_empty() {
        return Err("a device must advertise at least one capability".into());
    }
    let mut seen = std::collections::BTreeSet::new();
    for name in advertised {
        if !is_capability(name) {
            return Err(format!(
                "unknown device capability '{name}' (known: {})",
                CAPABILITIES
                    .iter()
                    .map(|c| c.name)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if !seen.insert(name.as_str()) {
            return Err(format!("device capability '{name}' advertised twice"));
        }
    }
    Ok(CAPABILITIES
        .iter()
        .filter(|c| seen.contains(c.name))
        .map(|c| ToolSnapshot {
            name: c.name.to_string(),
            description: c.description.to_string(),
            input_schema: empty_input_schema(),
            output_schema: None,
            annotations: None,
        })
        .collect())
}

/// One unit of work handed to a device in a poll response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceOperation {
    pub protocol: u32,
    pub operation_id: Uuid,
    /// The connection id this operation is ADDRESSED to; the device refuses any other.
    pub device_id: Uuid,
    /// Provenance only (the device's local audit line) — never an authorization input.
    pub session_id: Uuid,
    /// Bare capability name, e.g. "get_health" (never the `mcp__…` form).
    pub tool: String,
    pub arguments: Value,
    pub issued_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

/// What a device posts back for one operation: `output` on success, `error` on
/// refusal or failure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceResult {
    pub operation_id: Uuid,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The body of a device's long-poll.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PollRequest {
    pub protocol: u32,
    pub client_version: String,
    /// e.g. "macos".
    pub platform: String,
    /// What this client build can execute AND has locally enabled.
    pub capabilities: Vec<String>,
}

/// A poll that found work. A poll with no work answers HTTP 204 with no body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PollResponse {
    pub operation: DeviceOperation,
}

/// Why a device refused an operation. Variant order is check order in
/// [`admit_operation`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    UnsupportedProtocol,
    WrongDevice,
    UnknownCapability,
    CapabilityDisabled,
    UnexpectedArguments,
    Expired,
}

impl Refusal {
    /// Stable snake_case code for logs and tests; the `Display` text is for
    /// people and may be reworded.
    pub fn code(&self) -> &'static str {
        match self {
            Refusal::UnsupportedProtocol => "unsupported_protocol",
            Refusal::WrongDevice => "wrong_device",
            Refusal::UnknownCapability => "unknown_capability",
            Refusal::CapabilityDisabled => "capability_disabled",
            Refusal::UnexpectedArguments => "unexpected_arguments",
            Refusal::Expired => "expired",
        }
    }
}

/// These sentences travel back as [`DeviceResult::error`] and onto the run
/// timeline, so they are fixed text: no ids, names, or argument values.
impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Refusal::UnsupportedProtocol => {
                "the device does not support this operation's protocol version"
            }
            Refusal::WrongDevice => "the operation is addressed to a different device",
            Refusal::UnknownCapability => "the device does not know this capability",
            Refusal::CapabilityDisabled => "the device owner has not enabled this capability",
            Refusal::UnexpectedArguments => "this capability takes no arguments",
            Refusal::Expired => "the operation expired before the device received it",
        })
    }
}

/// Everything the device can decide WITHOUT state. Order of checks = the enum
/// order of [`Refusal`]:
/// - protocol must equal [`PROTOCOL_VERSION`]
/// - `op.device_id` must equal `self_id`
/// - `op.tool` must be in [`CAPABILITIES`] (closed set)
/// - `op.tool` must be in `enabled` (the device owner's local allowlist)
/// - `op.arguments` must be `{}` or JSON null (M0 capabilities take none)
/// - `now` must be <= `op.expires_at` + [`CLOCK_SKEW_SECS`] seconds
///
/// The device runs this even though the control plane's gate already admitted
/// the operation: the device trusts the control plane to route work, not to be
/// right about what this machine allows. Replay tracking is stateful and lives
/// in the client.
pub fn admit_operation(
    op: &DeviceOperation,
    self_id: Uuid,
    enabled: &[String],
    now: DateTime<Utc>,
) -> Result<(), Refusal> {
    if op.protocol != PROTOCOL_VERSION {
        return Err(Refusal::UnsupportedProtocol);
    }
    if op.device_id != self_id {
        return Err(Refusal::WrongDevice);
    }
    if !is_capability(&op.tool) {
        return Err(Refusal::UnknownCapability);
    }
    if !enabled.iter().any(|e| e == &op.tool) {
        return Err(Refusal::CapabilityDisabled);
    }
    let no_arguments = match &op.arguments {
        Value::Null => true,
        Value::Object(map) => map.is_empty(),
        _ => false,
    };
    if !no_arguments {
        return Err(Refusal::UnexpectedArguments);
    }
    if now > op.expires_at + chrono::TimeDelta::seconds(CLOCK_SKEW_SECS) {
        return Err(Refusal::Expired);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::validate_tools;
    use crate::schema_guard::{dialect_for, guard_schema, validate_args};

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn all_enabled() -> Vec<String> {
        CAPABILITIES.iter().map(|c| c.name.to_string()).collect()
    }

    fn op(device_id: Uuid, now: DateTime<Utc>) -> DeviceOperation {
        DeviceOperation {
            protocol: PROTOCOL_VERSION,
            operation_id: Uuid::now_v7(),
            device_id,
            session_id: Uuid::now_v7(),
            tool: "get_health".into(),
            arguments: json!({}),
            issued_at: now,
            expires_at: now + chrono::TimeDelta::seconds(30),
        }
    }

    #[test]
    fn capability_table_is_exactly_the_m0_set_in_order() {
        let got: Vec<&str> = CAPABILITIES.iter().map(|c| c.name).collect();
        assert_eq!(got, ["get_system_info", "get_health", "get_disk_usage"]);
        assert!(is_capability("get_health"));
        assert!(!is_capability("mcp__device__get_health"));
        assert!(!is_capability("Get_Health"));
    }

    #[test]
    fn catalog_tools_returns_catalog_order_not_advertisement_order() {
        let tools = catalog_tools(&names(&["get_disk_usage", "get_system_info"])).unwrap();
        let got: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(got, ["get_system_info", "get_disk_usage"]);

        let all =
            catalog_tools(&names(&["get_disk_usage", "get_health", "get_system_info"])).unwrap();
        let got: Vec<&str> = all.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(got, ["get_system_info", "get_health", "get_disk_usage"]);
        for t in &all {
            let cap = CAPABILITIES.iter().find(|c| c.name == t.name).unwrap();
            assert_eq!(t.description, cap.description);
            assert_eq!(t.input_schema, empty_input_schema());
            assert!(t.output_schema.is_none());
            assert!(t.annotations.is_none());
        }
    }

    #[test]
    fn catalog_tools_refuses_empty_unknown_and_duplicate() {
        assert!(catalog_tools(&[]).is_err(), "empty");
        assert!(
            catalog_tools(&names(&["get_health", "run_shell"])).is_err(),
            "unknown"
        );
        assert!(
            catalog_tools(&names(&["get_health", "get_health"])).is_err(),
            "duplicate"
        );
    }

    #[test]
    fn every_catalog_tool_passes_the_bundle_screen_and_its_schema_takes_no_arguments() {
        let tools = catalog_tools(&all_enabled()).unwrap();
        validate_tools("device", &tools).unwrap();
        let dialect = dialect_for(None);
        for t in &tools {
            guard_schema(&t.input_schema).unwrap();
            assert!(
                validate_args(&t.input_schema, &json!({}), dialect).is_ok(),
                "{}: {{}} must validate",
                t.name
            );
            assert!(
                validate_args(&t.input_schema, &json!({"x": 1}), dialect).is_err(),
                "{}: an argument must be refused",
                t.name
            );
        }
    }

    #[test]
    fn tool_names_are_model_api_safe() {
        // Model APIs reject dots, which the MCP charset otherwise allows.
        let re = regex::Regex::new(r"^[a-zA-Z0-9_-]+$").unwrap();
        for c in CAPABILITIES {
            assert!(re.is_match(c.name), "{}", c.name);
        }
    }

    #[test]
    fn admits_a_well_formed_operation() {
        let me = Uuid::now_v7();
        let now = Utc::now();
        admit_operation(&op(me, now), me, &all_enabled(), now).unwrap();
        // JSON null is an accepted spelling of "no arguments".
        let mut o = op(me, now);
        o.arguments = Value::Null;
        admit_operation(&o, me, &all_enabled(), now).unwrap();
    }

    #[test]
    fn refuses_an_unsupported_protocol() {
        let me = Uuid::now_v7();
        let now = Utc::now();
        let mut o = op(me, now);
        o.protocol = PROTOCOL_VERSION + 1;
        assert_eq!(
            admit_operation(&o, me, &all_enabled(), now),
            Err(Refusal::UnsupportedProtocol)
        );
    }

    #[test]
    fn refuses_an_operation_addressed_elsewhere() {
        let me = Uuid::now_v7();
        let now = Utc::now();
        let o = op(Uuid::now_v7(), now);
        assert_eq!(
            admit_operation(&o, me, &all_enabled(), now),
            Err(Refusal::WrongDevice)
        );
    }

    #[test]
    fn refuses_an_unknown_capability_even_if_enabled_locally() {
        let me = Uuid::now_v7();
        let now = Utc::now();
        let mut o = op(me, now);
        o.tool = "run_shell".into();
        let mut enabled = all_enabled();
        enabled.push("run_shell".into());
        assert_eq!(
            admit_operation(&o, me, &enabled, now),
            Err(Refusal::UnknownCapability)
        );
    }

    #[test]
    fn refuses_a_capability_the_owner_has_not_enabled() {
        let me = Uuid::now_v7();
        let now = Utc::now();
        let o = op(me, now);
        assert_eq!(
            admit_operation(&o, me, &names(&["get_system_info"]), now),
            Err(Refusal::CapabilityDisabled)
        );
    }

    #[test]
    fn refuses_any_argument() {
        let me = Uuid::now_v7();
        let now = Utc::now();
        for args in [json!({"path": "/"}), json!([]), json!("x"), json!(0)] {
            let mut o = op(me, now);
            o.arguments = args.clone();
            assert_eq!(
                admit_operation(&o, me, &all_enabled(), now),
                Err(Refusal::UnexpectedArguments),
                "{args}"
            );
        }
    }

    #[test]
    fn expiry_allows_exactly_the_clock_skew() {
        let me = Uuid::now_v7();
        let now = Utc::now();
        let o = op(me, now);
        let edge = o.expires_at + chrono::TimeDelta::seconds(CLOCK_SKEW_SECS);
        admit_operation(&o, me, &all_enabled(), edge).unwrap();
        assert_eq!(
            admit_operation(
                &o,
                me,
                &all_enabled(),
                edge + chrono::TimeDelta::milliseconds(1)
            ),
            Err(Refusal::Expired)
        );
    }

    #[test]
    fn checks_run_in_enum_order() {
        // Both addressed elsewhere AND long expired: the address is reported,
        // because it is checked first.
        let me = Uuid::now_v7();
        let now = Utc::now();
        let o = op(Uuid::now_v7(), now - chrono::TimeDelta::hours(1));
        assert_eq!(
            admit_operation(&o, me, &all_enabled(), now),
            Err(Refusal::WrongDevice)
        );
    }

    #[test]
    fn refusal_codes_are_stable_and_messages_are_distinct() {
        let all = [
            Refusal::UnsupportedProtocol,
            Refusal::WrongDevice,
            Refusal::UnknownCapability,
            Refusal::CapabilityDisabled,
            Refusal::UnexpectedArguments,
            Refusal::Expired,
        ];
        let codes: Vec<&str> = all.iter().map(|r| r.code()).collect();
        assert_eq!(
            codes,
            [
                "unsupported_protocol",
                "wrong_device",
                "unknown_capability",
                "capability_disabled",
                "unexpected_arguments",
                "expired"
            ]
        );
        let msgs: std::collections::BTreeSet<String> = all.iter().map(|r| r.to_string()).collect();
        assert_eq!(msgs.len(), all.len());
    }

    #[test]
    fn device_operation_round_trips_and_refuses_unknown_fields() {
        let o = op(Uuid::now_v7(), Utc::now());
        let wire = serde_json::to_value(&o).unwrap();
        let back: DeviceOperation = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(back, o);

        let mut extra = wire;
        extra["command"] = json!("rm -rf /");
        assert!(serde_json::from_value::<DeviceOperation>(extra).is_err());
    }

    #[test]
    fn device_result_omits_absent_fields() {
        let r = DeviceResult {
            operation_id: Uuid::now_v7(),
            ok: false,
            output: None,
            error: Some(Refusal::Expired.to_string()),
        };
        let wire = serde_json::to_value(&r).unwrap();
        assert!(wire.get("output").is_none());
        assert_eq!(serde_json::from_value::<DeviceResult>(wire).unwrap(), r);
    }

    #[test]
    fn device_connector_is_one_exact_value() {
        assert!(is_device_connector(DEVICE_CONNECTOR_URL));
        assert!(is_device_connector("fluidbox://device"));
        for bad in ["fluidbox://device/", "fluidbox://other", "device://x", ""] {
            assert!(!is_device_connector(bad), "{bad}");
        }
        assert_eq!(DEVICE_TOKEN_PREFIX, "fbx_dev_");
        assert_eq!(DEVICE_PROVIDER, "device");
    }
}
