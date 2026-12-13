//! Post-exit capture. The only input from a worker is its framed stdout.
//! Uploads become visible by a single fenced Postgres commit. The manifest
//! index is rebuilt from verified blocks on retry, never appended blindly.
use crate::{ledger, orchestrator, state::AppState};
use anyhow::{ensure, Context, Result};
use bytes::Bytes;
use fluidbox_core::event::{Actor, EventBody};
use fluidbox_core::traits::{CollectContext, OutputStream, Representation, SandboxHandle};
use fluidbox_db::{
    outputs::{self, Block, Driver, Output},
    TenantScope,
};
use fluidbox_workspace::{
    snapshot::{Entry, BLOCK, HEADER, MAGIC},
    ArchiveStore, ArchiveStoreConfig, StoredArchive,
};
use futures::{Stream, StreamExt, TryStreamExt};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{io, pin::Pin, sync::Arc, time::Duration};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::time::timeout;
use tokio_util::io::StreamReader;
use uuid::Uuid;

const STALL: Duration = Duration::from_secs(120);
const INLINE: usize = 8 * 1024 * 1024;

pub fn store(state: &AppState) -> Arc<dyn ArchiveStore> {
    let mut cfg = state.cfg.archive_store.clone();
    if let ArchiveStoreConfig::S3(s) = &mut cfg {
        s.prefix.push_str("workspace-outputs-v1/")
    }
    fluidbox_workspace::build_store(
        &cfg,
        &state.cfg.data_dir.join("outputs-v1"),
        state.http.clone(),
    )
}

async fn put(store: &dyn ArchiveStore, b: &Block, data: &[u8]) -> Result<()> {
    let path = store.staging_path(b.object_id);
    let dir = path.parent().context("missing storage directory")?;
    tokio::fs::create_dir_all(dir).await?;
    let mut f = tokio::fs::OpenOptions::new()
        .write(true)
        .mode(0o600)
        .create_new(true)
        .open(&path)
        .await?;
    f.write_all(data).await?;
    f.sync_all().await?;
    drop(f);
    tokio::fs::File::open(dir).await?.sync_all().await?;
    store
        .put(
            b.object_id,
            &StoredArchive {
                path,
                len: data.len() as u64,
                sha256: format!("sha256:{}", b.sha256),
            },
        )
        .await?;
    Ok(())
}

/// Read one bounded object, checking the trusted length and digest *before*
/// releasing any bytes to a parser or to an HTTP range reader.
pub async fn read_block(store: &dyn ArchiveStore, b: &Block) -> Result<Bytes> {
    let mut obj = timeout(STALL, store.get(b.object_id)).await??;
    ensure!(
        obj.len == b.size as u64 && obj.len <= BLOCK as u64,
        "invalid stored length"
    );
    let mut data = Vec::with_capacity(b.size as usize);
    while let Some(bytes) = timeout(STALL, obj.stream.next()).await? {
        let bytes = bytes?;
        ensure!(data.len() + bytes.len() <= b.size as usize, "long object");
        data.extend_from_slice(&bytes);
    }
    ensure!(
        data.len() == b.size as usize && hex::encode(Sha256::digest(&data)) == b.sha256,
        "corrupt object"
    );
    Ok(data.into())
}

