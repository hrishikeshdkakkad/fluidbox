//! `endpoint enroll` and `endpoint status`: the two commands that create and
//! print the identity file.

use anyhow::{anyhow, bail, Context, Result};
use fluidbox_core::device::{catalog_tools, CAPABILITIES, DEVICE_PROVIDER, DEVICE_TOKEN_PREFIX};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use uuid::Uuid;

use super::config::{
    config_path, file_mode, load_config, warn_if_exposed, write_config, DeviceToken, EndpointConfig,
};
use crate::client::Client;

pub(super) async fn enroll(
    client: &Client,
    name: &str,
    config: Option<PathBuf>,
    capabilities: Vec<String>,
    force: bool,
) -> Result<u8> {
    let name = name.trim();
    if name.is_empty() {
        bail!("--name must not be empty");
    }
    let capabilities = if capabilities.is_empty() {
        CAPABILITIES.iter().map(|c| c.name.to_string()).collect()
    } else {
        capabilities
    };
    // The same check the control plane runs: empty, unknown or duplicate is
    // refused whole, before anything is sent.
    catalog_tools(&capabilities).map_err(|e| anyhow!(e))?;
    let path = config_path(config)?;
    // Refuse BEFORE enrolling: an enrolled device whose token we then cannot
    // store is a credential nobody holds.
    if path.exists() && !force {
        bail!(
            "{} already holds an endpoint identity (see: {} endpoint status). Pass --force to \
             replace it, or --config <path> to keep both",
            path.display(),
            client.cli
        );
    }
    warn_if_exposed(&client.url);
    let res = client
        .post(
            "/v1/connections",
            json!({
                "provider": DEVICE_PROVIDER,
                "display_name": name,
                "capabilities": capabilities,
                "platform": std::env::consts::OS,
                "client_version": env!("CARGO_PKG_VERSION"),
            }),
        )
        .await?;
    let device_id = res
        .pointer("/connection/id")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| anyhow!("the control plane's enrollment answer carried no device id"))?;
    let token = res
        .get("device_token")
        .and_then(Value::as_str)
        .filter(|t| t.starts_with(DEVICE_TOKEN_PREFIX))
        .ok_or_else(|| {
            anyhow!(
                "the control plane enrolled device {device_id} but returned no device token; \
                 revoke it:  POST /v1/connections/{device_id}/revoke"
            )
        })?;
    let cfg = EndpointConfig {
        control_url: client.url.clone(),
        device_id,
        name: name.to_string(),
        token: DeviceToken(token.to_string()),
        capabilities,
    };
    write_config(&path, &cfg, force).with_context(|| {
        format!(
            "device {device_id} was enrolled but its identity could not be saved, so its token \
             is lost; revoke it (POST /v1/connections/{device_id}/revoke) and enroll again"
        )
    })?;
    println!(
        "{} enrolled this computer as device \"{}\"  ({})",
        crate::style::green("✔"),
        cfg.name,
        cfg.device_id
    );
    println!("  capabilities  {}", cfg.capabilities.join(", "));
    println!(
        "  identity      {} (mode 0600 — it holds this device's token)",
        path.display()
    );
    println!("  next          {}", run_command(&client.cli, &path));
    Ok(0)
}

/// The command that serves this identity, with `--config` only when needed.
fn run_command(cli: &str, path: &Path) -> String {
    let default = config_path(None).ok();
    let explicit = std::env::var_os("FLUIDBOX_ENDPOINT_CONFIG").is_some();
    if default.as_deref() == Some(path) && !explicit {
        format!("{cli} endpoint run")
    } else {
        format!("{cli} endpoint run --config {}", path.display())
    }
}

pub(super) fn status(config: Option<PathBuf>, cli: &str) -> Result<u8> {
    let path = config_path(config)?;
    let cfg = load_config(&path, cli)?;
    let mode = std::fs::metadata(&path)
        .ok()
        .and_then(|m| file_mode(&m))
        .map(|m| format!(" (mode {m:04o})"))
        .unwrap_or_default();
    println!("device        {}", cfg.name);
    println!("id            {}", cfg.device_id);
    println!("control url   {}", cfg.control_url);
    println!("capabilities  {}", cfg.capabilities.join(", "));
    println!("identity      {}{mode}", path.display());
    warn_if_exposed(&cfg.control_url);
    Ok(0)
}
