//! Private workspace reads. Every route reauthorizes against the session,
//! including HEAD and resume requests. Never derive a path from a name.
use crate::{
    auth::Principal,
    capture,
    error::{ApiError, ApiResult},
    rbac,
    state::AppState,
};
use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use fluidbox_db::{outputs, SessionRow};
use serde_json::{json, Value};
use uuid::Uuid;

async fn authorize(state: &AppState, p: &Principal, id: Uuid) -> ApiResult<SessionRow> {
    let row = fluidbox_db::get_session(&state.pool, p.scope(), id)
        .await?
        .ok_or(ApiError::NotFound)?;
    rbac::ensure_run_visible(p, &row)?;
    if !p.is_operator() && (p.user_id().is_none() || p.user_id() != row.invoked_by_user_id) {
        return Err(ApiError::NotFound);
    }
    Ok(row)
}

#[derive(serde::Deserialize)]
pub struct Page {
    after: Option<String>,
    limit: Option<i64>,
}

fn private(json: Value) -> Response {
    ([(header::CACHE_CONTROL, "private, no-store")], Json(json)).into_response()
}

fn public_meta(mut value: Value) -> Value {
    if let Some(m) = value.as_object_mut() {
        m.remove("start_byte");
        m.remove("output");
        if let Some(name) = m
            .get("name_hex")
            .and_then(Value::as_str)
            .and_then(|n| hex::decode(n).ok())
            .and_then(|b| String::from_utf8(b).ok())
        {
            m.insert("name".into(), json!(name));
        }
    }
    value
}

/// A successful empty patch says nothing about ignored or binary outputs.
fn review(views: &[outputs::Output]) -> &'static str {
    let find = |name: &str| views.iter().find(|v| v.representation == name);
    match find("capture").map(|v| v.status.as_str()) {
        Some("complete") => {}
        Some("incomplete") => return "incomplete_capture",
        Some("expired") => return "expired",
        Some("pending" | "in_progress") => return "pending",
        _ => return "missing_capture",
    }
    match find("patch") {
        Some(v) if v.status == "complete" && v.bytes == 0 => "no_git_changes",
        Some(v) if v.status == "complete" => "full_patch",
        Some(v) if matches!(v.status.as_str(), "pending" | "in_progress") => "pending",
        _ => "diff_unavailable",
    }
}

pub async fn list(
    p: Principal,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Query(q): Query<Page>,
) -> ApiResult<Response> {
    authorize(&state, &p, id).await?;
    let after = q.after.unwrap_or_default();
    if !after.is_empty() && (after.len() != 64 || hex::decode(&after).is_err()) {
        return Err(ApiError::BadRequest("invalid cursor".into()));
    }
    let limit = q.limit.unwrap_or(100).clamp(1, 250);
    let views = outputs::list(&state.pool, p.scope(), id).await?;
    let mut entries = outputs::page(&state.pool, p.scope(), id, &after, limit + 1, None).await?;
    let next = if entries.len() > limit as usize {
        entries.pop();
        Some(entries[limit as usize - 1]["id"].clone())
    } else {
        None
    };
    let entries: Vec<_> = entries.into_iter().map(public_meta).collect();
    Ok(private(
        json!({"views":views,"review":review(&views),"entries":entries,"next":next}),
    ))
}

async fn resolve(state: &AppState, p: &Principal, id: Uuid, key: &str) -> ApiResult<Value> {
    authorize(state, p, id).await?;
    if let Ok(uuid) = Uuid::parse_str(key) {
        let views = outputs::list(&state.pool, p.scope(), id).await?;
        if views
            .iter()
            .any(|v| v.representation == "capture" && v.status == "complete")
        {
            if let Some(v) = views
                .iter()
                .find(|v| v.representation == "patch" && v.status == "complete" && v.id == uuid)
            {
                return Ok(
                    json!({"id":uuid,"kind":"file","name":"changes.patch","size":v.bytes,"sha256":v.sha256,"start_byte":0,"output":uuid}),
                );
            }
        }
        return Err(ApiError::NotFound);
    }
    outputs::page(&state.pool, p.scope(), id, "", 1, Some(key))
        .await?
        .pop()
        .ok_or(ApiError::NotFound)
}

pub async fn metadata(
    p: Principal,
    State(state): State<AppState>,
    Path((id, key)): Path<(Uuid, String)>,
) -> ApiResult<Response> {
    Ok(private(public_meta(resolve(&state, &p, id, &key).await?)))
}

