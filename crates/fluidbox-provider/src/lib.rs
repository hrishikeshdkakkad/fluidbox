//! fluidbox-provider — the Docker ExecutionProvider (M1), the reference
//! trait-v2 implementation and permanently-supported default backend.
//!
//! Sandboxes are plain containers, labelled so a boot-time sweep can reap
//! orphans — and labelled with a SCOPE, so the sweep of one control plane never
//! judges the sandboxes of another (see [`SCOPE_ENV`]). The `SandboxHandle`
//! persisted to the DB carries only the container id + network name, so the
//! control plane can reattach after a restart. Workspace materialization is
//! done control-plane-side (see `fluidbox_workspace`); the container only ever
//! sees a copy bind-mounted at /workspace. Diff collection runs against the
//! PRISTINE baseline via the shared `fluidbox-workspace` engine — never against
//! the agent's `.git`.

pub mod endpoint;

/// The queue/lifecycle test double (design 2026-08-23 §12). Feature-gated so a
/// release build cannot select it — see [`null`] for why that matters.
#[cfg(feature = "test-provider")]
pub mod null;
#[cfg(feature = "test-provider")]
pub use null::NullProvider;

use async_trait::async_trait;
use bollard::models::{ContainerCreateBody, HostConfig, NetworkCreateRequest};
use bollard::query_parameters::{
    CreateContainerOptionsBuilder, InspectContainerOptions, ListContainersOptionsBuilder,
    RemoveContainerOptionsBuilder,
};
use bollard::Docker;
use fluidbox_core::traits::{
    CollectContext, CollectedArtifact, CollectedArtifacts, ExecutionProvider, NetworkMode,
    ProviderError, SandboxHandle, SandboxSpec, SandboxStatus,
};
use fluidbox_workspace::collect::{collect_diff, CollectionOutcome, DiffCaps};
use std::collections::HashMap;
use std::path::PathBuf;
use uuid::Uuid;

/// Re-export so existing call sites (`fluidbox_provider::workspace::…`) keep
/// working; the implementation now lives in the shared crate.
pub use fluidbox_workspace as workspace;

const SESSION_LABEL: &str = "fluidbox.session";
const MANAGED_LABEL: &str = "fluidbox.managed";

/// Names this deployment's sandbox scope — the VALUE of the `fluidbox.managed`
/// label on every container it creates, and the only value `list_managed`
/// asks the daemon for.
///
/// Why it exists: the reaper (`workers.rs`) terminates any managed sandbox
/// whose session is not in ITS database. That judgement is only sound for
/// sandboxes this deployment created. Two control planes on one Docker daemon
/// with different databases — `just demo` beside `just dev`, any hermetic e2e
/// beside either — each saw the other's containers, found no session row, and
/// reaped them within one 60 s reconcile tick. A scope makes "mine" a fact the
/// daemon can filter on instead of something inferred from a failed lookup.
///
/// Why an explicit name rather than something derived from the database: the
/// identity has to outlive the database. `Missing session ⇒ orphan` exists to
/// clean up after a database that was reset or restored, and an id derived
/// from the database changes at exactly that moment — hiding the strays the
/// rule exists to reap. One scope per DATABASE is the operator's contract:
/// replicas sharing a database share a scope, anything else gets its own.
pub const SCOPE_ENV: &str = "FLUIDBOX_SANDBOX_SCOPE";

/// The scope of a deployment that configures none. It is also, deliberately,
/// the value every sandbox carried before scopes existed (`fluidbox.managed=1`),
/// so an unconfigured deployment stamps and filters byte-for-byte as it always
/// did and an upgrade orphans nothing.
const DEFAULT_SCOPE: &str = "1";

/// Longest accepted scope — a DNS label's length, so the same name is usable
/// anywhere else a deployment needs one.
const MAX_SCOPE_LEN: usize = 63;

