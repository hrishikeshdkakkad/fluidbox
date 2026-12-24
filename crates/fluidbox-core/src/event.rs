use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// Canonical event bodies. Names are stable dot-strings — they are the
/// public timeline contract; add variants, never rename them.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum EventBody {
    #[serde(rename = "session.created")]
    SessionCreated {
        task: String,
        agent: String,
        autonomy: String,
    },
    #[serde(rename = "session.status_changed")]
    StatusChanged {
        from: String,
        to: String,
        reason: Option<String>,
    },
    #[serde(rename = "workspace.initialized")]
    WorkspaceInitialized {
        base_commit: Option<String>,
        files: Option<u64>,
        /// Remote identity for git workspaces (clone URL — never credentialed).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        r#ref: Option<String>,
    },
    #[serde(rename = "agent.message")]
    AgentMessage { role: String, text: String },
    #[serde(rename = "tool.requested")]
    ToolRequested {
        tool_call_id: String,
        tool: String,
        /// Human-readable one-liner (command, file path…), redacted.
        summary: String,
        input_digest: String,
    },
    #[serde(rename = "tool.decision")]
    ToolDecision {
        tool_call_id: String,
        tool: String,
        verdict: String,
        /// policy | human | autonomy_rewrite | timeout | session_scope | trust_tier
        source: String,
        /// Original policy verdict when a rewrite happened (autonomy).
        original_verdict: Option<String>,
        reason: Option<String>,
    },
    #[serde(rename = "tool.completed")]
    ToolCompleted {
        tool_call_id: String,
        tool: String,
        ok: bool,
        summary: Option<String>,
    },
    #[serde(rename = "approval.requested")]
    ApprovalRequested {
        approval_id: Uuid,
        tool_call_id: String,
        tool: String,
        summary: String,
        risk: Option<String>,
        expires_at: DateTime<Utc>,
    },
    #[serde(rename = "approval.decided")]
    ApprovalDecided {
        approval_id: Uuid,
        tool_call_id: String,
        decision: String,
        decided_by: String,
    },
    #[serde(rename = "model.response")]
    ModelResponse {
        model: String,
        input_tokens: u64,
        output_tokens: u64,
        cache_read_tokens: u64,
        cache_write_tokens: u64,
        cost_usd: Option<f64>,
    },
    #[serde(rename = "budget.exceeded")]
    BudgetExceeded {
        budget: String,
        limit: String,
        spent: String,
    },
    #[serde(rename = "run.result")]
    RunResult {
        outcome: String,
        summary: Option<String>,
    },
    #[serde(rename = "run.error")]
    RunError { message: String },
    #[serde(rename = "callback.delivered")]
    CallbackDelivered {
        delivery_id: Uuid,
        url: String,
        attempt: i32,
    },
    #[serde(rename = "callback.failed")]
    CallbackFailed {
        delivery_id: Uuid,
        url: String,
        attempts: i32,
        error: String,
    },
    /// The run's frozen capability set, for timeline visibility (the RunSpec
    /// is the authoritative copy). `bundles` are "name@version" strings.
    #[serde(rename = "capability.frozen")]
    CapabilitiesFrozen { bundles: Vec<String>, tools: u64 },
    /// The run's frozen network grant. `targets` are the operator-authored
    /// selector strings (`TargetRule::describe`) — never a resolved address,
    /// which would be a DNS answer this event has no business asserting.
    /// `awaiting_authorization` records that the run parked rather than
    /// starting, so the timeline shows the pause as a decision point.
    #[serde(rename = "network.grant.frozen")]
    NetworkGrantFrozen {
        mode: String,
        targets: Vec<String>,
        digest: String,
        awaiting_authorization: bool,
        expires_at: Option<String>,
    },
    /// A flow the datapath DENIED, surfaced so an operator can see what a run
    /// tried to reach. Never a payload and never a byte count — Hubble flows
    /// carry no reliable per-flow totals, so volume comes from the collector
    /// instead, and the two halves are honestly separate.
    #[serde(rename = "network.denied")]
    NetworkDenied {
        target: String,
        port: u16,
        protocol: String,
        decision: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rule: Option<String>,
    },
    /// The periodic summary of denials past the per-session unique cap. Exists
    /// because `append_event` takes a per-session row lock, so an unbounded
    /// event stream from a port scan is a database problem, not just noise.
    /// `targets_truncated` marks a distinct-target count that is a FLOOR.
    #[serde(rename = "network.denied.rollup")]
    NetworkDeniedRollup {
        suppressed: u64,
        distinct_targets: u64,
        top_targets: Vec<String>,
        targets_truncated: bool,
    },
    /// Observation itself was unavailable for a window. Emitted so the absence
    /// of denial events is never read as evidence there were none.
    #[serde(rename = "network.observation.degraded")]
    NetworkObservationDegraded { reason: String },
    /// The grant's authority was surrendered — at terminal cleanup, on an
    /// abandon path, or because a human refused it.
    #[serde(rename = "network.grant.revoked")]
    NetworkGrantRevoked { mode: String, reason: String },
    /// Terminal artifact collection metadata — size/digest/truncation only,
    /// never payloads (the artifact row holds the content).
    #[serde(rename = "artifact.collected")]
    ArtifactCollected {
        kind: String,
        name: String,
        bytes: u64,
        sha256: String,
        truncated: bool,
    },
    /// EXPLICIT not-collected marker (design 2026-07-15): a diff that could
    /// not be collected is never silently reported as "(no changes)".
    #[serde(rename = "artifact.missing")]
    ArtifactMissing { kind: String, reason: String },
    /// Cancellation quiesce signal requested; delivered to the runner via
    /// the heartbeat response ({"action":"quiesce"}).
    #[serde(rename = "run.quiesce_requested")]
    QuiesceRequested { deadline_secs: u64 },
    /// One brokered tool execution: the control plane turned the sealed
    /// credential server-side. Identity, status, latency, result digest —
    /// never inputs, outputs, or secrets.
    #[serde(rename = "tool.brokered")]
    BrokeredToolCall {
        tool_call_id: String,
        tool: String,
        server: String,
        /// The `run_resource_bindings` row (mcp slot) whose connection served
        /// this call (Phase C). `#[serde(default)]` keeps legacy tool.brokered
        /// events — frozen before bindings existed — parseable; None on the
        /// legacy embedded-connection broker path (no binding to reference).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        binding_id: Option<Uuid>,
        ok: bool,
        latency_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result_digest: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        /// The durable execution-claim state this call settled at (Phase E, #33;
        /// Gap 11): `succeeded` | `failed_upstream` | `failed_before_send` |
        /// `ambiguous`. `#[serde(default)]` keeps legacy tool.brokered events —
        /// and the stale-claim sweep's ledger path — round-tripping; None on the
        /// events written before claims existed. Additive: no payloads, so the
        /// Redactor (which round-trips the whole body) needs no change.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        outcome: Option<String>,
    },
    /// Forward-compat: events written by newer components still round-trip.
    #[serde(untagged)]
    Unknown(Value),
}

