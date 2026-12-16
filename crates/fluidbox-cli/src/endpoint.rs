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
//! What can execute is the `match` in [`execute`]: three read-only statistics
//! readers over `sysinfo`. No shell, no subprocess, no file reads of our own.
//! The run loop owns its own HTTP client and the device token; it never touches
//! the admin credential or `client.rs`.

use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use clap::Subcommand;
use fluidbox_core::device::{
    admit_operation, catalog_tools, is_capability, DeviceOperation, DeviceResult, PollRequest,
    PollResponse, CAPABILITIES, DEVICE_PROVIDER, DEVICE_TOKEN_PREFIX, MAX_RESULT_BYTES,
    PROTOCOL_VERSION,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use uuid::Uuid;

use crate::client::Client;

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
/// The shortest an idle poll cycle may take; see [`idle_pause`].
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

// ─── Identity file ──────────────────────────────────────────────────────────

/// The device token. Its `Debug` never prints the value, so neither does any
/// `{:?}` of a struct holding it.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceToken(String);

impl DeviceToken {
    fn expose(&self) -> &str {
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
    fn validate(&self) -> Result<()> {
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
fn config_path(explicit: Option<PathBuf>) -> Result<PathBuf> {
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
fn file_mode(meta: &std::fs::Metadata) -> Option<u32> {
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

fn warn_if_exposed(url: &str) {
    if exposed_on_network(url) {
        eprintln!(
            "warning: {url} is plain http to another machine — this device's token and every \
             operation travel unencrypted and can be read or forged on the network. Use https."
        );
    }
}

// ─── enroll / status ────────────────────────────────────────────────────────

async fn enroll(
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

fn status(config: Option<PathBuf>, cli: &str) -> Result<u8> {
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

// ─── Local decision (pure) ──────────────────────────────────────────────────

/// The ids of operations this process has admitted, newest last, bounded so a
/// long-running client cannot grow without limit.
pub struct SeenOps {
    order: VecDeque<Uuid>,
    set: HashSet<Uuid>,
    capacity: usize,
}

impl SeenOps {
    pub fn new(capacity: usize) -> Self {
        Self {
            order: VecDeque::new(),
            set: HashSet::new(),
            capacity: capacity.max(1),
        }
    }

    #[cfg(test)]
    pub fn contains(&self, id: &Uuid) -> bool {
        self.set.contains(id)
    }

    /// Remember `id`; `false` when it was already remembered.
    pub fn insert(&mut self, id: Uuid) -> bool {
        if !self.set.insert(id) {
            return false;
        }
        self.order.push_back(id);
        while self.order.len() > self.capacity {
            if let Some(old) = self.order.pop_front() {
                self.set.remove(&old);
            }
        }
        true
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.order.len()
    }
}

/// What to do with one operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Execute,
    /// `code` is stable (for the audit line); `message` is fixed text that
    /// travels back as the result's error.
    Refuse {
        code: &'static str,
        message: String,
    },
}

/// The whole local decision: the stateless admission check, then replay. An
/// admitted operation is remembered here, so a second delivery of the same id
/// is refused.
pub fn decide(
    op: &DeviceOperation,
    device_id: Uuid,
    enabled: &[String],
    seen: &mut SeenOps,
    now: DateTime<Utc>,
) -> Decision {
    if let Err(r) = admit_operation(op, device_id, enabled, now) {
        return Decision::Refuse {
            code: r.code(),
            message: r.to_string(),
        };
    }
    if !seen.insert(op.operation_id) {
        return Decision::Refuse {
            code: "replayed",
            message: "operation already handled".into(),
        };
    }
    Decision::Execute
}

/// A failed result: refusals and failures alike are REPORTED, never dropped,
/// so the control plane ledgers them.
fn failed(operation_id: Uuid, message: &str) -> DeviceResult {
    DeviceResult {
        operation_id,
        ok: false,
        output: None,
        error: Some(message.to_string()),
    }
}

/// Shape a capability's outcome into the result to post and the audit verdict.
/// Output larger than [`MAX_RESULT_BYTES`] is replaced by a failure rather
/// than sent and refused.
pub fn finish(operation_id: Uuid, outcome: Result<Value, ExecFailure>) -> (DeviceResult, String) {
    match outcome {
        Ok(output) => {
            let size = serde_json::to_vec(&output)
                .map(|b| b.len())
                .unwrap_or(usize::MAX);
            if size > MAX_RESULT_BYTES {
                return (
                    failed(operation_id, "result too large"),
                    "failed:too_large".into(),
                );
            }
            (
                DeviceResult {
                    operation_id,
                    ok: true,
                    output: Some(output),
                    error: None,
                },
                "executed".into(),
            )
        }
        Err(f) => (
            failed(operation_id, f.message()),
            format!("failed:{}", f.code()),
        ),
    }
}

/// Why a capability produced no output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecFailure {
    TimedOut,
    Crashed,
    /// The OS statistics call failed, or the tool has no executor.
    Error,
}

impl ExecFailure {
    fn code(&self) -> &'static str {
        match self {
            ExecFailure::TimedOut => "timeout",
            ExecFailure::Crashed => "crashed",
            ExecFailure::Error => "error",
        }
    }

    /// Fixed text: it travels back onto the run timeline.
    fn message(&self) -> &'static str {
        match self {
            ExecFailure::TimedOut => "capability timed out",
            ExecFailure::Crashed => "capability crashed",
            ExecFailure::Error => "capability failed to read the system statistics",
        }
    }
}

/// The tool name as it may appear in a log line: it came off the network, so
/// anything outside the capability charset is masked and the length clipped
/// (no terminal escapes, no forged second line).
fn printable_tool(tool: &str) -> String {
    tool.chars()
        .take(64)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '?'
            }
        })
        .collect()
}

/// One audit line per operation. Never the output, never the token.
pub fn audit_line(at: DateTime<Utc>, op: &DeviceOperation, verdict: &str, ms: u128) -> String {
    format!(
        "{} op={} session={} tool={} verdict={verdict} duration_ms={ms}",
        at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        op.operation_id,
        op.session_id,
        printable_tool(&op.tool),
    )
}

/// Exponential backoff for an unreachable or failing control plane.
pub struct Backoff {
    next: Duration,
}

impl Backoff {
    pub fn new() -> Self {
        Self { next: BACKOFF_MIN }
    }

    /// The delay to wait now; doubles the next one up to the cap.
    pub fn step(&mut self) -> Duration {
        let now = self.next;
        self.next = (self.next * 2).min(BACKOFF_MAX);
        now
    }

    pub fn reset(&mut self) {
        self.next = BACKOFF_MIN;
    }
}

impl Default for Backoff {
    fn default() -> Self {
        Self::new()
    }
}

/// How long to wait after an idle (`204`) poll that took `elapsed`. The
/// control plane parks a poll ~25 s, so a genuine idle answer is slow and
/// needs no pause; but anything that answers `204` instantly (a misconfigured
/// proxy, a buggy server build) would otherwise turn every enrolled endpoint
/// into a tight request loop. The floor caps that at one poll per second.
pub fn idle_pause(elapsed: Duration) -> Duration {
    IDLE_FLOOR.saturating_sub(elapsed)
}

/// What one poll came back with.
#[derive(Debug)]
pub enum PollOutcome {
    Work(Box<DeviceOperation>),
    /// A 200 whose body is not a well-formed operation, but which names the
    /// operation id — reported back as a failure so it is ledgered.
    Malformed(Uuid),
    Idle,
    Unauthorized,
    Disabled,
    Transient(String),
}

pub fn classify_poll(status: u16, body: &str) -> PollOutcome {
    match status {
        200 => match serde_json::from_str::<PollResponse>(body) {
            Ok(r) => PollOutcome::Work(Box::new(r.operation)),
            Err(e) => match serde_json::from_str::<Value>(body)
                .ok()
                .as_ref()
                .and_then(|v| v.pointer("/operation/operation_id"))
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
            {
                Some(id) => PollOutcome::Malformed(id),
                None => PollOutcome::Transient(format!("unreadable poll response: {e}")),
            },
        },
        204 => PollOutcome::Idle,
        401 => PollOutcome::Unauthorized,
        404 => PollOutcome::Disabled,
        s => PollOutcome::Transient(format!("the control plane answered HTTP {s}")),
    }
}

/// The local allowlist for this process: the enrolled capabilities minus
/// `--disable`. A typo in `--disable` is an error, not a silent no-op.
pub fn enabled_set(enrolled: &[String], disable: &[String]) -> Result<Vec<String>> {
    for d in disable {
        if !is_capability(d) {
            bail!(
                "--disable {d}: no such capability (known: {})",
                CAPABILITIES
                    .iter()
                    .map(|c| c.name)
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }
    let enabled: Vec<String> = enrolled
        .iter()
        .filter(|c| !disable.contains(c))
        .cloned()
        .collect();
    if enabled.is_empty() {
        bail!("every enrolled capability is disabled; there is nothing to serve");
    }
    Ok(enabled)
}

// ─── Capabilities: the whole execution surface ──────────────────────────────
//
// Deliberately NOT collected, for privacy: usernames, process names (or any
// process list), network interfaces and addresses, file and directory names.
// The `sysinfo` dependency is built without its `user`, `network`,
// `component` and `gpu` features, so those readers are not even compiled in.

/// Run one capability. This `match` is the complete set of things this client
/// can do; a name outside it is unreachable after admission and still returns
/// an error rather than panicking.
pub fn execute(tool: &str) -> std::result::Result<Value, ExecFailure> {
    let out = match tool {
        "get_system_info" => system_info(),
        "get_health" => health(),
        "get_disk_usage" => disk_usage(),
        _ => return Err(ExecFailure::Error),
    };
    out.map_err(|_| ExecFailure::Error)
}

fn system_info() -> std::result::Result<Value, sysinfo::Error> {
    use sysinfo::{CpuRefreshKind, MemoryRefreshKind, System};
    let mut sys = System::new()?;
    sys.refresh_cpu_list(CpuRefreshKind::nothing());
    sys.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
    let cpus = sys.cpus();
    Ok(json!({
        "hostname": System::host_name().unwrap_or_default(),
        "os_name": System::name().unwrap_or_default(),
        "os_version": System::os_version().unwrap_or_default(),
        "kernel_version": System::kernel_version().unwrap_or_default(),
        "arch": System::cpu_arch(),
        "cpu_brand": cpus.first().map(|c| c.brand().trim().to_string()).unwrap_or_default(),
        "cpu_cores": cpus.len(),
        "total_memory_bytes": sys.total_memory(),
        "uptime_secs": System::uptime().ok(),
        "endpoint_client_version": env!("CARGO_PKG_VERSION"),
    }))
}

fn health() -> std::result::Result<Value, sysinfo::Error> {
    use sysinfo::{CpuRefreshKind, MemoryRefreshKind, System};
    let mut sys = System::new()?;
    // CPU usage is a difference between two samples taken at least
    // MINIMUM_CPU_UPDATE_INTERVAL apart (sysinfo docs); a single refresh
    // reports a meaningless first value.
    sys.refresh_cpu_list(CpuRefreshKind::nothing().with_usage());
    std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
    sys.refresh_cpu_usage();
    sys.refresh_memory_specifics(MemoryRefreshKind::everything());
    let load = System::load_average().ok();
    Ok(json!({
        "load_average": load.map(|l| json!({"one": l.one, "five": l.five, "fifteen": l.fifteen})),
        "cpu_usage_percent": sys.global_cpu_usage(),
        "memory": {
            "total_bytes": sys.total_memory(),
            "used_bytes": sys.used_memory(),
            "available_bytes": sys.available_memory(),
        },
        "swap": {
            "total_bytes": sys.total_swap(),
            "used_bytes": sys.used_swap(),
        },
        "uptime_secs": System::uptime().ok(),
    }))
}

fn disk_usage() -> std::result::Result<Value, sysinfo::Error> {
    use sysinfo::{DiskRefreshKind, Disks};
    let disks =
        Disks::new_with_refreshed_list_specifics(DiskRefreshKind::nothing().with_storage())?;
    let list: Vec<Value> = disks
        .iter()
        .take(MAX_DISKS)
        .map(|d| {
            let total = d.total_space();
            let available = d.available_space();
            let used_percent = if total == 0 {
                0.0
            } else {
                let used = total.saturating_sub(available) as f64;
                ((used / total as f64) * 1000.0).round() / 10.0
            };
            json!({
                "mount_point": d.mount_point().to_string_lossy(),
                "file_system": d.file_system().to_string_lossy(),
                "total_bytes": total,
                "available_bytes": available,
                "used_percent": used_percent,
            })
        })
        .collect();
    Ok(json!({ "disks": list }))
}

/// Run a capability off the async runtime, bounded by [`EXEC_TIMEOUT`].
async fn run_capability(tool: String) -> std::result::Result<Value, ExecFailure> {
    let task = tokio::task::spawn_blocking(move || execute(&tool));
    match tokio::time::timeout(EXEC_TIMEOUT, task).await {
        Err(_) => Err(ExecFailure::TimedOut),
        Ok(Err(_)) => Err(ExecFailure::Crashed),
        Ok(Ok(out)) => out,
    }
}

// ─── The run loop ───────────────────────────────────────────────────────────

/// How the loop ended.
enum Stop {
    Once,
    NotServed,
}

struct Endpoint {
    cfg: EndpointConfig,
    enabled: Vec<String>,
    seen: SeenOps,
    http: reqwest::Client,
}

async fn serve(config: Option<PathBuf>, disable: &[String], once: bool, cli: &str) -> Result<u8> {
    let path = config_path(config)?;
    let cfg = load_config(&path, cli)?;
    let enabled = enabled_set(&cfg.capabilities, disable)?;
    warn_if_exposed(&cfg.control_url);
    let http = reqwest::Client::builder()
        // A redirect would carry the device token somewhere we did not name.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("cannot build the HTTP client")?;
    eprintln!(
        "serving {} — capabilities: {} (Ctrl-C to stop)",
        cfg,
        enabled.join(", ")
    );
    let mut ep = Endpoint {
        cfg,
        enabled,
        seen: SeenOps::new(REPLAY_CAPACITY),
        http,
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {
            eprintln!("stopped");
            Ok(0)
        }
        stop = ep.serve_loop(once) => Ok(match stop {
            Stop::Once => 0,
            Stop::NotServed => EXIT_NOT_SERVED,
        }),
    }
}

impl Endpoint {
    fn url(&self, tail: &str) -> String {
        format!(
            "{}/v1/devices/{}{tail}",
            self.cfg.control_url.trim_end_matches('/'),
            self.cfg.device_id
        )
    }

    async fn serve_loop(&mut self, once: bool) -> Stop {
        let mut backoff = Backoff::new();
        loop {
            let started = Instant::now();
            match self.poll().await {
                PollOutcome::Idle => {
                    backoff.reset();
                    tokio::time::sleep(idle_pause(started.elapsed())).await;
                }
                PollOutcome::Work(op) => {
                    backoff.reset();
                    self.handle(*op).await;
                    if once {
                        return Stop::Once;
                    }
                }
                PollOutcome::Malformed(id) => {
                    backoff.reset();
                    eprintln!("operation {id}: unreadable; reported as refused");
                    self.deliver(failed(id, "the device could not read this operation"))
                        .await;
                    if once {
                        return Stop::Once;
                    }
                }
                PollOutcome::Unauthorized => {
                    eprintln!(
                        "the control plane at {} does not authorize this endpoint (HTTP 401): \
                         the device was revoked, or this identity belongs to another control \
                         plane. Enroll again to get a new identity.",
                        self.cfg.control_url
                    );
                    return Stop::NotServed;
                }
                PollOutcome::Disabled => {
                    eprintln!(
                        "device endpoints are disabled on the control plane at {} (HTTP 404); \
                         it must run with FLUIDBOX_DEVICES=1",
                        self.cfg.control_url
                    );
                    return Stop::NotServed;
                }
                PollOutcome::Transient(why) => {
                    let wait = backoff.step();
                    eprintln!("poll failed ({why}); retrying in {}s", wait.as_secs());
                    tokio::time::sleep(wait).await;
                }
            }
        }
    }

    async fn poll(&self) -> PollOutcome {
        let body = PollRequest {
            protocol: PROTOCOL_VERSION,
            client_version: env!("CARGO_PKG_VERSION").to_string(),
            platform: std::env::consts::OS.to_string(),
            capabilities: self.enabled.clone(),
        };
        let res = self
            .http
            .post(self.url("/poll"))
            .bearer_auth(self.cfg.token.expose())
            .timeout(POLL_TIMEOUT)
            .json(&body)
            .send()
            .await;
        let res = match res {
            Ok(r) => r,
            Err(e) => return PollOutcome::Transient(transport_reason(&e)),
        };
        let status = res.status().as_u16();
        match res.text().await {
            Ok(text) => classify_poll(status, &text),
            Err(e) => PollOutcome::Transient(transport_reason(&e)),
        }
    }

    /// Decide, execute, report, audit — one operation.
    async fn handle(&mut self, op: DeviceOperation) {
        let started = Instant::now();
        let decision = decide(
            &op,
            self.cfg.device_id,
            &self.enabled,
            &mut self.seen,
            Utc::now(),
        );
        let (result, verdict) = match decision {
            Decision::Refuse { code, message } => {
                (failed(op.operation_id, &message), format!("refused:{code}"))
            }
            Decision::Execute => finish(op.operation_id, run_capability(op.tool.clone()).await),
        };
        self.deliver(result).await;
        println!(
            "{}",
            audit_line(Utc::now(), &op, &verdict, started.elapsed().as_millis())
        );
    }

    /// Post a result: [`RESULT_TIMEOUT`] per attempt, up to [`RESULT_RETRIES`]
    /// retries on a transport error. A 404 means the control plane stopped
    /// waiting — nothing to do but move on.
    async fn deliver(&self, result: DeviceResult) {
        let id = result.operation_id;
        let url = self.url(&format!("/operations/{id}/result"));
        for attempt in 0..=RESULT_RETRIES {
            let sent = self
                .http
                .post(&url)
                .bearer_auth(self.cfg.token.expose())
                .timeout(RESULT_TIMEOUT)
                .json(&result)
                .send()
                .await;
            match sent {
                Ok(r) if r.status().is_success() => return,
                Ok(r) if r.status().as_u16() == 404 => {
                    eprintln!("operation {id}: the control plane no longer wants this result");
                    return;
                }
                Ok(r) => {
                    eprintln!(
                        "operation {id}: result refused (HTTP {})",
                        r.status().as_u16()
                    );
                    return;
                }
                Err(e) if attempt < RESULT_RETRIES => {
                    eprintln!(
                        "operation {id}: result not delivered ({}); retrying",
                        transport_reason(&e)
                    );
                }
                Err(e) => {
                    eprintln!(
                        "operation {id}: result not delivered ({}); giving up",
                        transport_reason(&e)
                    );
                }
            }
        }
    }
}

/// A transport error in words, without the request URL reqwest embeds (the
/// URL carries no secret, but keeps the line short).
fn transport_reason(e: &reqwest::Error) -> String {
    if e.is_connect() {
        "control plane unreachable".into()
    } else if e.is_timeout() {
        "timed out".into()
    } else {
        "transport error".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;

    fn all() -> Vec<String> {
        CAPABILITIES.iter().map(|c| c.name.to_string()).collect()
    }

    fn cfg() -> EndpointConfig {
        EndpointConfig {
            control_url: "http://127.0.0.1:8787".into(),
            device_id: Uuid::now_v7(),
            name: "dev-machine-01".into(),
            token: DeviceToken(format!("{DEVICE_TOKEN_PREFIX}{}", "ab".repeat(32))),
            capabilities: all(),
        }
    }

    fn op(device_id: Uuid, tool: &str) -> DeviceOperation {
        let now = Utc::now();
        DeviceOperation {
            protocol: PROTOCOL_VERSION,
            operation_id: Uuid::now_v7(),
            device_id,
            session_id: Uuid::now_v7(),
            tool: tool.into(),
            arguments: json!({}),
            issued_at: now,
            expires_at: now + TimeDelta::seconds(30),
        }
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fbx-endpoint-{tag}-{}", Uuid::now_v7()));
        dir.join("nested").join("endpoint.json")
    }

    // ── config ──

    #[test]
    fn config_round_trips_through_the_file() {
        let path = scratch("roundtrip");
        let c = cfg();
        write_config(&path, &c, false).unwrap();
        assert_eq!(load_config(&path, "fluidbox").unwrap(), c);
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn config_is_created_private_and_its_new_parent_too() {
        use std::os::unix::fs::PermissionsExt;
        let path = scratch("mode");
        write_config(&path, &cfg(), false).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let dir = std::fs::metadata(path.parent().unwrap()).unwrap();
        assert_eq!(dir.permissions().mode() & 0o777, 0o700);
        // --force replaces through a fresh private file, so the mode holds.
        write_config(&path, &cfg(), true).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn a_group_or_world_accessible_config_is_refused_with_the_fix() {
        use std::os::unix::fs::PermissionsExt;
        let path = scratch("loose");
        write_config(&path, &cfg(), false).unwrap();
        for mode in [0o640, 0o604, 0o660, 0o644] {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            let err = load_config(&path, "fluidbox").unwrap_err().to_string();
            assert!(err.contains("chmod 600"), "{mode:o}: {err}");
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn an_existing_config_is_not_overwritten_without_force() {
        let path = scratch("force");
        let first = cfg();
        write_config(&path, &first, false).unwrap();
        let err = write_config(&path, &cfg(), false).unwrap_err().to_string();
        assert!(err.contains("--force"), "{err}");
        assert_eq!(load_config(&path, "fluidbox").unwrap(), first);
        let second = cfg();
        write_config(&path, &second, true).unwrap();
        assert_eq!(load_config(&path, "fluidbox").unwrap(), second);
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn a_missing_config_says_how_to_enroll() {
        let err = load_config(Path::new("/nonexistent/fbx/endpoint.json"), "./fluidbox")
            .unwrap_err()
            .to_string();
        assert!(err.contains("./fluidbox endpoint enroll"), "{err}");
    }

    #[test]
    fn the_token_never_appears_in_debug_or_display() {
        let c = cfg();
        let secret = c.token.expose().to_string();
        for shown in [format!("{c:?}"), format!("{c:#?}"), c.to_string()] {
            assert!(!shown.contains(&secret), "{shown}");
            assert!(!shown.contains(DEVICE_TOKEN_PREFIX), "{shown}");
        }
        // …but it is in the file, which is the point of the file.
        assert!(serde_json::to_string(&c).unwrap().contains(&secret));
    }

    #[test]
    fn a_config_with_a_foreign_token_or_unknown_capability_is_refused() {
        let mut c = cfg();
        c.token = DeviceToken("fbx_pat_x".into());
        assert!(c.validate().is_err());
        let mut c = cfg();
        c.capabilities.push("run_shell".into());
        assert!(c.validate().is_err());
    }

    #[test]
    fn plain_http_is_flagged_only_off_loopback() {
        for safe in [
            "http://127.0.0.1:8787",
            "http://localhost:8787",
            "http://[::1]:8787",
            "https://cp.example.com",
        ] {
            assert!(!exposed_on_network(safe), "{safe}");
        }
        for exposed in ["http://cp.example.com", "http://10.0.0.5:8787"] {
            assert!(exposed_on_network(exposed), "{exposed}");
        }
    }

    // ── decide ──

    #[test]
    fn a_well_formed_operation_executes() {
        let me = Uuid::now_v7();
        let mut seen = SeenOps::new(8);
        let o = op(me, "get_health");
        assert_eq!(
            decide(&o, me, &all(), &mut seen, Utc::now()),
            Decision::Execute
        );
        assert!(seen.contains(&o.operation_id));
    }

    #[test]
    fn every_refusal_becomes_a_failed_result_with_its_message() {
        use fluidbox_core::device::Refusal;
        let me = Uuid::now_v7();
        let now = Utc::now();
        let mut cases: Vec<(DeviceOperation, Vec<String>, Refusal)> = Vec::new();
        let mut o = op(me, "get_health");
        o.protocol = PROTOCOL_VERSION + 1;
        cases.push((o, all(), Refusal::UnsupportedProtocol));
        cases.push((
            op(Uuid::now_v7(), "get_health"),
            all(),
            Refusal::WrongDevice,
        ));
        cases.push((op(me, "run_shell"), all(), Refusal::UnknownCapability));
        cases.push((
            op(me, "get_health"),
            vec!["get_system_info".into()],
            Refusal::CapabilityDisabled,
        ));
        let mut o = op(me, "get_health");
        o.arguments = json!({"path": "/"});
        cases.push((o, all(), Refusal::UnexpectedArguments));
        let mut o = op(me, "get_health");
        o.expires_at = now - TimeDelta::hours(1);
        cases.push((o, all(), Refusal::Expired));

        for (o, enabled, want) in cases {
            let mut seen = SeenOps::new(8);
            let d = decide(&o, me, &enabled, &mut seen, now);
            let Decision::Refuse { code, message } = d else {
                panic!("{want:?} executed");
            };
            assert_eq!(code, want.code());
            assert_eq!(message, want.to_string());
            assert!(
                !seen.contains(&o.operation_id),
                "a refusal is not remembered"
            );
            let r = failed(o.operation_id, &message);
            assert!(!r.ok);
            assert!(r.output.is_none());
            assert_eq!(r.error.as_deref(), Some(want.to_string().as_str()));
        }
    }

    #[test]
    fn a_replayed_operation_is_refused() {
        let me = Uuid::now_v7();
        let mut seen = SeenOps::new(8);
        let o = op(me, "get_health");
        assert_eq!(
            decide(&o, me, &all(), &mut seen, Utc::now()),
            Decision::Execute
        );
        assert_eq!(
            decide(&o, me, &all(), &mut seen, Utc::now()),
            Decision::Refuse {
                code: "replayed",
                message: "operation already handled".into()
            }
        );
    }

    #[test]
    fn a_disabled_capability_is_refused_locally() {
        let me = Uuid::now_v7();
        let enabled = enabled_set(&all(), &["get_health".into()]).unwrap();
        assert!(!enabled.contains(&"get_health".to_string()));
        let mut seen = SeenOps::new(8);
        let d = decide(&op(me, "get_health"), me, &enabled, &mut seen, Utc::now());
        assert!(
            matches!(
                d,
                Decision::Refuse {
                    code: "capability_disabled",
                    ..
                }
            ),
            "{d:?}"
        );
        assert!(enabled_set(&all(), &["get_helth".into()]).is_err(), "typo");
        assert!(enabled_set(&["get_health".into()], &["get_health".into()]).is_err());
    }

    #[test]
    fn the_replay_cache_is_bounded() {
        let mut seen = SeenOps::new(3);
        let ids: Vec<Uuid> = (0..5).map(|_| Uuid::now_v7()).collect();
        for id in &ids {
            assert!(seen.insert(*id));
        }
        assert_eq!(seen.len(), 3);
        assert!(!seen.contains(&ids[0]) && !seen.contains(&ids[1]));
        assert!(ids[2..].iter().all(|id| seen.contains(id)));
        assert!(!seen.insert(ids[4]), "a remembered id is a repeat");
        assert_eq!(seen.len(), 3);
    }

    #[test]
    fn oversized_output_and_failures_are_reported_not_sent() {
        let id = Uuid::now_v7();
        let (r, v) = finish(id, Ok(json!({"x": "a".repeat(MAX_RESULT_BYTES)})));
        assert!(!r.ok && r.output.is_none());
        assert_eq!(r.error.as_deref(), Some("result too large"));
        assert_eq!(v, "failed:too_large");
        let (r, v) = finish(id, Err(ExecFailure::TimedOut));
        assert_eq!(r.error.as_deref(), Some("capability timed out"));
        assert_eq!(v, "failed:timeout");
        let (r, v) = finish(id, Ok(json!({"ok": 1})));
        assert!(r.ok && r.error.is_none());
        assert_eq!(v, "executed");
    }

    #[test]
    fn an_unknown_tool_has_no_executor_and_does_not_panic() {
        assert_eq!(execute("run_shell"), Err(ExecFailure::Error));
        assert_eq!(execute(""), Err(ExecFailure::Error));
    }

    #[test]
    fn the_audit_line_carries_ids_and_verdict_but_no_output_and_no_forged_lines() {
        let mut o = op(Uuid::now_v7(), "get_health\nFAKE verdict=executed");
        let line = audit_line(Utc::now(), &o, "refused:unknown_capability", 7);
        assert_eq!(line.lines().count(), 1, "{line}");
        assert!(line.contains(&format!("op={}", o.operation_id)));
        assert!(line.contains(&format!("session={}", o.session_id)));
        assert!(line.contains("verdict=refused:unknown_capability"));
        assert!(line.ends_with("duration_ms=7"));
        o.tool = "get_health".into();
        assert!(audit_line(Utc::now(), &o, "executed", 1).contains("tool=get_health "));
    }

    #[test]
    fn backoff_doubles_to_the_cap_and_resets() {
        let mut b = Backoff::new();
        let steps: Vec<u64> = (0..7).map(|_| b.step().as_secs()).collect();
        assert_eq!(steps, [1, 2, 4, 8, 16, 30, 30]);
        b.reset();
        assert_eq!(b.step().as_secs(), 1);
    }

    #[test]
    fn an_instant_idle_answer_is_floored_and_a_long_poll_is_not() {
        assert_eq!(idle_pause(Duration::ZERO), Duration::from_secs(1));
        assert_eq!(
            idle_pause(Duration::from_millis(400)),
            Duration::from_millis(600)
        );
        assert_eq!(idle_pause(Duration::from_secs(1)), Duration::ZERO);
        assert_eq!(idle_pause(Duration::from_secs(25)), Duration::ZERO);
    }

    #[test]
    fn poll_statuses_map_to_outcomes() {
        assert!(matches!(classify_poll(204, ""), PollOutcome::Idle));
        assert!(matches!(classify_poll(401, ""), PollOutcome::Unauthorized));
        assert!(matches!(classify_poll(404, ""), PollOutcome::Disabled));
        assert!(matches!(classify_poll(503, ""), PollOutcome::Transient(_)));
        let o = op(Uuid::now_v7(), "get_health");
        let body = serde_json::to_string(&PollResponse {
            operation: o.clone(),
        })
        .unwrap();
        assert!(matches!(classify_poll(200, &body), PollOutcome::Work(w) if *w == o));
        // An extra field is refused by the wire type, but still reported back.
        let mut v: Value = serde_json::from_str(&body).unwrap();
        v["operation"]["command"] = json!("rm -rf /");
        assert!(
            matches!(classify_poll(200, &v.to_string()), PollOutcome::Malformed(id) if id == o.operation_id)
        );
        assert!(matches!(
            classify_poll(200, "nope"),
            PollOutcome::Transient(_)
        ));
    }

    // ── capabilities, for real ──

    fn assert_keys(v: &Value, keys: &[&str]) {
        let obj = v.as_object().expect("an object");
        for k in keys {
            assert!(obj.contains_key(*k), "missing {k}: {v}");
        }
        assert!(serde_json::to_vec(v).unwrap().len() <= MAX_RESULT_BYTES);
    }

    #[test]
    fn get_system_info_reads_this_machine() {
        let v = execute("get_system_info").unwrap();
        assert_keys(
            &v,
            &[
                "hostname",
                "os_name",
                "os_version",
                "kernel_version",
                "arch",
                "cpu_brand",
                "cpu_cores",
                "total_memory_bytes",
                "uptime_secs",
                "endpoint_client_version",
            ],
        );
        assert!(!v["hostname"].as_str().unwrap_or("").is_empty(), "{v}");
        assert!(v["cpu_cores"].as_u64().unwrap_or(0) >= 1, "{v}");
    }

    #[test]
    fn get_health_reads_load_without_listing_processes() {
        let v = execute("get_health").unwrap();
        assert_keys(
            &v,
            &[
                "load_average",
                "cpu_usage_percent",
                "memory",
                "swap",
                "uptime_secs",
            ],
        );
        assert_keys(
            &v["memory"],
            &["total_bytes", "used_bytes", "available_bytes"],
        );
        assert_keys(&v["swap"], &["total_bytes", "used_bytes"]);
        assert!(v.get("processes").is_none());
    }

    #[test]
    fn get_disk_usage_lists_at_most_32_mounts() {
        let v = execute("get_disk_usage").unwrap();
        assert_keys(&v, &["disks"]);
        let disks = v["disks"].as_array().expect("disks is an array");
        assert!(disks.len() <= MAX_DISKS);
        for d in disks {
            assert_keys(
                d,
                &[
                    "mount_point",
                    "file_system",
                    "total_bytes",
                    "available_bytes",
                    "used_percent",
                ],
            );
        }
    }
}