pub async fn remove(
    p: Principal,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    let row = authorize(&state, &p, id).await?;
    if !row.status_enum().is_terminal() {
        return Err(ApiError::Conflict("session still active".into()));
    }
    outputs::expire(&state.pool, p.scope(), id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Single range, half-open internally. Never turn an invalid resume into
/// a silent full-body response.
fn interval(range: &str, size: i64) -> Option<(i64, i64)> {
    let (a, b) = range.strip_prefix("bytes=")?.split_once('-')?;
    let parse = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| s.parse::<i64>().ok())
            .flatten()
    };
    let (lo, hi) = if a.is_empty() {
        ((size - parse(b)?).max(0), size)
    } else {
        (
            parse(a)?,
            if b.is_empty() {
                size
            } else {
                parse(b)?.saturating_add(1).min(size)
            },
        )
    };
    (lo < hi).then_some((lo, hi))
}

pub async fn download(
    p: Principal,
    State(state): State<AppState>,
    Path((id, key)): Path<(Uuid, String)>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let entry = resolve(&state, &p, id, &key).await?;
    if entry["kind"] != "file" || entry["change"] == "deleted" || !entry["error"].is_null() {
        return Err(ApiError::NotFound);
    }
    let size = entry["size"].as_i64().ok_or(ApiError::NotFound)?;
    let digest = entry["sha256"].as_str().ok_or(ApiError::NotFound)?;
    let out = serde_json::from_value(entry["output"].clone())?;
    let mut builder = Response::builder()
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::ETAG, format!("\"{digest}\""))
        .header("x-content-sha256", digest)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_DISPOSITION, "attachment")
        .header("x-content-type-options", "nosniff");
    let (lo, hi) = if let Some(range) = headers.get(header::RANGE) {
        let Some((a, b)) = range
            .to_str()
            .ok()
            .and_then(|v| interval(v, size))
            .filter(|_| headers.get_all(header::RANGE).iter().count() == 1)
        else {
            return Ok((
                StatusCode::RANGE_NOT_SATISFIABLE,
                [(header::CONTENT_RANGE, format!("bytes */{size}"))],
            )
                .into_response());
        };
        builder = builder
            .status(StatusCode::PARTIAL_CONTENT)
            .header(header::CONTENT_RANGE, format!("bytes {a}-{}/{size}", b - 1));
        (a, b)
    } else {
        (0, size)
    };
    let start = entry["start_byte"].as_i64().ok_or(ApiError::NotFound)?;
    let scope = p.scope();
    let body = async_stream::stream! {
        let mut pos = lo;
        let block = fluidbox_workspace::snapshot::BLOCK as i64;
        while pos < hi {
            let n = (hi - pos).min(block - (start + pos) % block);
            match capture::contents(&state, scope, id, out, start + pos, n).await {
                Ok(data) => yield Ok::<_, std::io::Error>(data),
                Err(_) => {
                    yield Err(std::io::Error::other("workspace object unavailable"));
                    break;
                }
            }
            pos += n;
        }
    };
    builder
        .header(header::CONTENT_LENGTH, hi - lo)
        .body(Body::from_stream(body))
        .map_err(|_| ApiError::Internal("invalid output response".into()))
}

pub async fn list_artifacts(
    principal: Principal,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    fluidbox_obs::span::record_subject_run(&id.to_string());
    let scope = principal.scope();
    let session = fluidbox_db::get_session(&state.pool, scope, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    rbac::ensure_run_visible(&principal, &session)?;
    let artifacts = fluidbox_db::list_artifacts(&state.pool, scope, id).await?;
    let views = fluidbox_db::outputs::list(&state.pool, scope, id).await?;
    let mut workspace = json!({"review":review(&views)});
    for v in views {
        workspace[v.representation] = json!(v.status);
    }
    Ok(Json(
        json!({ "artifacts": artifacts, "workspace":workspace }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn review_distinguishes_empty_from_missing_or_unsafe() {
        let view = |name: &str| outputs::Output {
            id: Uuid::now_v7(),
            representation: name.into(),
            status: "complete".into(),
            verified: 1,
            bytes: 0,
            reason: None,
            expires_at: None,
            sha256: None,
        };
        let mut views = [view("capture"), view("patch")];
        assert_eq!(review(&[]), "missing_capture");
        assert_eq!(review(&views), "no_git_changes");
        views[1].bytes = 1;
        assert_eq!(review(&views), "full_patch");
        views[1].status = "failed".into();
        assert_eq!(review(&views), "diff_unavailable");
        views[0].status = "incomplete".into();
        assert_eq!(review(&views), "incomplete_capture");
    }

    #[test]
    fn resumes_and_rejects_invalid_ranges() {
        assert_eq!(interval("bytes=5-", 9), Some((5, 9)));
        assert_eq!(interval("bytes=-3", 9), Some((6, 9)));
        assert_eq!(interval("bytes=1-3", 9), Some((1, 4)));
        for v in [
            "bytes=-0",
            "bytes=9-",
            "bytes=-",
            "bytes=4-3",
            "bytes=1-2,4-5",
            "bytes=+1-",
        ] {
            assert_eq!(interval(v, 9), None)
        }
        assert_eq!(interval("bytes=0-", 0), None)
    }
}