type Blocks<'a> = Pin<Box<dyn Stream<Item = Result<Bytes>> + Send + 'a>>;
fn blocks<'a>(
    state: &'a AppState,
    d: Driver,
    o: &'a Output,
    mut worker: OutputStream,
) -> Blocks<'a> {
    Box::pin(async_stream::try_stream! {
        let raw = async_stream::stream! {
            loop {
                match timeout(STALL, worker.next()).await {
                    Ok(Some(Ok(bytes))) => yield Ok::<_, io::Error>(bytes),
                    Ok(None) => break,
                    _ => {
                        yield Err(io::Error::other("worker stalled or lost"));
                        break;
                    }
                }
            }
        };
        let mut r = StreamReader::new(Box::pin(raw));
        let mut magic = [0; 8];
        r.read_exact(&mut magic).await?;
        ensure_wire(&magic == MAGIC)?;
        let mut digest = Sha256::new();
        let mut ordinal = 0;
        let mut last = BLOCK;
        let store = store(state);
        loop {
            let size = r.read_u32().await?;
            let mut hash = [0; 32];
            r.read_exact(&mut hash).await?;
            if size == 0 {
                // EOF polls the worker to its exit status. A valid trailer
                // from a process that later failed is insufficient.
                ensure_wire(ordinal >= o.verified && hash[..] == digest.finalize()[..])?;
                ensure_wire(r.read(&mut [0]).await? == 0)?;
                break;
            }
            ensure_wire(size as usize <= BLOCK && last == BLOCK)?;
            last = size as usize;
            digest.update(size.to_be_bytes());
            digest.update(hash);
            let block = if ordinal < o.verified {
                let b = outputs::block(&state.pool, d.scope, d.session, o.id, ordinal)
                    .await.context("checkpoint_missing")?;
                ensure_wire(b.size == size as i32 && b.sha256 == hex::encode(hash))
                    .context("source_prefix_changed")?;
                b
            } else {
                let mut buf = vec![0; size as usize];
                r.read_exact(&mut buf).await?;
                ensure_wire(hash[..] == Sha256::digest(&buf)[..])?;
                let b = Block {
                    object_id: Uuid::now_v7(),
                    size: size as i32,
                    sha256: hex::encode(hash),
                };
                d.reserve(&state.pool, o.id, ordinal, &b).await.context("reserve_failed")?;
                timeout(STALL, put(store.as_ref(), &b, &buf))
                    .await.context("storage_stalled")?.context("storage_write_failed")?;
                b
            };
            let data = read_block(store.as_ref(), &block).await.context("block_verification_failed")?;
            if ordinal >= o.verified {
                d.checkpoint(&state.pool, o.id, ordinal, &block)
                    .await.context("checkpoint_write_failed")?;
            }
            ordinal += 1;
            yield data;
        }
    })
}

fn ensure_wire(valid: bool) -> Result<()> {
    ensure!(valid, "invalid frame or changed snapshot prefix");
    Ok(())
}

async fn index(
    state: &AppState,
    d: Driver,
    id: Uuid,
    mut r: impl AsyncRead + Unpin,
) -> Result<(i64, bool)> {
    let mut pos = 0i64;
    let mut incomplete = false;
    let mut buf = vec![0; 64 * 1024];
    for initial in [true, false] {
        let mut batch = Vec::new();
        let mut used = 0;
        loop {
            let size = r.read_u32().await? as usize;
            pos += 4;
            if size == 0 {
                break;
            }
            ensure_wire(size <= HEADER)?;
            let mut header = vec![0; size];
            r.read_exact(&mut header).await?;
            pos += size as i64;
            let e: Entry = serde_json::from_slice(&header)?;
            ensure_wire(!initial || e.error.is_none())?;
            let scoped = |key: &str| hex::encode(Sha256::digest(format!("{id}:{key}")));
            let key = scoped(&e.id()?);
            incomplete |= e.error.is_some();
            let start = pos;
            let mut meta = serde_json::to_value(&e)?;
            if !e.parent.is_empty() {
                meta["parent"] = json!(scoped(&e.parent));
            }
            if e.body() {
                let mut digest = Sha256::new();
                if !initial {
                    let mut left = e.size;
                    while left > 0 {
                        let n = left.min(buf.len() as u64) as usize;
                        r.read_exact(&mut buf[..n]).await?;
                        digest.update(&buf[..n]);
                        left -= n as u64;
                    }
                    pos = pos.checked_add(e.size as i64).context("offset overflow")?;
                }
                let mut expected = [0; 32];
                r.read_exact(&mut expected).await?;
                ensure_wire(initial || expected[..] == digest.finalize()[..])?;
                meta["sha256"] = json!(hex::encode(expected));
                pos += 32;
            }
            batch.push(json!({"id":key,"meta":meta,"pos":start}));
            used += size;
            if batch.len() >= 256 || used >= BLOCK {
                d.entries(&state.pool, id, initial, &batch).await?;
                batch.clear();
                used = 0;
            }
        }
        if !batch.is_empty() {
            d.entries(&state.pool, id, initial, &batch).await?
        }
    }
    ensure_wire(r.read(&mut [0]).await? == 0)?;
    Ok((pos, incomplete))
}

