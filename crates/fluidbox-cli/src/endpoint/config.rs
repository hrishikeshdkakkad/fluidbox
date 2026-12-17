//! The identity file: the device's id, control URL, token and advertised
//! capabilities, written `0600` by `enroll` and read by `run` / `status`.

use anyhow::{anyhow, bail, Context, Result};
use fluidbox_core::device::{catalog_tools, DEVICE_TOKEN_PREFIX};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use uuid::Uuid;

use super::DEFAULT_CONFIG;

/// The device token. Its `Debug` never prints the value, so neither does any
/// `{:?}` of a struct holding it.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceToken(pub(super) String);

impl DeviceToken {
    pub(super) fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for DeviceToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DeviceToken(<redacted>)")
    }
}

/// The endpoint's identity, as written by `enroll` and read by `run`/`status`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EndpointConfig {
    pub control_url: String,
    pub device_id: Uuid,
    pub name: String,
    pub token: DeviceToken,
    pub capabilities: Vec<String>,
}

impl std::fmt::Display for EndpointConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "device \"{}\" ({}) at {}",
            self.name, self.device_id, self.control_url
        )
    }
}

impl EndpointConfig {
    /// A file that parses is not necessarily one we should act on.
    pub(super) fn validate(&self) -> Result<()> {
        if !self.token.expose().starts_with(DEVICE_TOKEN_PREFIX) {
            bail!("the identity file's token is not a device token");
        }
        if self.control_url.trim().is_empty() {
            bail!("the identity file names no control_url");
        }
        catalog_tools(&self.capabilities)
            .map_err(|e| anyhow!("the identity file's capabilities are invalid: {e}"))?;
        Ok(())
    }
}

/// `--config` (or `$FLUIDBOX_ENDPOINT_CONFIG`, which clap folds into it), else
/// `~/.fluidbox/endpoint.json`.
pub(super) fn config_path(explicit: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(p) = explicit.filter(|p| !p.as_os_str().is_empty()) {
        return Ok(p);
    }
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .ok_or_else(|| anyhow!("HOME is not set; pass --config <path>"))?;
    Ok(PathBuf::from(home).join(DEFAULT_CONFIG))
}

/// Write the identity file. The file is created with mode `0600` AT CREATION
/// (never write-then-chmod), its parent directory `0700` if we create it.
/// Without `force` an existing file is refused atomically (`create_new`);
/// with it the new identity lands in a fresh private temp file that is
/// renamed over the old one.
pub fn write_config(path: &Path, cfg: &EndpointConfig, force: bool) -> Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        if !dir.exists() {
            let mut b = std::fs::DirBuilder::new();
            b.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                b.mode(0o700);
            }
            b.create(dir)
                .with_context(|| format!("cannot create {}", dir.display()))?;
        }
    }
    let body = serde_json::to_vec_pretty(cfg)?;
    let target = if force {
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".tmp-{}", std::process::id()));
        path.with_file_name(name)
    } else {
        path.to_path_buf()
    };
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&target).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists && !force {
            anyhow!(
                "{} already holds an endpoint identity; pass --force to replace it",
                path.display()
            )
        } else {
            anyhow!("cannot create {}: {e}", target.display())
        }
    })?;
    let written = file
        .write_all(&body)
        .and_then(|()| file.write_all(b"\n"))
        .and_then(|()| file.sync_all());
    if let Err(e) = written {
        let _ = std::fs::remove_file(&target);
        bail!("cannot write {}: {e}", target.display());
    }
    if force {
        if let Err(e) = std::fs::rename(&target, path) {
            let _ = std::fs::remove_file(&target);
            bail!("cannot replace {}: {e}", path.display());
        }
    }
    Ok(())
}

/// Permission bits of the identity file, when the platform has them.
pub(super) fn file_mode(meta: &std::fs::Metadata) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Some(meta.permissions().mode() & 0o777)
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

/// Read and validate the identity file, refusing one that other users can
/// read or write (the way ssh refuses a loose private key).
pub fn load_config(path: &Path, cli: &str) -> Result<EndpointConfig> {
    use std::io::Read;
    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => bail!(
            "no endpoint identity at {}. Enroll this computer first:  {cli} endpoint enroll \
             --name <name>",
            path.display()
        ),
        Err(e) => bail!("cannot open {}: {e}", path.display()),
    };
    // Metadata of the handle we read, not of the path: no swap in between.
    let meta = file
        .metadata()
        .with_context(|| format!("cannot stat {}", path.display()))?;
    if let Some(mode) = file_mode(&meta) {
        if mode & 0o077 != 0 {
            bail!(
                "{} is accessible by other users (mode {mode:04o}) and it holds this device's \
                 token. Fix it:  chmod 600 {}",
                path.display(),
                path.display()
            );
        }
    }
    let mut text = String::new();
    file.read_to_string(&mut text)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let cfg: EndpointConfig = serde_json::from_str(&text)
        .map_err(|e| anyhow!("{} is not an endpoint identity file: {e}", path.display()))?;
    cfg.validate()
        .with_context(|| format!("{} cannot be used", path.display()))?;
    Ok(cfg)
}

/// Whether `url` sends the token in the clear to another machine: plain
/// `http://` to anything but loopback.
pub fn exposed_on_network(url: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(url) else {
        return false;
    };
    if u.scheme() != "http" {
        return false;
    }
    let host = u.host_str().unwrap_or("");
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    match bare.parse::<std::net::IpAddr>() {
        Ok(ip) => !ip.is_loopback(),
        Err(_) => !(bare.eq_ignore_ascii_case("localhost") || bare.ends_with(".localhost")),
    }
}

pub(super) fn warn_if_exposed(url: &str) {
    if exposed_on_network(url) {
        eprintln!(
            "warning: {url} is plain http to another machine — this device's token and every \
             operation travel unencrypted and can be read or forged on the network. Use https."
        );
    }
}