impl EventBody {
    pub fn type_name(&self) -> String {
        match serde_json::to_value(self) {
            Ok(Value::Object(m)) => m
                .get("type")
                .and_then(|t| t.as_str())
                .unwrap_or("unknown")
                .to_string(),
            _ => "unknown".to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Actor {
    Agent,
    System,
    Human,
    Harness,
}

impl Actor {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::System => "system",
            Self::Human => "human",
            Self::Harness => "harness",
        }
    }
}

/// The envelope persisted to the append-only ledger. `seq` is assigned by
/// the database (per-session, gapless) — it is `None` until persisted.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventEnvelope {
    pub event_id: Uuid,
    pub schema_version: u32,
    pub session_id: Uuid,
    pub seq: Option<i64>,
    pub occurred_at: DateTime<Utc>,
    pub actor: Actor,
    pub body: EventBody,
}

impl EventEnvelope {
    pub fn new(session_id: Uuid, actor: Actor, body: EventBody) -> Self {
        Self {
            event_id: Uuid::now_v7(),
            schema_version: 1,
            session_id,
            seq: None,
            occurred_at: Utc::now(),
            actor,
            body,
        }
    }
}

/// Proof that an envelope passed through the `Redactor`. The ledger only
/// accepts `Redacted<EventEnvelope>`; the private field makes it
/// unconstructible outside this module.
pub struct Redacted<T>(T);