async fn transfer(
    state: &AppState,
    d: Driver,
    h: &SandboxHandle,
    ctx: &CollectContext,
    view: Representation,
    ttl: u64,
) -> Result<()> {
    let identity = format!("{}:{}:{}", h.runtime, h.external_id, h.attrs["uid"]);
    let o = d
        .begin(&state.pool, view.command(), &identity)
        .await
        .context("checkpoint_open_failed")?;
    if o.status != "in_progress" {
        return Ok(());
    }
    let worker = timeout(
        STALL,
        state
            .provider
            .output_stream(h, ctx, view, o.verified as u64),
    )
    .await
    .context("worker_start_stalled")?
    .context("source_unavailable")?;
    let mut hash = Sha256::new();
    let (bytes, incomplete) = {
        let mut input = blocks(state, d, &o, worker)
            .map_ok(|b| {
                hash.update(&b);
                b
            })
            .map_err(io::Error::other);
        if view == Representation::Snapshot {
            index(state, d, o.id, StreamReader::new(input)).await?
        } else {
            let mut bytes = 0;
            while let Some(b) = input.try_next().await? {
                bytes += b.len() as i64
            }
            (bytes, false)
        }
    };
    let digest = hex::encode(hash.finalize());
    d.publish(&state.pool, o.id, bytes, &digest, incomplete, ttl)
        .await
        .context("manifest_publish_failed")?;
    Ok(())
}

pub async fn contents(
    state: &AppState,
    scope: TenantScope,
    sid: Uuid,
    out: Uuid,
    mut pos: i64,
    mut len: i64,
) -> Result<Vec<u8>> {
    ensure!(len >= 0 && len <= INLINE as i64, "not an inline patch");
    let mut v = Vec::with_capacity(len as usize);
    let store = store(state);
    while len > 0 {
        let b = outputs::block(&state.pool, scope, sid, out, pos / BLOCK as i64).await?;
        let raw = read_block(store.as_ref(), &b).await?;
        let from = pos as usize % BLOCK;
        ensure!(from < raw.len(), "short block");
        let n = (raw.len() - from).min(len as usize);
        v.extend_from_slice(&raw[from..from + n]);
        len -= n as i64;
        pos += n as i64;
    }
    Ok(v)
}

/// Keep both the session lease and the (same-replica) claim alive. Dropping
/// the transfer on loss of ownership closes the provider stream.
pub async fn collect(
    state: &AppState,
    d: Driver,
    h: &SandboxHandle,
    ctx: &CollectContext,
    ttl: u64,
) -> Result<Option<fluidbox_core::traits::CollectedArtifacts>> {
    use fluidbox_core::traits::{CollectedArtifact, CollectedArtifacts};
    let work = async {
        for view in [Representation::Snapshot, Representation::Patch] {
            if let Err(err) = transfer(state, d, h, ctx, view, ttl).await {
                // Only our own fixed stage labels may leave this process.
                let stage = err.chain().find_map(|cause| {
                    let text = cause.to_string();
                    [
                        "checkpoint_open_failed",
                        "worker_start_stalled",
                        "source_unavailable",
                        "checkpoint_missing",
                        "source_prefix_changed",
                        "block_verification_failed",
                        "storage_stalled",
                        "storage_write_failed",
                        "reserve_failed",
                        "checkpoint_write_failed",
                        "manifest_publish_failed",
                        "worker stalled or lost",
                        "invalid frame or changed snapshot prefix",
                    ]
                    .into_iter()
                    .find(|v| *v == text)
                });
                let reason = if err.chain().any(|cause| {
                    cause
                        .downcast_ref::<io::Error>()
                        .is_some_and(|e| e.kind() == io::ErrorKind::StorageFull)
                }) {
                    "storage_full"
                } else if view == Representation::Snapshot {
                    stage.unwrap_or("snapshot_transfer_failed")
                } else {
                    stage.unwrap_or("git_view_failed")
                };
                if d.failure(
                    &state.pool,
                    view.command(),
                    reason,
                    view == Representation::Snapshot,
                )
                .await?
                {
                    return Ok(None);
                }
            }
        }
        let views = outputs::list(&state.pool, d.scope, d.session).await?;
        let raw = views
            .iter()
            .find(|o| o.representation == "capture")
            .context("missing capture")?;
        let patch = views
            .iter()
            .find(|o| o.representation == "patch")
            .context("missing patch")?;
        let missing = |reason: &str| {
            Some(CollectedArtifacts::Missing {
                reason: reason.into(),
            })
        };
        if raw.status != "complete" {
            return Ok(missing("workspace_capture_incomplete"));
        }
        if patch.status != "complete" {
            return Ok(missing("git_view_failed"));
        }
        if patch.bytes > INLINE as i64 {
            return Ok(missing("full_patch_download_only"));
        }
        let Ok(data) = contents(state, d.scope, d.session, patch.id, 0, patch.bytes).await else {
            return Ok(missing("inline_patch_read_failed"));
        };
        let Ok(content) = String::from_utf8(data) else {
            return Ok(missing("full_patch_download_only"));
        };
        if content.contains('\0') {
            return Ok(missing("full_patch_download_only"));
        }
        Ok(Some(CollectedArtifacts::Collected(vec![
            CollectedArtifact {
                kind: "diff".into(),
                name: "changes.patch".into(),
                content,
                content_type: "text/x-diff".into(),
                truncated: false,
                bytes: patch.bytes as u64,
                sha256: format!(
                    "sha256:{}",
                    patch.sha256.as_deref().context("unverified patch")?
                ),
            },
        ])))
    };
    let renew = async {
        loop {
            d.renew(&state.pool, orchestrator::SESSION_LEASE_TTL_SECS)
                .await?;
            tokio::time::sleep(Duration::from_secs(8)).await;
        }
    };
    tokio::select! {
        result = work => result,
        lost = renew => lost,
    }
}

