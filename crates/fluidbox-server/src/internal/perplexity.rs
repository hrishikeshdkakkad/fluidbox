//! The pinned Python SDK uses its custom endpoint with the tool token.
//! Only one immutable query per session can cross this boundary.
use super::{decide_tool_call, execute_with_claim, BrokerDispatch};
use crate::{
    auth::{SessionAuth, AUD_TOOL},
    broker::{governor_gate_durable, DispatchOutcome},
    egress,
    error::{ApiError, ApiResult},
    governor::Outcome,
    harness,
    state::AppState,
};
use axum::{extract::State, Json};
use fluidbox_core::spec::RunSpec;
use fluidbox_db::TenantScope;
use serde_json::{json, Value};
use uuid::Uuid;

const ENDPOINT: &str = "https://api.perplexity.ai/sdk/search/web";
const CALL_ID: &str = "perplexity-web";
// Conservative estimate using standard Search API pricing, not token usage.
const SEARCH_USD: f64 = 0.005;

fn sdk_request(task: &str) -> Value {
    json!({"query":{"origin":task}, "size":5})
}

pub async fn search(
    auth: SessionAuth,
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    auth.require_audience(AUD_TOOL)?;
    let session = fluidbox_db::get_session(&state.pool, auth.scope, auth.session_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if !session.status_enum().accepts_work() {
        return Err(ApiError::BadRequest(super::TERMINAL_MESSAGE.into()));
    }
    let spec: RunSpec = serde_json::from_value(session.run_spec.clone())?;
    if spec.harness != harness::PERPLEXITY
        || spec.model != harness::SEARCH_MODEL
        || !harness::is_servable(&state.cfg, &spec.model)
    {
        return Err(ApiError::Forbidden(
            "Perplexity Search is unavailable for this run".into(),
        ));
    }
    if spec.task.trim().is_empty() || body != sdk_request(&spec.task) {
        return Err(ApiError::BadRequest(
            "expected one search for the frozen task".into(),
        ));
    }
    // The runner preflights this same intent for long human approval waits.
    // Recheck here even if a caller skipped preflight. Both paths share one
    // durable verdict, and all SDK retries share one execution claim.
    let input = json!({"query":spec.task});
    let decision = decide_tool_call(&state, &session, &spec, CALL_ID, "WebSearch", &input).await?;
    if !decision.allowed {
        return Err(ApiError::Forbidden("WebSearch denied".into()));
    }
    if spec
        .budgets
        .max_cost_usd
        .is_some_and(|limit| limit < SEARCH_USD)
    {
        return Err(ApiError::Forbidden(
            "search exceeds the run cost budget".into(),
        ));
    }
    let Json(reply) = execute_with_claim(
        &state,
        auth.scope,
        session.id,
        CALL_ID,
        "WebSearch",
        &input,
        &decision.input_digest,
        &BrokerDispatch::Perplexity,
    )
    .await?;
    let result = &reply["result"];
    if result["is_error"] != false || !result["structured_content"].is_object() {
        return Err(ApiError::Upstream("Perplexity Search failed".into()));
    }
    Ok(Json(result["structured_content"].clone()))
}

pub(super) async fn dispatch(
    state: &AppState,
    scope: TenantScope,
    session: Uuid,
    input: &Value,
) -> DispatchOutcome {
    use DispatchOutcome::{Ambiguous, Definitive, NeverSent};
    let Some(key) = state.cfg.perplexity_api_key.as_deref() else {
        return NeverSent("Perplexity is not configured".into());
    };
    if let Err(err) = egress::admit_url(ENDPOINT, &state.egress_policy) {
        return NeverSent(err.to_string());
    }
    let permit =
        match governor_gate_durable(state, scope, session, scope.tenant_id(), ENDPOINT).await {
            Ok(permit) => permit,
            Err(refused) => return refused,
        };
    let response = state
        .egress_http
        .post(ENDPOINT)
        .timeout(std::time::Duration::from_secs(60))
        .bearer_auth(key)
        .json(&sdk_request(
            input["query"].as_str().expect("validated task"),
        ))
        .send()
        .await;
    let signal = match &response {
        Ok(resp) if !resp.status().is_server_error() => Outcome::Ok,
        _ => Outcome::TransportFailure,
    };
    state
        .governor
        .report_durable(&state.pool, scope, &permit, signal)
        .await;
    let mut response = match response {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            return Definitive {
                content: json!([{"type":"text","text":format!("Perplexity returned HTTP {}",r.status())}]),
                is_error: true,
                structured: None,
            }
        }
        Err(err) if err.is_connect() => return NeverSent("Perplexity connection failed".into()),
        Err(_) => return Ambiguous("Perplexity search outcome unknown".into()),
    };
    // A successful request is billable even if empty or the body is lost.
    if fluidbox_db::add_usage(
        &state.pool,
        scope,
        session,
        harness::SEARCH_MODEL,
        0,
        0,
        0,
        0,
        Some(SEARCH_USD),
        "search_estimate",
        Some(&format!("perplexity:{session}")),
    )
    .await
    .is_err()
    {
        return Ambiguous("could not record search usage".into());
    }
    match egress::read_json_bounded(&mut response).await {
        Ok(value) if value["hits"].as_array().is_some_and(|hits| hits.len() <= 5) => Definitive {
            content: json!([]),
            structured: Some(value),
            is_error: false,
        },
        _ => Ambiguous("invalid Perplexity search response".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sdk_wire_format_and_policy() {
        assert_eq!(
            sdk_request("rust"),
            json!({"query":{"origin":"rust"},"size":5})
        );
        let policy = fluidbox_core::policy::Policy::parse_yaml_strict(include_str!(
            "../../../../policies/web-search.yaml"
        ))
        .unwrap();
        assert_eq!(policy.budgets.max_tool_calls, Some(1));
        let decision = |tool: &str| {
            let request = fluidbox_core::policy::ToolCallRequest {
                tool: tool.into(),
                input: json!({"query":"rust"}),
            };
            policy
                .evaluate(&request, fluidbox_core::spec::Autonomy::Autonomous)
                .effective
                .name()
        };
        assert_eq!(decision("WebSearch"), "allow");
        assert_eq!(decision("Bash"), "deny");
        assert_eq!(decision("Read"), "deny");
    }
}
