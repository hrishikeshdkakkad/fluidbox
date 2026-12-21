use super::{json, Body, Response, StatusCode};
use crate::harness;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Dialect {
    Anthropic,
    OpenAi,
    Chat,
}

pub(super) fn dialect_for(harness_id: &str) -> Option<Dialect> {
    match harness_id {
        harness::CLAUDE_AGENT_SDK => Some(Dialect::Anthropic),
        harness::CODEX => Some(Dialect::OpenAi),
        harness::FX | harness::PI => Some(Dialect::Chat),
        _ => None,
    }
}

/// Error-shape hint for exits that fire BEFORE the session's dialect is
/// resolved (terminal-session, unknown-harness): the requested suffix is
/// enough — only codex uses v1/responses. Auth/lookup failures upstream of
/// this still use the generic envelope (a runner that can't authenticate
/// never gets far enough for the shape to matter).
pub(super) fn shape_hint(rest: &str) -> Dialect {
    if rest == "v1/chat/completions" {
        Dialect::Chat
    } else if rest == "v1/responses" {
        Dialect::OpenAi
    } else {
        Dialect::Anthropic
    }
}

/// Exact upstream suffix allowlist per dialect. The matched CONSTANT (never
/// the caller's string) builds the upstream URL, so percent-encoded slashes
/// or any other smuggling in `{*rest}` cannot reach the master-keyed
/// gateway: anything that doesn't decode to exactly an allowlisted suffix
/// is refused. This closes the pre-existing verbatim-suffix proxy hole.
pub(super) fn resolve_suffix(dialect: Dialect, rest: &str) -> Option<&'static str> {
    match dialect {
        Dialect::Anthropic => match rest {
            // The Agent SDK appends /v1/messages to ANTHROPIC_BASE_URL;
            // empty is the defensive legacy mapping.
            "" | "v1/messages" => Some("v1/messages"),
            "v1/messages/count_tokens" => Some("v1/messages/count_tokens"),
            _ => None,
        },
        Dialect::Chat => (rest == "v1/chat/completions").then_some("v1/chat/completions"),
        Dialect::OpenAi => match rest {
            "v1/responses" => Some("v1/responses"),
            _ => None,
        },
    }
}

/// Dialect-shaped error body: the runner-side SDK/binary parses these, so
/// each dialect gets its native error envelope.
pub(super) fn dialect_error(dialect: Dialect, status: StatusCode, message: &str) -> Response {
    let body = match dialect {
        Dialect::Anthropic => json!({
            "type": "error",
            "error": { "type": "invalid_request_error", "message": message }
        }),
        Dialect::OpenAi | Dialect::Chat => json!({
            "error": {
                "message": message,
                "type": "invalid_request_error",
                "param": null,
                "code": null
            }
        }),
    };
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

/// Forward an upstream response we had to BUFFER (the tenant-key rejection
/// classifier reads the body before deciding). Same shape the non-streaming path
/// forwards with: verbatim status + bytes, `application/json`. Used only for
/// small auth-error bodies — never a stream.
pub(super) fn forward_buffered(status: reqwest::StatusCode, body: axum::body::Bytes) -> Response {
    Response::builder()
        .status(StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::UNAUTHORIZED))
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap()
}

/// A 503 facade refusal carrying a STABLE machine-readable `code`
/// (`tenant_llm_key_unavailable` / `tenant_llm_keys_required`), dialect-shaped so
/// the runner SDK still parses it. The code rides the dialect's machine-readable
/// slot (Anthropic `error.type`, OpenAI `error.code`) AND the message, so a
/// consumer keys on it regardless of dialect. This is the D7 fail-closed exit: a
/// tenant-key resolution failure, or the forbidden SSO+shared posture, stops the
/// call cold — NEVER a fallback to the shared/master key.
pub(super) fn facade_refusal(dialect: Dialect, code: &str, message: &str) -> Response {
    let full = format!("{message} ({code})");
    let body = match dialect {
        Dialect::Anthropic => json!({
            "type": "error",
            "error": { "type": code, "message": full }
        }),
        Dialect::OpenAi | Dialect::Chat => json!({
            "error": {
                "message": full,
                "type": "invalid_request_error",
                "param": null,
                "code": code
            }
        }),
    };
    Response::builder()
        .status(StatusCode::SERVICE_UNAVAILABLE)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

/// A 429 reservation refusal, dialect-shaped like [`facade_refusal`] so the runner
/// SDK parses it and (correctly) retries with backoff. This is the ADDITIVE Gap-14
/// exit: it means "not right now — other requests on this run have the remaining
/// budget booked", never "this run is over". The terminal budget verdict keeps its
/// own pre-existing 400 wording and its `BudgetExceeded` ledger event.
pub(super) fn reservation_refusal(dialect: Dialect, code: &str, message: &str) -> Response {
    let full = format!("{message} ({code})");
    let body = match dialect {
        Dialect::Anthropic => json!({
            "type": "error",
            "error": { "type": code, "message": full }
        }),
        Dialect::OpenAi | Dialect::Chat => json!({
            "error": {
                "message": full,
                "type": "rate_limit_error",
                "param": null,
                "code": code
            }
        }),
    };
    Response::builder()
        .status(StatusCode::TOO_MANY_REQUESTS)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}