/// Resolve a configured scope. Unset or blank means [`DEFAULT_SCOPE`].
///
/// A malformed value is an ERROR, never a fallback: falling back would put the
/// control plane back in the shared default scope without saying so, which is
/// the exact failure the knob exists to prevent. The alphabet is the subset
/// that needs no quoting in a Docker `label=key=value` filter or a shell line.
fn parse_scope(raw: Option<&str>) -> Result<String, String> {
    let scope = raw.map(str::trim).unwrap_or_default();
    if scope.is_empty() {
        return Ok(DEFAULT_SCOPE.to_string());
    }
    let well_formed = scope.len() <= MAX_SCOPE_LEN
        && scope
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if !well_formed {
        return Err(format!(
            "{SCOPE_ENV}='{scope}' is not a valid sandbox scope: use 1-{MAX_SCOPE_LEN} characters \
             from [A-Za-z0-9._-]"
        ));
    }
    Ok(scope.to_string())
}

/// The labels stamped on a sandbox at creation.
fn sandbox_labels(scope: &str, session_id: Uuid) -> HashMap<String, String> {
    HashMap::from([
        (SESSION_LABEL.to_string(), session_id.to_string()),
        (MANAGED_LABEL.to_string(), scope.to_string()),
    ])
}

/// The daemon-side list filter. Docker matches `label=key=value` EXACTLY, so
/// the daemon returns this scope's containers and no other scope's.
fn managed_filter(scope: &str) -> String {
    format!("{MANAGED_LABEL}={scope}")
}

/// The session a listed container belongs to — `None` unless the container is
/// in `scope` and names a parseable session.
///
/// The scope is re-checked here although the daemon already filtered on it: an
/// entry in `list_managed`'s result is a licence to terminate, so ownership is
/// decided from the labels in hand rather than trusted to how a daemon (or a
/// Docker-compatible one) happens to interpret a filter.
fn owned_session(labels: &HashMap<String, String>, scope: &str) -> Option<Uuid> {
    if labels.get(MANAGED_LABEL).map(String::as_str) != Some(scope) {
        return None;
    }
    labels
        .get(SESSION_LABEL)
        .and_then(|s| Uuid::parse_str(s).ok())
}

pub struct DockerProvider {
    docker: Docker,
    /// This deployment's sandbox scope (see [`SCOPE_ENV`]).
    scope: String,
    /// `<data_dir>/workspaces` root, so `collect_artifacts` can find each
    /// session's pristine baseline + worktree (Docker's collection transport
    /// is the host dir, not `pods/exec`).
    data_dir: PathBuf,
    /// Which daemon this client was pointed at, and why — kept so an
    /// unreachable daemon can be reported by NAME instead of as a bare
    /// transport error.
    endpoint: endpoint::Endpoint,
}

impl DockerProvider {
    /// Connect to the local daemon in the scope named by [`SCOPE_ENV`].
    pub fn connect(data_dir: PathBuf) -> anyhow::Result<Self> {
        Self::connect_to(data_dir, endpoint::resolve_from_env())
    }

