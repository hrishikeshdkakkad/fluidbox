use super::{AppState, SandboxHandle, TenantScope, PROBE_TIMEOUT};
use std::time::Duration;

/// None means the durable work was deferred. It must never be interpreted
/// as a timeout or a successful runner exit. Only the read-only wait races
/// shutdown, so collection and deletion can never overlap a new driver.
pub(super) async fn wait_runner_exit(
    state: &AppState,
    scope: TenantScope,
    claim: &fluidbox_db::FinalizationRow,
    handle: &SandboxHandle,
    deadline: chrono::DateTime<chrono::Utc>,
) -> Option<bool> {
    tokio::select! {
        biased;
        _ = state.finalizer_drain.stopping() => {
            if let Err(error) = fluidbox_db::release_finalization_claim(&state.pool, scope, claim).await {
                tracing::warn!(session_id = %claim.session_id, %error, "failed to hand back finalization claim at shutdown");
            }
            None
        }
        exited = poll_runner_exit(state, handle, deadline) => Some(exited),
    }
}

/// Poll until the runner container is no longer live or the deadline passes;
/// returns true iff the runner exited. Probes FIRST — crash recovery with an
/// already-expired deadline still gets one look (the runner may have exited
/// in time; L6) — and each probe is individually bounded so a hung provider
/// call cannot overrun the finalize claim.
async fn poll_runner_exit(
    state: &AppState,
    handle: &SandboxHandle,
    deadline: chrono::DateTime<chrono::Utc>,
) -> bool {
    let mut try_notify = true;
    loop {
        match tokio::time::timeout(PROBE_TIMEOUT, state.provider.state(handle)).await {
            Ok(Ok(st)) if !st.is_live() => return true,
            _ => {}
        }
        let remaining = deadline - chrono::Utc::now();
        if remaining <= chrono::Duration::zero() {
            return false;
        }
        // Never collect on the notification alone. Re-probe even after a
        // timeout. Unsupported or failed waits keep the original poll cadence.
        if try_notify {
            try_notify = false;
            let budget = remaining.to_std().unwrap_or_default().min(PROBE_TIMEOUT);
            match tokio::time::timeout(budget, state.provider.wait_for_exit(handle)).await {
                Ok(true) | Err(_) => continue,
                Ok(false) => {}
            }
        }
        let nap = remaining.num_milliseconds().clamp(50, 750) as u64;
        tokio::time::sleep(Duration::from_millis(nap)).await;
    }
}
