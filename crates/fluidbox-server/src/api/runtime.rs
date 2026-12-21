use super::{harness, ApiError};

pub(super) fn runner_image<'a>(
    id: &str,
    cfg: &'a crate::config::Config,
) -> Result<&'a str, ApiError> {
    harness::default_runner_image(id, cfg)
        .ok_or_else(|| ApiError::UnprocessableEntity(format!("unknown harness '{id}'")))
}

/// Search has no prompt interpreter or connected tools. Validate inherited
/// settings too, so changing harness never silently ignores an attachment.
pub(super) fn validate_search_settings(
    id: &str,
    prompt: Option<&str>,
    workspace: Option<&serde_json::Value>,
    pins: &serde_json::Value,
    requirements: &serde_json::Value,
    network: Option<&serde_json::Value>,
) -> Result<(), ApiError> {
    if id == harness::PERPLEXITY
        && (prompt.is_some_and(|text| !text.trim().is_empty())
            || workspace.is_some()
            || !pins.as_array().is_some_and(Vec::is_empty)
            || !requirements.as_array().is_some_and(Vec::is_empty)
            || network.is_some_and(|request| request["mode"] != "offline"))
    {
        return Err(ApiError::UnprocessableEntity(
            "Perplexity Search requires a scratch workspace, offline sandbox, no system prompt and no attached tools".into(),
        ));
    }
    Ok(())
}

#[test]
fn search_refuses_inherited_instructions_and_tools() {
    use serde_json::json;
    let check = |prompt, pins| {
        validate_search_settings(
            harness::PERPLEXITY,
            prompt,
            None,
            &pins,
            &json!([]),
            Some(&json!({"mode":"offline"})),
        )
    };
    assert!(check(Some(""), json!([])).is_ok());
    assert!(check(Some("review the code"), json!([])).is_err());
    assert!(check(None, json!(["example"])).is_err());
}
