//! One short-lived container per operation. Attach before start and disable
//! Docker logging: arbitrary workspace bytes must never enter daemon logs.
use super::*;
use bollard::container::LogOutput;
use bollard::models::{HostConfigLogConfig, Mount, MountType};
use bollard::query_parameters::{AttachContainerOptionsBuilder, StartContainerOptions};
use tokio::io::AsyncWriteExt;

const WORKER: &str = "fluidbox.collector";

struct Worker(Docker, String);
impl Drop for Worker {
    fn drop(&mut self) {
        let docker = self.0.clone();
        let id = self.1.clone();
        tokio::spawn(async move {
            let opts = RemoveContainerOptionsBuilder::new()
                .force(true)
                .v(true)
                .build();
            let _ = docker.remove_container(&id, Some(opts)).await;
        });
    }
}

fn mount(path: PathBuf, target: &str) -> Mount {
    Mount {
        typ: Some(MountType::BIND),
        source: Some(path.display().to_string()),
        target: Some(target.into()),
        read_only: Some(true),
        ..Default::default()
    }
}

impl DockerProvider {
    pub(super) async fn verify_exit(
        &self,
        h: &SandboxHandle,
        sid: Uuid,
    ) -> Result<(), ProviderError> {
        let info = self
            .docker
            .inspect_container(&h.external_id, None::<InspectContainerOptions>)
            .await
            .map_err(map_err)?;
        let labels = info.config.and_then(|c| c.labels).unwrap_or_default();
        let state = info.state.unwrap_or_default();
        if h.runtime != "docker"
            || info.id.as_deref() != Some(&h.external_id)
            || labels.get(SESSION_LABEL) != Some(&sid.to_string())
            || !matches!(labels.get(MANAGED_LABEL).map(String::as_str),Some(v) if v=="1" || v==self.owner())
            || state.status != Some(bollard::models::ContainerStateStatusEnum::EXITED)
        {
            return Err(map_err("unverified runner exit"));
        }
        Ok(())
    }

    pub(super) async fn record_start(&self, sid: Uuid) -> Result<(), ProviderError> {
        let root = workspace::session_workspace_root(&self.data_dir, sid);
        let tmp = root.join("initial.tmp");
        let mut index =
            tokio::io::BufWriter::new(tokio::fs::File::create(&tmp).await.map_err(map_err)?);
        let mut stream = self.worker(sid, "index", 0, None).await?;
        while let Some(b) = stream.next().await {
            index.write_all(&b?).await.map_err(map_err)?
        }
        index.flush().await.map_err(map_err)?;
        index.get_ref().sync_all().await.map_err(map_err)?;
        tokio::fs::rename(tmp, root.join("initial"))
            .await
            .map_err(map_err)
    }

    pub(super) async fn worker(
        &self,
        sid: Uuid,
        command: &str,
        skip: u64,
        base: Option<String>,
    ) -> Result<OutputStream, ProviderError> {
        let root = workspace::session_workspace_root(&self.data_dir, sid);
        let mut mounts = vec![
            mount(root.join("repo"), "/workspace"),
            Mount {
                typ: Some(MountType::VOLUME),
                target: Some("/collector".into()),
                ..Default::default()
            },
        ];
        let mut env = Vec::new();
        if command == "capture" {
            mounts.push(mount(root.join("initial"), "/initial"));
            env.push("FLUIDBOX_INDEX=/initial".into());
        } else if command != "index" {
            mounts.push(mount(root.join(workspace::BASELINE_DIR), "/baseline"));
            env.push("FLUIDBOX_BASELINE=/baseline".into());
            if let Some(base) = base {
                env.push(format!("FLUIDBOX_BASE_COMMIT={base}"))
            }
        }
        let body = ContainerCreateBody {
            image: Some(
                std::env::var("FLUIDBOX_COLLECTOR_IMAGE")
                    .unwrap_or_else(|_| "fluidbox-workspaced:dev".into()),
            ),
            entrypoint: Some(vec!["/usr/local/bin/workspaced".into()]),
            cmd: Some(vec![command.into(), skip.to_string()]),
            env: Some(env),
            user: Some("10001:10001".into()),
            labels: Some(HashMap::from([
                (WORKER.into(), sid.to_string()),
                ("fluidbox.collector-owner".into(), self.owner()),
            ])),
            attach_stdout: Some(true),
            host_config: Some(HostConfig {
                mounts: Some(mounts),
                network_mode: Some("none".into()),
                readonly_rootfs: Some(true),
                log_config: Some(HostConfigLogConfig {
                    typ: Some("none".into()),
                    ..Default::default()
                }),
                memory: Some(512 * 1024 * 1024),
                pids_limit: Some(48),
                cap_drop: Some(vec!["ALL".into()]),
                security_opt: Some(vec!["no-new-privileges".into()]),
                ..Default::default()
            }),
            ..Default::default()
        };
        let created = self
            .docker
            .create_container(
                None::<bollard::query_parameters::CreateContainerOptions>,
                body,
            )
            .await
            .map_err(map_err)?;
        let guard = Worker(self.docker.clone(), created.id);
        let attach = AttachContainerOptionsBuilder::new()
            .stream(true)
            .stdout(true)
            .build();
        let mut pipe = self
            .docker
            .attach_container(&guard.1, Some(attach))
            .await
            .map_err(map_err)?;
        self.docker
            .start_container(&guard.1, None::<StartContainerOptions>)
            .await
            .map_err(map_err)?;
        Ok(Box::pin(async_stream::try_stream! {
            while let Some(item) = pipe.output.next().await {
                if let LogOutput::StdOut { message } = item.map_err(map_err)? {
                    yield message;
                }
            }
            let mut wait = guard.0.wait_container(
                &guard.1, None::<bollard::query_parameters::WaitContainerOptions>
            );
            if !matches!(wait.next().await, Some(Ok(v)) if v.status_code == 0) {
                Err(map_err("collector exited unsuccessfully"))?;
            }
            drop(guard);
        }))
    }
}
