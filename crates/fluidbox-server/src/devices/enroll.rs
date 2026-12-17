//! Enrollment (`POST /v1/connections {provider:"device"}`): mint the device
//! token, seal its digest, and record the tool snapshot from the static catalog.

use axum::Json;
use fluidbox_core::device::{self, DEVICE_PROVIDER, DEVICE_TOKEN_PREFIX};
use fluidbox_db::TenantScope;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::connections::{CreateConnection, OwnerContext};
use crate::error::{ApiError, ApiResult};
use crate::seal::{SealCtx, SealFamily};
use crate::state::AppState;

/// A bounded, printable provenance label (`platform`, `client_version`): `None`
/// when absent or blank, refused when long or outside `[A-Za-z0-9._+-]`.
pub(super) fn label(v: Option<&str>, field: &str) -> ApiResult<Option<String>> {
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
pub(super) fn mint_token() -> String {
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
