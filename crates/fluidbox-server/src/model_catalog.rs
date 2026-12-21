//! The picker, revision writes and dispatch all use this deployment-scoped catalog.
use crate::config::{Config, LlmKeyMode};
use crate::error::{ApiError, ApiResult};
use crate::harness::{self, CLAUDE_AGENT_SDK, CODEX, FX, PERPLEXITY, PI};
use crate::state::AppState;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

pub const ANTHROPIC: &str = "https://api.anthropic.com";
pub const OPENAI: &str = "https://api.openai.com";

pub fn secondary_key(url: &str, mode: LlmKeyMode) -> Option<String> {
    if mode != LlmKeyMode::Shared {
        return None;
    }
    std::env::var(match url.trim_end_matches('/') {
        ANTHROPIC => "OPENAI_API_KEY",
        OPENAI => "ANTHROPIC_API_KEY",
        _ => return None,
    })
    .ok()
    .filter(|s| !s.trim().is_empty())
}

pub struct Route<'a> {
    pub url: &'a str,
    pub key: &'a str,
}
/// Only the server-pinned model can select the tool runners' provider.
pub fn uses_anthropic(runtime: &str, model: &str) -> bool {
    runtime == CLAUDE_AGENT_SDK || (matches!(runtime, FX | PI) && model.starts_with("claude-"))
}

pub fn route<'a>(cfg: &'a Config, claude: bool) -> Option<Route<'a>> {
    let url = cfg.llm_upstream_url.trim_end_matches('/');
    if (cfg.llm_upstream_is_anthropic && !claude) || (url == OPENAI && claude) {
        return Some(Route {
            url: if claude { ANTHROPIC } else { OPENAI },
            key: cfg.secondary_provider_key.as_deref()?,
        });
    }
    Some(Route {
        url,
        key: &cfg.llm_upstream_key,
    })
}

#[derive(Deserialize)]
struct Listing {
    data: Vec<Entry>,
}
#[derive(Deserialize)]
struct Entry {
    id: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    capabilities: Value,
}

#[derive(Serialize, Clone)]
pub struct Model {
    pub id: String,
    display_name: String,
    hint: &'static str,
    effort_levels: Vec<&'static str>,
    default_effort: Option<&'static str>,
}

#[derive(Clone, Default)]
pub struct Catalog {
    pub models: Vec<Model>,
    pub default_model: Option<String>,
    pub source: &'static str,
}

const CLAUDE_LEVELS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
fn levels(runtime: &str, id: &str, entry: Option<&Entry>) -> Vec<&'static str> {
    if uses_anthropic(runtime, id) {
        if let Some(effort) = entry.and_then(|e| e.capabilities.get("effort")) {
            return CLAUDE_LEVELS
                .into_iter()
                .filter(|&level| effort["supported"] == true && effort[level]["supported"] == true)
                .collect();
        }
        return match id {
            "claude-opus-4-8" | "claude-opus-4-7" | "claude-sonnet-5" | "claude-sonnet-5-5" => {
                CLAUDE_LEVELS.to_vec()
            }
            "claude-sonnet-4-6" | "claude-opus-4-6" => vec!["low", "medium", "high", "max"],
            _ => vec![],
        };
    }
    // OpenAI /models only reports IDs. Intersect documented API choices
    // with Codex model/list. fx and Pi use Responses for nonzero levels.
    match id {
        "gpt-5.4-mini" | "gpt-5.4" | "gpt-5.5" | "gpt-5.6-sol" | "gpt-5.6-terra"
        | "gpt-5.6-luna"
            if runtime != PERPLEXITY =>
        {
            let mut levels = vec!["low", "medium", "high", "xhigh"];
            if runtime != CODEX {
                levels.insert(0, "none");
            }
            if id.starts_with("gpt-5.6-") {
                levels.push("max");
            }
            levels
        }
        _ => vec![],
    }
}

fn advertised<'a>(list: &'a Listing, id: &str, direct: bool) -> Option<&'a Entry> {
    list.data.iter().find(|e| e.id == id).or_else(|| {
        list.data.iter().find(|e| {
            (direct && id == "claude-haiku-4-5" && e.id == "claude-haiku-4-5-20251001")
                || (!direct
                    && e.id
                        .strip_suffix('*')
                        .is_some_and(|prefix| id.starts_with(prefix)))
        })
    })
}

