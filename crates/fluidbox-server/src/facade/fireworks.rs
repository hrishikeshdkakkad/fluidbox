//! Fireworks serves open models over Chat Completions, the format fx and Pi
//! already speak, so nothing is translated here.
//!
//! It is not quite OpenAI. `store` is not in its documented schema, effort
//! levels differ by model, and its cache is separated by a request field.
use super::{Dialect, RunSpec, Uuid};
use crate::facade::reasoning::pin_effort;
use crate::harness;
use serde_json::{json, Value};

/// Finish a validated chat body. Every field set here is the control plane's:
/// `validate_body` already refused a body that tried to bring its own.
pub(super) fn prepare(body: &mut Value, spec: &RunSpec, tenant: Uuid, session: Uuid) {
    body["stream"] = json!(true);
    body["stream_options"] = json!({"include_usage":true});
    // Left unset, these models reason at their own default. Send the "none"
    // the catalog shows as the default instead.
    if !harness::fireworks_levels(&spec.model).is_empty() {
        let level = spec.reasoning_effort.as_deref().unwrap_or("none");
        pin_effort(Dialect::Chat, "v1/chat/completions", body, level);
    }
    // Caching is automatic. The key sends one run's requests to the same
    // cache; the isolation key keeps organizations apart, since they all share
    // this deployment's Fireworks account.
    body["prompt_cache_key"] = json!(session);
    body["prompt_cache_isolation_key"] = json!(tenant);
}

#[cfg(test)]
mod tests {
    use super::super::{validate_body, StatusCode};
    use super::*;

    const GLM: &str = "accounts/fireworks/models/glm-5p3-flash";
    const DEEPSEEK: &str = "accounts/fireworks/models/deepseek-v4p1-flash";

    fn spec(model: &str, effort: Option<&str>) -> RunSpec {
        serde_json::from_value(json!({
            "agent_id": Uuid::nil(), "agent_revision_id": Uuid::nil(), "agent_name": "a",
            "harness": harness::PI, "runner_image": "i", "model": model,
            "reasoning_effort": effort, "system_prompt": null, "task": "t",
            "workspace": {"kind":"scratch"}, "autonomy": "supervised", "trust_tier": "trusted",
            "budgets": {"max_wall_clock_secs":null,"max_tokens":null,"max_cost_usd":null,"max_tool_calls":null},
            "policy_id": Uuid::nil(), "policy_version": 1, "policy_snapshot": {"name":"p"},
        }))
        .unwrap()
    }

    fn body(model: &str) -> Value {
        json!({"model":model,"max_completion_tokens":8192,"messages":[{"role":"user","content":"hi"}]})
    }

    #[test]
    fn sends_only_fields_fireworks_accepts_and_isolates_each_organization() {
        let (a, b, run) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let mut first = body(GLM);
        prepare(&mut first, &spec(GLM, None), a, run);
        assert!(first.get("store").is_none());
        assert_eq!(first["stream_options"]["include_usage"], true);
        assert_eq!(first["prompt_cache_key"], json!(run));
        assert_eq!(first["prompt_cache_isolation_key"], json!(a));
        // No documented levels, so none is sent.
        assert!(first.get("reasoning_effort").is_none());
        let mut second = body(GLM);
        prepare(&mut second, &spec(GLM, None), b, run);
        assert_ne!(
            first["prompt_cache_isolation_key"],
            second["prompt_cache_isolation_key"]
        );
    }

    #[test]
    fn effort_follows_the_run_and_defaults_to_the_catalogs_none() {
        for (effort, sent) in [(None, "none"), (Some("max"), "max")] {
            let mut b = body(DEEPSEEK);
            prepare(&mut b, &spec(DEEPSEEK, effort), Uuid::nil(), Uuid::nil());
            assert_eq!(b["reasoning_effort"], sent);
        }
    }

    /// A sandbox that could choose its isolation key could read another
    /// organization's cache timing.
    #[test]
    fn a_sandbox_cannot_choose_its_own_cache_keys() {
        for field in [
            "prompt_cache_key",
            "prompt_cache_isolation_key",
            "service_tier",
        ] {
            let mut b = body(GLM);
            b[field] = json!("chosen");
            assert_eq!(
                validate_body(Dialect::Chat, GLM, &b).unwrap_err().0,
                StatusCode::UNPROCESSABLE_ENTITY
            );
        }
    }
}
