//! The device plane: an enrolled remote computer as a SECOND brokered dispatch
//! target (design `docs/plans/2026-12-16-remote-device-execution-m0-design.md`
//! §5–§6).
//!
//! Everything above [`dispatch_binding`] is reused unchanged — the gate
//! (`internal.rs::decide_tool_call`), the binding recheck
//! (`broker::recheck_binding`), the durable execution claim and the ledger. A
//! device is an `integration_connections` row with `provider = "device"`; its
//! token's SHA-256 is sealed in the existing `credential_sealed` column. The
//! device dials IN: it long-polls `POST /v1/devices/{id}/poll` for work and posts
//! `POST /v1/devices/{id}/operations/{op}/result`. Nothing here dials out.
//!
//! The rendezvous ([`DeviceHub`]) is REPLICA-LOCAL and in-memory by design in M0.
//! Residual (design §6, #3): a device polling replica A never receives an
//! operation dispatched on replica B — the call fails `NeverSent` (re-claimable)
//! and the agent retries. Correct but unavailable; do not enable
//! `FLUIDBOX_DEVICES` on a multi-replica deployment. The DB-backed queue +
//! `pg_notify` (the approvals pattern) is the planned fix.
//!
//! Claim contract (`broker::DispatchOutcome`): `NeverSent` ONLY with positive
//! proof nothing reached the device (never enqueued, or withdrawn while still
//! pending); anything after a lease without an answer is `Ambiguous`; an explicit
//! device result is `Definitive`.

use std::time::Duration;

mod dispatch;
mod enroll;
mod http;
mod hub;

pub(crate) use dispatch::dispatch_binding;
pub(crate) use enroll::enroll;
pub use http::{poll, result};
pub use hub::DeviceHub;

// ─── Timing ────────────────────────────────────────────────────────────────

/// How long one device long-poll is held open waiting for work before it
/// answers 204. Under common proxy idle timeouts (30–60 s).
pub const POLL_HOLD: Duration = Duration::from_secs(25);

/// How long a dispatched operation may sit un-leased before it is withdrawn
/// (`NeverSent`, re-claimable). A connected device re-polls well inside this.
pub const PICKUP_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a LEASED operation may go unanswered (counted from the pickup
/// timeout) before the dispatcher gives up (`Ambiguous`, terminal).
pub const RESULT_TIMEOUT: Duration = Duration::from_secs(30);

/// The whole device dispatch must settle comfortably inside the execution
/// claim's TTL, or the stale-claim sweeper would race a live dispatch into
/// `ambiguous`. Derived from the claim constant, not restated.
const _: () = assert!(
    (PICKUP_TIMEOUT.as_secs() + RESULT_TIMEOUT.as_secs()) * 4
        <= crate::internal::TOOL_EXECUTION_CLAIM_TTL_SECS as u64
);

/// Cap on a device-reported error message relayed to the model and the ledger.
const MAX_ERROR_CHARS: usize = 1024;

/// `FLUIDBOX_DEVICES`: ONLY the exact string "1" enables the device plane —
/// mirroring `FLUIDBOX_MIGRATE_ONLY` (surrounding whitespace tolerated). Unset,
/// empty, "true", "yes" and every typo leave it OFF: an accidental enable would
/// expose a new public surface, a missed one costs a restart.
pub fn devices_enabled(raw: Option<&str>) -> bool {
    matches!(raw.map(str::trim), Some("1"))
}

#[cfg(test)]
mod tests;
