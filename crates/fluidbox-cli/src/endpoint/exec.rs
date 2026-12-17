//! Capabilities: the whole execution surface of the endpoint client.

use anyhow::{bail, Result};
use fluidbox_core::device::{is_capability, CAPABILITIES};
use serde_json::{json, Value};

use super::admit::ExecFailure;
use super::{EXEC_TIMEOUT, MAX_DISKS};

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
pub(super) async fn run_capability(tool: String) -> std::result::Result<Value, ExecFailure> {
    let task = tokio::task::spawn_blocking(move || execute(&tool));
    match tokio::time::timeout(EXEC_TIMEOUT, task).await {
        Err(_) => Err(ExecFailure::TimedOut),
        Ok(Err(_)) => Err(ExecFailure::Crashed),
        Ok(Ok(out)) => out,
    }
}
