//! Extension seams. Everything replaceable in fluidbox plugs into one of
//! these; the governance plane (policy, approvals, ledger, budgets) does not.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// Serializable descriptor of a live sandbox. Persisted as jsonb — never a
/// live client — so the control plane can reattach after a restart, and so
/// the same shape fits Docker (`container_id`) and Kubernetes
/// (`pod name` + namespace + uid).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxHandle {
    pub runtime: String,
    pub external_id: String,
    #[serde(default)]
    pub attrs: Value,
}

/// The four audience-scoped session credentials a run is provisioned with
/// (Phase E, Gap 10, invariant 19). Each is a distinct `api_tokens` row valid
/// ONLY on its audience's routes: `control` (events/heartbeat/result/renew),
/// `tool` (the /permission + /tools/call gate), `llm` (the facade), `workspace`
/// (the init container's archive fetch). The provider needs the plaintext set —
/// not just `env` — because (a) on Kubernetes each rides its OWN Secret key and
/// (b) the `workspace` token is NEVER in the runner container's env (it reaches
/// the init container ONLY), so it cannot be recovered from `SandboxSpec::env`.
#[derive(Debug, Clone)]
pub struct SandboxTokens {
    pub control: String,
    pub tool: String,
    pub llm: String,
    pub workspace: String,
}

#[derive(Debug, Clone)]
pub struct SandboxSpec {
    pub session_id: Uuid,
    pub image: String,
    pub env: Vec<(String, String)>,
    /// The audience-scoped session tokens (Gap 10). `env` already carries
    /// control/tool/llm under their env-var names; this is the structured set
    /// the provider routes to per-audience Secret keys and the source of the
    /// init-container-only `workspace` token.
    pub tokens: SandboxTokens,
    /// Host workspace directory to mount at /workspace (provider-internal
    /// optimization; archive-based providers pull an immutable archive
    /// instead).
    pub workspace_host_dir: Option<String>,
    /// Immutable archive descriptor for archive-transport providers
    /// (Kubernetes). None for host-dir providers (Docker).
    pub workspace_archive: Option<WorkspaceArchive>,
    /// Independent wall-clock brake for the sandbox object itself
    /// (`activeDeadlineSeconds` on Kubernetes), so a runner keeps no local
    /// compute if the control plane is down. None = installation default.
    pub active_deadline_secs: Option<u64>,
    pub network: NetworkMode,
    /// The run's frozen network grant plus the identity the datapath policy is
    /// keyed on (design "governed sandbox network access"). Carried here rather
    /// than re-read from the RunSpec because the provider must program
    /// enforcement from EXACTLY what the control plane resolved and froze —
    /// re-deriving it would be a second source of truth.
    ///
    /// `None` for a run resolved before governed networking; providers treat
    /// that as offline, which is what those runs had.
    pub network_grant: Option<GrantedNetwork>,
    /// Startup network-isolation admission (Kubernetes netpol race fix): when
    /// set, the provider MUST prove — from inside the sandbox's own network
    /// identity, BEFORE any untrusted runner code starts — that the positive
    /// target is reachable AND the negative target is blocked, bounded by
    /// `wait_secs` and failing closed on expiry. CNIs that program
    /// NetworkPolicy asynchronously (AWS VPC CNI `standard` mode fails OPEN
    /// for a new pod's first seconds) otherwise hand untrusted code an
    /// unrestricted network at t=0. None = the deployment does not require
    /// verified enforcement (dev posture) or the provider has no such race
    /// (Docker's per-session bridge is synchronous with container start).
    pub network_admission: Option<NetworkAdmission>,
}

/// A run's network authority as the datapath needs it: the frozen grant plus
/// the identity its policy object selects on.
///
/// **All three identity fields are load-bearing, not decoration.** The Phase 0
/// Cilium spike proved that within a single policy's selector, an FQDN grant's
/// resolved addresses become reachable by EVERY endpoint that policy selects —
/// including a pod that never performed the lookup, because resolution produces
/// cluster-wide CIDR identities. A per-run policy selecting only
/// `app: fluidbox-sandbox` would therefore pool every concurrent run's granted
/// addresses into one reachable set. Keying on session + tenant + run is what
/// makes cross-run isolation real; widening the selector silently removes it.
#[derive(Debug, Clone, PartialEq)]
pub struct GrantedNetwork {
    pub grant: crate::network::NetworkGrant,
    pub tenant_id: Uuid,
    pub run_id: Uuid,
    /// The consent anchor, carried so a programmed policy can be traced back to
    /// exactly the authority a human (or a policy) approved.
    pub grant_digest: String,
}