#[cfg(test)]
pub(crate) fn configured_default(id: &str, cfg: &Config) -> Option<String> {
    build(cfg, id, None, false, "configured").default_model
}

fn combine(cfg: &Config, runtime: &str, mut primary: Catalog, other: Catalog) -> Catalog {
    if primary.models.is_empty() {
        return other;
    }
    if other.models.is_empty() {
        return primary;
    }
    primary.models.extend(other.models);
    if let Some(configured) = harness::default_model(runtime, cfg) {
        if primary.models.iter().any(|m| m.id == configured) {
            primary.default_model = Some(configured.to_owned());
        }
    }
    primary
}

fn build(
    cfg: &Config,
    runtime: &str,
    list: Option<&Listing>,
    direct: bool,
    source: &'static str,
) -> Catalog {
    let primary = build_family(cfg, runtime, runtime, list, direct, source);
    if matches!(runtime, FX | PI) {
        combine(
            cfg,
            runtime,
            primary,
            build_family(cfg, runtime, CLAUDE_AGENT_SDK, list, direct, source),
        )
    } else {
        primary
    }
}

fn build_family(
    cfg: &Config,
    runtime: &str,
    family: &str,
    list: Option<&Listing>,
    direct: bool,
    source: &'static str,
) -> Catalog {
    if family != PERPLEXITY && route(cfg, family == CLAUDE_AGENT_SDK).is_none() {
        return Catalog {
            source: "unavailable",
            ..Default::default()
        };
    }
    let mut models = vec![];
    let configured = harness::default_model(runtime, cfg);
    let mut add = |id: &str, name: &str, hint: &'static str| {
        if !harness::is_servable(cfg, id) {
            return;
        }
        let entry = list.and_then(|l| advertised(l, id, direct));
        if list.is_some() && entry.is_none() {
            return;
        }
        let effort_levels = levels(runtime, id, entry);
        let default_effort = match runtime {
            CODEX if !effort_levels.is_empty() => Some("low"),
            FX | PI if effort_levels.contains(&"none") => Some("none"),
            _ => None,
        };
        models.push(Model {
            id: id.into(),
            display_name: entry
                .filter(|e| !e.id.ends_with('*'))
                .and_then(|e| e.display_name.clone())
                .unwrap_or_else(|| name.into()),
            hint,
            effort_levels,
            default_effort,
        });
    };
    for m in harness::servable_models(family, cfg) {
        add(m.id, m.display_name, m.hint);
    }
    // Only expose additional compatible, metered models when explicitly listed.
    if let Some(list) = list {
        let extra: &[(&str, &str)] = match family {
            CLAUDE_AGENT_SDK => &[
                ("claude-sonnet-5-5", "Claude Sonnet 5.5"),
                ("claude-opus-4-7", "Claude Opus 4.7"),
                ("claude-opus-4-6", "Claude Opus 4.6"),
                ("claude-sonnet-4-6", "Claude Sonnet 4.6"),
            ],
            CODEX | harness::FX | harness::PI => &[
                ("gpt-5.5", "GPT-5.5"),
                ("gpt-5.6-luna", "GPT-5.6 Luna"),
                ("gpt-5.6-terra", "GPT-5.6 Terra"),
            ],
            _ => &[],
        };
        for &(id, name) in extra {
            if list.data.iter().any(|e| e.id == id) {
                add(id, name, "Available from the configured provider.");
            }
        }
    }
    if let Some(alias) = configured.filter(|s| {
        !direct
            && matches!(runtime, CLAUDE_AGENT_SDK | CODEX)
            && harness::is_servable(cfg, s)
            && !harness::model_belongs(runtime, s)
            && !models.iter().any(|m| m.id == *s)
    }) {
        if list.is_none_or(|l| advertised(l, alias, false).is_some()) {
            models.push(Model {
                id: alias.into(),
                display_name: alias.into(),
                hint: "Deployment default.",
                effort_levels: vec![],
                default_effort: None,
            });
        }
    }
    let default_model = models
        .iter()
        .find(|m| Some(m.id.as_str()) == configured)
        .or_else(|| models.first())
        .map(|m| m.id.clone());
    Catalog {
        models,
        default_model,
        source,
    }
}

#[derive(Default)]
pub struct Cache {
    anthropic: Mutex<Option<Snapshot>>,
    openai: Mutex<Option<Snapshot>>,
    gateway: Mutex<Option<Snapshot>>,
}
struct Snapshot {
    listing: Option<Listing>,
    source: &'static str,
    expires: Instant,
}

