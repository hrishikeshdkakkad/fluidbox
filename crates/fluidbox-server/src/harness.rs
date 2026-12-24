//! The server-side harness registry.
//!
//! A harness IS a runner image implementing the HTTP runner contract
//! (`/permission`, `/events`, `/heartbeat`, `/result` + the broker shim's
//! `/tools/call`), the `FLUIDBOX_*` env contract, the canonical tool
//! vocabulary, and the canonical event dot-names. This registry supplies
//! image and model defaults, availability and per-harness environment.
//! The model facade and tool broker enforce the corresponding protocols.

use crate::config::Config;

#[derive(Debug, Clone)]
pub struct RunnerConfig {
    pub sandbox_image: String,
    pub default_model: String,
    /// Runner image for `codex` agents (the second harness).
    pub codex_sandbox_image: String,
    /// Default model for `codex` agents (the haiku-analog cost directive).
    pub default_codex_model: String,
    pub fx_sandbox_image: String,
    pub default_fx_model: String,
    pub pi_sandbox_image: String,
    pub default_pi_model: String,
    pub perplexity_sandbox_image: String,
}

impl RunnerConfig {
    pub fn load(get: &impl Fn(&str) -> Result<String, std::env::VarError>) -> Self {
        Self {
            sandbox_image: get("FLUIDBOX_SANDBOX_IMAGE")
                .unwrap_or_else(|_| "fluidbox-sandbox-runner:dev".into()),
            default_model: get("FLUIDBOX_DEFAULT_MODEL")
                .unwrap_or_else(|_| "claude-haiku-4-5".into()),
            codex_sandbox_image: get("FLUIDBOX_CODEX_SANDBOX_IMAGE")
                .unwrap_or_else(|_| "fluidbox-codex-runner:dev".into()),
            default_codex_model: get("FLUIDBOX_DEFAULT_CODEX_MODEL")
                .unwrap_or_else(|_| "gpt-5.4-mini".into()),
            fx_sandbox_image: get("FLUIDBOX_FX_SANDBOX_IMAGE")
                .unwrap_or_else(|_| "fluidbox-fx-runner:dev".into()),
            default_fx_model: get("FLUIDBOX_DEFAULT_FX_MODEL")
                .unwrap_or_else(|_| "gpt-5.4-mini".into()),
            pi_sandbox_image: get("FLUIDBOX_PI_SANDBOX_IMAGE")
                .unwrap_or_else(|_| "fluidbox-pi-runner:dev".into()),
            default_pi_model: get("FLUIDBOX_DEFAULT_PI_MODEL")
                .unwrap_or_else(|_| "gpt-5.4-mini".into()),
            perplexity_sandbox_image: get("FLUIDBOX_PERPLEXITY_SANDBOX_IMAGE")
                .unwrap_or_else(|_| "fluidbox-perplexity-runner:dev".into()),
        }
    }
}

pub const CLAUDE_AGENT_SDK: &str = "claude-agent-sdk";
pub const CODEX: &str = "codex";
pub const FX: &str = "fx";
pub const PI: &str = "pi";
pub const PERPLEXITY: &str = "perplexity-search-sdk";
pub const SEARCH_MODEL: &str = "perplexity-search";
/// A model family for fx and Pi, not a harness: never in `KNOWN`.
pub const FIREWORKS_FAMILY: &str = "fireworks";
/// Fireworks' own ids, used unchanged so no layer has to translate them.
pub const FIREWORKS_PREFIX: &str = "accounts/fireworks/models/";

/// Every harness id the control plane accepts. Order is display order.
pub const KNOWN: &[&str] = &[CLAUDE_AGENT_SDK, CODEX, FX, PI, PERPLEXITY];

pub fn is_known(harness: &str) -> bool {
    KNOWN.contains(&harness)
}

/// fx and Pi register tools from the frozen schemas. The other runners list
/// tools from the server process itself. The manifest is one environment
/// variable, which Linux caps at 128 KiB, so send schemas only where needed.
pub fn needs_sandbox_schemas(harness: &str) -> bool {
    matches!(harness, FX | PI)
}

