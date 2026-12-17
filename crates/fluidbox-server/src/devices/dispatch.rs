//! Dispatching one operation to a device and classifying how it settled into
//! the broker's claim contract (`broker::DispatchOutcome`).

use std::time::Duration;

use chrono::Utc;
use fluidbox_core::device::{
    self, DeviceOperation, DeviceResult, DEVICE_PROVIDER, MAX_RESULT_BYTES, PROTOCOL_VERSION,
};
use fluidbox_db::TenantScope;
use serde_json::{json, Value};
use uuid::Uuid;

use super::hub::{Delivery, DeviceHub};
use super::{MAX_ERROR_CHARS, PICKUP_TIMEOUT, RESULT_TIMEOUT};
use crate::broker::DispatchOutcome;
use crate::state::AppState;

/// Removes the op from the hub if the dispatcher future is dropped before the
/// operation settles, so a cancelled request cannot leak a queue entry.
struct Ticket<'a> {
    hub: &'a DeviceHub,
    device_id: Uuid,
    op_id: Uuid,
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        self.hub.forget(self.device_id, self.op_id);
    }
}

/// Submit `op`, wait for it, and classify (the testable core of
/// [`dispatch_binding`] — no `AppState`):
/// - un-leased after `pickup` and withdrawn → `NeverSent`;
/// - leased but unanswered `result` later → abandoned, `Ambiguous`;
/// - answered → `Definitive` via [`render_result`].
pub(super) async fn run_operation(
    hub: &DeviceHub,
    op: DeviceOperation,
    pickup: Duration,
    result: Duration,
) -> DispatchOutcome {
    let (device_id, op_id) = (op.device_id, op.operation_id);
    let mut rx = hub.submit(op);
    let _ticket = Ticket {
        hub,
        device_id,
        op_id,
    };
    let settled = match tokio::time::timeout(pickup, &mut rx).await {
        Ok(d) => d,
        Err(_) if hub.withdraw(device_id, op_id) => {
            return DispatchOutcome::NeverSent(
                "device is not connected (no poll picked the operation up in time)".into(),
            );
        }
        // Leased (or settled in the race with the timeout): keep waiting.
        Err(_) => match tokio::time::timeout(result, &mut rx).await {
            Ok(d) => d,
            Err(_) => {
                hub.abandon(device_id, op_id);
                return DispatchOutcome::Ambiguous("device did not answer in time".into());
            }
        },
    };
    match settled {
        Ok(Delivery::Answered(r)) => render_result(r),
        Ok(Delivery::NeverSent(m)) => DispatchOutcome::NeverSent(m.into()),
        Ok(Delivery::Abandoned(m)) => DispatchOutcome::Ambiguous(m.into()),
        // Every hub path sends before dropping a sender; this is unreachable in
        // practice, and "unknown" is the only safe reading of it.
        Err(_) => DispatchOutcome::Ambiguous("device rendezvous closed unexpectedly".into()),
    }
}

/// Render a device's answer as the broker's result shape. `ok` → one text block
/// with the compact JSON output (`{}` when absent) and `structured` = the output
/// iff it is a JSON object; `!ok` → one text block with the (bounded) error.
/// An output over [`MAX_RESULT_BYTES`] serialized is refused as an error result,
/// whatever the client claims to have checked.
pub(super) fn render_result(r: DeviceResult) -> DispatchOutcome {
    let error = |text: String| DispatchOutcome::Definitive {
        content: json!([{ "type": "text", "text": text }]),
        is_error: true,
        structured: None,
    };
    if !r.ok {
        let msg = r
            .error
            .filter(|e| !e.trim().is_empty())
            .unwrap_or_else(|| "the device reported a failure".into());
        return error(msg.chars().take(MAX_ERROR_CHARS).collect());
    }
    let output = r.output.unwrap_or_else(|| json!({}));
    let text = output.to_string();
    if text.len() > MAX_RESULT_BYTES {
        return error(format!(
            "the device result is {} bytes (max {MAX_RESULT_BYTES}) and was discarded",
            text.len()
        ));
    }
    DispatchOutcome::Definitive {
        content: json!([{ "type": "text", "text": text }]),
        is_error: false,
        structured: output.is_object().then_some(output),
    }
}

// ─── Dispatch router (called by internal.rs BrokerDispatch::run) ────────────

/// The broker's single dispatch point for a binding-backed surface. Every
/// non-device connection goes to the MCP broker EXACTLY as before (incl. the
/// Gap 12 frozen-protocol-version pin); a `device` connection goes to the hub.
pub(crate) async fn dispatch_binding(
    state: &AppState,
    scope: TenantScope,
    conn: &fluidbox_db::IntegrationConnectionRow,
    surface: &fluidbox_core::spec::BrokeredSurface,
    binding: &fluidbox_db::RunResourceBindingRow,
    tool_name: &str,
    input: &Value,
) -> DispatchOutcome {
    if conn.provider != DEVICE_PROVIDER {
        return crate::broker::call_tool_for_conn(
            state,
            scope,
            conn,
            &surface.url,
            tool_name,
            input,
            binding,
            // Gap 12: pin the runtime MCP negotiation to the frozen version.
            surface.protocol_version.as_deref(),
        )
        .await;
    }
    // Defense in depth, fail closed: binding resolution already enforced all of
    // this, but nothing reaches a device that is not exactly a catalog tool on
    // the device connector of an enabled plane.
    if !state.devices.enabled {
        return DispatchOutcome::NeverSent(
            "device endpoints are disabled on this server (FLUIDBOX_DEVICES)".into(),
        );
    }
    if !device::is_device_connector(&surface.url) || !device::is_capability(tool_name) {
        return DispatchOutcome::NeverSent(
            "not a device capability on the device connector".into(),
        );
    }
    let now = Utc::now();
    let validity = chrono::TimeDelta::from_std(PICKUP_TIMEOUT + RESULT_TIMEOUT)
        .expect("a 40 s window fits a TimeDelta");
    let op = DeviceOperation {
        protocol: PROTOCOL_VERSION,
        operation_id: Uuid::now_v7(),
        device_id: conn.id,
        session_id: binding.session_id,
        tool: tool_name.to_string(),
        arguments: input.clone(),
        issued_at: now,
        expires_at: now + validity,
    };
    let started = std::time::Instant::now();
    let outcome = run_operation(&state.devices, op, PICKUP_TIMEOUT, RESULT_TIMEOUT).await;
    // Identity, classification, timing — never the arguments or the output.
    let outcome_label = match &outcome {
        DispatchOutcome::Definitive {
            is_error: false, ..
        } => "succeeded",
        DispatchOutcome::Definitive { is_error: true, .. } => "failed",
        DispatchOutcome::NeverSent(_) => "never_sent",
        DispatchOutcome::Ambiguous(_) => "ambiguous",
    };
    tracing::info!(
        connection_id = %conn.id,
        session_id = %binding.session_id,
        tool = %tool_name,
        outcome = outcome_label,
        duration_ms = started.elapsed().as_millis() as u64,
        "device operation settled"
    );
    outcome
}
