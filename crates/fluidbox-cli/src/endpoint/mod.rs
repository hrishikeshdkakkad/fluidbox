//! `fluidbox endpoint …` — the endpoint client that turns this computer into an
//! enrolled, governed device (design `docs/plans/2026-12-16-remote-device-execution-m0-design.md`
//! §5.4).
//!
//! `enroll` registers the computer with the control plane (admin credential)
//! and writes its identity — device id, control URL, device token, advertised
//! capabilities — to a `0600` file. `run` needs only that file: it long-polls
//! the control plane for operations, runs each one locally, and posts the
//! result back. `status` prints the local identity without touching the
//! network.
//!
//! **This is a different trust boundary from the rest of the CLI.** Everywhere
//! else the CLI is a thin client that decides nothing — the control plane
//! produced every verdict it prints. Here it is the reverse: the control plane
//! routes work to this machine, but THIS MODULE DECIDES LOCALLY whether the
//! machine runs it, and the rest of the CLI decides nothing about that. Every
//! operation passes [`fluidbox_core::device::admit_operation`] (protocol,
//! addressee, closed capability set, the owner's local allowlist, no arguments,
//! expiry) and a bounded replay cache before anything executes, even though the
//! control plane's gate already admitted it. A refusal is reported back as a
//! failed result — never dropped silently — so the control plane ledgers it.
//!
//! What can execute is the `match` in [`exec::execute`]: three read-only statistics
//! readers over `sysinfo`. No shell, no subprocess, no file reads of our own.
//! The run loop owns its own HTTP client and the device token; it never touches
//! the admin credential or `client.rs`.

use anyhow::Result;
use clap::Subcommand;
use std::path::PathBuf;
use std::time::Duration;

use crate::client::Client;

mod admit;
mod config;
mod enroll;
mod exec;
mod serve;

/// `fluidbox login` refuses the same addresses `endpoint enroll` warns about.
pub use config::exposed_on_network;
use enroll::{enroll, status};
use serve::serve;

/// Exit status when the control plane will not serve this endpoint any more
/// (token revoked or wrong, or device endpoints disabled). Distinct from `1`
/// (the CLI failed) so a supervisor can tell "stop restarting me" apart.
pub const EXIT_NOT_SERVED: u8 = 3;

/// Where the identity lives when neither `--config` nor the env var says.
const DEFAULT_CONFIG: &str = ".fluidbox/endpoint.json";
/// The server holds a poll up to 25 s; leave room for the network.
const POLL_TIMEOUT: Duration = Duration::from_secs(35);
const RESULT_TIMEOUT: Duration = Duration::from_secs(15);
/// Transport retries for a result post, after the first attempt.
const RESULT_RETRIES: usize = 2;
const EXEC_TIMEOUT: Duration = Duration::from_secs(10);
const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(30);
/// The shortest an idle poll cycle may take; see [`serve::idle_pause`].
const IDLE_FLOOR: Duration = Duration::from_secs(1);
/// How many operation ids this process remembers for replay refusal.
const REPLAY_CAPACITY: usize = 1024;
/// Cap on `get_disk_usage` entries, so a machine with hundreds of mounts
/// cannot push the result past the size cap.
const MAX_DISKS: usize = 32;

#[derive(Subcommand, Clone, Debug)]
pub enum EndpointCmd {
    /// Enroll this computer with the control plane (needs the admin token) and
    /// write its device identity to a private file.
    Enroll {
        /// The device's display name, e.g. dev-machine-01.
        #[arg(long)]
        name: String,
        /// Identity file to write (default: ~/.fluidbox/endpoint.json).
        #[arg(long, env = "FLUIDBOX_ENDPOINT_CONFIG")]
        config: Option<PathBuf>,
        /// Capability to advertise; repeat for several (default: all of them).
        #[arg(long = "capability", value_name = "CAP")]
        capabilities: Vec<String>,
        /// Replace an existing identity file (the old device stays enrolled
        /// until revoked).
        #[arg(long)]
        force: bool,
    },
    /// Serve operations for this device until stopped (Ctrl-C). Needs only
    /// the identity file — no admin token.
    Run {
        /// Identity file to read (default: ~/.fluidbox/endpoint.json).
        #[arg(long, env = "FLUIDBOX_ENDPOINT_CONFIG")]
        config: Option<PathBuf>,
        /// Refuse a capability for this process; repeat for several.
        #[arg(long = "disable", value_name = "CAP")]
        disable: Vec<String>,
        /// Exit 0 after handling exactly one operation.
        #[arg(long)]
        once: bool,
    },
    /// Print this computer's device identity. No network, no token.
    Status {
        /// Identity file to read (default: ~/.fluidbox/endpoint.json).
        #[arg(long, env = "FLUIDBOX_ENDPOINT_CONFIG")]
        config: Option<PathBuf>,
    },
}

/// Entry point from `main.rs`, dispatched BEFORE the admin-token check: only
/// `enroll` needs that token, and it produces the missing-token error itself.
pub async fn dispatch(
    cmd: EndpointCmd,
    url: String,
    token: Option<String>,
    cli: String,
    launcher: bool,
) -> Result<u8> {
    match cmd {
        EndpointCmd::Enroll {
            name,
            config,
            capabilities,
            force,
        } => {
            let token = token
                .filter(|t| !t.trim().is_empty())
                .ok_or_else(crate::no_admin_token)?;
            let client = Client::new(url, token, cli, launcher);
            enroll(&client, &name, config, capabilities, force).await
        }
        EndpointCmd::Run {
            config,
            disable,
            once,
        } => serve(config, &disable, once, &cli).await,
        EndpointCmd::Status { config } => status(config, &cli),
    }
}

#[cfg(test)]
mod tests;
