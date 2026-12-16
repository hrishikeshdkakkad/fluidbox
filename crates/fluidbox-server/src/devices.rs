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

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use fluidbox_core::device::{
    self, DeviceOperation, DeviceResult, PollRequest, PollResponse, DEVICE_PROVIDER,
    DEVICE_TOKEN_PREFIX, MAX_RESULT_BYTES, PROTOCOL_VERSION,
};
use fluidbox_db::TenantScope;
use serde_json::{json, Value};
use tokio::sync::{oneshot, Notify};
use uuid::Uuid;

use crate::broker::DispatchOutcome;
use crate::connections::{CreateConnection, OwnerContext};
use crate::error::{ApiError, ApiResult};
use crate::seal::{SealCtx, SealFamily};
use crate::state::AppState;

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

// ─── The rendezvous ────────────────────────────────────────────────────────

/// How an operation settled, as seen by the dispatcher waiting on it.
#[derive(Debug)]
enum Delivery {
    /// The device answered.
    Answered(DeviceResult),
    /// Resolved while still PENDING (never leased): positive proof of no-send.
    NeverSent(&'static str),
    /// Dropped while IN FLIGHT (leased, unanswered): outcome unknown.
    Abandoned(&'static str),
}

struct Pending {
    op: DeviceOperation,
    tx: oneshot::Sender<Delivery>,
}

/// One device's queue. Keyed by connection id in [`DeviceHub`].
#[derive(Default)]
struct Slot {
    pending: VecDeque<Pending>,
    inflight: HashMap<Uuid, oneshot::Sender<Delivery>>,
    /// Wakes a parked poller. Identity (`Arc::ptr_eq`) also tells a woken
    /// poller whether its slot was torn down by [`DeviceHub::disconnect`].
    notify: Arc<Notify>,
    parked: usize,
}

impl Slot {
    fn idle(&self) -> bool {
        self.pending.is_empty() && self.inflight.is_empty() && self.parked == 0
    }
}

/// The in-memory device rendezvous (one per replica — see the module doc).
/// `std::sync::Mutex`, never held across an await.
pub struct DeviceHub {
    /// `FLUIDBOX_DEVICES=1` at boot. Off ⇒ the device plane answers 404,
    /// enrollment is refused, and dispatch to a device is `NeverSent`.
    pub enabled: bool,
    slots: Mutex<HashMap<Uuid, Slot>>,
}

impl DeviceHub {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            slots: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<Uuid, Slot>> {
        // A panic while holding this lock leaves plain queues, never a torn
        // invariant worth refusing all device traffic over.
        self.slots.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Drop the slot when nothing is queued, in flight or parked, so the map is
    /// bounded by live work, not by every device that ever polled.
    fn gc(map: &mut HashMap<Uuid, Slot>, device_id: Uuid) {
        if map.get(&device_id).is_some_and(Slot::idle) {
            map.remove(&device_id);
        }
    }

    /// Enqueue `op` for its device (FIFO) and wake one parked poller.
    fn submit(&self, op: DeviceOperation) -> oneshot::Receiver<Delivery> {
        let (tx, rx) = oneshot::channel();
        let mut map = self.lock();
        let slot = map.entry(op.device_id).or_default();
        slot.pending.push_back(Pending { op, tx });
        slot.notify.notify_one();
        rx
    }

    /// Take the oldest live pending op (moving it in flight), or — when there is
    /// none and `park` is set — register as a parked poller. Ops already past
    /// `expires_at` are skipped and resolved as never-sent.
    fn take_or_park(
        &self,
        device_id: Uuid,
        park: bool,
    ) -> Result<DeviceOperation, Option<Arc<Notify>>> {
        let mut map = self.lock();
        let slot = map.entry(device_id).or_default();
        let now = Utc::now();
        while let Some(p) = slot.pending.pop_front() {
            if p.op.expires_at <= now {
                let _ = p.tx.send(Delivery::NeverSent(
                    "the operation expired before the device polled for it",
                ));
                continue;
            }
            let op = p.op;
            slot.inflight.insert(op.operation_id, p.tx);
            if !slot.pending.is_empty() {
                // Chain the wake: a stored permit covers only one op.
                slot.notify.notify_one();
            }
            return Ok(op);
        }
        if park {
            slot.parked += 1;
            return Err(Some(slot.notify.clone()));
        }
        Self::gc(&mut map, device_id);
        Err(None)
    }

    /// Long-poll for this device's next operation, parking up to `hold`. `None`
    /// on timeout or when the device is disconnected while parked.
    pub async fn lease(&self, device_id: Uuid, hold: Duration) -> Option<DeviceOperation> {
        let deadline = tokio::time::Instant::now() + hold;
        loop {
            let park = tokio::time::Instant::now() < deadline;
            let notify = match self.take_or_park(device_id, park) {
                Ok(op) => return Some(op),
                Err(None) => return None,
                Err(Some(n)) => n,
            };
            let mut parked = Parked {
                hub: self,
                device_id,
                notify: notify.clone(),
                active: true,
            };
            let notified = notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            // Re-check after registering, so a submit or disconnect between the
            // unlock above and the registration is never missed.
            let ready = match self.lock().get(&device_id) {
                Some(s) if Arc::ptr_eq(&s.notify, &notify) => !s.pending.is_empty(),
                _ => true,
            };
            if !ready {
                let _ = tokio::time::timeout_at(deadline, notified).await;
            }
            if !parked.unpark() {
                return None; // disconnected while parked
            }
        }
    }

    /// Remove `op_id` iff it is still PENDING (never leased). `true` is the
    /// atomic positive proof that the device never received it.
    pub fn withdraw(&self, device_id: Uuid, op_id: Uuid) -> bool {
        let mut map = self.lock();
        let Some(slot) = map.get_mut(&device_id) else {
            return false;
        };
        let before = slot.pending.len();
        slot.pending.retain(|p| p.op.operation_id != op_id);
        let removed = slot.pending.len() != before;
        Self::gc(&mut map, device_id);
        removed
    }

    /// Deliver a device's result. `true` iff `op_id` is in flight for THIS
    /// device and the dispatcher was still waiting; anything else (another
    /// device's op, an unknown or late op) changes nothing.
    pub fn complete(&self, device_id: Uuid, op_id: Uuid, result: DeviceResult) -> bool {
        let mut map = self.lock();
        let Some(tx) = map
            .get_mut(&device_id)
            .and_then(|s| s.inflight.remove(&op_id))
        else {
            return false;
        };
        Self::gc(&mut map, device_id);
        tx.send(Delivery::Answered(result)).is_ok()
    }

    /// Drop an in-flight op the dispatcher gave up on (a later result is late).
    pub fn abandon(&self, device_id: Uuid, op_id: Uuid) {
        let mut map = self.lock();
        if let Some(slot) = map.get_mut(&device_id) {
            slot.inflight.remove(&op_id);
        }
        Self::gc(&mut map, device_id);
    }

    /// Tear a device down (revocation): pending ops resolve never-sent, in-flight
    /// ops abandoned, parked pollers wake and return empty, the slot is removed.
    pub fn disconnect(&self, device_id: Uuid) {
        let Some(slot) = self.lock().remove(&device_id) else {
            return;
        };
        for p in slot.pending {
            let _ = p.tx.send(Delivery::NeverSent(
                "the device was revoked before it received the operation",
            ));
        }
        for (_, tx) in slot.inflight {
            let _ = tx.send(Delivery::Abandoned(
                "the device was revoked after it received the operation",
            ));
        }
        slot.notify.notify_waiters();
    }

    /// Remove `op_id` wherever it sits (a dispatcher future dropped mid-wait).
    fn forget(&self, device_id: Uuid, op_id: Uuid) {
        let mut map = self.lock();
        if let Some(slot) = map.get_mut(&device_id) {
            slot.pending.retain(|p| p.op.operation_id != op_id);
            slot.inflight.remove(&op_id);
        }
        Self::gc(&mut map, device_id);
    }

    #[cfg(test)]
    fn slot_count(&self) -> usize {
        self.lock().len()
    }
}

/// A parked poller's registration; un-parks on drop too (a client that hangs
/// up mid-poll drops the handler future).
struct Parked<'a> {
    hub: &'a DeviceHub,
    device_id: Uuid,
    notify: Arc<Notify>,
    active: bool,
}

impl Parked<'_> {
    /// Un-park (once); `false` if the slot was torn down meanwhile.
    fn unpark(&mut self) -> bool {
        if !std::mem::replace(&mut self.active, false) {
            return false;
        }
        let mut map = self.hub.lock();
        let live = match map.get_mut(&self.device_id) {
            Some(s) if Arc::ptr_eq(&s.notify, &self.notify) => {
                s.parked -= 1;
                true
            }
            _ => false,
        };
        DeviceHub::gc(&mut map, self.device_id);
        live
    }
}

impl Drop for Parked<'_> {
    fn drop(&mut self) {
        self.unpark();
    }
}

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
async fn run_operation(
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
fn render_result(r: DeviceResult) -> DispatchOutcome {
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

// ─── Device authentication ─────────────────────────────────────────────────

/// A device that proved possession of its token. `scope` is constructed only
/// after the digest comparison succeeds.
pub(crate) struct DeviceAuth {
    pub device_id: Uuid,
    #[allow(dead_code)] // M0 handlers touch only the hub; kept for scoped reads.
    pub scope: TenantScope,
}

/// Equal-length, data-independent comparison of two hex digests.
fn digests_match(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// Authenticate a device-plane request: FIRST statement of both handlers.
/// Modeled on `TriggerAuth` (bearer, no cookie) and webhook ingress (resolve
/// the row by the path id through the tenant-less loader, open its sealed
/// verification material, and only THEN trust its tenant).
///
/// Plane disabled → 404 (the routes do not exist). Every credential failure —
/// malformed id, missing/foreign bearer, a cookie alongside it, unknown row,
/// wrong provider, not active, no credential, digest mismatch — is the SAME
/// `401`, so a caller learns nothing about which check refused it. A database or
/// custody failure is a 5xx, not a 401: a device treats 401 as "revoked" and
/// exits, and an outage must not unenroll a fleet.
async fn authenticate(
    state: &AppState,
    headers: &HeaderMap,
    raw_id: &str,
) -> ApiResult<DeviceAuth> {
    if !state.devices.enabled {
        return Err(ApiError::NotFound);
    }
    let refuse = |reason: &'static str| {
        tracing::debug!(reason, "device credential refused");
        ApiError::Unauthorized
    };
    let id: Uuid = raw_id.parse().map_err(|_| refuse("malformed_id"))?;
    let token = crate::auth::bearer_from_headers(headers)
        .filter(|t| t.starts_with(DEVICE_TOKEN_PREFIX))
        .ok_or_else(|| refuse("no_device_bearer"))?;
    if !crate::auth::web_cookie_values(headers).is_empty() {
        return Err(refuse("cookie_and_bearer"));
    }
    let conn = fluidbox_db::system_worker::get_connection(&state.pool, id)
        .await?
        .ok_or_else(|| refuse("unknown_device"))?;
    if conn.provider != DEVICE_PROVIDER || conn.status != "active" {
        return Err(refuse("not_an_active_device"));
    }
    let (sealed, kv) = fluidbox_db::system_worker::connection_credential_sealed(&state.pool, id)
        .await?
        .ok_or_else(|| refuse("no_credential"))?;
    let sealer = state.sealer.as_ref().ok_or_else(|| {
        ApiError::ServiceUnavailable("device authentication needs connection sealing".into())
    })?;
    let expected = sealer
        .open(
            &sealed,
            kv,
            SealCtx::new(conn.tenant_id, SealFamily::ConnectionCredential),
        )
        .await
        .map_err(|e| {
            tracing::error!(
                connection_id = %id,
                error_kind = fluidbox_obs::field::error_kind::CUSTODY,
                error = %e,
                "device credential could not be unsealed"
            );
            ApiError::Internal("device credential could not be unsealed".into())
        })?;
    if !digests_match(&fluidbox_db::sha256_hex(&token), &expected) {
        return Err(refuse("digest_mismatch"));
    }
    let tenant = conn.tenant_id.to_string();
    fluidbox_obs::span::record_caller(fluidbox_obs::field::principal::DEVICE, &tenant, None);
    Ok(DeviceAuth {
        device_id: conn.id,
        scope: TenantScope::assume(conn.tenant_id),
    })
}

// ─── Handlers (public plane) ───────────────────────────────────────────────

/// `POST /v1/devices/{id}/poll` — long-poll for the next operation:
/// `200 {operation}` or `204` after [`POLL_HOLD`].
pub async fn poll(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    let auth = authenticate(&state, &headers, &id).await?;
    let req: PollRequest = serde_json::from_slice(&body)
        .map_err(|_| ApiError::BadRequest("body is not a device poll request".into()))?;
    if req.protocol != PROTOCOL_VERSION {
        return Err(ApiError::BadRequest(format!(
            "unsupported device protocol {} (this server speaks {PROTOCOL_VERSION})",
            req.protocol
        )));
    }
    Ok(match state.devices.lease(auth.device_id, POLL_HOLD).await {
        Some(operation) => Json(PollResponse { operation }).into_response(),
        None => StatusCode::NO_CONTENT.into_response(),
    })
}

/// `POST /v1/devices/{id}/operations/{op_id}/result` — deliver the result of an
/// operation THIS device leased. `404` for anything else (another device's op,
/// an unknown or a late one).
pub async fn result(
    State(state): State<AppState>,
    Path((id, op_id)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let auth = authenticate(&state, &headers, &id).await?;
    let res: DeviceResult = serde_json::from_slice(&body)
        .map_err(|_| ApiError::BadRequest("body is not a device result".into()))?;
    let op_id: Uuid = op_id
        .parse()
        .map_err(|_| ApiError::BadRequest("operation id is not a uuid".into()))?;
    if res.operation_id != op_id {
        return Err(ApiError::BadRequest(
            "operation_id does not match the path".into(),
        ));
    }
    if state.devices.complete(auth.device_id, op_id, res) {
        Ok(Json(json!({ "accepted": true })))
    } else {
        Err(ApiError::NotFound)
    }
}

// ─── Enrollment (`POST /v1/connections {provider:"device"}`) ────────────────

/// A bounded, printable provenance label (`platform`, `client_version`): `None`
/// when absent or blank, refused when long or outside `[A-Za-z0-9._+-]`.
fn label(v: Option<&str>, field: &str) -> ApiResult<Option<String>> {
    let Some(v) = v.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let ok = v.chars().count() <= 64
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'));
    if !ok {
        return Err(ApiError::BadRequest(format!(
            "{field} must be at most 64 characters of [A-Za-z0-9._+-]"
        )));
    }
    Ok(Some(v.to_string()))
}

/// `fbx_dev_<64 hex>` — 32 bytes of OS entropy, minted like a PAT.
fn mint_token() -> String {
    let mut buf = [0u8; 32];
    getrandom::fill(&mut buf).expect("OS RNG is available");
    format!("{DEVICE_TOKEN_PREFIX}{}", hex::encode(buf))
}

/// Enroll a device: an organization connection whose sealed credential is the
/// SHA-256 of a freshly minted token, plus a tool snapshot written from the
/// static catalog (no discovery). The response is the ONLY place the token is
/// ever returned.
pub(crate) async fn enroll(
    state: &AppState,
    scope: TenantScope,
    owner: OwnerContext,
    req: CreateConnection,
) -> ApiResult<Json<Value>> {
    if !state.devices.enabled {
        return Err(ApiError::BadRequest(
            "device endpoints are disabled: set FLUIDBOX_DEVICES=1 on the server".into(),
        ));
    }
    let sealer = crate::connections::sealer(state)?;
    let name = req
        .display_name
        .as_deref()
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    if name.is_empty() || name.chars().count() > 100 || name.chars().any(char::is_control) {
        return Err(ApiError::BadRequest(
            "display_name is required for a device (1-100 printable characters) — runs target a \
             device by it"
                .into(),
        ));
    }
    let platform = label(req.platform.as_deref(), "platform")?;
    let client_version = label(req.client_version.as_deref(), "client_version")?;
    let advertised = req.capabilities.clone().unwrap_or_else(|| {
        device::CAPABILITIES
            .iter()
            .map(|c| c.name.to_string())
            .collect()
    });
    let tools = device::catalog_tools(&advertised).map_err(ApiError::BadRequest)?;

    // Names are how a run picks a device, so two ACTIVE devices may not share
    // one. (Not race-proof against two simultaneous enrollments; both would
    // then be refused as ambiguous at binding time, never mis-bound.)
    let taken = fluidbox_db::list_connections(&state.pool, scope)
        .await?
        .iter()
        .any(|c| c.provider == DEVICE_PROVIDER && c.status == "active" && c.display_name == name);
    if taken {
        return Err(ApiError::Conflict(format!(
            "an active device named '{name}' already exists — revoke it or choose another name"
        )));
    }

    let token = mint_token();
    let sealed = sealer
        .seal(
            &fluidbox_db::sha256_hex(&token),
            SealCtx::new(scope.tenant_id(), SealFamily::ConnectionCredential),
        )
        .await?;
    let caps: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    let metadata = json!({ "device": {
        "platform": platform,
        "client_version": client_version,
        "capabilities": caps,
    }});
    let row = fluidbox_db::create_connection(
        &state.pool,
        scope,
        DEVICE_PROVIDER,
        &Uuid::now_v7().to_string(),
        &name,
        Some(&sealed.bytes),
        sealed.key_version,
        &json!([]),
        &json!({}),
        &metadata,
        None,
        1,
        fluidbox_db::ConnectionAuth::static_active(),
        owner.owner,
        owner.created_by_user_id,
    )
    .await?;
    // protocol_version "" ⇒ the frozen surface's schema dialect is 2020-12.
    let snap = match crate::snapshots::record_snapshot(state, scope, &row, "", &tools).await {
        Ok(s) => s,
        Err(e) => {
            fluidbox_db::revoke_connection(&state.pool, scope, row.id)
                .await
                .ok();
            return Err(crate::snapshots::rolled_back(
                "the device's tool surface could not be recorded",
                e,
            ));
        }
    };
    tracing::info!(
        connection_id = %row.id,
        tenant_id = %scope.tenant_id(),
        "device enrolled"
    );
    Ok(Json(json!({
        "connection": row,
        "snapshot": crate::snapshots::snapshot_json(&snap),
        "device_token": token,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let poll =
            |hub: Arc<DeviceHub>| tokio::spawn(async move { hub.lease(dev, POLL_HOLD).await });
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
}