    /// An explicit host is authoritative. A local-only connection would
    /// silently ignore a TCP address and operate on a different daemon.
    fn connect_to(data_dir: PathBuf, endpoint: endpoint::Endpoint) -> anyhow::Result<Self> {
        let scope =
            parse_scope(std::env::var(SCOPE_ENV).ok().as_deref()).map_err(anyhow::Error::msg)?;
        // Silent on the default so an unconfigured boot logs what it always did.
        if scope != DEFAULT_SCOPE {
            tracing::info!(
                provider = "docker",
                scope = %scope,
                "sandboxes are scoped: this control plane lists and reaps only its own"
            );
        }
        let docker = match &endpoint.source {
            endpoint::Source::EnvHost(host) => {
                explicit_client(host, std::env::var_os("DOCKER_TLS_VERIFY").is_some())?
            }
            endpoint::Source::Context { host, .. } => match Docker::connect_with_host(host) {
                Ok(docker) => docker,
                Err(e) => {
                    // A context can name a transport this build cannot speak
                    // (ssh://, a TLS endpoint). Falling back keeps the old
                    // behavior for that machine rather than refusing to boot.
                    tracing::warn!(
                        provider = "docker",
                        endpoint = %endpoint.describe(),
                        error = %e,
                        "the active docker context names an endpoint this client cannot use; \
                         falling back to the default socket (set DOCKER_HOST to override)"
                    );
                    Docker::connect_with_local_defaults()?
                }
            },
            _ => Docker::connect_with_local_defaults()?,
        };
        if let endpoint::Source::ContextUnreadable { name } = &endpoint.source {
            tracing::warn!(
                provider = "docker",
                context = %name,
                "a docker context is active but its metadata could not be read; \
                 using the default socket (set DOCKER_HOST to override)"
            );
        }
        tracing::info!(
            provider = "docker",
            endpoint = %endpoint.describe(),
            "docker endpoint resolved"
        );
        Ok(Self {
            docker,
            scope,
            data_dir,
            endpoint,
        })
    }

    pub async fn ping(&self) -> anyhow::Result<()> {
        self.docker.ping().await?;
        Ok(())
    }

    /// Turn a daemon error into one an operator can act on. A transport-level
    /// failure reads `Error in the hyper legacy client: client error (Connect)`,
    /// which names neither the daemon nor the fix; everything else passes
    /// through unchanged.
    fn daemon_err(&self, op: &str, e: impl std::fmt::Display) -> ProviderError {
        ProviderError::Other(explain_daemon_error(op, &e.to_string(), &self.endpoint))
    }

    async fn ensure_network(
        &self,
        name: &str,
        internal: bool,
    ) -> Result<Option<String>, ProviderError> {
        // Only a fresh creation gives us an ID we own and may roll back.
        let req = NetworkCreateRequest {
            name: name.to_string(),
            driver: Some("bridge".to_string()),
            internal: Some(internal),
            attachable: Some(true),
            ..Default::default()
        };
        match self.docker.create_network(req).await {
            Ok(network) => Ok(Some(network.id)),
            Err(e) if e.to_string().contains("already exists") => Ok(None),
            Err(e) => Err(self.daemon_err("create_network", e)),
        }
    }

    async fn rollback_provision(&self, container: Option<&str>, network: Option<&str>) {
        // There is no persisted handle yet for the normal reaper. Preserve
        // the original provisioning diagnostic even if cleanup also fails.
        if let Some(id) = container {
            let opts = RemoveContainerOptionsBuilder::new()
                .force(true)
                .v(true)
                .build();
            if let Err(error) =
                rollback_delete(|| self.docker.remove_container(id, Some(opts.clone()))).await
            {
                tracing::warn!(sandbox = id, %error, "failed to roll back sandbox container");
            }
        }
        if let Some(id) = network {
            if let Err(error) = rollback_delete(|| self.docker.remove_network(id)).await {
                tracing::warn!(network = id, %error, "failed to roll back sandbox network");
            }
        }
    }
}