/// Why a network-policy operation failed. Every variant is FAIL-CLOSED at the
/// call site: the caller refuses the run rather than proceeding unenforced.
/// There is deliberately no "degraded" or "partial" variant — a grant is
/// programmed and proven, or the run does not start.
#[derive(Debug, thiserror::Error)]
pub enum NetworkPolicyError {
    /// This deployment has no enforcer for the requested mode.
    #[error("network grants are not enforceable here: {0}")]
    Unsupported(String),
    /// The grant could not be lowered to a datapath object.
    #[error("network grant could not be lowered: {0}")]
    Lowering(String),
    /// The policy object could not be written, or was rejected.
    #[error("network policy write failed: {0}")]
    Write(String),
    /// Enforcement could not be PROVEN within the deadline. Never "probably
    /// fine": an unproven policy is treated exactly like a refused one.
    #[error("network policy enforcement could not be verified: {0}")]
    Unverified(String),
}

/// Programs and proves a run's network authority in the datapath.
///
/// Provider-neutral by construction: Kubernetes/Cilium implements it, Docker
/// refuses anything above `offline`, and a cluster without an enforcer is
/// offline-only. The control plane never learns what a `CiliumNetworkPolicy`
/// is — it asks for a grant to be in force and is told yes or no.
#[async_trait]
pub trait NetworkPolicyProvider: Send + Sync {
    /// Program the grant. Called BEFORE any untrusted code can run, and its
    /// failure means the run does not start.
    async fn prepare(&self, granted: &GrantedNetwork) -> Result<(), NetworkPolicyError>;
    /// Prove the programmed policy is realized for this run's identity. Belt
    /// and braces beside the in-pod admission gate, which proves the same thing
    /// from the pod's own network namespace; either failing is fail-closed.
    async fn verify(&self, granted: &GrantedNetwork) -> Result<(), NetworkPolicyError>;
    /// Tear the grant's objects down. MUST be idempotent — it is called from
    /// terminal cleanup, the abandon paths, and the reconcile sweep.
    async fn revoke(&self, granted: &GrantedNetwork) -> Result<(), NetworkPolicyError>;
    /// Every run id this enforcer currently has a policy programmed for.
    ///
    /// The reconcile input. Without it, a policy can only be found by the run
    /// that created it — so one written by a replica the control plane has since
    /// lost, or by an older binary during a rolling upgrade, is invisible to
    /// every sweep and survives on its own. Default empty: an enforcer that
    /// programs nothing has nothing to reconcile.
    async fn list_programmed(&self) -> Result<Vec<Uuid>, NetworkPolicyError> {
        Ok(Vec::new())
    }
    /// Human-readable enforcer name for boot logging and diagnostics.
    fn enforcer_name(&self) -> &'static str;
    /// Can this enforcer deliver anything above `offline`? Feeds the fail-closed
    /// run gate, so a deployment that answers `false` refuses wider grants at
    /// create time instead of at provision time.
    fn supports_egress_grants(&self) -> bool;
}

/// The enforcer for a deployment that has none: `offline` is delivered by the
/// absence of any allow rule (exactly today's `zeroEgress` posture), and
/// anything wider is REFUSED rather than silently unenforced.
pub struct NoNetworkEnforcer;

#[async_trait]
impl NetworkPolicyProvider for NoNetworkEnforcer {
    async fn prepare(&self, granted: &GrantedNetwork) -> Result<(), NetworkPolicyError> {
        if granted.grant.grants_egress() {
            return Err(NetworkPolicyError::Unsupported(format!(
                "this deployment has no network-policy enforcer, so a '{}' grant cannot be \
                 programmed (offline runs are unaffected)",
                granted.grant.mode.as_str()
            )));
        }
        Ok(())
    }

    async fn verify(&self, granted: &GrantedNetwork) -> Result<(), NetworkPolicyError> {
        // Offline needs no proof of an allow rule; it IS the absence of one.
        self.prepare(granted).await
    }

    async fn revoke(&self, _granted: &GrantedNetwork) -> Result<(), NetworkPolicyError> {
        Ok(())
    }

    fn enforcer_name(&self) -> &'static str {
        "none"
    }

    fn supports_egress_grants(&self) -> bool {
        false
    }
}

/// The observable startup-isolation protocol's frozen targets: one address
/// that MUST be reachable (proves the allow rule landed and the control plane
/// is up) and one that MUST be blocked (proves the deny landed — the target
/// is a live listener, so "blocked" is evidence of policy, not of a dead
/// host). Both must hold in the SAME observation within `wait_secs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkAdmission {
    pub positive_addr: String,
    pub positive_port: u16,
    pub negative_addr: String,
    pub negative_port: u16,
    pub wait_secs: u64,
}

