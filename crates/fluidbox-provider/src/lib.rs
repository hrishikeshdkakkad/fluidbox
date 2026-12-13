//! fluidbox-provider — the Docker ExecutionProvider (M1), the reference
//! trait-v2 implementation and permanently-supported default backend.
//!
//! Sandboxes are plain containers, labelled so a boot-time sweep can reap
//! orphans. The `SandboxHandle` persisted to the DB carries only the
//! container id + network name, so the control plane can reattach after a
//! restart. Workspace materialization is done control-plane-side (see
//! `fluidbox_workspace`); the container only ever sees a copy bind-mounted at
//! /workspace. Diff collection runs against the PRISTINE baseline via the
//! shared `fluidbox-workspace` engine — never against the agent's `.git`.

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
mod worker;
use fluidbox_core::traits::{OutputStream, Representation};
use futures::StreamExt;
use sha2::Digest;
use std::collections::HashMap;
use std::path::PathBuf;
use uuid::Uuid;

/// Re-export so existing call sites (`fluidbox_provider::workspace::…`) keep
/// working; the implementation now lives in the shared crate.
pub use fluidbox_workspace as workspace;

const SESSION_LABEL: &str = "fluidbox.session";
const MANAGED_LABEL: &str = "fluidbox.managed";

pub struct DockerProvider {
    docker: Docker,
    /// `<data_dir>/workspaces` root, so `collect_artifacts` can find each
    /// session's pristine baseline + worktree (Docker's collection transport
    /// is the host dir, not `pods/exec`).
    data_dir: PathBuf,
}

impl DockerProvider {
    pub fn connect(data_dir: PathBuf) -> anyhow::Result<Self> {
        let docker = Docker::connect_with_local_defaults()?;
        Ok(Self { docker, data_dir })
    }

    pub async fn ping(&self) -> anyhow::Result<()> {
        self.docker.ping().await?;
        Ok(())
    }

    // Multiple independent dev stacks can share one daemon. The old
    // global "managed=1" sweep could delete a different stack's source
    // between checkpoints. The canonical data root survives restarts.
    fn owner(&self) -> String {
        use std::os::unix::ffi::OsStrExt;
        hex::encode(sha2::Sha256::digest(self.data_dir.as_os_str().as_bytes()))
    }

    async fn ensure_network(&self, name: &str, internal: bool) -> Result<(), ProviderError> {
        // Idempotent: ignore "already exists".
        let req = NetworkCreateRequest {
            name: name.to_string(),
            driver: Some("bridge".to_string()),
            internal: Some(internal),
            attachable: Some(true),
            ..Default::default()
        };
        match self.docker.create_network(req).await {
            Ok(_) => Ok(()),
            Err(e) if e.to_string().contains("already exists") => Ok(()),
            Err(e) => Err(ProviderError::Other(format!("create_network: {e}"))),
        }
    }
}

