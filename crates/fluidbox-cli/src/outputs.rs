//! Only a user-provided destination is ever used as a local path. Pin the
//! parent descriptor and create the final name atomically without replacing it.
use super::Client;
use anyhow::{ensure, Context, Result};
use futures::StreamExt;
use rustix::fs::{self, AtFlags, Mode, OFlags};
use sha2::{Digest, Sha256};
use std::{fs::File, path::Path};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn parent(path: &Path) -> Result<File> {
    let mut dir = File::open(if path.is_absolute() { "/" } else { "." })?;
    for part in path
        .parent()
        .context("missing destination parent")?
        .components()
    {
        if matches!(
            part,
            std::path::Component::RootDir | std::path::Component::CurDir
        ) {
            continue;
        }
        dir = fs::openat(
            &dir,
            part.as_os_str(),
            OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::RDONLY,
            Mode::empty(),
        )
        .context("destination parent must exist and contain no symlinks")?
        .into();
    }
    Ok(dir)
}

pub(super) async fn download(
    client: &Client,
    id: uuid::Uuid,
    entry: &str,
    to: &Path,
    resume: bool,
) -> Result<()> {
    ensure!(
        uuid::Uuid::parse_str(entry).is_ok() || entry.len() == 64 && hex::decode(entry).is_ok(),
        "invalid entry id"
    );
    let base = format!("/v1/sessions/{id}/outputs/{entry}");
    let m = client.get(&base).await?;
    ensure!(
        m["kind"] == "file" && m["change"] != "deleted" && m["error"].is_null(),
        "entry has no downloadable body"
    );
    let size = m["size"].as_u64().context("missing length")?;
    let hash = m["sha256"].as_str().context("missing digest")?;
    ensure!(
        hash.len() == 64 && hex::decode(hash).is_ok(),
        "invalid digest"
    );
    let dir = parent(to)?;
    let name = to.file_name().context("invalid destination")?;
    ensure!(
        matches!(
            fs::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW),
            Err(rustix::io::Errno::NOENT)
        ),
        "destination already exists or is inaccessible"
    );
    let partial = format!(".fluidbox-{hash}.part");
    ensure!(
        name != std::ffi::OsStr::new(&partial),
        "reserved destination"
    );
    let flags = OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let fd = if resume {
        let st = fs::statat(&dir, &partial, AtFlags::SYMLINK_NOFOLLOW)
            .context("no saved download to resume")?;
        ensure!(
            fs::FileType::from_raw_mode(st.st_mode) == fs::FileType::RegularFile
                && st.st_nlink == 1,
            "unsafe partial file"
        );
        fs::openat(&dir, &partial, flags, Mode::empty())?
    } else {
        fs::openat(
            &dir,
            &partial,
            flags | OFlags::CREATE | OFlags::EXCL,
            Mode::RUSR | Mode::WUSR,
        )
        .context("cannot create partial file (use --resume for a saved download)")?
    };
    fs::flock(&fd, fs::FlockOperation::NonBlockingLockExclusive)?;
    let st = fs::fstat(&fd)?;
    ensure!(
        st.st_nlink == 1 && fs::FileType::from_raw_mode(st.st_mode) == fs::FileType::RegularFile,
        "unsafe partial file"
    );
    let mut file = tokio::fs::File::from_std(File::from(fd));
    let mut digest = Sha256::new();
    let mut buf = vec![0; 64 * 1024];
    let mut have = 0;
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        have += n as u64;
        ensure!(have <= size, "partial file too long");
        digest.update(&buf[..n]);
    }
    if have < size || size == 0 {
        let mut req = client
            .http
            .get(format!("{}{base}/content", client.url))
            .bearer_auth(&client.token);
        if have > 0 {
            req = req.header("Range", format!("bytes={have}-"))
        }
        let res = req.send().await?.error_for_status()?;
        if have > 0 {
            ensure!(
                res.status() == 206
                    && res
                        .headers()
                        .get("content-range")
                        .and_then(|h| h.to_str().ok())
                        == Some(format!("bytes {have}-{}/{size}", size - 1).as_str()),
                "server did not honor range"
            );
        } else {
            ensure!(res.status() == 200, "unexpected partial response")
        }
        ensure!(
            res.content_length() == Some(size - have),
            "unexpected length"
        );
        let mut stream = res.bytes_stream();
        while let Some(b) = stream.next().await {
            let b = b?;
            have += b.len() as u64;
            ensure!(have <= size, "oversize response");
            file.write_all(&b).await?;
            digest.update(&b);
        }
    }
    file.sync_all().await?;
    ensure!(
        size == have && hex::encode(digest.finalize()) == hash,
        "length or SHA-256 mismatch, destination not published"
    );
    let now = fs::statat(&dir, &partial, AtFlags::SYMLINK_NOFOLLOW)?;
    ensure!(
        (st.st_dev, st.st_ino) == (now.st_dev, now.st_ino) && now.st_nlink == 1,
        "partial file changed"
    );
    fs::linkat(&dir, &partial, &dir, name, AtFlags::empty())?;
    fs::unlinkat(&dir, &partial, AtFlags::empty())?;
    dir.sync_all()?;
    println!("Verified {size} bytes (SHA-256 {hash})");
    Ok(())
}