pub async fn sweep(state: AppState) {
    use fluidbox_db::system_worker::{confirm_output_removal, expired_output_blocks};
    let storage = store(&state);
    let mut tick = crate::workers::periodic(Duration::from_secs(30));
    loop {
        tick.tick().await;
        let Ok(ids) = expired_output_blocks(&state.pool).await else {
            tracing::warn!(retrying = true, "workspace expiration query failed");
            continue;
        };
        for id in ids {
            if !matches!(timeout(STALL, storage.delete(id)).await, Ok(Ok(())))
                || confirm_output_removal(&state.pool, id).await.is_err()
            {
                tracing::warn!(retrying = true, "workspace block cleanup deferred");
            }
        }
    }
}

pub(super) async fn store_collected(
    state: &AppState,
    scope: TenantScope,
    id: Uuid,
    arts: Vec<fluidbox_core::traits::CollectedArtifact>,
) -> sqlx::Result<()> {
    for a in arts {
        // A clean worktree is a real (empty) result, not a missing diff — the
        // artifact contract keeps a diff row on every collected run.
        let (content, content_type): (String, String) =
            if a.kind == "diff" && a.content.trim().is_empty() {
                ("(no changes)".into(), "text/plain".into())
            } else {
                (a.content.clone(), a.content_type.clone())
            };
        fluidbox_db::upsert_artifact(
            &state.pool,
            scope,
            id,
            &a.kind,
            &a.name,
            &content,
            &content_type,
        )
        .await?;
        ledger::record(
            state,
            scope,
            id,
            Actor::System,
            EventBody::ArtifactCollected {
                kind: a.kind,
                name: a.name,
                bytes: a.bytes,
                sha256: a.sha256,
                truncated: a.truncated,
            },
        )
        .await;
    }
    Ok(())
}

pub(super) async fn record_missing(
    state: &AppState,
    scope: TenantScope,
    id: Uuid,
    reason: &str,
) -> sqlx::Result<()> {
    fluidbox_db::upsert_artifact(
        &state.pool,
        scope,
        id,
        "diff",
        "changes.patch",
        &format!("(diff unavailable: {reason})"),
        "text/plain",
    )
    .await?;
    ledger::record(
        state,
        scope,
        id,
        Actor::System,
        EventBody::ArtifactMissing {
            kind: "diff".into(),
            reason: reason.into(),
        },
    )
    .await;
    Ok(())
}