/// The runner image used when a revision doesn't pin one explicitly.
pub fn default_runner_image<'a>(harness: &str, cfg: &'a Config) -> Option<&'a str> {
    match harness {
        CLAUDE_AGENT_SDK => Some(&cfg.runners.sandbox_image),
        CODEX => Some(&cfg.runners.codex_sandbox_image),
        FX => Some(&cfg.runners.fx_sandbox_image),
        PI => Some(&cfg.runners.pi_sandbox_image),
        PERPLEXITY => Some(&cfg.runners.perplexity_sandbox_image),
        _ => None,
    }
}

/// The model used when a revision doesn't pin one explicitly.
pub fn default_model<'a>(harness: &str, cfg: &'a Config) -> Option<&'a str> {
    match harness {
        CLAUDE_AGENT_SDK => Some(&cfg.runners.default_model),
        CODEX => Some(&cfg.runners.default_codex_model),
        FX => Some(&cfg.runners.default_fx_model),
        PI => Some(&cfg.runners.default_pi_model),
        PERPLEXITY => Some(SEARCH_MODEL),
        _ => None,
    }
}

/// A model offered for a harness, for the dashboard picker. `id` is what
/// freezes into the RunSpec and what the facade pins at call time.
pub struct HarnessModel {
    pub id: &'static str,
    pub display_name: &'static str,
    pub hint: &'static str,
}

/// Human label for a harness id (KNOWN order = display order).
pub fn display_name(harness: &str) -> &'static str {
    match harness {
        CLAUDE_AGENT_SDK => "Claude Agent SDK",
        CODEX => "Codex",
        FX => "fx",
        PI => "Pi",
        PERPLEXITY => "Perplexity Search SDK",
        _ => "",
    }
}

/// One-line description of a harness for the dashboard picker.
pub fn hint(harness: &str) -> &'static str {
    match harness {
        CLAUDE_AGENT_SDK => "Claude Code in the sandbox — live timeline, gated tools, approvals.",
        CODEX => "OpenAI Codex on the same governed runner contract.",
        PI => "Pi coding agent with approved file, shell and MCP tools.",
        FX => "Coding agent with gated workspace tools and MCP through the LLM gateway.",
        PERPLEXITY => "Search the web using the task as the query. Requires WebSearch permission.",
        _ => "",
    }
}

/// Base model list for one API family. The discovery layer combines both
/// families for fx and Pi, and adds models confirmed by the provider.
pub fn models(harness: &str) -> &'static [HarnessModel] {
    match harness {
        CLAUDE_AGENT_SDK => &[
            HarnessModel {
                id: "claude-haiku-4-5",
                display_name: "Claude Haiku 4.5",
                hint: "Fast model for routine tasks.",
            },
            HarnessModel {
                id: "claude-sonnet-5",
                display_name: "Claude Sonnet 5",
                hint: "Balanced speed and capability.",
            },
            HarnessModel {
                id: "claude-opus-4-8",
                display_name: "Claude Opus 4.8",
                hint: "Most capable for hard agentic coding.",
            },
        ],
        PERPLEXITY => &[HarnessModel {
            id: SEARCH_MODEL,
            display_name: "Web search",
            hint:
                "Up to five ranked sources and snippets. No workspace access or generated answer.",
        }],
        FIREWORKS_FAMILY => &[
            HarnessModel {
                id: "accounts/fireworks/models/glm-5p3-flash",
                display_name: "GLM 5.3 Flash",
                hint: "Open model on Fireworks. Lowest cost.",
            },
            HarnessModel {
                id: "accounts/fireworks/models/deepseek-v4p1-flash",
                display_name: "DeepSeek V4.1 Flash",
                hint: "Open model on Fireworks. Low cost, adjustable reasoning.",
            },
            HarnessModel {
                id: "accounts/fireworks/models/kimi-k3p1-pro",
                display_name: "Kimi K3.1 Pro",
                hint: "Open model on Fireworks for harder tasks.",
            },
        ],
        CODEX | FX | PI => &[
            HarnessModel {
                id: "gpt-5.4-mini",
                display_name: "GPT-5.4 mini",
                hint: "Fast model for routine tasks.",
            },
            HarnessModel {
                id: "gpt-5.4",
                display_name: "GPT-5.4",
                hint: "Balanced speed and capability.",
            },
            HarnessModel {
                id: "gpt-5.6-sol",
                display_name: "GPT-5.6 Sol",
                hint: "Most capable.",
            },
        ],
        _ => &[],
    }
}

