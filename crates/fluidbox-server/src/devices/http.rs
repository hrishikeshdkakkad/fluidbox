//! The public device plane: authentication and the two handlers a device calls
//! (`poll`, `result`).

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use fluidbox_core::device::{
    DeviceResult, PollRequest, PollResponse, DEVICE_PROVIDER, DEVICE_TOKEN_PREFIX, PROTOCOL_VERSION,
};
use fluidbox_db::TenantScope;
use serde_json::{json, Value};
use uuid::Uuid;

use super::POLL_HOLD;
use crate::error::{ApiError, ApiResult};
use crate::seal::{SealCtx, SealFamily};
use crate::state::AppState;

// ─── Device authentication ─────────────────────────────────────────────────

/// A device that proved possession of its token. `scope` is constructed only
/// after the digest comparison succeeds.
pub(crate) struct DeviceAuth {
    pub device_id: Uuid,
    #[allow(dead_code)] // M0 handlers touch only the hub; kept for scoped reads.
    pub scope: TenantScope,
}

/// Equal-length, data-independent comparison of two hex digests.
pub(super) fn digests_match(a: &str, b: &str) -> bool {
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