/// How a provider hands the workspace to the sandbox. Host-dir providers bind
/// mount; archive providers pull an immutable digest-verified archive the
/// control plane packed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceTransport {
    HostDir,
    Archive,
}

/// The control-plane-packed workspace archive an archive-transport provider's
/// init container pulls, verifies (size + digest), and unpacks.
#[derive(Debug, Clone)]
pub struct WorkspaceArchive {
    /// Internal-listener URL the init container GETs with the session token.
    pub url: String,
    pub sha256: String,
    pub len: u64,
    /// Diff base the collector uses (the materialized HEAD).
    pub base_commit: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum NetworkMode {
    /// Sandbox reaches the control plane via the host gateway; general
    /// egress is constrained by policy, not structure. Local-dev mode.
    #[default]
    HostDev,
    /// Per-session internal bridge; zero external egress. Requires the
    /// control plane to be reachable on that bridge.
    Hardened,
}

impl NetworkMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "host-dev" => Some(Self::HostDev),
            "hardened" => Some(Self::Hardened),
            _ => None,
        }
    }
}

/// Structured sandbox state (trait v2). The `reason` strings are provider
/// vocabulary (ImagePullBackOff, OOMKilled, "no such container"…) — they let
/// the orchestrator ledger a *specific* death instead of a generic one, and
/// are informational, never parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxStatus {
    /// Created but not yet running (scheduling, image pull, secret wait…).
    Pending {
        reason: Option<String>,
    },
    Running,
    /// Ran and exited; exit code when the runtime still knows it.
    Terminated {
        exit_code: Option<i64>,
        reason: Option<String>,
    },
    /// The sandbox object no longer exists or its state cannot be
    /// determined (removed container, deleted pod, lost node).
    Unknown {
        reason: Option<String>,
    },
}

impl SandboxStatus {
    /// Still occupying (or about to occupy) compute. A live sandbox's
    /// worktree may be racing — collection must wait for !is_live().
    pub fn is_live(&self) -> bool {
        matches!(self, Self::Pending { .. } | Self::Running)
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Pending { reason } | Self::Unknown { reason } => reason.as_deref(),
            Self::Terminated { reason, .. } => reason.as_deref(),
            Self::Running => None,
        }
    }
}

/// What a provider needs, beyond the handle, to collect a session's
/// terminal artifacts.
#[derive(Debug, Clone)]
pub struct CollectContext {
    pub session_id: Uuid,
    pub base_commit: Option<String>,
}

/// One bounded, collected artifact payload. `sha256`/`bytes` describe the
/// stored content (post-truncation when `truncated`).
#[derive(Debug, Clone)]
pub struct CollectedArtifact {
    pub kind: String,
    pub name: String,
    pub content: String,
    pub content_type: String,
    pub truncated: bool,
    pub sha256: String,
    pub bytes: u64,
}

/// Outcome of `collect_artifacts`. `Missing` is EXPLICIT by design: a diff
/// that could not be collected is never silently reported as "(no changes)".
/// `Collected(vec![])` means collection ran and the worktree was clean.
#[derive(Debug)]
pub enum CollectedArtifacts {
    Collected(Vec<CollectedArtifact>),
    Missing { reason: String },
}

/// Credential-free worker stdout. Dropping the stream cancels the transfer.
/// Providers yield an error unless the worker exited successfully.
pub type OutputStream =
    std::pin::Pin<Box<dyn futures::Stream<Item = Result<bytes::Bytes, ProviderError>> + Send>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Representation {
    Snapshot,
    Patch,
}
impl Representation {
    pub fn command(self) -> &'static str {
        match self {
            Self::Snapshot => "capture",
            Self::Patch => "patch",
        }
    }
}