/// Effort levels Fireworks documents for a model. It rejects unsupported
/// values, so a model with no documented levels gets no setting.
pub fn fireworks_levels(model: &str) -> &'static [&'static str] {
    match model.strip_prefix(FIREWORKS_PREFIX) {
        Some("deepseek-v4p1-flash") => &["none", "low", "high", "max"],
        _ => &[],
    }
}

/// Whether a model id is offered for a harness. The gate that turns a
/// harness/model mismatch into a clean 422 at agent-write time instead of a
/// murky failure at the first model call.
pub fn model_belongs(harness: &str, model: &str) -> bool {
    models(harness).iter().any(|m| m.id == model)
        || (matches!(harness, FX | PI)
            && [CLAUDE_AGENT_SDK, FIREWORKS_FAMILY]
                .iter()
                .any(|family| models(family).iter().any(|m| m.id == model)))
}

/// Whether the deployment's LLM facade can actually serve a model. In `tenant`
/// key mode every request rides a per-tenant LiteLLM virtual key minted with
/// `FLUIDBOX_LLM_TENANT_MODELS` as its allowlist, so a model outside that list
/// is refused upstream with a 403 — after the sandbox was provisioned and the
/// run is already `running`. Asking here moves that refusal to the catalog and
/// to agent-write time, where it is a clean 422 and nothing has been spent.
/// `shared` mode has no allowlist, and an empty list in tenant mode means none
/// was configured; both serve everything the harness knows.
pub fn is_servable(cfg: &Config, model: &str) -> bool {
    if model == SEARCH_MODEL && cfg.perplexity_api_key.is_none() {
        return false;
    }
    !matches!(cfg.llm_key_mode, crate::config::LlmKeyMode::Tenant)
        || cfg.llm_tenant_models.is_empty()
        || cfg.llm_tenant_models.iter().any(|m| m == model)
}

/// Filter one family by deployment and tenant permissions.
pub fn servable_models(harness: &str, cfg: &Config) -> Vec<&'static HarnessModel> {
    if harness != PERPLEXITY
        && crate::model_catalog::route(cfg, crate::model_catalog::Provider::of_family(harness))
            .is_none()
    {
        return Vec::new();
    }
    models(harness)
        .iter()
        .filter(|m| is_servable(cfg, m.id))
        .collect()
}