/// Rollback runs before any sandbox handle has been saved. Retry a daemon
/// 5xx once by immutable ID. A missing resource already satisfies cleanup.
async fn rollback_delete<F>(mut delete: impl FnMut() -> F) -> Result<(), bollard::errors::Error>
where
    F: std::future::Future<Output = Result<(), bollard::errors::Error>>,
{
    use bollard::errors::Error::DockerResponseServerError;
    let mut retried = false;
    loop {
        match delete().await {
            Err(DockerResponseServerError {
                status_code: 404, ..
            }) => return Ok(()),
            Err(DockerResponseServerError {
                status_code: 500..=599,
                ..
            }) if !retried => {
                retried = true;
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            result => return result,
        }
    }
}

// This build uses bollard's HTTP and pipe transports. Never downgrade a
// request for verified TLS to plaintext when selecting an explicit TCP host.
fn explicit_client(host: &str, verify_tls: bool) -> anyhow::Result<Docker> {
    if verify_tls && (host.starts_with("tcp://") || host.starts_with("http://")) {
        anyhow::bail!("DOCKER_TLS_VERIFY requires TLS support. Use a local Docker socket or a TLS-enabled build.");
    }
    Ok(Docker::connect_with_host(host)?)
}

fn map_err(e: impl std::fmt::Display) -> ProviderError {
    ProviderError::Other(e.to_string())
}

/// Whether a bollard/hyper error is "nothing answered on that socket" rather
/// than the daemon refusing a request. Matched on the rendered text because
/// that is all `bollard::errors::Error` exposes for the hyper-util legacy
/// client — the test below pins the exact strings observed.
fn is_unreachable(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    m.contains("client error (connect)")
        || m.contains("connection refused")
        || m.contains("no such file or directory")
        || m.contains("socket not found")
}

/// The message for a failed daemon call: `<op>: <error>`, plus — only when the
/// daemon was unreachable — which endpoint was tried and how to fix it.
fn explain_daemon_error(op: &str, message: &str, endpoint: &endpoint::Endpoint) -> String {
    if is_unreachable(message) {
        format!(
            "{op}: cannot reach the Docker daemon at {} — {message}. Start Docker \
             (Docker Desktop, OrbStack, or `colima start`), or set DOCKER_HOST to a \
             running daemon, then restart the control plane",
            endpoint.describe()
        )
    } else {
        format!("{op}: {message}")
    }
}

#[async_trait]
impl ExecutionProvider for DockerProvider {
    async fn provision(&self, spec: &SandboxSpec) -> Result<SandboxHandle, ProviderError> {
        // Provisioning is the step a stuck run is usually stuck IN, and until now
        // it was silent: a run sitting in `provisioning` gave an operator no way
        // to tell "pulling a 1.4 GB image", "the daemon is unreachable" and "the
        // network could not be created" apart without attaching to Docker by
        // hand. One record at entry, one at each outcome.
        let sw = fluidbox_obs::Stopwatch::start();
        tracing::debug!(
            session_id = %spec.session_id,
            provider = "docker",
            image = %spec.image,
            network_mode = ?spec.network,
            "provisioning a sandbox"
        );
        // Docker enforces `offline` ONLY, and only under `Hardened` (a
        // per-session internal bridge with no route out). It has no L3/L4
        // target enforcement, so a grant above offline is REFUSED here rather
        // than run unenforced — the same fail-closed answer the create-time
        // gate gives, repeated at the last moment before a container exists in
        // case a deployment was misconfigured into reaching this point.
        if let Some(g) = &spec.network_grant {
            if g.grant.grants_egress() {
                return Err(ProviderError::Other(format!(
                    "the Docker provider cannot enforce a '{}' network grant — it has no                      target-level egress enforcement. Use the Kubernetes provider with a                      network enforcer, or run this agent offline.",
                    g.grant.mode.as_str()
                )));
            }
        }

        let name = format!("fluidbox-{}", spec.session_id);
        let net_name = format!("fluidbox-net-{}", spec.session_id);

        let internal = matches!(spec.network, NetworkMode::Hardened);
        let owned_network = self.ensure_network(&net_name, internal).await?;

        // Flat env, one container, one uid — unchanged by the Gap 10 audience
        // split. The runner env already carries the control/tool/llm tokens
        // under their own vars, and that is ALL this container gets.
        //
        // The WORKSPACE token is deliberately NOT here. Docker is a HostDir
        // transport: it bind-mounts /workspace, so no archive is ever packed
        // (`orchestrator::run` skips `pack_and_store_archive`), the workspace
        // route would 404 for these sessions, there is no init container, and
        // nothing in either runner image reads `FLUIDBOX_WORKSPACE_TOKEN`. The
        // token bought this container exactly nothing, so it does not get one —
        // the same rule the k8s provider enforces structurally (workspace token
        // to the init container ONLY), applied here by omission.
        //
        // Docker still does NOT get k8s's per-audience process isolation:
        // `HostDev` is explicitly NEVER a hosted security boundary (design
        // :834) — one process, one uid, one env. The audience split buys real
        // blast-radius reduction here anyway (a leaked llm/tool token cannot
        // post /result or forge /events); true per-audience process isolation
        // is a hardened-provider property only.
        let env: Vec<String> = spec.env.iter().map(|(k, v)| format!("{k}={v}")).collect();

        let labels = sandbox_labels(&self.scope, spec.session_id);

        let mut binds = Vec::new();
        if let Some(dir) = &spec.workspace_host_dir {
            binds.push(format!("{dir}:/workspace:rw"));
        }

        // host-dev mode needs host.docker.internal to reach the control
        // plane; hardened mode attaches the control plane to the bridge
        // instead (that wiring lands with the hardened-compose path).
        let extra_hosts = match spec.network {
            NetworkMode::HostDev => Some(vec!["host.docker.internal:host-gateway".to_string()]),
            NetworkMode::Hardened => None,
        };

        let host_config = HostConfig {
            binds: if binds.is_empty() { None } else { Some(binds) },
            network_mode: Some(net_name.clone()),
            auto_remove: Some(false), // we reap explicitly so we can collect the diff
            extra_hosts,
            memory: Some(2 * 1024 * 1024 * 1024),
            pids_limit: Some(512),
            cap_drop: Some(vec!["ALL".to_string()]),
            security_opt: Some(vec!["no-new-privileges".to_string()]),
            ..Default::default()
        };

        let body = ContainerCreateBody {
            image: Some(spec.image.clone()),
            env: Some(env),
            labels: Some(labels),
            working_dir: Some("/workspace".to_string()),
            host_config: Some(host_config),
            ..Default::default()
        };

        let opts = CreateContainerOptionsBuilder::new().name(&name).build();
        let created = match self.docker.create_container(Some(opts), body).await {
            Ok(created) => created,
            Err(error) => {
                self.rollback_provision(None, owned_network.as_deref())
                    .await;
                return Err(map_err(error));
            }
        };
        if let Err(error) = self
            .docker
            .start_container(
                &created.id,
                None::<bollard::query_parameters::StartContainerOptions>,
            )
            .await
        {
            self.rollback_provision(Some(&created.id), owned_network.as_deref())
                .await;
            return Err(map_err(error));
        }

        // Gap 6 (Phase F) — DELIBERATELY NO `workload_addrs` HERE. Read this before
        // adding one: `create_container` does not return an address, so recording
        // one would cost an extra `inspect_container` round trip on the
        // provisioning path, and the value would then be wrong for the deployment
        // this provider actually serves. Docker Desktop (macOS/Windows) reaches the
        // host through a VM gateway, so EVERY container's traffic arrives at the
        // control plane from ONE shared NAT address: recording per-container IPs
        // there would produce a binding that is simultaneously false (the peer
        // never matches) and useless (the addresses that would match are shared by
        // all sandboxes). A Linux bridge network does preserve the container IP —
        // if that case is ever worth supporting, inspect the container AFTER start
        // and gate the capture on the daemon platform, rather than assuming.
        //
        // Consequence, stated plainly: a Docker-provider run is UNBINDABLE. The
        // control plane counts it as such and admits it (`auth.rs::workload_verdict`),
        // which is exactly today's posture — no worse, and now visible.
        tracing::info!(
            session_id = %spec.session_id,
            provider = "docker",
            sandbox = %created.id,
            duration_ms = sw.ms_f64(),
            "sandbox provisioned"
        );
        Ok(SandboxHandle {
            runtime: "docker".to_string(),
            external_id: created.id,
            attrs: serde_json::json!({ "network": net_name, "name": name }),
        })
    }

    async fn state(&self, handle: &SandboxHandle) -> Result<SandboxStatus, ProviderError> {
        match self
            .docker
            .inspect_container(&handle.external_id, None::<InspectContainerOptions>)
            .await
        {
            Ok(info) => {
                let st = info.state.unwrap_or_default();
                if st.running.unwrap_or(false) {
                    Ok(SandboxStatus::Running)
                } else {
                    Ok(SandboxStatus::Terminated {
                        exit_code: st.exit_code,
                        reason: st.error.filter(|e| !e.is_empty()),
                    })
                }
            }
            Err(e) if e.to_string().contains("No such container") => Ok(SandboxStatus::Unknown {
                reason: Some("no such container".into()),
            }),
            Err(e) => Err(map_err(e)),
        }
    }

    async fn wait_for_exit(&self, handle: &SandboxHandle) -> bool {
        use futures::StreamExt;
        // Docker's default "not-running" also covers an exit between inspect
        // and wait. Bollard represents a nonzero exit as a wait error.
        matches!(
            self.docker
                .wait_container(&handle.external_id, None)
                .next()
                .await,
            Some(Ok(_) | Err(bollard::errors::Error::DockerContainerWaitError { .. }))
        )
    }

    async fn collect_artifacts(
        &self,
        _handle: Option<&SandboxHandle>,
        ctx: &CollectContext,
    ) -> Result<CollectedArtifacts, ProviderError> {
        // Docker's transport is the host workspace dir; the collection engine
        // (pristine baseline + scrubbed git) is shared with every provider.
        // Runs in a blocking pool: git subprocess + fs I/O.
        let root = fluidbox_workspace::session_workspace_root(&self.data_dir, ctx.session_id);
        let base = ctx.base_commit.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            collect_diff(&root, base.as_deref(), &DiffCaps::default())
        })
        .await
        .map_err(|e| ProviderError::Other(format!("collection task panicked: {e}")))?;

        Ok(match outcome {
            CollectionOutcome::Diff(d) => CollectedArtifacts::Collected(vec![CollectedArtifact {
                kind: "diff".into(),
                name: "changes.patch".into(),
                content: d.patch,
                content_type: "text/x-diff".into(),
                truncated: d.truncated,
                sha256: d.sha256,
                bytes: d.bytes,
            }]),
            CollectionOutcome::Missing { reason } => CollectedArtifacts::Missing { reason },
        })
    }

    async fn terminate(&self, handle: &SandboxHandle) -> Result<(), ProviderError> {
        let opts = RemoveContainerOptionsBuilder::new()
            .force(true)
            .v(true)
            .build();
        match self
            .docker
            .remove_container(&handle.external_id, Some(opts))
            .await
        {
            Ok(_) => {}
            Err(e) if e.to_string().contains("No such container") => {}
            Err(e) => return Err(map_err(e)),
        }
        if let Some(net) = handle.attrs.get("network").and_then(|v| v.as_str()) {
            // Best-effort by design (a network with another attachment refuses
            // removal), but silently best-effort meant a leaked per-session
            // bridge left no trace at all.
            if let Err(e) = self.docker.remove_network(net).await {
                tracing::debug!(
                    provider = "docker",
                    network = %net,
                    error = %e,
                    "removing the sandbox network failed (best-effort)"
                );
            }
        }
        tracing::info!(
            provider = "docker",
            sandbox = %handle.external_id,
            "sandbox terminated"
        );
        Ok(())
    }

    async fn list_managed(&self) -> Result<Vec<(Uuid, SandboxHandle)>, ProviderError> {
        let mut filters: HashMap<String, Vec<String>> = HashMap::new();
        filters.insert("label".to_string(), vec![managed_filter(&self.scope)]);
        let opts = ListContainersOptionsBuilder::new()
            .all(true)
            .filters(&filters)
            .build();
        let containers = self
            .docker
            .list_containers(Some(opts))
            .await
            .map_err(map_err)?;
        let mut out = Vec::new();
        for c in containers {
            let Some(sid) = owned_session(&c.labels.unwrap_or_default(), &self.scope) else {
                continue;
            };
            // A sandbox may have unrelated secondary attachments. Only its
            // own named bridge is eligible for removal during orphan cleanup.
            let expected = format!("fluidbox-net-{sid}");
            let net = c
                .network_settings
                .and_then(|ns| ns.networks)
                .and_then(|m| m.contains_key(&expected).then_some(expected));
            out.push((
                sid,
                SandboxHandle {
                    runtime: "docker".to_string(),
                    external_id: c.id.unwrap_or_default(),
                    attrs: serde_json::json!({ "network": net }),
                },
            ));
        }
        Ok(out)
    }

    async fn healthcheck(&self) -> Result<(), ProviderError> {
        self.docker
            .ping()
            .await
            .map(|_| ())
            .map_err(|e| self.daemon_err("ping", e))
    }

    fn runtime_name(&self) -> &'static str {
        "docker"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn colima() -> endpoint::Endpoint {
        endpoint::Endpoint {
            source: endpoint::Source::Context {
                name: "colima".into(),
                host: "unix:///Users/dev/.colima/default/docker.sock".into(),
            },
        }
    }

    #[test]
    fn an_unreachable_daemon_is_reported_with_its_endpoint_and_the_fix() {
        // The exact text bollard 0.21 renders when nothing listens on the
        // socket — captured from a real run against a stopped daemon.
        let raw = "Error in the hyper legacy client: client error (Connect)";
        let msg = explain_daemon_error("create_network", raw, &colima());
        assert!(msg.starts_with("create_network: cannot reach the Docker daemon at "));
        assert!(msg.contains("docker context 'colima'"), "{msg}");
        assert!(msg.contains(raw), "the original error must survive: {msg}");
        assert!(msg.contains("DOCKER_HOST"), "{msg}");
    }

    #[test]
    fn a_daemon_refusal_passes_through_without_the_reachability_hint() {
        // The daemon answered: telling the operator to "start Docker" here
        // would send them to fix the one thing that is working.
        let raw = "Docker responded with status code 404: No such image: missing:dev";
        let msg = explain_daemon_error("create_container", raw, &colima());
        assert_eq!(msg, format!("create_container: {raw}"));
    }

    #[test]
    fn unreachable_detection_covers_the_observed_transport_errors() {
        for raw in [
            "Error in the hyper legacy client: client error (Connect)",
            "error trying to connect: Connection refused (os error 61)",
            "Socket not found: /var/run/docker.sock",
            "No such file or directory (os error 2)",
        ] {
            assert!(is_unreachable(raw), "{raw}");
        }
        assert!(!is_unreachable(
            "Docker responded with status code 409: Conflict"
        ));
    }

    fn sid() -> Uuid {
        Uuid::parse_str("0193a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b").unwrap()
    }

    /// The compatibility contract, pinned: a deployment that configures no
    /// scope stamps and filters exactly what every release before scopes did.
    /// If this changes, an upgrade stops seeing the sandboxes it already runs.
    #[test]
    fn an_unconfigured_deployment_is_byte_identical_to_the_pre_scope_labels() {
        for unset in [None, Some(""), Some("   ")] {
            assert_eq!(parse_scope(unset).unwrap(), "1", "{unset:?}");
        }
        let scope = parse_scope(None).unwrap();
        assert_eq!(managed_filter(&scope), "fluidbox.managed=1");
        assert_eq!(
            sandbox_labels(&scope, sid()),
            HashMap::from([
                ("fluidbox.managed".to_string(), "1".to_string()),
                ("fluidbox.session".to_string(), sid().to_string()),
            ])
        );
    }

    /// The bug this exists for: a second control plane must not be handed the
    /// first one's sandbox — in either direction, including the default scope.
    #[test]
    fn a_sandbox_is_owned_by_its_own_scope_and_no_other() {
        let demo = sandbox_labels("demo", sid());
        let dev = sandbox_labels(DEFAULT_SCOPE, sid());

        assert_eq!(owned_session(&demo, "demo"), Some(sid()));
        assert_eq!(owned_session(&dev, DEFAULT_SCOPE), Some(sid()));

        assert_eq!(
            owned_session(&demo, DEFAULT_SCOPE),
            None,
            "default plane, scoped sandbox"
        );
        assert_eq!(
            owned_session(&dev, "demo"),
            None,
            "scoped plane, default sandbox"
        );
        assert_eq!(
            owned_session(&demo, "queue-live"),
            None,
            "two scoped planes"
        );

        // Exact, not prefix or case-folded: `dev` must not own `dev2`'s sandboxes.
        for near in ["dem", "demo2", "Demo", "demo ", ""] {
            assert_eq!(owned_session(&demo, near), None, "{near:?}");
        }
        // And each scope asks the daemon for a different thing.
        assert_ne!(managed_filter("demo"), managed_filter(DEFAULT_SCOPE));
        assert_eq!(managed_filter("demo"), "fluidbox.managed=demo");
    }

    /// `list_managed`'s result is a licence to terminate, so anything that is
    /// not provably this scope's sandbox is not listed at all.
    #[test]
    fn a_container_that_is_not_provably_ours_is_never_listed() {
        // No managed label: somebody else's container that merely has a session label.
        let foreign = HashMap::from([(SESSION_LABEL.to_string(), sid().to_string())]);
        assert_eq!(owned_session(&foreign, DEFAULT_SCOPE), None);
        // Ours, but the session label is missing or is not a session id.
        let mut ours = sandbox_labels("demo", sid());
        ours.insert(SESSION_LABEL.to_string(), "not-a-uuid".to_string());
        assert_eq!(owned_session(&ours, "demo"), None);
        ours.remove(SESSION_LABEL);
        assert_eq!(owned_session(&ours, "demo"), None);
        assert_eq!(owned_session(&HashMap::new(), DEFAULT_SCOPE), None);
    }

    #[test]
    fn a_configured_scope_is_taken_verbatim() {
        for ok in [
            "demo",
            "queue-live",
            "dev_2",
            "a.b",
            "1",
            "A",
            &"x".repeat(MAX_SCOPE_LEN),
        ] {
            assert_eq!(parse_scope(Some(ok)).unwrap(), ok);
        }
        assert_eq!(
            parse_scope(Some("  demo\n")).unwrap(),
            "demo",
            "surrounding whitespace"
        );
    }

    /// A malformed scope must stop the boot. Falling back to the default would
    /// silently rejoin the shared scope — the failure the knob exists to prevent.
    #[test]
    fn a_malformed_scope_is_refused_not_defaulted() {
        let too_long = "x".repeat(MAX_SCOPE_LEN + 1);
        for bad in [
            "a b", "a=b", "a,b", "a/b", "dév", "a\"b", "$(id)", &too_long,
        ] {
            let err = parse_scope(Some(bad)).expect_err(bad);
            assert!(err.contains(SCOPE_ENV), "the error names the knob: {err}");
        }
    }

    /// The helpers above are only a guarantee if the two production paths use
    /// them. Pin that, so a hardcoded `=1` cannot quietly come back on one side
    /// (stamping a scope `list_managed` does not ask for orphans every sandbox).
    #[test]
    fn provision_and_list_managed_both_go_through_the_scope() {
        let src = include_str!("lib.rs");
        let prod = src.split("#[cfg(test)]").next().unwrap();
        assert!(prod.contains("sandbox_labels(&self.scope, spec.session_id)"));
        assert!(prod.contains("managed_filter(&self.scope)"));
        assert!(prod.contains("owned_session(&c.labels.unwrap_or_default(), &self.scope)"));
        assert_eq!(
            prod.matches("MANAGED_LABEL").count(),
            // the const, `sandbox_labels`, `managed_filter`, `owned_session`
            4,
            "the managed label is written or read somewhere that bypasses the scope"
        );
    }
}

#[cfg(test)]
mod provision_tests;