impl<T> Redacted<T> {
    pub fn into_inner(self) -> T {
        self.0
    }
    pub fn get(&self) -> &T {
        &self.0
    }
}

/// The prefix EVERY runner session credential carries, whichever audience it
/// is scoped to (Gap 10 mints four per run). This constant is what the MINTING
/// site builds its tokens from (`fluidbox-server`'s `orchestrator::run`), and
/// what the redaction test below derives its samples from — while the
/// Redactor's own rule stays a DELIBERATELY independent regex literal. That
/// independence is the point: change the minted prefix here and the samples
/// move while the rule does not, so the test fails instead of moving with it.
pub const SESSION_TOKEN_PREFIX: &str = "fbx_sess_";

/// The prefix every enrolled-device credential carries (`crate::device`). Same
/// split as [`SESSION_TOKEN_PREFIX`]: enrollment mints from this constant, the
/// redaction test derives its sample from it, and the Redactor's rule stays an
/// independent literal — so a renamed prefix fails the test rather than
/// quietly leaving device tokens unscrubbed.
pub const DEVICE_TOKEN_PREFIX: &str = "fbx_dev_";

/// Scrubs secret-shaped strings out of event payloads. Model prompts never
/// reach the ledger at all (the facade streams bytes without persisting);
/// this catches secrets that leak into tool summaries or agent text.
pub struct Redactor {
    patterns: Vec<regex::Regex>,
}

impl Default for Redactor {
    fn default() -> Self {
        let raw = [
            r"sk-ant-[A-Za-z0-9_\-]{8,}",   // Anthropic keys / oauth tokens
            r"pplx-[A-Za-z0-9_\-]{16,}",    // Perplexity API keys
            r"\bfw_[A-Za-z0-9]{16,}",       // Fireworks API keys
            r"sk-proj-[A-Za-z0-9_\-]{16,}", // OpenAI project keys (hyphenated — not caught below)
            r"sk-[A-Za-z0-9]{20,}",         // OpenAI-style keys
            r"fbx_(sess|trig|web|pat|dev)_[A-Za-z0-9]{8,}", // fluidbox session / trigger / web-session / PAT / device tokens
            r"ghp_[A-Za-z0-9]{20,}",                        // GitHub PAT
            r"github_pat_[A-Za-z0-9_]{20,}",                // GitHub fine-grained PAT
            r"gho_[A-Za-z0-9]{20,}",                        // GitHub OAuth
            r"AKIA[0-9A-Z]{16}",                            // AWS access key id
            r"xox[baprs]-[A-Za-z0-9\-]{10,}",               // Slack tokens
            r"npg_[A-Za-z0-9]{8,}",                         // Neon passwords
            r"(?i)bearer\s+[A-Za-z0-9\._\-]{16,}",
            r"postgres(ql)?://[^\s:]+:[^@\s]+@", // connection-string passwords
        ];
        Self {
            patterns: raw.iter().map(|p| regex::Regex::new(p).unwrap()).collect(),
        }
    }
}

impl Redactor {
    pub fn scrub_text(&self, text: &str) -> String {
        let mut out = text.to_string();
        for re in &self.patterns {
            out = re.replace_all(&out, "‹redacted›").into_owned();
        }
        out
    }

    fn scrub_value(&self, v: &mut Value) {
        match v {
            Value::String(s) => *s = self.scrub_text(s),
            Value::Array(a) => a.iter_mut().for_each(|x| self.scrub_value(x)),
            Value::Object(m) => m.values_mut().for_each(|x| self.scrub_value(x)),
            _ => {}
        }
    }

    /// The only door into the ledger.
    pub fn scrub(&self, mut env: EventEnvelope) -> Redacted<EventEnvelope> {
        // Round-trip the body through JSON so every string field is covered
        // regardless of variant shape.
        if let Ok(mut v) = serde_json::to_value(&env.body) {
            self.scrub_value(&mut v);
            if let Ok(body) = serde_json::from_value::<EventBody>(v.clone()) {
                env.body = body;
            } else {
                env.body = EventBody::Unknown(v);
            }
        }
        Redacted(env)
    }
}