impl Snapshot {
    /// A failed lookup keeps the last good list. With none, the configured
    /// models apply. Discovery is advisory, and an outage of a listing
    /// endpoint must not refuse new runs. Rejected credentials are definite,
    /// so an empty list replaces the old one and is rechecked soon.
    fn refresh(prior: Option<Self>, fetched: Option<Listing>, now: Instant) -> Self {
        let failed = fetched.is_none();
        let listing = fetched.or_else(|| prior.and_then(|s| s.listing));
        let settled = !failed && listing.as_ref().is_some_and(|l| !l.data.is_empty());
        Self {
            source: if listing.is_some() {
                "provider"
            } else {
                "fallback"
            },
            listing,
            expires: now + Duration::from_secs(if settled { 300 } else { 30 }),
        }
    }
}

async fn discover(route: &Route<'_>) -> Option<Listing> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .ok()?;
    let suffix = if route.url == ANTHROPIC {
        "/v1/models?limit=1000"
    } else {
        "/v1/models"
    };
    let request = client.get(format!("{}{suffix}", route.url));
    let mut res = if route.url == ANTHROPIC {
        request
            .header("anthropic-version", "2023-06-01")
            .header("x-api-key", route.key)
    } else {
        request.bearer_auth(route.key)
    }
    .send()
    .await
    .ok()?;
    if matches!(res.status().as_u16(), 401 | 403) {
        return Some(Listing { data: vec![] });
    }
    if !res.status().is_success() {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = res.chunk().await.ok()? {
        if bytes.len() + chunk.len() > 4 * 1024 * 1024 {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).ok()
}

pub async fn for_runtime(state: &AppState, id: &str) -> Catalog {
    let cfg = &state.cfg;
    // Tenant deployments use the same allowlist as virtual-key provisioning.
    // A dashboard read must never mint a key or query models with an admin key.
    if id == PERPLEXITY {
        return build(cfg, id, None, false, "configured");
    }
    if cfg.llm_key_mode == LlmKeyMode::Tenant {
        let allowed = Listing {
            data: cfg
                .llm_tenant_models
                .iter()
                .map(|id| Entry {
                    id: id.clone(),
                    display_name: None,
                    capabilities: Value::Null,
                })
                .collect(),
        };
        return build(
            cfg,
            id,
            (!allowed.data.is_empty()).then_some(&allowed),
            false,
            "configured",
        );
    }
    if matches!(id, FX | PI) {
        let (openai, claude) = tokio::join!(
            discover_family(state, id, id),
            discover_family(state, id, CLAUDE_AGENT_SDK)
        );
        return combine(cfg, id, openai, claude);
    }
    discover_family(state, id, id).await
}

async fn discover_family(state: &AppState, id: &str, family: &str) -> Catalog {
    let cfg = &state.cfg;
    let Some(route) = route(cfg, family == CLAUDE_AGENT_SDK) else {
        return Catalog {
            source: "unavailable",
            ..Default::default()
        };
    };
    let direct = matches!(route.url, ANTHROPIC | OPENAI);
    let cache = &state.catalog;
    let mut slot = match route.url {
        ANTHROPIC => &cache.anthropic,
        OPENAI => &cache.openai,
        _ => &cache.gateway,
    }
    .lock()
    .await;
    if slot.as_ref().is_none_or(|s| s.expires <= Instant::now()) {
        let fetched = discover(&route).await;
        match &fetched {
            None => {
                tracing::warn!(upstream = %route.url, "model discovery failed, keeping the last known models")
            }
            Some(list) if list.data.is_empty() => {
                tracing::warn!(upstream = %route.url, "the model provider returned no models. Check its API key")
            }
            Some(_) => {}
        }
        *slot = Some(Snapshot::refresh(slot.take(), fetched, Instant::now()));
    }
    let snap = slot.as_ref().expect("catalog refreshed");
    build_family(cfg, id, family, snap.listing.as_ref(), direct, snap.source)
}

impl Catalog {
    pub fn resolve<'a>(
        &'a self,
        id: &str,
        requested: Option<&str>,
        effort: Option<&'a str>,
        base: Option<&'a fluidbox_db::AgentRevisionRow>,
    ) -> ApiResult<(&'a str, Option<&'a str>)> {
        let base = base.filter(|r| r.harness == id);
        let selected = requested
            .or_else(|| base.map(|r| r.model.as_str()))
            .or(self.default_model.as_deref());
        let model = self
            .models
            .iter()
            .find(|m| Some(m.id.as_str()) == selected)
            .ok_or_else(|| {
                ApiError::UnprocessableEntity(format!(
                    "model '{}' is unavailable for harness '{id}' on this deployment",
                    selected.unwrap_or("default")
                ))
            })?;
        let effort = effort
            .or_else(|| {
                base.filter(|r| r.model == model.id)
                    .and_then(|r| r.reasoning_effort.as_deref())
            })
            .filter(|s| !s.is_empty());
        if let Some(level) = effort {
            if !model.effort_levels.contains(&level) {
                return Err(ApiError::UnprocessableEntity(format!(
                    "unsupported reasoning effort '{level}' for {id}/{}",
                    model.id
                )));
            }
        }
        Ok((&model.id, effort))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{tests::test_cfg, FX, PI};
    use serde_json::json;

    #[test]
    fn a_failed_lookup_keeps_models_but_rejected_credentials_clear_them() {
        let now = Instant::now();
        let good =
            || serde_json::from_value::<Listing>(json!({"data":[{"id":"claude-haiku-4-5"}]})).ok();
        let cold = Snapshot::refresh(None, None, now);
        assert_eq!((cold.source, cold.listing.is_none()), ("fallback", true));
        let catalog = build(&test_cfg(), CLAUDE_AGENT_SDK, None, true, cold.source);
        assert!(catalog.default_model.is_some());

        let first = Snapshot::refresh(Some(cold), good(), now);
        assert_eq!(first.expires, now + Duration::from_secs(300));
        let outage = Snapshot::refresh(Some(first), None, now);
        assert_eq!(outage.listing.as_ref().unwrap().data.len(), 1);
        assert_eq!(outage.expires, now + Duration::from_secs(30));

        let rejected = Snapshot::refresh(Some(outage), Some(Listing { data: vec![] }), now);
        assert!(rejected.listing.unwrap().data.is_empty());
        assert_eq!(rejected.expires, now + Duration::from_secs(30));
    }

    #[test]
    fn provider_flags_override_defaults_and_filter_unavailable_models() {
        let list: Listing = serde_json::from_value(json!({"data":[
            {"id":"claude-haiku-4-5-20251001","capabilities":{"effort":{"supported":false}}},
            {"id":"claude-sonnet-5","capabilities":{"effort":{"supported":true,"max":{"supported":false},"high":{"supported":true}}}},
            {"id":"unrelated"}
        ]})).unwrap();
        let catalog = build(&test_cfg(), CLAUDE_AGENT_SDK, Some(&list), true, "provider");
        assert_eq!(catalog.models.len(), 2);
        assert!(catalog.models[0].effort_levels.is_empty());
        assert_eq!(catalog.models[1].effort_levels, ["high"]);
        assert!(catalog
            .resolve(CLAUDE_AGENT_SDK, None, Some("high"), None)
            .is_err());
        assert!(catalog
            .resolve(CLAUDE_AGENT_SDK, Some("claude-sonnet-5"), Some("max"), None)
            .is_err());
        assert!(build(&test_cfg(), CODEX, Some(&list), true, "provider")
            .models
            .is_empty());
    }

    #[test]
    fn mixed_catalog_keeps_provider_capabilities_and_respects_defaults() {
        let mut cfg = test_cfg();
        cfg.runners.default_fx_model = "claude-sonnet-4-6".into();
        let list:Listing=serde_json::from_value(json!({"data":[
            {"id":"gpt-5.4-mini"},
            {"id":"claude-haiku-4-5-20251001","capabilities":{"effort":{"supported":false}}},
            {"id":"claude-sonnet-4-6","capabilities":{"effort":{"supported":true,"medium":{"supported":true},"xhigh":{"supported":false}}}}
        ]})).unwrap();
        for id in [FX, PI] {
            let catalog = build(&cfg, id, Some(&list), true, "provider");
            assert_eq!(catalog.models.len(), 3);
            assert_eq!(
                catalog.default_model.as_deref(),
                harness::default_model(id, &cfg)
            );
            let sonnet = Some("claude-sonnet-4-6");
            assert!(catalog.resolve(id, sonnet, Some("medium"), None).is_ok());
            for invalid in ["none", "xhigh", "low"] {
                assert!(catalog.resolve(id, sonnet, Some(invalid), None).is_err());
            }
            assert!(catalog
                .resolve(id, Some("claude-haiku-4-5"), Some("low"), None)
                .is_err());
            assert!(catalog
                .models
                .iter()
                .filter(|m| m.id.starts_with("claude-"))
                .all(|m| m.default_effort.is_none()));
        }
        assert_eq!(
            build(&cfg, CODEX, Some(&list), true, "provider")
                .models
                .len(),
            1
        );
        assert_eq!(
            build(&cfg, CLAUDE_AGENT_SDK, Some(&list), true, "provider")
                .models
                .len(),
            2
        );
    }

    #[test]
    fn either_direct_provider_can_be_primary_for_both_tool_runners() {
        for (url, other) in [(ANTHROPIC, OPENAI), (OPENAI, ANTHROPIC)] {
            let mut cfg = test_cfg();
            cfg.llm_upstream_url = url.into();
            cfg.llm_upstream_is_anthropic = url == ANTHROPIC;
            cfg.llm_upstream_key = "primary".into();
            for id in [FX, PI] {
                let catalog = build(&cfg, id, None, false, "configured");
                assert!(catalog
                    .models
                    .iter()
                    .all(|m| uses_anthropic(id, &m.id) == (url == ANTHROPIC)));
                assert_eq!(catalog.models.len(), 3);
            }
            cfg.secondary_provider_key = Some("secondary".into());
            for id in [FX, PI] {
                for (model, expected) in
                    [("claude-sonnet-4-6", ANTHROPIC), ("gpt-5.4-mini", OPENAI)]
                {
                    let r = route(&cfg, uses_anthropic(id, model)).unwrap();
                    assert_eq!(r.url, expected);
                    assert_eq!(
                        r.key,
                        if expected == other {
                            "secondary"
                        } else {
                            "primary"
                        }
                    );
                }
            }
        }
    }

    #[test]
    fn openai_capabilities_are_endpoint_specific() {
        for runtime in [PI, FX] {
            let catalog = build(&test_cfg(), runtime, None, false, "configured");
            assert!(catalog.resolve(runtime, None, Some("none"), None).is_ok());
            assert!(catalog
                .resolve(runtime, Some("gpt-5.6-sol"), Some("max"), None)
                .is_ok());
        }
        let catalog = build(&test_cfg(), CODEX, None, false, "configured");
        assert!(catalog.resolve(CODEX, None, Some("none"), None).is_err());
        assert!(catalog
            .resolve(CODEX, Some("gpt-5.6-sol"), Some("max"), None)
            .is_ok());
        assert!(catalog.resolve(CODEX, None, Some("max"), None).is_err());
        assert_eq!(
            catalog.resolve(CODEX, None, Some(""), None).unwrap().1,
            None
        );
        let mut cfg = test_cfg();
        cfg.perplexity_api_key = Some("test".into());
        assert!(build(&cfg, PERPLEXITY, None, false, "configured")
            .resolve(PERPLEXITY, None, Some("low"), None)
            .is_err());
    }

    #[test]
    fn direct_routes_never_share_keys_and_gateway_wildcards_respect_tenant_limits() {
        let mut cfg = test_cfg();
        cfg.llm_upstream_url = ANTHROPIC.into();
        cfg.llm_upstream_is_anthropic = true;
        cfg.llm_upstream_key = "a".into();
        assert!(route(&cfg, false).is_none());
        cfg.secondary_provider_key = Some("b".into());
        assert_eq!(route(&cfg, true).unwrap().key, "a");
        for id in [CODEX, PI, FX] {
            let r = route(&cfg, uses_anthropic(id, "gpt-5.4")).unwrap();
            assert_eq!((r.url, r.key), (OPENAI, "b"));
        }
        let mut cfg = test_cfg();
        cfg.llm_key_mode = LlmKeyMode::Tenant;
        cfg.llm_tenant_models = vec!["gpt-5.4".into()];
        let list: Listing = serde_json::from_value(json!({"data":[{"id":"gpt-5*"}]})).unwrap();
        let catalog = build(&cfg, FX, Some(&list), false, "provider");
        assert_eq!(catalog.models.len(), 1);
        assert_eq!(catalog.default_model.as_deref(), Some("gpt-5.4"));
    }
}