/// Where sandboxes physically run. Docker today; Kubernetes lands beside it
/// (dual-provider permanence — Docker is never replaced).
#[async_trait]
pub trait ExecutionProvider: Send + Sync {
    async fn provision(&self, spec: &SandboxSpec) -> Result<SandboxHandle, ProviderError>;
    async fn state(&self, handle: &SandboxHandle) -> Result<SandboxStatus, ProviderError>;
    async fn output_stream(
        &self,
        _handle: &SandboxHandle,
        _ctx: &CollectContext,
        _view: Representation,
        _skip: u64,
    ) -> Result<OutputStream, ProviderError> {
        Err(ProviderError::Other("workspace capture unsupported".into()))
    }
    /// Legacy text-only view. No handle means no verified source.
    async fn collect_artifacts(
        &self,
        handle: Option<&SandboxHandle>,
        ctx: &CollectContext,
    ) -> Result<CollectedArtifacts, ProviderError>;
    /// Idempotent, precondition-guarded teardown.
    async fn terminate(&self, handle: &SandboxHandle) -> Result<(), ProviderError>;
    /// Every sandbox this provider manages for fluidbox (boot-time sweep +
    /// reconciliation); returns the session ids found.
    async fn list_managed(&self) -> Result<Vec<(Uuid, SandboxHandle)>, ProviderError>;
    /// Non-fatal readiness probe: is the runtime reachable? Feeds boot
    /// logging and /health/ready — never gates startup.
    async fn healthcheck(&self) -> Result<(), ProviderError>;
    /// How this provider expects the workspace delivered — lets the
    /// orchestrator pack an archive only when the backend needs one, without
    /// knowing which backend it drives.
    fn workspace_transport(&self) -> WorkspaceTransport {
        WorkspaceTransport::HostDir
    }
    /// This provider's network-grant enforcer.
    ///
    /// The DEFAULT refuses anything above `offline`, which is what makes the
    /// run gate fail closed for free: a provider that has not opted in cannot
    /// accidentally admit a grant it has no way to enforce. Asking the PROVIDER
    /// rather than the config is deliberate — a deployment configured
    /// `FLUIDBOX_NETWORK_ENFORCER=auto` on a cluster without Cilium, or
    /// `=cilium` against the Docker provider, would otherwise admit the grant
    /// at creation and only discover the truth at provision time.
    fn network_enforcer(&self) -> &dyn NetworkPolicyProvider {
        &NoNetworkEnforcer
    }
    /// Tear down the datapath objects for one run's grant, by run id.
    ///
    /// Separate from `NetworkPolicyProvider::revoke` because callers that need
    /// this — the expired-grant sweep, forced wind-down — hold a session id and
    /// no grant. Idempotent: a run with nothing programmed is success.
    async fn revoke_network_policy(&self, _run_id: Uuid) -> Result<(), ProviderError> {
        Ok(())
    }
    fn runtime_name(&self) -> &'static str;
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("provider error: {0}")]
    Other(String),
    /// The substrate refused for CAPACITY reasons (a namespace quota, an
    /// apiserver throttle): the run is healthy, the world is full. Every
    /// reference controller treats this as retryable pressure rather than a
    /// workload failure, so the orchestrator re-parks the run with backoff
    /// instead of failing it (run admission design 2026-08-23, section 7.4).
    ///
    /// `detail` is the VERBATIM substrate message: it rides `status_reason`
    /// into the ledger's `StatusChanged` event, so an operator reading the
    /// timeline sees the exact blocker ("exceeded quota: fluidbox-sandboxes,
    /// limited: pods=20") rather than a paraphrase.
    ///
    /// `kind` is the same fact made MACHINE-readable — see [`CapacityKind`] for
    /// why the distinction is carried as a type rather than re-derived from
    /// `detail` downstream.
    ///
    /// Classification is deliberately NARROW — an RBAC 403 and an
    /// admission-webhook 403 look similar and are NOT capacity; bouncing on
    /// them would retry against a wall until the attempt cap. Everything a
    /// provider does not positively recognize stays `Other`, i.e. terminal.
    #[error("provider capacity denied ({kind}): {detail}")]
    CapacityDenied { kind: CapacityKind, detail: String },
}

/// WHY the substrate refused, for the one consumer that needs to tell the two
/// apart: the operator metric (`fluidbox_queue_requeues_total{reason}`, design
/// section 13's `reason=quota|throttle`). The two have OPPOSITE remedies —
/// a quota rejection means "raise the tier or lower the run cap", a throttle
/// means "wait, this clears itself" — so a single merged label sends an
/// operator to adjust a quota that is not firing.
///
/// It is a TYPE, not a substring test on `detail`, because the alternative is
/// the control plane learning to read Kubernetes strings: provider-specific
/// knowledge stays behind the provider boundary (the same rule that keeps
/// provider names out of `events.rs` and `run_service.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapacityKind {
    /// A configured admission ceiling is full — a namespace `ResourceQuota`.
    /// Sustained non-zero is an operator action item.
    Quota,
    /// The substrate's own control plane is shedding load — an apiserver 429.
    /// Expected under burst and self-clearing; not a quota signal.
    Throttle,
}

impl CapacityKind {
    /// The metric label. Fixed strings, so the counter's label set stays the
    /// bounded one the registry's cardinality doctrine requires.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Quota => "quota",
            Self::Throttle => "throttle",
        }
    }
}

impl std::fmt::Display for CapacityKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// NOTE: there is deliberately no `Harness` trait. A harness is a runner
// image implementing the HTTP runner contract (permission/events/heartbeat/
// result + env contract + canonical tool vocabulary); the server-side
// remainder (id validation, image/model defaults, env extras) is a plain
// match in `fluidbox-server/src/harness.rs`.