/// Digest helper for tool inputs (stored instead of raw input).
pub fn digest_json(v: &Value) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(serde_json::to_string(v).unwrap_or_default().as_bytes());
    format!("sha256:{}", hex::encode(&h.finalize()[..8]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_dot_names_roundtrip() {
        let body = EventBody::ToolDecision {
            tool_call_id: "t1".into(),
            tool: "Bash".into(),
            verdict: "deny".into(),
            source: "autonomy_rewrite".into(),
            original_verdict: Some("require_approval".into()),
            reason: None,
        };
        let json = serde_json::to_value(&body).unwrap();
        assert_eq!(json["type"], "tool.decision");
        // The NESTING LEVEL is part of the ledger contract, not an encoding
        // detail. `events.payload` stores this value verbatim (fluidbox-db
        // `append_event_in_tx` binds `serde_json::to_value(&env.body)`), so every
        // out-of-process reader — the acceptance suites' SQL, the events API's
        // consumers, the dashboard — addresses body fields as `payload->'data'->…`.
        // Switching to an internally-tagged enum would flatten them to the top
        // level and every such reader would start silently reading NULL/zero
        // rather than failing: `payload->>'source'` becomes SQL NULL and
        // `payload->>'tool_call_id' = 'x'` matches nothing. Both directions are
        // asserted so the level cannot move without this test failing.
        assert_eq!(json["data"]["source"], "autonomy_rewrite");
        assert_eq!(json["data"]["tool_call_id"], "t1");
        assert_eq!(json["data"]["original_verdict"], "require_approval");
        assert!(
            json.get("source").is_none() && json.get("tool_call_id").is_none(),
            "body fields must live UNDER 'data', never at the payload top level: {json}"
        );
        assert_eq!(
            json.as_object().map(|o| o.len()),
            Some(2),
            "the payload envelope is exactly {{type, data}}: {json}"
        );
        let back: EventBody = serde_json::from_value(json).unwrap();
        assert_eq!(back.type_name(), "tool.decision");
    }

    #[test]
    fn capability_event_shapes_roundtrip() {
        let frozen = EventBody::CapabilitiesFrozen {
            bundles: vec!["kb-tools@1".into(), "ws-tools@2".into()],
            tools: 5,
        };
        let v = serde_json::to_value(&frozen).unwrap();
        assert_eq!(v["type"], "capability.frozen");
        assert_eq!(frozen.type_name(), "capability.frozen");

        let binding_id = Uuid::now_v7();
        let brokered = EventBody::BrokeredToolCall {
            tool_call_id: "t1".into(),
            tool: "mcp__kb__kb_search".into(),
            server: "kb".into(),
            binding_id: Some(binding_id),
            ok: true,
            latency_ms: 42,
            result_digest: Some("sha256:abcd".into()),
            error: None,
            outcome: Some("succeeded".into()),
        };
        let v = serde_json::to_value(&brokered).unwrap();
        assert_eq!(v["type"], "tool.brokered");
        assert_eq!(v["data"]["latency_ms"], 42);
        assert_eq!(v["data"]["binding_id"], binding_id.to_string());
        assert!(v["data"].get("error").is_none());
        // Phase E: the claim outcome rides the event (additive, serde-default).
        assert_eq!(v["data"]["outcome"], "succeeded");
        let back: EventBody = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(back.type_name(), "tool.brokered");
        // Phase C round-trip: binding_id survives.
        assert!(matches!(
            back,
            EventBody::BrokeredToolCall { binding_id: Some(b), .. } if b == binding_id
        ));

        // Legacy tool.brokered events (frozen before Phase C) carry no
        // binding_id and MUST still parse — to None, not an error.
        let legacy = serde_json::json!({
            "type": "tool.brokered",
            "data": {
                "tool_call_id": "t0",
                "tool": "mcp__kb__kb_search",
                "server": "kb",
                "ok": true,
                "latency_ms": 7,
            }
        });
        let back: EventBody = serde_json::from_value(legacy).unwrap();
        assert!(matches!(
            back,
            EventBody::BrokeredToolCall {
                binding_id: None,
                outcome: None,
                ..
            }
        ));
    }

    #[test]
    fn unknown_events_survive() {
        let json = serde_json::json!({"type": "future.event", "data": {"x": 1}});
        let body: EventBody = serde_json::from_value(json.clone()).unwrap();
        assert!(matches!(body, EventBody::Unknown(_)));
        assert_eq!(serde_json::to_value(&body).unwrap(), json);
    }

    #[test]
    fn redactor_scrubs_secrets_deep() {
        let r = Redactor::default();
        let env = EventEnvelope::new(
            Uuid::now_v7(),
            Actor::Agent,
            EventBody::AgentMessage {
                role: "assistant".into(),
                text: "use key sk-ant-api03-abcdefgh12345678 and ghp_0123456789abcdefghij ok"
                    .into(),
            },
        );
        let red = r.scrub(env);
        let text = serde_json::to_string(&red.get().body).unwrap();
        assert!(!text.contains("sk-ant-api03"));
        assert!(!text.contains("ghp_0123456789"));
        assert!(text.contains("‹redacted›"));
    }

    #[test]
    fn redactor_scrubs_connection_strings() {
        let r = Redactor::default();
        let s = r.scrub_text("postgresql://user:supersecret@host/db");
        assert!(!s.contains("supersecret"));
    }

    #[test]
    fn redactor_scrubs_fluidbox_token_prefixes() {
        let r = Redactor::default();
        // Runner-session, trigger, browser-session, PAT, and device tokens all scrub.
        //
        // What the session-token half PINS: the Redactor's rule (an independent
        // regex literal above) still matches a credential built the way the
        // MINTING site builds one — i.e. `SESSION_TOKEN_PREFIX` + random. The
        // samples are DERIVED from that constant rather than typed out, so
        // changing the minted prefix breaks this test instead of silently
        // sailing past a rule that no longer covers the tokens we issue.
        //
        // What it does NOT pin: the audience NAMES. Those live in the server
        // crate (auth.rs's `AUD_*`), which core cannot see; the four suffixes
        // below are hand-maintained labels making the samples readable, and a
        // fifth audience added there would not fail anything here. It costs
        // nothing, because a new audience is covered the moment it is minted
        // from this constant — the rule keys on the PREFIX, not the audience.
        let p = SESSION_TOKEN_PREFIX;
        for tok in [
            format!("{p}0123456789abcdef"),
            // one sample per minted audience — all built from the same prefix
            format!("{p}control0123456789abcdef"),
            format!("{p}tool0123456789abcdef"),
            format!("{p}llm0123456789abcdef"),
            format!("{p}workspace0123456789abcdef"),
            "fbx_trig_0123456789abcdef".to_string(),
            "fbx_web_0123456789abcdef".to_string(),
            "fbx_pat_0123456789abcdef".to_string(),
            format!("{DEVICE_TOKEN_PREFIX}0123456789abcdef"),
        ] {
            let out = r.scrub_text(&format!("token {tok} end"));
            assert!(!out.contains(&tok), "{tok} must be redacted");
            assert!(out.contains("‹redacted›"));
        }
    }

    #[test]
    fn redactor_scrubs_openai_project_keys_and_session_tokens() {
        let r = Redactor::default();
        assert!(!r
            .scrub_text("pplx-AbCd1234_EfGh5678-IjKl9012MnOp")
            .contains("pplx-"));
        assert!(!r
            .scrub_text("key fw_3ZaBcDeFgHiJkLmNoPqRsT")
            .contains("fw_3Z"));
        // OpenAI project keys are hyphenated after `sk-proj-`, which the
        // plain `sk-[alnum]{20,}` rule does NOT catch (it stops at the first
        // hyphen). The explicit rule must.
        let s = r.scrub_text("OPENAI_API_KEY=sk-proj-AbCd1234_EfGh5678-IjKl9012MnOp done");
        assert!(
            !s.contains("sk-proj-AbCd1234"),
            "openai project key leaked: {s}"
        );
        assert!(s.contains("‹redacted›"));
        // The fluidbox session token (which IS the sandbox's fake key) and a
        // trigger token must never survive into the ledger if they leak into
        // a summary or agent message.
        let s = r.scrub_text("token fbx_sess_0a1b2c3d4e5f6a7b and fbx_trig_deadbeefcafe0000");
        assert!(
            !s.contains("fbx_sess_0a1b2c3d"),
            "session token leaked: {s}"
        );
        assert!(
            !s.contains("fbx_trig_deadbeef"),
            "trigger token leaked: {s}"
        );
    }

    // ── Redaction parity with the LOG path ─────────────────────────────────
    //
    // This crate's `Redactor` guards the LEDGER. `fluidbox-obs`'s guards STDOUT.
    // They are deliberately independent restatements of the same rule (see
    // `SESSION_TOKEN_PREFIX` above for why independence is the point), which
    // buys defence in depth and costs a drift hazard: a new credential family
    // taught to one and not the other.
    //
    // These two tests are the tripwire. They are the reason the duplication is
    // defensible rather than sloppy.

    /// Everything the log path recognises, it must actually remove. This runs
    /// here rather than in `fluidbox-obs` because the corpus is the shared
    /// contract between the two redactors, and a shared contract asserted in
    /// only one crate is a contract with one party.
    #[test]
    fn log_redactor_removes_every_family_in_the_shared_corpus() {
        for (family, text, must_go) in fluidbox_obs::redact::secret_corpus() {
            let out = fluidbox_obs::Redactor::new().scrub(&text).into_owned();
            assert!(
                !out.contains(&must_go),
                "{family}: the LOG redactor let it through: {out}"
            );
        }
    }

    /// The ledger's redactor is NARROWER than the log path's, and this test
    /// pins exactly how — so the gap is a reviewed, named list rather than an
    /// accident nobody has looked at.
    ///
    /// It fails in both useful directions:
    ///
    /// * Extend this crate's `Redactor` to cover one of these families and the
    ///   test fails, telling you to shorten the list. (That is a WELCOME
    ///   failure — every name removed from `UNCOVERED_BY_LEDGER` is a real
    ///   hardening of the audit trail.)
    /// * Drop or weaken an existing pattern here and a family moves the other
    ///   way, which also fails.
    ///
    /// The five families listed are the ones the log path added and the ledger
    /// has never had: JWTs (an OIDC `id_token` or a GitHub App JWT quoted in an
    /// error), PEM private-key blocks (the GitHub App custody secret), OAuth
    /// `code`/`state` in a callback URL, an explicit `client_secret=…`
    /// assignment, and shapeless secrets named in prose (`kek=…`). Each CAN
    /// reach an event body — tool summaries, agent text and error strings all
    /// flow into one — so this is a real, if narrow, gap in the ledger's
    /// scrubbing. It is left as its own change rather than folded into a
    /// logging one: the ledger's redactor is a distinct security control with
    /// its own review surface, and widening it deserves that review rather than
    /// a ride-along.
    #[test]
    fn the_ledgers_narrower_coverage_is_pinned_not_assumed() {
        const UNCOVERED_BY_LEDGER: &[&str] = &[
            "jwt / id_token",
            "pem private key",
            "oauth callback url",
            "client secret assignment",
            "shapeless kek",
        ];
        let ledger = Redactor::default();
        let mut leaked = Vec::new();
        for (family, text, must_go) in fluidbox_obs::redact::secret_corpus() {
            let out = ledger.scrub_text(&text);
            if out.contains(&must_go) {
                leaked.push(family);
            }
        }
        leaked.sort_unstable();
        let mut expected: Vec<&str> = UNCOVERED_BY_LEDGER.to_vec();
        expected.sort_unstable();
        assert_eq!(
            leaked, expected,
            "the ledger redactor's coverage moved. If it now covers MORE, delete the \
             newly-covered families from UNCOVERED_BY_LEDGER (that is a hardening, and \
             this failure is how you learn you achieved it). If it covers LESS, a \
             pattern was weakened and the audit trail regressed."
        );
    }
}