fn map_err(e: impl std::fmt::Display) -> ProviderError {
    ProviderError::Other(e.to_string())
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

        if spec.workspace_host_dir.is_some() {
            self.record_start(spec.session_id).await?;
        }
        let name = format!("fluidbox-{}", spec.session_id);
        let net_name = format!("fluidbox-net-{}", spec.session_id);

        let internal = matches!(spec.network, NetworkMode::Hardened);
        self.ensure_network(&net_name, internal).await?;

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

        let mut labels = HashMap::new();
        labels.insert(SESSION_LABEL.to_string(), spec.session_id.to_string());
        labels.insert(MANAGED_LABEL.to_string(), self.owner());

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
        let created = self
            .docker
            .create_container(Some(opts), body)
            .await
            .map_err(map_err)?;

        self.docker
            .start_container(
                &created.id,
                None::<bollard::query_parameters::StartContainerOptions>,
            )
            .await
            .map_err(map_err)?;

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

    async fn output_stream(
        &self,
        handle: &SandboxHandle,
        ctx: &CollectContext,
        view: Representation,
        skip: u64,
    ) -> Result<OutputStream, ProviderError> {
        self.verify_exit(handle, ctx.session_id).await?;
        self.worker(
            ctx.session_id,
            view.command(),
            skip,
            ctx.base_commit.clone(),
        )
        .await
    }

    async fn collect_artifacts(
        &self,
        handle: Option<&SandboxHandle>,
        ctx: &CollectContext,
    ) -> Result<CollectedArtifacts, ProviderError> {
        let Some(handle) = handle else {
            return Ok(CollectedArtifacts::Missing {
                reason: "no_verified_runner".into(),
            });
        };
        self.verify_exit(handle, ctx.session_id).await?;
        let mut stream = self
            .worker(ctx.session_id, "review", 0, ctx.base_commit.clone())
            .await?;
        let mut patch = Vec::new();
        while let Some(chunk) = stream.next().await {
            let b = chunk?;
            if patch.len() + b.len() > fluidbox_workspace::DiffCaps::default().max_bytes + 128 {
                return Err(map_err("oversize legacy diff"));
            }
            patch.extend_from_slice(&b);
        }
        let text = String::from_utf8(patch).map_err(|_| map_err("non-text diff"))?;
        let (header, body) = text
            .split_once('\n')
            .ok_or_else(|| map_err("missing patch header"))?;
        let sha256 = format!(
            "sha256:{}",
            hex::encode(sha2::Sha256::digest(body.as_bytes()))
        );
        if header != format!("{} {sha256}", body.len()) || body.contains('\0') {
            return Err(map_err("invalid legacy patch"));
        }
        let content = body.to_owned();
        Ok(CollectedArtifacts::Collected(vec![CollectedArtifact {
            kind: "diff".into(),
            name: "changes.patch".into(),
            content_type: "text/x-diff".into(),
            truncated: false,
            sha256,
            bytes: content.len() as u64,
            content,
        }]))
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
        // Worker containers never masquerade as runners. A server crash
        // drops the attach pipe. Remove abandoned workers once they exit.
        let worker_opts = ListContainersOptionsBuilder::new()
            .all(true)
            .filters(&HashMap::from([
                (
                    "label".to_string(),
                    vec![format!("fluidbox.collector-owner={}", self.owner())],
                ),
                (
                    "status".to_string(),
                    vec![
                        "exited".to_string(),
                        "dead".to_string(),
                        "created".to_string(),
                    ],
                ),
            ]))
            .build();
        for worker in self
            .docker
            .list_containers(Some(worker_opts))
            .await
            .map_err(map_err)?
        {
            if worker
                .created
                .is_none_or(|ts| chrono::Utc::now().timestamp() - ts < 600)
            {
                continue;
            }
            if let Some(id) = worker.id {
                let opts = RemoveContainerOptionsBuilder::new().v(true).build();
                let _ = self.docker.remove_container(&id, Some(opts)).await;
            }
        }
        let mut filters: HashMap<String, Vec<String>> = HashMap::new();
        filters.insert("label".to_string(), vec![MANAGED_LABEL.to_string()]);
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
            let labels = c.labels.unwrap_or_default();
            let Some(sid) = labels
                .get(SESSION_LABEL)
                .and_then(|s| Uuid::parse_str(s).ok())
            else {
                continue;
            };
            let owner = labels.get(MANAGED_LABEL).map(String::as_str);
            if owner == Some("1") {
                // Legacy runners have no owner label. Only adopt mounts
                // rooted in our own workspace. Legacy mountless orphans
                // retain their original cleanup semantics.
                let expected = workspace::session_workspace_root(&self.data_dir, sid).join("repo");
                if c.mounts.iter().flatten().any(|m| {
                    m.destination.as_deref() == Some("/workspace")
                        && m.source.as_deref() != expected.to_str()
                }) {
                    continue;
                }
            } else if owner != Some(self.owner().as_str()) {
                continue;
            }
            let net = c
                .network_settings
                .and_then(|ns| ns.networks)
                .and_then(|m| m.into_keys().next())
                .unwrap_or_default();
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
        self.docker.ping().await.map(|_| ()).map_err(map_err)
    }

    fn runtime_name(&self) -> &'static str {
        "docker"
    }
}