/// Per-harness env extras beyond the generic `FLUIDBOX_*` block.
///
/// `llm_token` is the LLM-AUDIENCE credential (Gap 10): it authenticates model
/// egress at the facade and NOTHING else — it cannot post /result, forge
/// /events, or ask the tool gate for a decision. Each harness receives it under
/// the var its agent binary actually reads:
/// - claude-agent-sdk: the Anthropic trio — base URL pointed at the LLM facade,
///   the fake API key (= the llm token; the facade swaps in the real upstream
///   identity), and the model.
/// - codex: `FLUIDBOX_LLM_TOKEN`, which the supervisor wires as the codex
///   model-provider `env_key`. (It used to read `FLUIDBOX_SESSION_TOKEN`; that
///   var is now runner-control ONLY and is deleted from the env before codex
///   spawns.)
///
/// Unknown harnesses get nothing: no identity material for an id the registry
/// doesn't know (create_run refuses those before launch anyway).
///
/// **Runner-image compatibility (Gap 10 decision, plan E11).** The audience
/// split is a COUPLED server+image change: a NEW server pairs new sessions with
/// the CURRENT in-repo runner image (`default_runner_image` resolves from this
/// deployment's config), and an in-flight session that predates the deploy holds
/// a legacy `'all'` token that every route still accepts. The unsupported cell is
/// an OLD image PINNED onto a NEW server — reachable without a bad deploy, since
/// `runner_image` is a per-revision API field that `inherit_unless_switched`
/// carries forward: that image's runner-lib reads only `FLUIDBOX_SESSION_TOKEN`
/// and presents the runner-CONTROL token at the tool gate, earning a 403
/// `wrong_audience`. We deliberately do NOT widen the guards to accept it — that
/// would gut the split and the invariant-19 acceptance bullet.
///
/// What that cell does, precisely: the runner-lib treats a `wrong_audience` body
/// code as a FATAL misconfiguration — it logs a named diagnostic, records it on
/// the run's timeline, and exits non-zero (`EXIT_AUDIENCE_MISMATCH`), so the run
/// aborts at the first tool call and the heartbeat watchdog terminalizes it. The
/// broker and sandbox-gate shims exit the same way. **Honest residual:** that
/// behavior lives in the IMAGE, so it protects images built at or after it. An
/// image built BEFORE it maps any 401/403 to `{decision:"deny"}` and would run
/// to completion with every tool denied while model spend proceeded — the exact
/// wrong-result-that-looks-right this closes going forward, and the reason the
/// runner-lib change and this note ship together.
pub fn runner_env(
    harness: &str,
    control_url: &str,
    llm_token: &str,
    model: &str,
) -> Vec<(String, String)> {
    match harness {
        CLAUDE_AGENT_SDK => vec![
            (
                "ANTHROPIC_BASE_URL".into(),
                format!("{}/internal/llm", control_url.trim_end_matches('/')),
            ),
            // The fake key IS the llm-audience token; the facade swaps in the
            // real one upstream.
            ("ANTHROPIC_API_KEY".into(), llm_token.to_string()),
            ("ANTHROPIC_MODEL".into(), model.to_string()),
        ],
        // The Search SDK authenticates only to the tool broker.
        PERPLEXITY => Vec::new(),
        CODEX | FX | PI => vec![("FLUIDBOX_LLM_TOKEN".into(), llm_token.to_string())],
        _ => Vec::new(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    use crate::model_catalog::configured_default as servable_default_model;

    pub(crate) fn test_cfg() -> Config {
        Config {
            bind: String::new(),
            internal_bind: String::new(),
            database_url: String::new(),
            runtime_role: None,
            allow_rls_bypass: false,
            admin_token: String::new(),
            public_control_url: String::new(),
            data_dir: std::path::PathBuf::new(),
            runners: crate::harness::RunnerConfig::load(&|_| Err(std::env::VarError::NotPresent)),
            perplexity_api_key: None,
            llm_upstream_url: String::new(),
            llm_upstream_key: String::new(),
            llm_upstream_is_anthropic: false,
            provider_keys: Default::default(),
            llm_key_mode: crate::config::LlmKeyMode::Shared,
            llm_admin_url: String::new(),
            llm_tenant_models: Vec::new(),
            llm_tenant_max_budget: None,
            llm_tenant_budget_duration: None,
            llm_tenant_tpm: None,
            llm_tenant_rpm: None,
            llm_max_concurrent_reservations: crate::facade::DEFAULT_MAX_CONCURRENT_RESERVATIONS,
            credential_key: None,
            kms_mode: crate::config::KmsMode::Off,
            kms_static_kek: None,
            kms_aws_key_id: None,
            kms_aws_endpoint: None,
            github_api_url: String::new(),
            github_web_url: String::new(),
            github_clone_base: String::new(),
            keep_workspaces: false,
            public_url: String::new(),
            egress_allow_cidrs: Vec::new(),
            egress_proxy: None,
            egress_rate_tenant_per_min: crate::governor::DEFAULT_TENANT_PER_MIN,
            egress_rate_connection_per_min: crate::governor::DEFAULT_CONNECTION_PER_MIN,
            egress_rate_host_per_min: crate::governor::DEFAULT_HOST_PER_MIN,
            egress_rate_user_per_min: crate::governor::DEFAULT_USER_PER_MIN,
            egress_breaker_threshold: crate::governor::DEFAULT_BREAKER_THRESHOLD,
            egress_breaker_open_secs: crate::governor::DEFAULT_BREAKER_OPEN_SECS,
            // This fixture builds a Config for harness-registry assertions only —
            // no pool, no dials — so the durable tier is off rather than defaulted.
            egress_durable: false,
            provider: "docker".into(),
            network_mode: fluidbox_core::traits::NetworkMode::HostDev,
            require_enforced_netpol: false,
            network_enforcer: crate::config::NetworkEnforcer::None,
            netpol_probe_image: "busybox:1.36".into(),
            netpol_wait_secs: crate::config::DEFAULT_NETPOL_WAIT_SECS,
            internal_service: None,
            internal_service_namespace: None,
            max_archive_bytes: 2 * 1024 * 1024 * 1024,
            archive_ttl_secs: 24 * 3600,
            require_sso: false,
            trust_forwarded_for: false,
            session_idle_secs: 8 * 3600,
            session_absolute_secs: 7 * 24 * 3600,
            oidc_discovery_max_age_secs: 3600,
            oidc_discovery_stale_grace_secs: 86400,
            oidc_clock_skew_secs: 60,
            session_reauth_secs: 60,
            // Phase F capacity knobs — this fixture never opens a pool or serves a
            // request, so the shipped defaults are simply carried.
            db_pool: fluidbox_db::PoolSettings::default(),
            max_request_body_bytes: crate::config::DEFAULT_MAX_REQUEST_BODY_BYTES,
            // Gap 6: this fixture serves no requests, so the shipped default (off)
            // is carried. NOTE for anyone adding a workload-identity assertion —
            // asserting on THIS value proves nothing about production, which builds
            // its Config in `config.rs::from_env`; test that path instead.
            workload_identity: crate::config::WorkloadIdentityMode::default(),
            queue: None,
            // Task 4: this fixture packs no archive, so the shipped default
            // (node-local `fs`, one replica) is carried. Same NOTE as above —
            // asserting on THESE values proves nothing about production, which
            // parses them in `config.rs::parse_archive_store`; test that path.
            archive_store: fluidbox_workspace::ArchiveStoreConfig::Fs,
            metrics_bind: None,
        }
    }

    #[test]
    fn pi_has_independent_defaults_and_respects_the_gateway() {
        let mut cfg = test_cfg();
        assert_eq!(
            default_runner_image(PI, &cfg),
            Some("fluidbox-pi-runner:dev")
        );
        assert_eq!(
            servable_default_model(PI, &cfg).as_deref(),
            Some("gpt-5.4-mini")
        );
        assert_eq!(runner_env(PI, "", "llm", ""), runner_env(FX, "", "llm", ""));
        assert!(!model_belongs(PI, SEARCH_MODEL));
        cfg.runners.default_pi_model = "gpt-5.4".into();
        assert_eq!(servable_default_model(PI, &cfg).as_deref(), Some("gpt-5.4"));
        assert_eq!(
            servable_default_model(FX, &cfg).as_deref(),
            Some("gpt-5.4-mini")
        );
        cfg.llm_upstream_is_anthropic = true;
        assert_eq!(
            servable_default_model(PI, &cfg).as_deref(),
            Some("claude-haiku-4-5")
        );
        cfg.llm_upstream_is_anthropic = false;
        cfg.llm_key_mode = crate::config::LlmKeyMode::Tenant;
        cfg.llm_tenant_models = vec!["claude-haiku-4-5".into()];
        assert_eq!(
            servable_default_model(PI, &cfg).as_deref(),
            Some("claude-haiku-4-5")
        );
    }

    #[test]
    fn new_runtimes_respect_deployment_and_token_boundaries() {
        let mut cfg = test_cfg();
        assert_eq!(
            default_runner_image(FX, &cfg),
            Some("fluidbox-fx-runner:dev")
        );
        assert_eq!(
            default_runner_image(PERPLEXITY, &cfg),
            Some("fluidbox-perplexity-runner:dev")
        );
        assert_eq!(
            servable_default_model(FX, &cfg).as_deref(),
            Some("gpt-5.4-mini")
        );
        assert_eq!(
            runner_env(FX, "", "llm", ""),
            runner_env(CODEX, "", "llm", "")
        );
        assert!(runner_env(PERPLEXITY, "", "llm", "").is_empty());
        assert_eq!(servable_default_model(PERPLEXITY, &cfg).as_deref(), None);
        cfg.perplexity_api_key = Some("fake".into());
        cfg.llm_upstream_is_anthropic = true;
        assert_eq!(
            servable_default_model(PERPLEXITY, &cfg).as_deref(),
            Some(SEARCH_MODEL)
        );
        assert_eq!(
            servable_default_model(FX, &cfg).as_deref(),
            Some("claude-haiku-4-5")
        );
        cfg.llm_upstream_is_anthropic = false;
        cfg.llm_key_mode = crate::config::LlmKeyMode::Tenant;
        cfg.llm_tenant_models = vec!["gpt-5.4".into()];
        assert_eq!(servable_default_model(FX, &cfg).as_deref(), Some("gpt-5.4"));
        assert!(servable_models(PERPLEXITY, &cfg).is_empty());
        assert!(!model_belongs(FX, SEARCH_MODEL));
        assert!(!model_belongs(PERPLEXITY, "gpt-5.4"));
    }

    #[test]
    fn known_ids() {
        assert!(is_known(FX));
        assert!([FX, PI].into_iter().all(needs_sandbox_schemas));
        assert!(!needs_sandbox_schemas(CLAUDE_AGENT_SDK) && !needs_sandbox_schemas(CODEX));
        assert!(is_known(PI));
        assert!(is_known(PERPLEXITY));
        assert!(is_known("claude-agent-sdk"));
        assert!(is_known("codex"));
        assert!(!is_known("codex-cli"));
        assert!(!is_known("Claude-Agent-SDK")); // ids are exact, no case folding
        assert!(!is_known(""));
    }

    #[test]
    fn per_harness_defaults() {
        let cfg = test_cfg();
        assert_eq!(
            default_runner_image("claude-agent-sdk", &cfg),
            Some("fluidbox-sandbox-runner:dev")
        );
        assert_eq!(
            default_runner_image("codex", &cfg),
            Some("fluidbox-codex-runner:dev")
        );
        assert_eq!(default_runner_image("nope", &cfg), None);
        assert_eq!(
            default_model("claude-agent-sdk", &cfg),
            Some("claude-haiku-4-5")
        );
        assert_eq!(default_model("codex", &cfg), Some("gpt-5.4-mini"));
        assert_eq!(default_model("nope", &cfg), None);
    }

    #[test]
    fn claude_env_is_the_anthropic_trio() {
        let env = runner_env(
            "claude-agent-sdk",
            "http://host.docker.internal:8787/",
            "fbx_sess_llm",
            "claude-haiku-4-5",
        );
        assert_eq!(
            env,
            vec![
                (
                    "ANTHROPIC_BASE_URL".to_string(),
                    "http://host.docker.internal:8787/internal/llm".to_string()
                ),
                // The fake provider key is the LLM-audience token (Gap 10).
                ("ANTHROPIC_API_KEY".to_string(), "fbx_sess_llm".to_string()),
                (
                    "ANTHROPIC_MODEL".to_string(),
                    "claude-haiku-4-5".to_string()
                ),
            ]
        );
    }

    #[test]
    fn codex_gets_the_llm_token_and_unknown_gets_nothing() {
        // Gap 10: codex's model-provider env_key moved OFF FLUIDBOX_SESSION_TOKEN
        // (now runner-control only) onto its own LLM-audience var.
        assert_eq!(
            runner_env("codex", "http://c", "fbx_sess_llm", "m"),
            vec![("FLUIDBOX_LLM_TOKEN".to_string(), "fbx_sess_llm".to_string())]
        );
        // Neither harness may leak the control token into the agent's env: the
        // only credential either arm emits is the one it was handed.
        assert!(runner_env("mystery", "http://c", "fbx_sess_llm", "m").is_empty());
    }

    #[test]
    fn default_runner_images_are_this_deployment_s_configured_images() {
        // What this pins, exactly: the DEFAULT image for each harness resolves
        // from THIS deployment's config — nothing more. That is the half of the
        // Gap 10 compat story this file owns (an unpinned revision therefore
        // launches the runner image shipped with the running server). It says
        // NOTHING about a PINNED image, whose skew behavior lives in the runner
        // image and is asserted route-by-route by the CI `hardening` job; see
        // `runner_env`'s doc for that cell.
        let mut cfg = test_cfg();
        cfg.runners.sandbox_image = "ghcr.io/fluidbox/sandbox-runner:v9".into();
        cfg.runners.codex_sandbox_image = "ghcr.io/fluidbox/codex-runner:v9".into();
        assert_eq!(
            default_runner_image(CLAUDE_AGENT_SDK, &cfg),
            Some("ghcr.io/fluidbox/sandbox-runner:v9")
        );
        assert_eq!(
            default_runner_image(CODEX, &cfg),
            Some("ghcr.io/fluidbox/codex-runner:v9")
        );
    }

    #[test]
    fn config_default_models_belong_to_their_harness() {
        let cfg = test_cfg();
        // The shipped defaults MUST be members of their model list — the
        // /harnesses endpoint reports them as `default_model` and inherited
        // models skip the belongs check on that assumption.
        assert!(model_belongs(CLAUDE_AGENT_SDK, &cfg.runners.default_model));
        assert!(model_belongs(CODEX, &cfg.runners.default_codex_model));
    }

    #[test]
    fn model_belongs_is_per_harness() {
        assert!(model_belongs(CLAUDE_AGENT_SDK, "claude-opus-4-8"));
        assert!(model_belongs(CODEX, "gpt-5.6-sol"));
        // Cross-harness models are rejected — the murky-failure gap.
        assert!(!model_belongs(CLAUDE_AGENT_SDK, "gpt-5.4"));
        assert!(!model_belongs(CODEX, "claude-opus-4-8"));
        assert!(!model_belongs(CLAUDE_AGENT_SDK, "made-up-model"));
        assert!(models("nope").is_empty());
    }

    /// In tenant key mode the catalog must not offer what the facade will 403.
    #[test]
    fn tenant_allowlist_narrows_the_catalog_and_its_defaults() {
        let mut cfg = test_cfg();
        cfg.llm_key_mode = crate::config::LlmKeyMode::Tenant;
        cfg.llm_tenant_models = vec!["claude-sonnet-5".into()];

        // Only the allowlisted model survives; the configured default (haiku)
        // is not servable, so the servable default moves to sonnet.
        let ids: Vec<&str> = servable_models(CLAUDE_AGENT_SDK, &cfg)
            .iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(ids, vec!["claude-sonnet-5"]);
        assert_eq!(
            servable_default_model(CLAUDE_AGENT_SDK, &cfg).as_deref(),
            Some("claude-sonnet-5")
        );

        // A harness none of whose models are allowlisted is unservable: no
        // models, no default — the dashboard hides it and agent writes 422.
        assert!(servable_models(CODEX, &cfg).is_empty());
        assert_eq!(servable_default_model(CODEX, &cfg).as_deref(), None);
        assert!(!is_servable(&cfg, "gpt-5.4-mini"));
    }

    /// Shared mode, and tenant mode with no allowlist configured, serve the
    /// whole catalog — exactly the pre-existing behaviour.
    #[test]
    fn without_an_allowlist_the_catalog_is_untouched() {
        let shared = test_cfg();
        assert_eq!(servable_models(CODEX, &shared).len(), models(CODEX).len());
        assert_eq!(
            servable_default_model(CODEX, &shared).as_deref(),
            Some("gpt-5.4-mini")
        );

        let mut tenant_open = test_cfg();
        tenant_open.llm_key_mode = crate::config::LlmKeyMode::Tenant;
        assert_eq!(
            servable_models(CODEX, &tenant_open).len(),
            models(CODEX).len()
        );
        assert!(is_servable(&tenant_open, "gpt-5.6-sol"));
    }
}
