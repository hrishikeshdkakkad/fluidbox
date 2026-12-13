//! Session lifecycle driver. The server is the single status writer; the
//! runner only reports events/heartbeats/result. This module owns the
//! transitions, the sandbox, workspace init, budget enforcement, and the
//! durable terminal finalizer.
//!
//! **Durable finalizer (K8s design 2026-07-15, Phase 0).** Every terminal
//! path — result, cancel, fail, watchdog, budget — funnels through
//! `begin_finalize` → a persisted `session_finalizations` intent + a
//! `cancelling`/`finalizing` state → `drive_finalization`, which collects the
//! diff artifact BEFORE the terminal transition. Because delivery enqueue
//! rides terminal entry (in `transition`), collection can never race the
//! artifact. The intent is persisted before `/result` ACKs, and a
//! restart-recoverable worker re-drives any interrupted finalization, so a
//! crash mid-finalize strands nothing.

use crate::capture::{record_missing, store_collected};
use crate::ledger;
use crate::state::AppState;
use fluidbox_core::event::{Actor, EventBody};
use fluidbox_core::spec::{RunSpec, WorkspaceSpec};
use fluidbox_core::state::SessionStatus;
use fluidbox_core::traits::{
    CollectContext, CollectedArtifacts, SandboxHandle, SandboxSpec, SandboxTokens,
};
use fluidbox_db::{SessionRow, TenantScope};
/// Short alias for the closed failure classification. Used on every error record
/// in this module — `error_kind` is what an alert groups on, so it is spelled
/// from the vocabulary rather than typed at each site.
use fluidbox_obs::field::error_kind as EK;
use std::path::PathBuf;
use std::time::Duration;
use tracing::Instrument as _;
use uuid::Uuid;

const SESSION_TOKEN_TTL_SECS: i64 = 3 * 3600;

/// Cancellation quiesce deadline: three 10 s heartbeat opportunities + jitter
/// (settled Q5; 20 s rejected as only two opportunities). Past it, a racing
/// worktree is never collected — the diff is recorded `artifact_missing`.
const QUIESCE_DEADLINE_SECS: i64 = 30;

/// Bounded wait for the runner container to exit before terminal collection
/// on paths where no cooperative quiesce ran — the design's "await
/// runner-container termination → collect" applies to EVERY path (M1), and
/// a live worktree is never read (a torn diff must not become the
/// authoritative audit artifact).
const EXIT_WAIT_SECS: i64 = 30;

/// Every provider `state()` probe inside the finalizer is individually
/// bounded so one hung provider call can never overrun the claim.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// A finalization claim older than this is re-drivable (the previous driver
/// crashed). Long-running transfers renew the claim alongside the lease.
const FINALIZE_CLAIM_STALE_SECS: i64 = fluidbox_db::system_worker::FINALIZE_CLAIM_STALE_SECS;

/// A finalize whose session has NO stored handle may be racing provisioning:
/// Docker creates and starts the container BEFORE `provision` returns, and
/// discovery is only a snapshot (the container may appear a moment later).
/// Collection therefore waits this long after the intent landed — enough for
/// the provisioning path to either persist the handle or hit the attach
/// fence (which hands off the source) — before trusting "no sandbox".
/// Applies only when a diff is expected (a pre-launch failure with no
/// workspace never waits).
const PROVISION_SETTLE_SECS: i64 = 120;

/// Whether a handle-less session's provisioning might still be in flight — the
/// only reason collection waits out `PROVISION_SETTLE_SECS` instead of asking
/// the provider straight away.
///
/// A `failed` intent never qualifies. Only two callers record one: the run
/// driver, from its own error path — so provisioning is over, and if it left a
/// pod behind the provider's truth (`list_managed`) finds it immediately — and
/// the heartbeat watchdog, whose session was running and therefore has a
/// handle. Waiting here used to cost every provisioning failure two minutes in
/// `finalizing` (visible on the timeline) for a race that cannot happen.
fn provisioning_may_be_in_flight(
    outcome: &str,
    intent_created: chrono::DateTime<chrono::Utc>,
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    outcome != "failed" && now < intent_created + chrono::Duration::seconds(PROVISION_SETTLE_SECS)
}

/// How long a per-session driver lease is honored without a renew. Short enough
/// that a crashed replica's sessions are re-drivable within a couple of worker
/// ticks, long enough to cover the gaps between a healthy driver's renews (which
/// happen at every lifecycle step). Bounded overlap with the 420 s finalization
/// claim window and the 300 s driver timeout, so two drivers still never overlap.
///
/// **This TTL is the multi-replica cancel latency (review, minor).** A replica
/// that finishes `run()` leaves its lease standing — nothing releases it on the
/// way out, and only a driver renews. So a cancel that arrives on a DIFFERENT
/// replica finds an unexpired lease, hands the finalization claim straight back
/// (`drive_finalization`'s `hold_lease` early return) and waits for the 20 s
/// `finalize_worker` tick to try again. Worst case is the lease's remaining life
/// plus a full worker period — up to ~50 s, typically ~30-40 s — before the
/// wind-down actually starts. The user-visible status flips immediately (`cancel`
/// is an UNFENCED intent write accepted on any replica); it is the sandbox
/// teardown that waits. Single-replica deployments never see this: the holder and
/// the receiver are the same process, so `hold_lease` renews and proceeds. Cutting
/// the TTL shortens the stall but raises the risk of stealing a session from a
/// slow-but-live driver; releasing the lease at the end of `run()` is the real
/// fix and is not built.
pub(crate) const SESSION_LEASE_TTL_SECS: i64 = 30;

/// This replica's identity, minted ONCE per process (Phase E, #33; Gap 13).
///
/// It is the `orchestrator_owner_id` written into every session lease this
/// process takes — an identity, never a credential: it grants nothing, it only
/// lets the database say "the driver that holds this session is (not) me", which
/// is what turns the lease's monotonic `orchestrator_epoch` into a usable fencing
/// token. Regenerated on restart BY DESIGN: a restarted process is a new driver
/// and must re-acquire (bumping the epoch, invalidating anything the dead process
/// had in flight).
pub fn replica_id() -> Uuid {
    static REPLICA_ID: std::sync::LazyLock<Uuid> = std::sync::LazyLock::new(Uuid::now_v7);
    *REPLICA_ID
}

/// Take (or renew) this replica's driver lease on `id` and return the epoch to
/// fence subsequent mutations with. `None` means ANOTHER replica holds an
/// unexpired lease — this driver must stop mutating the session and let the owner
/// finish (its own finalization claim / worker tick will re-drive if the owner
/// dies).
///
/// Calling this repeatedly is the renew: the same owner keeps the same epoch, so
/// a healthy driver's fence never moves under its own feet. Re-taking a lease of
/// OURS that merely lapsed (nobody stole it) also keeps the epoch — the bump is
/// gated on the owner actually changing. That is deliberate: self-fencing on a
/// lapse would kill any launch slower than the lease TTL, and the
/// `hold_lease(..) != Some(epoch)` re-proofs before `provision` and
/// `collect_artifacts` depend on the epoch surviving a slow turn. The fence
/// protects against a DIFFERENT owner having moved the session on, which is
/// exactly when the epoch does move.
async fn hold_lease(state: &AppState, scope: TenantScope, id: Uuid) -> Option<i64> {
    match fluidbox_db::acquire_session_lease(
        &state.pool,
        scope,
        id,
        replica_id(),
        SESSION_LEASE_TTL_SECS,
    )
    .await
    {
        Ok(Some(epoch)) => Some(epoch),
        Ok(None) => {
            tracing::info!(session_id = %id, "another replica holds the orchestrator lease");
            None
        }
        // A transient DB error is NOT proof of a lost lease, but it IS a reason to
        // stop mutating: without a proven epoch there is no fencing token to carry.
        Err(e) => {
            tracing::warn!(session_id = %id, error = %e, error_kind = EK::DB, "orchestrator lease acquire failed");
            None
        }
    }
}

/// Spawn the full run of a freshly-created session in the background.
pub fn spawn_run(state: AppState, session_id: Uuid) {
    tokio::spawn(async move {
        // The run span wraps the ENTIRE launch, so every record any layer emits
        // beneath it — a provider call, a workspace fetch, a database error deep
        // in a helper — is attributable to this run without that layer knowing
        // the run exists. The tenant is filled in a query later, inside `run`,
        // by `record_tenant`; until then records still carry the session.
        let span = fluidbox_obs::span::run(&session_id.to_string(), None);
        async {
            if let Err(e) = run(state.clone(), session_id).await {
                tracing::error!(session_id = %session_id, error = %e, "run failed");
                fail(&state, session_id, &format!("{e}")).await;
            }
        }
        .instrument(span)
        .await;
    });
}

/// What a transition attempt actually did. The distinction that matters is the
/// third arm: a compare-and-set that matched no row (the state moved, another
/// driver owns it) and a compare-and-set that never reached the database are
/// completely different facts, and a caller that cleaned something up before
/// transitioning MUST be able to tell them apart. Collapsing both to `false` —
/// which is what the `bool` forms below still do, correctly, for callers whose
/// only question is "did I win" — hid a stalled run behind a transient error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransitionOutcome {
    /// The CAS matched: this caller is the single winner and the side effects
    /// (ledger event, terminal fan-out) have fired.
    Applied,
    /// The CAS matched no row: the session is not in a state this edge leaves,
    /// or another replica moved it first. Nothing was written; nothing is owed.
    Refused,
    /// The statement did not complete. The intended state is NOT persisted and
    /// the caller's own preceding work may already be undone — this must never
    /// be mistaken for `Refused`.
    Failed,
}

impl TransitionOutcome {
    fn applied(self) -> bool {
        self == TransitionOutcome::Applied
    }
}

pub(crate) async fn transition(
    state: &AppState,
    scope: TenantScope,
    id: Uuid,
    next: SessionStatus,
    reason: Option<&str>,
) -> bool {
    transition_inner(
        state,
        scope,
        id,
        next,
        reason,
        fluidbox_db::transition_session(&state.pool, scope, id, next, reason).await,
    )
    .await
    .applied()
}

/// The epoch-fenced form of [`transition`] — the one DRIVER lifecycle mutations
/// use (Phase E, #33; Gap 13). `expected_epoch` is the fencing token the driver
/// got from its lease; if another replica has since stolen the session the epoch
/// has moved and this transition matches zero rows, so a stale driver cannot
/// overwrite the new owner's lifecycle work or re-fire its terminal side effects.
///
/// Request-side intent writes stay on the UNFENCED [`transition`]: `cancel`,
/// `finalize_forced`, `fail`, and `maybe_resume` are idempotent CAS-style
/// statements whose job is to be accepted from any replica at any time; fencing
/// them would make a cancel depend on which replica happened to own the driver.
async fn transition_fenced(
    state: &AppState,
    scope: TenantScope,
    id: Uuid,
    next: SessionStatus,
    reason: Option<&str>,
    expected_epoch: i64,
) -> bool {
    transition_fenced_outcome(state, scope, id, next, reason, expected_epoch)
        .await
        .applied()
}

/// [`transition_fenced`] for the one caller that must distinguish "the CAS
/// matched nothing" from "the write failed" — see [`TransitionOutcome`].
async fn transition_fenced_outcome(
    state: &AppState,
    scope: TenantScope,
    id: Uuid,
    next: SessionStatus,
    reason: Option<&str>,
    expected_epoch: i64,
) -> TransitionOutcome {
    transition_inner(
        state,
        scope,
        id,
        next,
        reason,
        fluidbox_db::transition_session_fenced(
            &state.pool,
            scope,
            id,
            next,
            reason,
            expected_epoch,
        )
        .await,
    )
    .await
}

/// Shared tail of both transition forms: the ledger event and the terminal-entry
/// side effects (token revocation + delivery enqueue) ride the SINGLE winner of
/// whichever compare-and-set the caller ran.
async fn transition_inner(
    state: &AppState,
    scope: TenantScope,
    id: Uuid,
    next: SessionStatus,
    reason: Option<&str>,
    outcome: sqlx::Result<Option<(SessionStatus, fluidbox_db::SessionRow)>>,
) -> TransitionOutcome {
    match outcome {
        Ok(Some((from, row))) => {
            ledger::record(
                state,
                scope,
                id,
                Actor::System,
                EventBody::StatusChanged {
                    from: from.as_str().into(),
                    to: next.as_str().into(),
                    reason: reason.map(|s| s.to_string()),
                },
            )
            .await;
            // Operational metrics (Phase F, #34): this is the single status-writer
            // funnel, so the active-runs gauge and lifecycle counters are exact —
            // one CAS winner, one count. The gauge moves only on the band edges
            // (see `metrics::active_delta`); a `dec` saturates at zero.
            match crate::metrics::active_delta(from, next) {
                1 => state.metrics.active_runs.inc(),
                -1 => state.metrics.active_runs.dec(),
                _ => {}
            }
            // Provisioning latency: measured ONLY on the initializing→running edge
            // (the sandbox is ready), never on a re-entry to running from an
            // approval pause, so the histogram is not polluted by mid-run pauses.
            if from == SessionStatus::Initializing && next == SessionStatus::Running {
                let ms = (chrono::Utc::now() - row.created_at).num_milliseconds();
                if ms >= 0 {
                    state.metrics.run_provisioning_ms.observe(ms as f64);
                }
            }
            if next.is_terminal() {
                // The terminal outcome label is the status' own name
                // (completed | failed | cancelled | budget_exceeded).
                state.metrics.runs_terminal.inc(next.as_str());
                // Defense-in-depth: kill the session's tokens the moment it
                // goes terminal so a still-running or leaked token can't reach
                // the facade/gateway. The PRIMARY guard is each endpoint's own
                // terminal/wind-down check.
                if let Err(e) = fluidbox_db::revoke_session_tokens(&state.pool, scope, id).await {
                    tracing::warn!(session_id = %id, error = %e, error_kind = EK::DB, "revoking session tokens failed");
                }
                // Same reasoning for network authority: surrender it the moment
                // the run is over. Idempotent by CAS, so the reconciler's retry
                // below and the abandon paths can all call it safely.
                crate::netgrant::revoke_enforcement(state, scope, id, "run terminal").await;
                // Publication is decoupled: enqueue rows; the delivery worker
                // owns retries. Fires on terminal entry — reachable ONLY from
                // `finalizing`, so the diff artifact is already stored when
                // delivery is enqueued. A partial/failed enqueue here is
                // healed by the terminal reconciler (per-destination
                // idempotent) before the intent is ever released.
                let _ = crate::deliveries::enqueue_for_session(state, id).await;
            }
            TransitionOutcome::Applied
        }
        Ok(None) => TransitionOutcome::Refused,
        Err(e) => {
            tracing::error!(session_id = %id, to = ?next, error = %e, error_kind = EK::DB, "status transition failed");
            TransitionOutcome::Failed
        }
    }
}

/// What a finalize entry point achieved — callers key their ACK/retry off
/// this. `DbError` means the intent was NOT durably persisted: the caller
/// must surface a retryable error (a 5xx to the runner), never a success.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinalizeStart {
    /// Intent durably persisted (`created` iff by this call); driver kicked.
    Persisted {
        created: bool,
    },
    AlreadyTerminal,
    Missing,
    DbError,
}

/// The named request shape all entry points reduce to (summary and reason
/// are distinct fields on the intent row — never the same string twice).
struct FinalizeParams<'a> {
    outcome: &'a str,
    summary: Option<&'a str>,
    reason: Option<&'a str>,
    want_quiesce: bool,
}

/// The runner reported its own result (`/result`): it is exiting by
/// contract, so no quiesce — the universal exit-wait before collection
/// covers the shutdown tail.
pub async fn finalize_reported(
    state: &AppState,
    id: Uuid,
    outcome: &str,
    summary: Option<&str>,
) -> FinalizeStart {
    begin_finalize(
        state,
        id,
        FinalizeParams {
            outcome,
            summary,
            reason: None,
            want_quiesce: false, // the runner exits on its own after /result
        },
        None,
    )
    .await
}

/// The control plane is stopping a run the runner did not end itself
/// (wall-clock / token / cost / tool-call budgets): the runner is LIVE, so
/// it must be told to stop (quiesce via its heartbeat) and given the
/// deadline BEFORE collection — Docker enforces no pod deadline, and a
/// still-writing worktree must never be collected.
pub async fn finalize_forced(
    state: &AppState,
    id: Uuid,
    outcome: &str,
    reason: &str,
) -> FinalizeStart {
    begin_finalize(
        state,
        id,
        FinalizeParams {
            outcome,
            summary: None,
            reason: Some(reason),
            want_quiesce: true,
        },
        None,
    )
    .await
}

/// Terminal failure. Same durable path — a failed run still collects
/// whatever the agent produced, after the runner stopped (quiesce for live
/// runners; pre-launch/dead sessions skip it via the locked snapshot).
pub async fn fail(state: &AppState, id: Uuid, reason: &str) -> FinalizeStart {
    // A worker/system entry with only a bare id: resolve the owning tenant once
    // (cross-tenant loader) so the RunError event is scoped, then hand the SAME
    // scope to begin_finalize so it does not re-load.
    let scope = match fluidbox_db::system_worker::get_session(&state.pool, id).await {
        Ok(Some(s)) => TenantScope::assume(s.tenant_id),
        Ok(None) => return FinalizeStart::Missing,
        Err(e) => {
            tracing::error!(session_id = %id, error = %e, error_kind = EK::DB, "cannot fail the run: tenant resolve failed");
            return FinalizeStart::DbError;
        }
    };
    ledger::record(
        state,
        scope,
        id,
        Actor::System,
        EventBody::RunError {
            message: reason.into(),
        },
    )
    .await;
    begin_finalize(
        state,
        id,
        FinalizeParams {
            outcome: "failed",
            summary: None,
            reason: Some(reason),
            want_quiesce: true,
        },
        Some(scope),
    )
    .await
}

/// Cancel a session (admin action, or a `replace` concurrency policy). Rides
/// the durable finalizer WITH quiesce: the runner is asked (via its heartbeat
/// response) to stop and NOT post `/result`, we wait up to 30 s for a clean
/// worktree, then collect. `Persisted { created: true }` means THIS call
/// recorded the cancellation; a lost race means some other outcome already
/// owns the run — callers must not report "cancelled" then.
pub async fn cancel(state: &AppState, scope: TenantScope, id: Uuid, reason: &str) -> FinalizeStart {
    // Callers reach this only after loading the session UNDER `scope` (the
    // authenticated handler proved ownership; the concurrency-replace path holds
    // the run it just resolved), so the tenant is already authorized — pass it
    // through instead of re-resolving it cross-tenant in begin_finalize.
    begin_finalize(
        state,
        id,
        FinalizeParams {
            outcome: "cancelled",
            summary: None,
            reason: Some(reason),
            want_quiesce: true,
        },
        Some(scope),
    )
    .await
}

/// Persist the terminal intent (transactionally, under the session row lock),
/// enter the wind-down state THE WINNING INTENT implies, and kick the driver.
/// Idempotent: a racing second caller receives the winner's row and derives
/// everything from it — its own outcome/quiesce arguments are discarded.
async fn begin_finalize(
    state: &AppState,
    id: Uuid,
    params: FinalizeParams<'_>,
    // Some when the caller ALREADY resolved (and authorized) the session's
    // tenant — the authenticated cancel path passes its scoped row's scope so
    // this does not re-load cross-tenant. None on the worker/system entries
    // (finalize_reported/forced, the crash-recovery `fail`), which hold only a
    // bare id and resolve it here.
    pre_scope: Option<TenantScope>,
) -> FinalizeStart {
    use fluidbox_db::BeginFinalization as B;
    let scope = match pre_scope {
        Some(s) => s,
        None => match fluidbox_db::system_worker::get_session(&state.pool, id).await {
            Ok(Some(s)) => TenantScope::assume(s.tenant_id),
            Ok(None) => return FinalizeStart::Missing,
            Err(e) => {
                tracing::error!(session_id = %id, error = %e, error_kind = EK::DB, "cannot begin finalization: tenant resolve failed");
                return FinalizeStart::DbError;
            }
        },
    };
    let begun = fluidbox_db::begin_finalization(
        &state.pool,
        scope,
        id,
        params.outcome,
        params.summary,
        params.reason,
        params.want_quiesce,
        QUIESCE_DEADLINE_SECS,
    )
    .await;
    let (row, created, status) = match begun {
        Ok(B::Persisted {
            row,
            created,
            session_status,
        }) => (row, created, session_status),
        Ok(B::AlreadyTerminal) => return FinalizeStart::AlreadyTerminal,
        Ok(B::Missing) => return FinalizeStart::Missing,
        Err(e) => {
            // Fail closed: no durable intent → no wind-down transition and no
            // success ACK. The recovery worker joins on `session_finalizations`,
            // so an intent-less wind-down state would strand forever.
            tracing::error!(session_id = %id, error = %e, "begin_finalization failed — the run is NOT winding down");
            return FinalizeStart::DbError;
        }
    };

    // Enter the wind-down state the WINNING row implies (never this caller's
    // arguments — the /result⇄cancel race fix). Failure here is fine: the
    // driver re-materializes the state from the intent.
    if SessionStatus::parse(&status).is_some_and(|s| !s.is_winding_down()) {
        enter_winddown(state, scope, id, &row, None).await;
    }

    let state2 = state.clone();
    tokio::spawn(async move {
        drive_finalization(&state2, id).await;
    });
    FinalizeStart::Persisted { created }
}

/// Apply the wind-down state an intent implies — `Cancelling` iff the intent
/// wants quiesce (the runner's heartbeat channel keys off that status) —
/// emitting `QuiesceRequested` only when Cancelling actually LANDS, wherever
/// that happens (first caller or crash recovery). Derives only from the row.
/// `epoch` is `Some` on the DRIVER path (fenced by the session lease) and `None`
/// on the REQUEST path (`begin_finalize`, reached from cancel / `finalize_forced`
/// / watchdog `fail`). Request-side materialization deliberately stays unfenced:
/// it is the idempotent expression of an intent that ANY replica may record, and
/// making it depend on who currently drives the session would let a lease held
/// elsewhere swallow a user's cancel. The driver re-materializes the same state
/// under its own fence a moment later either way.
async fn enter_winddown(
    state: &AppState,
    scope: TenantScope,
    id: Uuid,
    intent: &fluidbox_db::FinalizationRow,
    epoch: Option<i64>,
) -> bool {
    let target = if intent.needs_quiesce {
        SessionStatus::Cancelling
    } else {
        SessionStatus::Finalizing
    };
    let applied = match epoch {
        Some(e) => transition_fenced(state, scope, id, target, intent.reason.as_deref(), e).await,
        None => transition(state, scope, id, target, intent.reason.as_deref()).await,
    };
    if applied && intent.needs_quiesce {
        ledger::record(
            state,
            scope,
            id,
            Actor::System,
            EventBody::QuiesceRequested {
                deadline_secs: QUIESCE_DEADLINE_SECS as u64,
            },
        )
        .await;
    }
    applied
}

/// The next wind-down action, derived EXCLUSIVELY from the persisted intent
/// and the current status (H5: a caller that lost the intent race acts on
/// the winner's row, never its own arguments). Pure — the race matrix is
/// unit-tested below without a database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WinddownStep {
    /// Apply active → Cancelling (the intent wants quiesce; the runner's
    /// heartbeat channel keys off that status).
    EnterCancelling,
    /// Apply active/Cancelling → Finalizing (no quiesce owed, or it resolved).
    EnterFinalizing,
    /// Wait for runner exit until the intent's deadline, then Finalizing.
    AwaitQuiesce(chrono::DateTime<chrono::Utc>),
    /// The intent wants quiesce but carries no deadline — malformed; leave it
    /// for retry/alerting, NEVER treat as an already-expired deadline (the
    /// old instant-timeout bug that discarded completed runs' diffs).
    Malformed,
    /// Already Finalizing → collect and terminalize.
    Collect,
    /// Already terminal → terminal-side effects + cleanup are still owed.
    Reconcile,
}

fn plan_step(
    needs_quiesce: bool,
    deadline: Option<chrono::DateTime<chrono::Utc>>,
    status: SessionStatus,
) -> WinddownStep {
    use SessionStatus::*;
    if status.is_terminal() {
        return WinddownStep::Reconcile;
    }
    match (status, needs_quiesce) {
        (Finalizing, _) => WinddownStep::Collect,
        (Cancelling, true) => match deadline {
            Some(d) => WinddownStep::AwaitQuiesce(d),
            None => WinddownStep::Malformed,
        },
        (Cancelling, false) => WinddownStep::EnterFinalizing,
        (_, true) => WinddownStep::EnterCancelling,
        (_, false) => WinddownStep::EnterFinalizing,
    }
}

/// Drive one session's finalization to a terminal state — and its terminal
/// cleanup to completion. Claim-guarded (one driver at a time), idempotent,
/// and safe to call repeatedly: every early return leaves the intent in
/// place, and the finalize worker re-drives it. Transient DB errors NEVER
/// release the intent — only a session that verifiably does not exist, or a
/// fully reconciled terminal session, does.
pub async fn drive_finalization(state: &AppState, id: Uuid) {
    // The finalize driver runs on a worker tick with no ambient request, so it
    // opens the run span itself. `.instrument` rather than `Span::enter`: this
    // function awaits at every step, and an entered guard held across an await
    // attributes whatever the executor runs next to THIS run.
    let span = fluidbox_obs::span::run(&id.to_string(), None);
    static DRIVERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
    let Ok(_guard) = DRIVERS.try_acquire() else {
        return;
    };
    drive_finalization_inner(state, id).instrument(span).await
}

async fn drive_finalization_inner(state: &AppState, id: Uuid) {
    // Recovery/terminal entry carries only a bare id (from the recovery worker
    // or a spawned finalize). Resolve the owning tenant once via the
    // cross-tenant loader; a finalization intent always has a session (FK), so
    // None here means nothing is left to drive.
    let scope = match fluidbox_db::system_worker::get_session(&state.pool, id).await {
        Ok(Some(s)) => TenantScope::assume(s.tenant_id),
        Ok(None) => return,
        Err(e) => {
            tracing::warn!(session_id = %id, error = %e, error_kind = EK::DB, retrying = true, "finalize drive: tenant resolve failed");
            return;
        }
    };
    let claimed =
        fluidbox_db::claim_finalization(&state.pool, scope, id, FINALIZE_CLAIM_STALE_SECS).await;
    let intent = match claimed {
        Ok(Some(i)) => i,
        Ok(None) => return, // another driver owns it, or no intent — nothing to do
        Err(e) => {
            tracing::warn!(session_id = %id, error = %e, error_kind = EK::DB, retrying = true, "finalize claim failed");
            return;
        }
    };

    // Phase E (#33; Gap 13): the finalization claim (0011) is session-scoped and
    // TIME-based only — no owner, no fencing token. The driver lease adds both.
    // Acquired AFTER the claim (the claim is still what serializes drivers) and
    // renewed at every loop turn; its epoch fences every lifecycle mutation below,
    // so a driver that stalled past its lease and had the session stolen cannot
    // resurrect a wind-down the new owner has moved past.
    let mut skip_collection = false;
    // Each arm either returns or strictly advances the machine
    // (active → Cancelling → Finalizing → collect/terminal → reconciled);
    // the bound is a belt against status flapping ever regressing.
    for _ in 0..6 {
        // Acquire on the first turn, renew on every later one (the same owner
        // keeps the same epoch). A lease held by ANOTHER replica stops this driver
        // rather than letting it mutate behind the owner.
        //
        // RELEASE THE CLAIM ON THE WAY OUT. `claim_finalization` above already
        // stamped `claimed_at`, so simply returning would park the intent for the
        // full 420 s stale window while this replica does no work — and every
        // replica's 20 s finalize worker would be turned away by that stamp. That
        // is a user-visible cancel stall in exactly the multi-replica mode this
        // lease exists to support (a cancel arriving on a non-holder while the
        // holder's lease is fresh). Same idiom as the provisioning-settle deferral
        // below: a deliberate hand-back releases, it does not squat.
        let Some(epoch) = hold_lease(state, scope, id).await else {
            fluidbox_db::release_finalization_claim(&state.pool, scope, id)
                .await
                .ok();
            return;
        };
        let session = match fluidbox_db::get_session(&state.pool, scope, id).await {
            Ok(Some(s)) => s,
            Ok(None) => {
                // Verifiably gone (not a transient error) — nothing left to
                // reconcile; release the intent.
                fluidbox_db::delete_finalization(&state.pool, scope, id)
                    .await
                    .ok();
                return;
            }
            Err(e) => {
                tracing::warn!(session_id = %id, error = %e, error_kind = EK::DB, retrying = true, "finalize drive: session read failed");
                return; // transient — leave the intent for the next drive
            }
        };

        match plan_step(
            intent.needs_quiesce,
            intent.quiesce_deadline,
            session.status_enum(),
        ) {
            WinddownStep::Reconcile => {
                finish_terminal_cleanup(state, &session, &intent).await;
                return;
            }
            WinddownStep::Malformed => {
                tracing::error!(
                    session_id = %id,
                    error_kind = EK::INTERNAL,
                    retrying = true,
                    "finalization intent wants quiesce but carries no deadline — malformed"
                );
                return;
            }
            WinddownStep::EnterCancelling | WinddownStep::EnterFinalizing => {
                // Re-materialize the wind-down state the intent implies
                // (covers the crash-between-persist-and-transition window).
                // On failure the loop re-reads: a racing writer may have
                // moved the session (fine — plan again); a transient DB
                // error leaves the intent for the next drive.
                if !enter_winddown(state, scope, id, &intent, Some(epoch)).await {
                    match fluidbox_db::get_session(&state.pool, scope, id).await {
                        Ok(Some(s))
                            if s.status_enum().is_winding_down()
                                || s.status_enum().is_terminal() => {} // progressed — re-plan
                        _ => return,
                    }
                }
            }
            WinddownStep::AwaitQuiesce(deadline) => {
                // Overwrite, never latch: a transient Finalizing-transition
                // failure loops back here, and a runner that exited by the
                // re-check must CLEAR an earlier skip verdict — a sticky flag
                // would discard a now-safe diff as quiesce_timeout.
                skip_collection = match session_handle(&session) {
                    Some(handle) => !wait_runner_exit(state, &handle, deadline).await,
                    None => false,
                };
                transition_fenced(
                    state,
                    scope,
                    id,
                    SessionStatus::Finalizing,
                    intent.reason.as_deref(),
                    epoch,
                )
                .await;
            }
            WinddownStep::Collect => {
                collect_and_terminalize(state, scope, id, &intent, skip_collection, epoch).await;
                return;
            }
        }
    }
}

/// The stored handle, distinguishing "never had one" from "stored but
/// unparseable" — the latter must NOT read as "sandbox gone" (a live
/// sandbox could hide behind garbage JSON).
enum StoredHandle {
    None,
    Unparseable,
    Handle(SandboxHandle),
}

fn session_handle_state(session: &SessionRow) -> StoredHandle {
    match &session.sandbox_handle {
        None => StoredHandle::None,
        Some(j) => match serde_json::from_value::<SandboxHandle>(j.clone()) {
            Ok(h) => StoredHandle::Handle(h),
            Err(_) => StoredHandle::Unparseable,
        },
    }
}

fn session_handle(session: &SessionRow) -> Option<SandboxHandle> {
    match session_handle_state(session) {
        StoredHandle::Handle(h) => Some(h),
        _ => None,
    }
}

/// Provider-truth fallback for sessions whose stored handle is absent or
/// unparseable: `list_managed` finds the sandbox by its session label, so a
/// cancel that raced provisioning (the handle not yet persisted — Docker
/// starts the container BEFORE `provision` returns) still gets waited on and
/// reaped instead of having its live worktree collected. `Err` is a provider
/// failure — the caller must treat the sandbox state as UNKNOWN and retry,
/// never as "gone".
async fn discover_handle(state: &AppState, id: Uuid) -> Result<Option<SandboxHandle>, ()> {
    match tokio::time::timeout(PROBE_TIMEOUT, state.provider.list_managed()).await {
        Ok(Ok(managed)) => Ok(managed
            .into_iter()
            .find(|(sid, _)| *sid == id)
            .map(|(_, h)| h)),
        _ => Err(()),
    }
}

/// Poll until the runner container is no longer live or the deadline passes;
/// returns true iff the runner exited. Probes FIRST — crash recovery with an
/// already-expired deadline still gets one look (the runner may have exited
/// in time; L6) — and each probe is individually bounded so a hung provider
/// call cannot overrun the finalize claim.
async fn wait_runner_exit(
    state: &AppState,
    handle: &SandboxHandle,
    deadline: chrono::DateTime<chrono::Utc>,
) -> bool {
    loop {
        match tokio::time::timeout(PROBE_TIMEOUT, state.provider.state(handle)).await {
            Ok(Ok(st)) if !st.is_live() => return true,
            _ => {}
        }
        let remaining = deadline - chrono::Utc::now();
        if remaining <= chrono::Duration::zero() {
            return false;
        }
        let nap = remaining.num_milliseconds().clamp(50, 750) as u64;
        tokio::time::sleep(Duration::from_millis(nap)).await;
    }
}

/// The prefix `record_missing` stores — also the evidence guard's test for
/// "only a missing-marker, not a real diff" (missing → collected upgrades on
/// retry are allowed; the reverse never is).
const MISSING_DIFF_PREFIX: &str = "(diff unavailable";

/// Collect the diff (unless skipped or already collected), store the
/// artifact or an explicit `artifact_missing`, make the single terminal
/// transition, then reconcile terminal side effects + cleanup. Every
/// persistence failure leaves the intent in place and returns — the finalize
/// worker re-drives; NOTHING destructive happens before the terminal
/// transition is confirmed.
async fn collect_and_terminalize(
    state: &AppState,
    scope: TenantScope,
    id: Uuid,
    intent: &fluidbox_db::FinalizationRow,
    skip_collection: bool,
    epoch: i64,
) {
    let Ok(Some(session)) = fluidbox_db::get_session(&state.pool, scope, id).await else {
        return;
    };

    let retention = session.run_spec["private_snapshot_v1_retention_secs"].as_u64();
    let driver = fluidbox_db::outputs::Driver {
        scope,
        session: id,
        epoch,
        claim: intent.attempts,
    };
    // A diff is only "expected" once the session had a workspace/sandbox — a
    // pre-launch failure records no artifact_missing noise.
    let expected_diff = session.started_at.is_some()
        || session.base_commit.is_some()
        || session.sandbox_handle.is_some();

    // Evidence guard: a re-driven finalization must never regress what a
    // previous drive stored. A real diff (including "(no changes)") is
    // final; a missing-marker may be upgraded by a successful re-collection
    // but never re-recorded.
    let stored = match fluidbox_db::diff_artifact_content(&state.pool, scope, id).await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(session_id = %id, error = %e, artifact_kind = "diff", retrying = true, "artifact read failed");
            return;
        }
    };
    let have_real_diff = stored
        .as_deref()
        .is_some_and(|c| !c.starts_with(MISSING_DIFF_PREFIX));
    let have_any_diff = stored.is_some();
    let record_missing_once = |reason: String| async move {
        if expected_diff && !have_any_diff {
            record_missing(state, scope, id, &reason).await
        } else {
            Ok(())
        }
    };

    // Collection itself is gated on `expected_diff`: a session that never
    // had a workspace/sandbox has nothing to collect BY DEFINITION, and a
    // finalize racing mid-materialization (base_commit/started_at/handle all
    // still unset) must not read — or store a "diff" of — a half-written
    // workspace. The launch path stops at its ownership checks; anything it
    // already wrote is removed by terminal cleanup.
    if !have_real_diff && expected_diff {
        if skip_collection {
            if record_missing_once("quiesce_timeout".into()).await.is_err() {
                return;
            }
        } else {
            // M1, universal: never read a worktree the runner may still be
            // writing — bounded wait for runner-container exit on EVERY
            // collect path, then collect; still live at the bound records
            // missing (a torn diff must not become the audit artifact).
            // A missing/unparseable stored handle is NOT "gone": Docker
            // starts the container before `provision` returns, so a finalize
            // that raced provisioning first lets provisioning settle (the
            // attach fence hands off the source), then consults provider
            // truth (list_managed by session label) before touching the
            // worktree.
            let handle = match session_handle_state(&session) {
                StoredHandle::Handle(h) => Some(h),
                StoredHandle::None
                    if provisioning_may_be_in_flight(
                        &intent.outcome,
                        intent.created_at,
                        chrono::Utc::now(),
                    ) =>
                {
                    tracing::info!(
                        session_id = %id,
                        retrying = true,
                        "artifact collection deferred: no sandbox handle stored yet (provisioning may be in flight)"
                    );
                    // A deliberate wait, not a failure: release the claim so
                    // the finalize worker retries at its cadence instead of
                    // waiting out the 420 s stale window.
                    fluidbox_db::release_finalization_claim(&state.pool, scope, id)
                        .await
                        .ok();
                    return;
                }
                StoredHandle::None | StoredHandle::Unparseable => {
                    match discover_handle(state, id).await {
                        Ok(h) => h,
                        Err(()) => {
                            tracing::warn!(
                                session_id = %id,
                                error_kind = EK::PROVIDER,
                                retrying = true,
                                "sandbox discovery failed"
                            );
                            return;
                        }
                    }
                }
            };
            let runner_gone = match &handle {
                Some(h) => {
                    let deadline = chrono::Utc::now() + chrono::Duration::seconds(EXIT_WAIT_SECS);
                    wait_runner_exit(state, h, deadline).await
                }
                None => true,
            };
            if !runner_gone {
                if record_missing_once("runner_still_live".into())
                    .await
                    .is_err()
                {
                    return;
                }
            } else {
                // Provider side effect ahead: re-prove the lease first. Reading a
                // worktree the new owner is already collecting (or has torn down)
                // would let a stale driver store a losing diff as the audit
                // artifact. `hold_lease` renews on success, so this also keeps the
                // lease alive across a slow collection's start.
                if hold_lease(state, scope, id).await != Some(epoch) {
                    tracing::info!(
                        session_id = %id,
                        "artifact collection abandoned: the orchestrator lease moved to another replica"
                    );
                    return;
                }
                let ctx = CollectContext {
                    session_id: id,
                    base_commit: session.base_commit.clone(),
                };
                let collected = match (retention, handle.as_ref()) {
                    (Some(ttl), Some(h)) => {
                        match crate::capture::collect(state, driver, h, &ctx, ttl).await {
                            Ok(Some(result)) => result,
                            Ok(None) => return,
                            Err(_) => {
                                tracing::warn!(session_id=%id,retrying=true,"output ownership or persistence unavailable");
                                return;
                            }
                        }
                    }
                    (_, None) => CollectedArtifacts::Missing {
                        reason: "no_verified_runner".into(),
                    },
                    // Historical RunSpecs authorize the text diff alone.
                    (None, Some(_)) => match tokio::time::timeout(
                        Duration::from_secs(120),
                        state.provider.collect_artifacts(handle.as_ref(), &ctx),
                    )
                    .await
                    {
                        Ok(Ok(result)) => result,
                        _ => CollectedArtifacts::Missing {
                            reason: "legacy_diff_unavailable".into(),
                        },
                    },
                };
                if hold_lease(state, scope, id).await != Some(epoch) {
                    return;
                }
                let stored_ok = match collected {
                    CollectedArtifacts::Collected(arts) if arts.iter().all(|a| !a.truncated) => {
                        store_collected(state, scope, id, arts).await
                    }
                    CollectedArtifacts::Collected(_) => {
                        record_missing_once("partial_patch".into()).await
                    }
                    CollectedArtifacts::Missing { reason } => record_missing_once(reason).await,
                };
                if stored_ok.is_err() {
                    tracing::warn!(session_id = %id, error_kind = EK::DB, retrying = true, "artifact persistence failed");
                    return;
                }
            }
        }
    }

    if retention.is_some() {
        // No launch, no verified exit or an unavailable source must never
        // become a clean snapshot. Already committed views are immutable.
        let reason = if !expected_diff {
            "not_started"
        } else if skip_collection {
            "quiesce_timeout"
        } else {
            "no_verified_runner"
        };
        if hold_lease(state, scope, id).await != Some(epoch) {
            return;
        }
        for view in ["capture", "patch"] {
            if driver
                .failure(&state.pool, view, reason, false)
                .await
                .is_err()
            {
                return;
            }
        }
    }
    // Summary — MUST land before the terminal transition: terminalizing
    // destroys the retry path (the intent is released after cleanup), so a
    // swallowed write here would lose the summary forever.
    if let Some(s) = intent.summary.as_deref() {
        if fluidbox_db::set_result_summary(&state.pool, scope, id, s)
            .await
            .is_err()
        {
            return;
        }
        if fluidbox_db::upsert_artifact(
            &state.pool,
            scope,
            id,
            "summary",
            "summary.md",
            s,
            "text/markdown",
        )
        .await
        .is_err()
        {
            return;
        }
    }

    let terminal = match intent.outcome.as_str() {
        "completed" => SessionStatus::Completed,
        "cancelled" => SessionStatus::Cancelled,
        "budget_exceeded" => SessionStatus::BudgetExceeded,
        _ => SessionStatus::Failed,
    };
    // The single-winner gate: delivery enqueue rides this transition;
    // RunResult and the rest of the terminal side effects are reconciled
    // exactly-once by the cleanup below (emit-if-missing under the claim).
    if transition_fenced(state, scope, id, terminal, intent.reason.as_deref(), epoch).await {
        finish_terminal_cleanup(state, &session, intent).await;
    } else {
        // The transition did not apply. If another driver already
        // terminalized, cleanup may still be owed; a transient failure
        // leaves the intent for the next drive. H2: the intent (and the
        // workspace, archive, and sandbox) are NEVER destroyed on this path.
        //
        // NOTE the honest scope of the epoch fence: it gates the TRANSITION,
        // not every terminal side effect. A driver fenced out here still runs
        // `finish_terminal_cleanup` once it observes the session terminal — by
        // design, because cleanup is the retry ticket and is idempotent
        // throughout (token revocation is an UPDATE, delivery enqueue is
        // deduped, provider deletes are UID-preconditioned). Do NOT "tighten"
        // this into a fenced-only path: that would strand cleanup whenever the
        // winner died between transitioning and finishing.
        match fluidbox_db::get_session(&state.pool, scope, id).await {
            Ok(Some(s)) if s.status_enum().is_terminal() => {
                finish_terminal_cleanup(state, &s, intent).await;
            }
            _ => {}
        }
    }
}

/// Terminal-side effects + cleanup, re-driven under the claim until ALL of it
/// succeeds — only then is the intent released (it is the retry ticket).
/// Everything here is idempotent: token revocation is an UPDATE, delivery
/// enqueue is per-destination idempotent (and this path is
/// claim-serialized), both providers' terminate treat already-gone as
/// success, and the file removals tolerate absence. Also closes the
/// terminal-commit → side-effects crash gap (`transition` normally does
/// revoke + enqueue; a crash between the UPDATE and those calls leaves them
/// owed — this reconciler re-runs them).
async fn finish_terminal_cleanup(
    state: &AppState,
    session: &SessionRow,
    intent: &fluidbox_db::FinalizationRow,
) {
    let id = session.id;
    let scope = TenantScope::assume(session.tenant_id);
    // Exactly-once RunResult: emitted only after a CONFIRMED terminal
    // transition, and emit-if-missing under the claim — a crash between the
    // terminal commit and the emit is healed here, and a re-drive after a
    // successful emit skips it.
    match fluidbox_db::has_run_result_event(&state.pool, scope, id).await {
        Ok(true) => {}
        Ok(false) => {
            ledger::record(
                state,
                scope,
                id,
                Actor::Harness,
                EventBody::RunResult {
                    outcome: intent.outcome.clone(),
                    summary: intent.summary.clone(),
                },
            )
            .await;
            // `record` swallows append failures — VERIFY before the intent
            // may ever be released, or a failed append loses the event
            // forever (exactly-once requires at-least-once first).
            match fluidbox_db::has_run_result_event(&state.pool, scope, id).await {
                Ok(true) => {}
                _ => {
                    tracing::warn!(
                        session_id = %id,
                        retrying = true,
                        "terminal reconcile: the run.result append could not be verified"
                    );
                    return;
                }
            }
        }
        Err(e) => {
            tracing::warn!(session_id = %id, error = %e, error_kind = EK::DB, retrying = true, "terminal reconcile: run.result check failed");
            return;
        }
    }
    if let Err(e) = fluidbox_db::revoke_session_tokens(&state.pool, scope, id).await {
        tracing::warn!(session_id = %id, error = %e, error_kind = EK::DB, retrying = true, "terminal reconcile: token revoke failed");
        return;
    }
    crate::netgrant::revoke_enforcement(state, scope, id, "terminal reconcile").await;
    // Delivery enqueue is owed only when the RunSpec names destinations.
    // enqueue_for_session is per-destination idempotent and returns true only
    // when EVERY destination has a row — partial success (destination A
    // enqueued, B failed) must not be mistaken for complete reconciliation.
    let wants_delivery = serde_json::from_value::<RunSpec>(session.run_spec.clone())
        .map(|rs| !rs.result_destinations.is_empty())
        .unwrap_or(false);
    if wants_delivery && !crate::deliveries::enqueue_for_session(state, id).await {
        tracing::warn!(
            session_id = %id,
            retrying = true,
            "terminal reconcile: delivery enqueue incomplete"
        );
        return;
    }
    // Phase E (E5) + Phase F (Task 3): terminate any live upstream MCP sessions
    // this run opened ON ANY REPLICA (best-effort DELETE) and evict the local
    // registry entries. Fired FIRE-AND-FORGET so a wedged upstream never blocks
    // terminalization — which ALSO means the teardown is NOT gated by the
    // finalization receipt: if this reconciler completes (reaps + deletes the
    // intent below) while the spawned cleanup fails or the process dies first,
    // there is NO re-drive from the intent scan. The deployment-wide sweeper is the
    // only backstop, and it retires a durable row it cannot DELETE by marking it
    // `swept` WITHOUT contacting upstream — a disclosed upstream-session-SLOT leak
    // (never custody; invariant 9 forbids sending an unresolvable credential). A
    // durable, awaited teardown receipt is the follow-up.
    tokio::spawn({
        let state = state.clone();
        async move { crate::broker::run_terminal_mcp_cleanup(&state, id).await }
    });
    // Reap MUST succeed (or the sandbox be verifiably gone) before the
    // workspace, archive, and intent go away — especially on Docker, where
    // nothing else ever kills the container.
    if reap(state, scope, id).await.is_err() {
        return;
    }
    if !state.cfg.keep_workspaces {
        if let Err(e) = fluidbox_workspace::cleanup_workspace(&state.cfg.data_dir, id) {
            tracing::warn!(session_id = %id, error = %e, retrying = true, "workspace cleanup failed");
            return;
        }
        if let Err(e) = delete_archive(state, id).await {
            tracing::warn!(session_id = %id, error = %e, retrying = true, "workspace archive removal failed");
            return;
        }
    }
    fluidbox_db::delete_finalization(&state.pool, scope, id)
        .await
        .ok();
}

async fn run(state: AppState, session_id: Uuid) -> anyhow::Result<()> {
    // Spawned with only a bare session id; resolve the owning tenant once via
    // the cross-tenant loader, then scope every lifecycle write to it.
    let session = fluidbox_db::system_worker::get_session(&state.pool, session_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("session vanished"))?;
    let scope = TenantScope::assume(session.tenant_id);
    fluidbox_obs::span::record_tenant(&session.tenant_id.to_string());
    let run_spec: RunSpec = serde_json::from_value(session.run_spec.clone())?;
    // The launch's own identity, once, at the top: everything else about this
    // run is either a status transition (logged canonically from the ledger) or
    // a failure. These four fields are what an operator needs to reproduce a
    // run's behaviour and are otherwise only recoverable by reading the frozen
    // RunSpec out of the database.
    tracing::info!(
        harness = %run_spec.harness,
        model = %run_spec.model,
        autonomy = ?run_spec.autonomy,
        trust_tier = ?run_spec.trust_tier,
        provider = %state.provider.runtime_name(),
        "launching run"
    );

    // Phase E (#33; Gap 13): take this replica's driver lease BEFORE the first
    // lifecycle mutation and carry its epoch as the fencing token through the
    // launch. Every step below re-holds it (a renew keeps the epoch), so if a
    // finalizer on ANOTHER replica takes the session mid-launch the epoch moves
    // and our remaining transitions match zero rows instead of fighting it. The
    // pre-existing intra-replica fences (`launch_ownership`, the
    // `set_sandbox_handle` attach fence) are unchanged and still do their job —
    // the lease is the CROSS-replica layer above them.
    // Network-grant gate: nothing provisions until the run's grant is IN FORCE.
    // Fails closed on every axis — a missing row, a status that is not `active`,
    // and an expiry that has passed all refuse — so a parked, denied, revoked,
    // or lapsed grant can never reach a sandbox. This is the last check before
    // any pod exists, and it is deliberately independent of how the session got
    // here: the gate worker's release and this gate agree, or nothing runs.
    // The frozen grant must be one this binary understands, in both directions
    // — a rollback can hand an older binary a newer grant, and interpreting it
    // under old semantics would silently drop whatever the newer schema added.
    if !run_spec.network.schema_supported() {
        anyhow::bail!(
            "this run's network grant is schema v{}, which this build does not know \
             (it understands up to v{}) — refusing to provision",
            run_spec.network.schema_version,
            fluidbox_core::network::SCHEMA_VERSION
        );
    }
    match fluidbox_db::network_grants::get_network_grant(&state.pool, scope, session_id).await {
        Ok(Some(g)) if g.is_in_force(chrono::Utc::now()) => {}
        Ok(Some(g)) => {
            anyhow::bail!(
                "network grant for this run is not in force (status '{}', mode '{}') —                  refusing to provision",
                g.status,
                g.mode
            );
        }
        // No row at all. `create_session` writes one in the same transaction as
        // the session, so this only happens for a run created BEFORE migration
        // 0028 — i.e. one still in flight across the deploy. Such a run's frozen
        // spec deserializes to an OFFLINE grant (that is what it actually had),
        // and an offline run needs no authority to be in force, so it proceeds.
        // A missing row with a spec that claims egress is corruption, and
        // refuses.
        Ok(None) if !run_spec.network.grants_egress() => {
            tracing::debug!(
                session_id = %session_id,
                "no network grant row (pre-0028 run); proceeding offline"
            );
        }
        Ok(None) => anyhow::bail!(
            "this run's spec claims network mode '{}' but no grant is recorded — \
             refusing to provision",
            run_spec.network.mode.as_str()
        ),
        Err(e) => anyhow::bail!("network grant lookup failed: {e}"),
    }

    let Some(mut epoch) = hold_lease(&state, scope, session_id).await else {
        anyhow::bail!("another replica owns this session's orchestrator lease");
    };

    // → provisioning, from wherever the session lawfully sits. There are three
    // lawful predecessors now — `created` (direct spawn), `awaiting_authorization`
    // (a released network grant), and `queued` (dispatched by the capacity
    // worker) — and this stays ONE writer of the edge because
    // `transition_fenced` reads the current status under the same `for update`
    // lock that guards the epoch and lets `can_transition_to` decide.
    if !transition_fenced(
        &state,
        scope,
        session_id,
        SessionStatus::Provisioning,
        None,
        epoch,
    )
    .await
    {
        anyhow::bail!("could not enter provisioning");
    }

    // Mint the FOUR audience-scoped credentials the sandbox authenticates with
    // (Gap 10, invariant 19). One `api_tokens` row per audience, each valid ONLY
    // on its routes; all are built from `SESSION_TOKEN_PREFIX` — the SAME
    // constant the event.rs redaction test derives its samples from — so the
    // Redactor (which scrubs by prefix) covers every one and cannot silently
    // drift off them. `revoke_session_tokens` revokes by session_id, so the
    // terminal transition kills all four together.
    let prefix = fluidbox_core::event::SESSION_TOKEN_PREFIX;
    let tokens = SandboxTokens {
        control: format!("{prefix}{}", uuid_token()),
        tool: format!("{prefix}{}", uuid_token()),
        llm: format!("{prefix}{}", uuid_token()),
        workspace: format!("{prefix}{}", uuid_token()),
    };
    for (token, audience) in [
        (&tokens.control, crate::auth::AUD_CONTROL),
        (&tokens.tool, crate::auth::AUD_TOOL),
        (&tokens.llm, crate::auth::AUD_LLM),
        (&tokens.workspace, crate::auth::AUD_WORKSPACE),
    ] {
        fluidbox_db::create_session_token(
            &state.pool,
            scope,
            session_id,
            token,
            SESSION_TOKEN_TTL_SECS,
            audience,
        )
        .await?;
    }

    // provisioning → initializing (workspace materialization, control-plane
    // side, BEFORE the agent starts — a bad repo fails here at zero model
    // spend). A refused transition means a finalizer took ownership (cancel,
    // watchdog) or another replica stole the lease: stop BEFORE materializing or
    // provisioning anything.
    epoch = hold_lease(&state, scope, session_id)
        .await
        .ok_or_else(|| anyhow::anyhow!("orchestrator lease lost before workspace init"))?;
    if !transition_fenced(
        &state,
        scope,
        session_id,
        SessionStatus::Initializing,
        None,
        epoch,
    )
    .await
    {
        anyhow::bail!("session left active state before workspace init");
    }
    let (workspace_dir, base_commit) =
        materialize_workspace(&state, scope, session_id, &run_spec, epoch).await?;

    // Ownership gate AFTER materialization, BEFORE anything else is created
    // (the K8s archive write included): a finalizer that took the session
    // while we copied may already have run terminal cleanup and released its
    // intent — the loser must remove what IT created or nothing ever will.
    if !launch_ownership(&state, scope, session_id).await? {
        abandon_launch(&state, scope, session_id).await;
        anyhow::bail!("session ownership lost during workspace init; launch abandoned");
    }

    let control_url = state.cfg.public_control_url.clone();
    let env = build_runner_env(&run_spec, &control_url, session_id, &tokens);

    // 512 KiB serialized runner-env ceiling (env injection is the v1 config
    // channel; a Kubernetes Secret caps ~1 MiB). Fail closed at zero spend.
    let env_bytes = serialized_env_len(&env);
    if env_bytes > crate::config::MAX_RUNNER_ENV_BYTES {
        anyhow::bail!(
            "runner env is {env_bytes} bytes, over the {} byte ceiling ({})",
            crate::config::MAX_RUNNER_ENV_BYTES,
            env_size_breakdown(&env)
        );
    }

    // Archive-transport providers (Kubernetes) pull an immutable, credential-
    // free archive the control plane packs here. Host-dir providers (Docker)
    // bind mount and skip this. Authority stays control-plane-side either way.
    let workspace_archive = if state.provider.workspace_transport()
        == fluidbox_core::traits::WorkspaceTransport::Archive
    {
        match &workspace_dir {
            Some(_) => Some(pack_and_store_archive(&state, session_id, base_commit.clone()).await?),
            None => None,
        }
    } else {
        None
    };

    let sandbox_spec = SandboxSpec {
        session_id,
        image: run_spec.runner_image.clone(),
        env,
        // The provider routes these per-audience (k8s: one Secret key each) and
        // is the ONLY path the `workspace` token takes — it is deliberately
        // absent from `env`, and NEITHER provider puts it in the runner
        // container: k8s hands it to the init container alone, Docker (a
        // HostDir transport with no init container and no packed archive) does
        // not hand it out at all.
        tokens: tokens.clone(),
        workspace_host_dir: workspace_dir.as_ref().map(|p| p.display().to_string()),
        workspace_archive,
        active_deadline_secs: run_spec.budgets.max_wall_clock_secs,
        network: state.cfg.network_mode,
        // The frozen grant the datapath must program, plus the identity its
        // policy selects on. Carried from the RunSpec so the provider programs
        // EXACTLY what the control plane resolved — never a re-derivation.
        // Always present: an OFFLINE grant is still an answer, and letting the
        // provider see it is what lets a no-enforcer deployment refuse a wider
        // one instead of silently running it unenforced.
        network_grant: Some(fluidbox_core::traits::GrantedNetwork {
            grant: run_spec.network.clone(),
            tenant_id: session.tenant_id,
            run_id: session_id,
            grant_digest: run_spec.network.digest(),
        }),
        network_admission: network_admission(&state),
    };

    // Ownership re-check immediately before creating a sandbox: a finalizer
    // that took the session during archive packing must find no container to
    // race (the attach fence below catches the residual instants). The lease
    // re-hold is the cross-replica half of the same question — provisioning is a
    // PROVIDER side effect, so it runs only while we still hold the session.
    if hold_lease(&state, scope, session_id).await != Some(epoch)
        || !launch_ownership(&state, scope, session_id).await?
    {
        abandon_launch(&state, scope, session_id).await;
        anyhow::bail!("session ownership lost before provisioning; launch abandoned");
    }
    let handle = match state.provider.provision(&sandbox_spec).await {
        Ok(h) => h,
        // Capacity pressure is not a run failure: the run is healthy and the
        // world is full, so it goes back in the queue with backoff rather than
        // dying (design 2026-08-23 §7.4). Only when queueing is ON — with the
        // feature off there is no queue to return to, so this stays today's
        // terminal path byte for byte.
        Err(fluidbox_core::traits::ProviderError::CapacityDenied { kind, detail })
            if state.cfg.queueing_enabled() =>
        {
            return requeue_capacity_denied(&state, scope, session_id, epoch, kind, &detail).await;
        }
        Err(e) => return Err(e.into()),
    };
    // Gap 6 (Phase F): record the workload identity the provider reported, BEFORE
    // the handle attach. The ordering is the point — `provision` returns only once
    // the runner container is Running, so the sandbox may already be posting to
    // `:8788`; every instant between "workload is live" and "its identity is
    // recorded" is an instant where its own requests count as unbindable. Writing
    // the identity first makes that window as small as a post-hoc capture can be.
    // (It cannot be eliminated: the address does not exist until the pod is
    // scheduled, so there is nothing to reserve in advance.) The residual window is
    // FAIL-OPEN, not fail-closed, and deliberately so — an unbindable request is
    // admitted, so a slow write costs coverage, never a broken run.
    //
    // A provider that reports nothing (Docker) writes an empty array, which is the
    // same "unbindable" state as NULL. A failure here is logged and NOT fatal: this
    // is defence in depth on a plane that still has its bearer tokens, and killing a
    // provisioned run over it would trade a real outage for a marginal control.
    let workload_addrs = crate::auth::workload_addrs_from_handle(&handle);
    if let Err(e) =
        fluidbox_db::set_workload_addrs(&state.pool, scope, session_id, &workload_addrs).await
    {
        // In ENFORCE mode, a run whose provider REPORTED a bindable address but whose
        // identity we could NOT record would be admitted on the bearer token alone for
        // its ENTIRE life — indistinguishable at the gate from the legitimately
        // unbindable classes (Docker, pre-0025, adopted orphans). A transient write
        // failure here would therefore silently defeat the enforcement the operator
        // chose (a stolen token from another pod would be admitted). So refuse to run
        // it unbound: terminate the just-provisioned sandbox (the same cleanup as a
        // lost attach below) and fail the launch. observe/off keep the best-effort
        // warning — there the binding is coverage, not a correctness boundary, and an
        // empty `workload_addrs` (Docker reports none) has nothing to bind regardless.
        if matches!(
            state.cfg.workload_identity,
            crate::config::WorkloadIdentityMode::Enforce
        ) && !workload_addrs.is_empty()
        {
            tracing::error!(
                session_id = %session_id,
                error = %e,
                error_kind = EK::DB,
                "could not record workload identity — refusing to run the sandbox unbound; terminating it"
            );
            if let Err(te) = state.provider.terminate(&handle).await {
                tracing::warn!(
                    session_id = %session_id,
                    error = %te,
                    error_kind = EK::PROVIDER,
                    "terminate after a workload-identity failure did not succeed; finalizer discovery will reap it"
                );
            }
            abandon_launch(&state, scope, session_id).await;
            anyhow::bail!(
                "enforce mode: workload identity for {session_id} could not be recorded; launch refused"
            );
        }
        tracing::warn!(
            session_id = %session_id,
            error = %e,
            error_kind = EK::DB,
            "failed to record workload identity — this run is UNBINDABLE at the internal gateway \
             (admitted on the bearer token alone)"
        );
    }
    let attached = fluidbox_db::set_sandbox_handle(
        &state.pool,
        scope,
        session_id,
        &serde_json::to_value(&handle)?,
    )
    .await?;
    if !attached {
        // A fast runner can post /result before provision returns. Transfer
        // custody to the existing finalization intent. Killing the pod here
        // would destroy the only copy of its emptyDir before collection.
        if fluidbox_db::handoff_output_source(
            &state.pool,
            scope,
            session_id,
            &serde_json::to_value(&handle)?,
        )
        .await?
        {
            return Ok(());
        }
        // The session entered wind-down or terminal while we were
        // provisioning — the finalizer owns it now. Best-effort immediate
        // kill; if this terminate fails, the finalizer's discovery-reap
        // (list_managed by session label) retries until the sandbox is
        // verifiably gone, so nothing rides on this call succeeding.
        if let Err(e) = state.provider.terminate(&handle).await {
            tracing::warn!(
                session_id = %session_id,
                error = %e,
                error_kind = EK::PROVIDER,
                "terminate after a late provision did not succeed; finalizer discovery will reap it"
            );
        }
        abandon_launch(&state, scope, session_id).await;
        anyhow::bail!(
            "session left active state during provisioning; sandbox handed to the finalizer"
        );
    }

    // initializing → running (traffic is now expected).
    //
    // The result is HONORED (#33 review 4). Discarding it used to mean a
    // transient DB error — or a transition refused because another replica took
    // the session between the attach fence and here — left a LIVE sandbox parked
    // in `initializing` behind a timeline that said "sandbox launched", while
    // `run()` returned Ok so nothing initiated recovery; the stale-launch
    // watchdog only notices ~30 minutes later. Failing instead routes through
    // `spawn_run`'s `fail()`, which finalizes the session and reaps the sandbox
    // now. The sandbox is already attached, so the finalizer terminates it from
    // the handle — this is a fail-fast, not a leak.
    if !transition_fenced(
        &state,
        scope,
        session_id,
        SessionStatus::Running,
        None,
        epoch,
    )
    .await
    {
        anyhow::bail!(
            "could not enter running after the sandbox attached; failing the launch so the \
             finalizer reaps it instead of leaving a live sandbox in 'initializing'"
        );
    }
    fluidbox_db::heartbeat(&state.pool, scope, session_id)
        .await
        .ok();

    ledger::record(
        &state,
        scope,
        session_id,
        Actor::System,
        EventBody::AgentMessage {
            role: "system".into(),
            text: format!(
                "sandbox launched ({})",
                handle.external_id.chars().take(12).collect::<String>()
            ),
        },
    )
    .await;

    Ok(())
}

/// The chart-fixed Service ports the netpol probe and the per-sandbox gate
/// dial (`deploy/helm/fluidbox/templates/server.yaml`: public :8787, internal
/// :8788 — the same literals `verify_netpol` scripts).
const NETPOL_INTERNAL_SERVICE_PORT: u16 = 8788;
const NETPOL_PUBLIC_SERVICE_PORT: u16 = 8787;

/// Freeze the startup network-admission targets for this sandbox, when the
/// deployment requires verified enforcement. The targets are the SAME pair
/// the certification probe verified (stored by the gate worker before every
/// probe), so the per-pod gate re-observes exactly the certified property
/// from inside the pod's own network identity. None when enforcement is not
/// required (dev posture / Docker) — and if targets are unexpectedly absent
/// under enforcement, the k8s provider refuses to provision (fail closed)
/// rather than launch an unobserved pod.
fn network_admission(state: &AppState) -> Option<fluidbox_core::traits::NetworkAdmission> {
    if !state.cfg.require_enforced_netpol
        || state.provider.runtime_name() != fluidbox_provider_k8s::RUNTIME_NAME
    {
        return None;
    }
    let targets = state.netpol_targets.read().ok().and_then(|g| g.clone())?;
    Some(fluidbox_core::traits::NetworkAdmission {
        positive_addr: targets.internal_ip,
        positive_port: NETPOL_INTERNAL_SERVICE_PORT,
        negative_addr: targets.public_ip,
        negative_port: NETPOL_PUBLIC_SERVICE_PORT,
        wait_secs: state.cfg.netpol_wait_secs,
    })
}

/// Assemble the RUNNER CONTAINER's env. The generic FLUIDBOX_* block is the
/// harness-neutral runner contract; per-harness extras ride `harness::runner_env`.
///
/// Gap 10 env contract: `FLUIDBOX_SESSION_TOKEN` keeps its NAME but now carries
/// ONLY the runner-control audience (runner-lib compatibility — the shared
/// contract client still reads that var), `FLUIDBOX_TOOL_TOKEN` carries the
/// tool-intent audience, and the LLM token reaches the agent through the
/// per-harness var (`ANTHROPIC_API_KEY` / `FLUIDBOX_LLM_TOKEN`). The `workspace`
/// token is DELIBERATELY ABSENT: it goes to the init container only, via the
/// provider (`SandboxSpec::tokens`).
pub fn build_runner_env(
    run_spec: &RunSpec,
    control_url: &str,
    session_id: Uuid,
    tokens: &SandboxTokens,
) -> Vec<(String, String)> {
    let mut env = vec![
        ("FLUIDBOX_CONTROL_URL".into(), control_url.to_string()),
        ("FLUIDBOX_SESSION_ID".into(), session_id.to_string()),
        ("FLUIDBOX_SESSION_TOKEN".into(), tokens.control.clone()),
        ("FLUIDBOX_TOOL_TOKEN".into(), tokens.tool.clone()),
        ("FLUIDBOX_TASK".into(), run_spec.task.clone()),
        (
            "FLUIDBOX_AUTONOMY".into(),
            run_spec.autonomy.as_str().into(),
        ),
        ("FLUIDBOX_MODEL".into(), run_spec.model.clone()),
        ("FLUIDBOX_WORKSPACE".into(), "/workspace".into()),
    ];
    env.extend(crate::harness::runner_env(
        &run_spec.harness,
        control_url,
        &tokens.llm,
        &run_spec.model,
    ));
    if let Some(sp) = &run_spec.system_prompt {
        env.push(("FLUIDBOX_SYSTEM_PROMPT".into(), sp.clone()));
    }
    if !run_spec.capabilities.is_empty() || !run_spec.brokered.is_empty() {
        env.push((
            "FLUIDBOX_CAPABILITIES".into(),
            runner_capability_manifest(&run_spec.capabilities, &run_spec.brokered).to_string(),
        ));
    }
    // Forward the logging knobs so ONE setting governs both halves of a run.
    // The runner emits the same JSON record schema as the control plane
    // (`images/runner-lib/log.mjs`), so a deployment that switched the control
    // plane to text for a human, or raised it to debug for an incident, would
    // otherwise find the sandbox half still speaking the other dialect.
    //
    // Read from the process environment rather than threaded through `Config`
    // because these are pass-throughs, not decisions this crate makes: the
    // runner parses them itself and falls back to `info`/`json` on anything it
    // does not recognise, so an `EnvFilter` directive string (which the runner's
    // simple level parser cannot read) degrades to the default rather than
    // silencing the sandbox.
    //
    // Only forwarded when SET, so the default runner environment — and its
    // serialized size, which is capped — is unchanged.
    for k in ["FLUIDBOX_LOG_FORMAT", "FLUIDBOX_LOG_LEVEL"] {
        if let Ok(v) = std::env::var(k) {
            if !v.trim().is_empty() {
                env.push((k.into(), v));
            }
        }
    }
    env
}

/// Serialized size the provider must transport (env-var form: `K=V\0`).
pub fn serialized_env_len(env: &[(String, String)]) -> usize {
    env.iter().map(|(k, v)| k.len() + v.len() + 2).sum()
}

/// The configured archive store (Phase F, Task 4): node-local files (`fs`, the
/// default and today's behaviour byte for byte) or an S3-compatible bucket
/// (`s3`), which is what lets ANY replica serve ANY run's archive GET.
///
/// Built per call rather than held on `AppState`: it is a few `String` clones
/// plus an `Arc` bump on the shared HTTP client, and the archive path touches it
/// a handful of times per run (pack, serve, delete, hourly sweep). `state.http`
/// is the plain outbound client — an S3 endpoint is an operator-configured seam
/// exactly like GitHub or the LLM upstream (routinely a private-network MinIO),
/// never attacker input.
pub fn archive_store(state: &AppState) -> std::sync::Arc<dyn fluidbox_workspace::ArchiveStore> {
    fluidbox_workspace::build_store(
        &state.cfg.archive_store,
        &state.cfg.data_dir,
        state.http.clone(),
    )
}

/// The session a stored archive belongs to, from its `{uuid}.tar.gz` (or
/// `.partial`) name. None = not an archive this server named.
pub fn archive_session_id(key: &fluidbox_workspace::ArchiveKey) -> Option<Uuid> {
    key.session_id()
}

/// Pack the materialized workspace into an immutable archive, store it, and
/// return the descriptor the init container verifies. The archive URL is on
/// the INTERNAL listener (the pod reaches it with the session token it already
/// holds — nothing new becomes reachable), whichever backend actually holds the
/// bytes: the sandbox has `zeroEgress` and could not dial an object store even
/// if we handed it a presigned URL.
async fn pack_and_store_archive(
    state: &AppState,
    session_id: Uuid,
    base_commit: Option<String>,
) -> anyhow::Result<fluidbox_core::traits::WorkspaceArchive> {
    let data_dir = state.cfg.data_dir.clone();
    let max_bytes = state.cfg.max_archive_bytes;
    let store = archive_store(state);
    // For `fs` this IS the final path (so the pack below is unchanged); for `s3`
    // it is node-local staging the `put` uploads and then unlinks. Packing always
    // goes to local disk first: the digest and length must be known before a
    // single-chunk PUT can be signed, and the archive must never transit RAM.
    let dest = store.staging_path(session_id);
    // Streamed to disk (GzEncoder<File>) — the archive never lives in RAM,
    // and the size cap fails the run HERE, before any sandbox or model spend.
    let packed = tokio::task::spawn_blocking(move || {
        let root = fluidbox_workspace::session_workspace_root(&data_dir, session_id);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let packed = fluidbox_workspace::pack_workspace_to_file(&root, &dest, max_bytes)?;
        Ok::<_, anyhow::Error>(packed)
    })
    .await??;
    // Publish. A failure here fails the run during `initializing`, at zero model
    // spend — the same place an over-cap pack already failed it.
    store.put(session_id, &packed).await?;

    // The pod pulls from the internal control URL (the same base the runner
    // uses for every other internal call).
    let url = format!(
        "{}/internal/sessions/{}/workspace",
        state.cfg.public_control_url.trim_end_matches('/'),
        session_id
    );
    Ok(fluidbox_core::traits::WorkspaceArchive {
        url,
        sha256: packed.sha256,
        len: packed.len,
        base_commit,
    })
}

/// Delete a session's stored archive. Absence is success (idempotent);
/// any other failure surfaces so the terminal reconciler retries instead of
/// leaking the archive permanently. Called at finalize; the periodic TTL
/// sweep (`workers::archive_ttl_sweep`) is the backstop for the crash window
/// between the terminal transition and this call. NOT called on heartbeats:
/// init containers may legitimately re-execute and re-fetch.
pub async fn delete_archive(
    state: &AppState,
    session_id: Uuid,
) -> Result<(), fluidbox_workspace::StoreError> {
    archive_store(state).delete(session_id).await
}

/// List stored archives (incl. orphaned `.partial`s) untouched for longer than
/// `ttl` — sweep CANDIDATES only. Deletion is decided by the caller against
/// SESSION STATE: age alone must never kill an archive a long-budget run could
/// still re-fetch on an init re-execution. Failures are LOGGED, never silent —
/// a persistent storage error would otherwise retain a leak with no operational
/// evidence.
///
/// On the `s3` backend this covers BOTH halves: the objects, and any node-local
/// staging file a crash left behind before it could be uploaded. Without the
/// second half, moving the archive to object storage would merely have swapped
/// one leak for another.
pub async fn stale_archive_candidates(
    state: &AppState,
    ttl: std::time::Duration,
) -> Vec<fluidbox_workspace::ArchiveKey> {
    match archive_store(state).stale_candidates(ttl).await {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(error = %e, "archive TTL sweep listing failed");
            Vec::new()
        }
    }
}

pub fn env_size_breakdown(env: &[(String, String)]) -> String {
    let mut parts: Vec<(usize, &str)> = env
        .iter()
        .map(|(k, v)| (k.len() + v.len(), k.as_str()))
        .collect();
    parts.sort_by_key(|&(n, _)| std::cmp::Reverse(n)); // largest first
    parts
        .iter()
        .take(4)
        .map(|(n, k)| format!("{k}={n}B"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The sandbox-facing slice of the frozen capability set. The runner needs:
/// sandbox servers' launch specs (command/args), and brokered servers'
/// frozen tool snapshots (to advertise them via the broker shim). Broker
/// internals — URLs, connection ids, binding ids — stay out of the sandbox.
///
/// Brokered tools arrive from TWO frozen sources that the gate already treats
/// as one union (`internal.rs::decide_tool_call`): legacy pre-Phase-C bundles
/// (`RunSpec.capabilities`, `CapabilityServer::Brokered`) and the
/// binding-backed surfaces Phase C froze into `RunSpec.brokered`. The runner
/// manifest must carry BOTH — omitting the binding-backed surfaces left every
/// post-Phase-C brokered agent with an empty MCP toolset in the sandbox while
/// the gate stood ready to allow the calls (found live 2026-08-16: codex
/// reported "I don't have the Linear or Notion MCP tools" against a RunSpec
/// whose `brokered` field was fully populated).
fn runner_capability_manifest(
    capabilities: &[fluidbox_core::capability::FrozenBundle],
    brokered: &[fluidbox_core::spec::BrokeredSurface],
) -> serde_json::Value {
    use fluidbox_core::capability::CapabilityServer;
    let mut servers: Vec<serde_json::Value> = capabilities
        .iter()
        .flat_map(|b| &b.servers)
        .map(|s| match s {
            CapabilityServer::Sandbox {
                name,
                command,
                args,
                ..
            } => serde_json::json!({
                "class": "sandbox", "name": name, "command": command, "args": args,
            }),
            CapabilityServer::Brokered { name, tools, .. } => serde_json::json!({
                "class": "brokered", "name": name,
                "tools": tools.iter().map(|t| serde_json::json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.input_schema,
                })).collect::<Vec<_>>(),
            }),
        })
        .collect();
    servers.extend(brokered.iter().map(|surface| {
        serde_json::json!({
            "class": "brokered", "name": surface.slot,
            "tools": surface.tools.iter().map(|t| serde_json::json!({
                "name": t.name,
                "description": t.description,
                "input_schema": t.input_schema,
            })).collect::<Vec<_>>(),
        })
    }));
    serde_json::json!({ "servers": servers })
}

async fn materialize_workspace(
    state: &AppState,
    scope: TenantScope,
    session_id: Uuid,
    run_spec: &RunSpec,
    epoch: i64,
) -> anyhow::Result<(Option<PathBuf>, Option<String>)> {
    let data_dir = state.cfg.data_dir.clone();
    // Workspace materialization is the other step a run visibly sits in, and
    // the credentialed git fetch inside it can take minutes on a large repo.
    // `fluidbox-workspace` deliberately keeps `tracing` behind the `store`
    // feature so the in-pod musl collector links neither it nor an async
    // runtime, so the timing record belongs HERE — in the caller, which already
    // has the run span and the frozen spec.
    let sw = fluidbox_obs::Stopwatch::start();
    tracing::debug!(
        session_id = %session_id,
        workspace_kind = run_spec.workspace.kind_name(),
        "materialising the workspace"
    );
    let (ws, repo, r#ref) = match &run_spec.workspace {
        WorkspaceSpec::LocalCopy { path } => {
            let src = PathBuf::from(path);
            let ws = tokio::task::spawn_blocking(move || {
                fluidbox_workspace::materialize_local(&data_dir, session_id, &src)
            })
            .await??;
            (ws, None, None)
        }
        WorkspaceSpec::GitRepository {
            connection_id,
            binding_id,
            clone_url,
            r#ref,
            commit_sha,
            ..
        } => {
            // The credential is unsealed here, used for the fetch, and
            // dropped — it never reaches the RunSpec, sandbox env, ledger,
            // or artifacts.
            let auth_header = match binding_id {
                // Phase C: the fetch credential rides the run's frozen
                // `workspace_fetch` binding — recheck it (status + generation +
                // owner membership) and mechanically enforce the frozen resource
                // scope IMMEDIATELY before credential injection (design
                // :705-723). Authority `none` = public fetch, no credential.
                Some(bid) => {
                    workspace_binding_auth_header(
                        state,
                        scope,
                        session_id,
                        *bid,
                        clone_url,
                        r#ref.as_deref(),
                        commit_sha.as_deref(),
                    )
                    .await?
                }
                // Legacy runs froze no binding — the embedded connection_id
                // path, unchanged (status-only fresh check inside
                // connection_auth_header).
                None => match connection_id {
                    Some(cid) => Some(connection_auth_header(state, scope, *cid).await?),
                    None => None,
                },
            };
            let (url, rf, sha) = (clone_url.clone(), r#ref.clone(), commit_sha.clone());
            // Phase E: derive the clone egress policy from the shared boundary
            // (dev seam + operator allowlist + proxy). The configured clone base
            // becomes the file:// prefix gate; git runs out-of-process, so this
            // resolve-and-validate is its SSRF boundary (TOCTOU residual disclosed).
            let git_egress = fluidbox_workspace::GitEgressPolicy {
                dev_loopback: state.egress_policy.dev_loopback,
                allow_cidrs: state.egress_policy.allow_cidrs.clone(),
                clone_base_file_prefix: state.egress_policy.github_clone_base.clone(),
                proxy: state.egress_policy.proxy.clone(),
            };
            let ws = tokio::task::spawn_blocking(move || {
                fluidbox_workspace::materialize_git(
                    &data_dir,
                    session_id,
                    &url,
                    rf.as_deref(),
                    sha.as_deref(),
                    auth_header.as_deref(),
                    &git_egress,
                )
            })
            .await??;
            (ws, Some(clone_url.clone()), r#ref.clone())
        }
        WorkspaceSpec::Scratch => {
            // A scratch workspace so the agent still has somewhere to write.
            let dir = data_dir
                .join("workspaces")
                .join(session_id.to_string())
                .join("repo");
            std::fs::create_dir_all(&dir)?;
            let ws = tokio::task::spawn_blocking(move || {
                fluidbox_workspace::materialize_local(&data_dir, session_id, &dir)
            })
            .await??;
            (ws, None, None)
        }
    };
    tracing::info!(
        session_id = %session_id,
        workspace_kind = run_spec.workspace.kind_name(),
        // HOST only for a git workspace — a clone URL can carry userinfo, and
        // the host is what distinguishes "GitHub is slow" from "our fixture
        // path is wrong" anyway.
        host = repo.as_deref().and_then(fluidbox_obs::url_host),
        git_ref = r#ref.as_deref(),
        base_commit = ws.base_commit.as_deref(),
        files = ws.file_count,
        duration_ms = sw.ms_f64(),
        "workspace materialised"
    );

    // RE-PROVE THE LEASE ADJACENT TO THE EFFECT (#33 review 3). The clone/copy
    // above can take minutes; the epoch we carry was proven BEFORE it. In that
    // window a cancel on another replica can steal the lease and terminalize the
    // session — and neither write below is fenced on its own (`set_base_commit`
    // has no epoch or status predicate, and `append_event` accepts any seq), so a
    // stale driver would go on to stamp a base commit and post
    // `WorkspaceInitialized` onto a run that is already over. Proving ownership
    // here rather than only at the next provider step is the cleaner fence: it
    // sits immediately before the mutations it authorizes.
    //
    // Failure is ABANDON, not just skip-the-writes: the materialized workspace on
    // disk belongs to a launch that is no longer ours. `abandon_launch` removes it
    // only when no finalizer owns the session (it checks the intent first), so the
    // finalizer's collection can never be destroyed out from under it.
    if hold_lease(state, scope, session_id).await != Some(epoch) {
        abandon_launch(state, scope, session_id).await;
        anyhow::bail!(
            "orchestrator lease moved during workspace materialization; abandoning before the \
             base-commit and WorkspaceInitialized writes"
        );
    }

    if let Some(bc) = &ws.base_commit {
        fluidbox_db::set_base_commit(&state.pool, scope, session_id, bc)
            .await
            .ok();
    }
    ledger::record(
        state,
        scope,
        session_id,
        Actor::System,
        EventBody::WorkspaceInitialized {
            base_commit: ws.base_commit.clone(),
            files: Some(ws.file_count),
            repo,
            r#ref,
        },
    )
    .await;
    Ok((Some(ws.host_dir), ws.base_commit))
}

/// Is this session still ours to launch? Ownership is the ABSENCE of a
/// finalization intent (the single source of truth — it commits BEFORE the
/// wind-down transition, so a status-only check has a gap) on a session
/// still in an active state. Transient read errors are retried here: a
/// blip must not fail a healthy, fully materialized run.
async fn launch_ownership(state: &AppState, scope: TenantScope, id: Uuid) -> anyhow::Result<bool> {
    let mut last_err: Option<anyhow::Error> = None;
    for attempt in 0..3u32 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        let session = match fluidbox_db::get_session(&state.pool, scope, id).await {
            Ok(Some(s)) => s,
            Ok(None) => return Ok(false),
            Err(e) => {
                last_err = Some(e.into());
                continue;
            }
        };
        if !session.status_enum().accepts_work() {
            return Ok(false);
        }
        match fluidbox_db::get_finalization(&state.pool, scope, id).await {
            Ok(Some(_)) => return Ok(false),
            Ok(None) => return Ok(true),
            Err(e) => {
                last_err = Some(e.into());
            }
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("ownership read failed")))
}

/// Best-effort cleanup of a launch this task lost — but ONLY when no
/// finalization intent survives: a live intent means the finalizer still
/// owns collection (Docker reads the host workspace!) and its own terminal
/// cleanup removes everything afterward. Deleting under a live intent would
/// destroy the very evidence the finalizer is about to collect (a fast
/// runner that posted /result before its handle attached would lose its
/// patch). Only a fully reconciled session (terminal, intent released)
/// leaves the loser's debris with no other owner.
async fn abandon_launch(state: &AppState, scope: TenantScope, id: Uuid) {
    if state.cfg.keep_workspaces {
        return;
    }
    match fluidbox_db::get_finalization(&state.pool, scope, id).await {
        Ok(None) => {}
        Ok(Some(_)) => return, // the finalizer owns collection + cleanup
        Err(e) => {
            tracing::warn!(session_id = %id, error = %e, error_kind = EK::DB, "abandon_launch: intent read failed; workspace files left in place");
            return;
        }
    }
    if let Err(e) = fluidbox_workspace::cleanup_workspace(&state.cfg.data_dir, id) {
        tracing::warn!(session_id = %id, error = %e, "abandoned-launch workspace cleanup failed");
    }
    let _ = delete_archive(state, id).await;
}

/// Backoff before redispatching a capacity-bounced run: 30 s · 2^(attempt-1),
/// capped at 300 s.
///
/// The 30 s FLOOR is derived, not chosen — it must be at least
/// [`SESSION_LEASE_TTL_SECS`] so a bounced row cannot be re-claimed while a
/// stale lease could still read live. The 300 s CAP bounds the tail: with
/// [`crate::config::QueueCfg::requeue_max`] at its default of 5, the series
/// spans roughly 13 minutes of sustained external quota pressure before the run
/// fails with an explained reason, which is long enough to ride out a
/// neighbouring workload finishing and short enough that a genuinely wedged
/// deployment tells the operator rather than queueing silently.
pub(crate) fn capacity_backoff_secs(attempt: i32) -> i64 {
    let shift = attempt.saturating_sub(1).clamp(0, 4) as u32;
    (30i64 << shift).min(300)
}

/// A `CapacityDenied` bounce re-parks the run instead of failing it (design
/// 2026-08-23 §7.4).
///
/// ORDER MATTERS, and each step is placed for a reason:
///
/// 1. **Revoke this attempt's tokens first.** `run()` minted four
///    audience-scoped credentials before provisioning; a bounced attempt must
///    not leave live secrets behind, and the redispatch mints fresh ones
///    anyway. Doing this before anything that can return early is what makes it
///    unconditional.
/// 2. **Clean up what this attempt created** via [`abandon_launch`], which is
///    already the "a launch I lost" cleanup: it removes the workspace and
///    archive, and — importantly — REFUSES when a finalization intent survives,
///    because then the finalizer owns collection and deleting would destroy the
///    evidence it is about to collect. It mutates no ownership state, so it is
///    correct to reuse verbatim here.
/// 3. **Re-park under the fence**, so a driver another replica has since
///    displaced cannot re-queue a run that has moved on.
/// 4. **Set the backoff gate last**, because it also CLEARS the lease. A crash
///    between 3 and 4 leaves a queued row with a live lease: it re-enters the
///    claim pool at lease expiry (~30 s) without a backoff gate — bounded and
///    harmless. The reverse order would gate a row that never re-parked.
///
/// Returns `Ok(())` on every outcome that LEAVES THE RUN SOMEWHERE VALID — it
/// re-parked, or a finalizer/another replica took it — so `spawn_run`'s
/// catch-all never converts a bounce into a terminal `fail()`: a capacity
/// bounce is not a run failure.
///
/// It returns `Err` for exactly one class: a PERSISTENCE failure. By the time
/// the re-park is attempted this run's tokens are revoked and its launch
/// artifacts are gone, so a session left un-parked cannot proceed AND holds an
/// admission slot until the stale-launch watchdog notices. `TransitionOutcome`
/// exists to make that distinguishable from a legitimate CAS loss; propagating
/// puts the run on the same explained-failure path as every other run error
/// instead of stalling it silently. If the database is down entirely the
/// catch-all's own `fail()` also cannot write, which degrades to exactly the
/// pre-existing behaviour (the watchdog sweeps it) rather than to a new one.
async fn requeue_capacity_denied(
    state: &AppState,
    scope: TenantScope,
    session_id: Uuid,
    epoch: i64,
    kind: fluidbox_core::traits::CapacityKind,
    detail: &str,
) -> anyhow::Result<()> {
    // Labelled with the substrate's OWN classification (quota vs throttle), not
    // a merged "capacity": the two have opposite operator remedies, and the
    // runbook's alert keys on the distinction.
    state.metrics.queue_requeues.inc(kind.as_str());
    if let Err(e) = fluidbox_db::revoke_session_tokens(&state.pool, scope, session_id).await {
        tracing::warn!(session_id = %session_id, error = %e, error_kind = EK::DB, "revoking tokens for a capacity-bounced run failed");
    }
    abandon_launch(state, scope, session_id).await;

    let session = fluidbox_db::get_session(&state.pool, scope, session_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("session vanished during requeue"))?;
    let q = state
        .cfg
        .queue
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("requeue reached with queueing disabled"))?;

    // The CLAIM incremented `dispatch_attempts`, so this reads the number of
    // attempts already made — including this one. The comparison is strictly
    // GREATER THAN on purpose: `requeue_max` counts REQUEUES the deployment
    // tolerates, so the Nth refusal must still be re-parked and only the
    // (N+1)th fails. `>=` here consumed one of them (four delays, ~7.5 min,
    // against the five and ~13 min the knob and the backoff series document).
    if session.dispatch_attempts > q.requeue_max {
        tracing::warn!(
            session_id = %session_id,
            attempt = session.dispatch_attempts,
            error_kind = EK::CAPACITY,
            "provider refused capacity too many times — failing the run"
        );
        state.metrics.queue_shed.inc("requeue_exhausted");
        // A failed intent write is the same persistence class as a failed
        // re-park: nothing is durable, the run is stranded mid-teardown, and
        // swallowing it would leave an admission slot held with no retry.
        if fail(
            state,
            session_id,
            &format!(
                "provider refused capacity {} times: {detail}",
                session.dispatch_attempts
            ),
        )
        .await
            == FinalizeStart::DbError
        {
            anyhow::bail!(
                "run {session_id} exhausted its capacity retries but the finalization intent could not be persisted"
            );
        }
        return Ok(());
    }

    // The verbatim provider message rides `status_reason` into the ledger's
    // StatusChanged event, so the timeline names the exact blocker.
    match transition_fenced_outcome(
        state,
        scope,
        session_id,
        SessionStatus::Queued,
        Some(&format!("provider at capacity: {detail}")),
        epoch,
    )
    .await
    {
        TransitionOutcome::Applied => {}
        // A finalizer or another replica took the session — nothing to re-park.
        TransitionOutcome::Refused => return Ok(()),
        TransitionOutcome::Failed => anyhow::bail!(
            "run {session_id} could not be re-parked after a capacity refusal ({detail})"
        ),
    }
    if let Err(e) = fluidbox_db::set_dispatch_backoff(
        &state.pool,
        scope,
        session_id,
        capacity_backoff_secs(session.dispatch_attempts),
    )
    .await
    {
        tracing::warn!(session_id = %session_id, error = %e, error_kind = EK::DB, "setting the dispatch backoff failed");
    }
    Ok(())
}

/// Phase C workspace fetch: resolve the git auth header from the run's frozen
/// `workspace_fetch` binding. Mechanically enforces the frozen resource scope
/// (the URL — and ref/commit when pinned — actually about to be fetched must
/// equal what the binding froze, design `:718`) BEFORE any credential access,
/// then reruns the connection-authority recheck (status + generation + owner
/// membership) IMMEDIATELY before minting the credential. Authority `none`
/// binding ⇒ public fetch, no credential (`Ok(None)`). Fails closed: a stale
/// binding, drifted scope, or revoked authority stops the run during
/// `initializing`, before any model spend.
async fn workspace_binding_auth_header(
    state: &AppState,
    scope: TenantScope,
    session_id: Uuid,
    binding_id: Uuid,
    clone_url: &str,
    r#ref: Option<&str>,
    commit_sha: Option<&str>,
) -> anyhow::Result<Option<String>> {
    let binding = fluidbox_db::get_run_resource_binding(&state.pool, scope, binding_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("workspace binding {binding_id} not found"))?;
    // Belt-and-braces: the binding must belong to THIS session (both frozen in
    // one transaction — a mismatch is corruption).
    if binding.session_id != session_id {
        anyhow::bail!("workspace binding {binding_id} does not belong to this session");
    }
    // Mechanical resource-scope enforcement BEFORE credential resolution.
    enforce_workspace_scope(&binding.resource_scope, clone_url, r#ref, commit_sha)?;
    // Public / credentialless fetch: no authority to recheck, no header to mint.
    if binding.authority_kind == "none" {
        return Ok(None);
    }
    // Connection authority: recheck immediately before the credential mints.
    let conn = crate::broker::recheck_binding(state, scope, &binding)
        .await
        .map_err(|e| anyhow::anyhow!("workspace binding recheck failed: {e}"))?;
    Ok(Some(
        crate::connectors::fetch_auth_header(state, &conn).await?,
    ))
}

/// The mechanical `workspace_fetch` scope check (design `:718-720`): the URL
/// about to be fetched must equal the frozen `resource_scope.url`, and the
/// ref/commit must match when the scope pins them (a null pin is unconstrained).
/// A clone of an admitted repo is not authority over some other url the RunSpec
/// might carry — so a mismatch refuses before any credential is read.
fn enforce_workspace_scope(
    resource_scope: &serde_json::Value,
    clone_url: &str,
    r#ref: Option<&str>,
    commit_sha: Option<&str>,
) -> anyhow::Result<()> {
    let scope_url = resource_scope.get("url").and_then(|v| v.as_str());
    if scope_url != Some(clone_url) {
        anyhow::bail!("workspace fetch url does not match the frozen binding scope");
    }
    if let Some(pinned) = resource_scope.get("ref").and_then(|v| v.as_str()) {
        if r#ref != Some(pinned) {
            anyhow::bail!("workspace fetch ref does not match the frozen binding scope");
        }
    }
    if let Some(pinned) = resource_scope.get("commit").and_then(|v| v.as_str()) {
        if commit_sha != Some(pinned) {
            anyhow::bail!("workspace fetch commit does not match the frozen binding scope");
        }
    }
    Ok(())
}

/// Resolve a connection into an `Authorization` header value for git fetch
/// via the provider's connector (PAT, or a minted App installation token).
/// Fails closed: missing/revoked connection or missing key stops the run
/// during `initializing` — before any model spend.
async fn connection_auth_header(
    state: &AppState,
    scope: TenantScope,
    connection_id: Uuid,
) -> anyhow::Result<String> {
    // Unfiltered read by design: workspace init runs from the frozen RunSpec's
    // resolved binding (control-plane side, no request principal) — authority is
    // the binding, not an owner-visibility viewer. The tenant is known (the run's
    // scope), so this executor-generic read rides a scoped_tx (RLS: set the GUC).
    let mut conn_tx = fluidbox_db::scoped_tx(&state.pool, scope).await?;
    let conn = fluidbox_db::get_connection(&mut *conn_tx, scope, connection_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("connection {connection_id} not found"))?;
    conn_tx.commit().await?;
    crate::connectors::fetch_auth_header(state, &conn).await
}

/// How long one terminate attempt may run — keeps every finalizer phase
/// individually bounded so the worst healthy drive stays far inside the
/// 420 s claim window (no driver overlap by construction).
const TERMINATE_TIMEOUT: Duration = Duration::from_secs(60);

/// Tear down the sandbox for a session. Idempotent — both providers treat
/// already-gone as success — so Err means the provider could NOT confirm
/// teardown: finalizer callers must stop (not destroy evidence or release
/// the intent) and retry. A missing or unparseable stored handle consults
/// provider truth (`list_managed` by session label) — a live sandbox must
/// never survive because its handle was lost or is garbage.
pub async fn reap(state: &AppState, scope: TenantScope, id: Uuid) -> Result<(), ()> {
    let session = match fluidbox_db::get_session(&state.pool, scope, id).await {
        Ok(Some(s)) => s,
        Ok(None) => return Ok(()),
        Err(e) => {
            tracing::warn!(session_id = %id, error = %e, error_kind = EK::DB, "orphan reap: session read failed");
            return Err(());
        }
    };
    let handle = match session_handle_state(&session) {
        StoredHandle::Handle(h) => Some(h),
        StoredHandle::None | StoredHandle::Unparseable => match discover_handle(state, id).await {
            Ok(h) => h,
            Err(()) => {
                tracing::warn!(session_id = %id, error_kind = EK::PROVIDER, retrying = true, "orphan reap: sandbox discovery failed");
                return Err(());
            }
        },
    };
    let Some(handle) = handle else {
        return Ok(()); // verifiably gone (provider truth, not a parse quirk)
    };
    match tokio::time::timeout(TERMINATE_TIMEOUT, state.provider.terminate(&handle)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => {
            tracing::warn!(session_id = %id, error = %e, "orphan reap failed");
            Err(())
        }
        Err(_) => {
            tracing::warn!(session_id = %id, error_kind = EK::TIMEOUT, "orphan reap: terminate timed out");
            Err(())
        }
    }
}

fn uuid_token() -> String {
    // 32 hex chars of entropy from a v4 uuid (no extra deps).
    Uuid::new_v4().simple().to_string()
}

#[cfg(test)]
mod tests {
    /// A failed intent with no handle is the driver's own provisioning failure:
    /// nothing is in flight, so collection must consult the provider at once
    /// instead of waiting out the settle window.
    #[test]
    fn a_failed_intent_never_waits_for_provisioning_to_settle() {
        let t0 = chrono::Utc::now();
        let early = t0 + chrono::Duration::seconds(1);
        let late = t0 + chrono::Duration::seconds(PROVISION_SETTLE_SECS + 1);
        assert!(!provisioning_may_be_in_flight("failed", t0, early));
        assert!(!provisioning_may_be_in_flight("failed", t0, late));
        // Every other outcome keeps the bounded wait: a cancel can genuinely
        // race an in-flight provision.
        for o in ["completed", "cancelled", "budget_exceeded"] {
            assert!(
                provisioning_may_be_in_flight(o, t0, early),
                "{o} inside the window"
            );
            assert!(
                !provisioning_may_be_in_flight(o, t0, late),
                "{o} past the window"
            );
        }
    }
    use super::*;
    use fluidbox_core::state::SessionStatus::*;

    fn dl() -> chrono::DateTime<chrono::Utc> {
        chrono::Utc::now() + chrono::Duration::seconds(30)
    }

    /// This file's PRODUCTION half — the guard below searches source, and a
    /// test module that quotes what it searches for would find itself.
    fn production_src() -> &'static str {
        let src = include_str!("orchestrator.rs");
        let end = src
            .find("#[cfg(test)]\nmod tests {")
            .expect("this file has a test module");
        &src[..end]
    }

    /// INERT BY DEFAULT, asserted rather than trusted. The capacity-bounce arm
    /// must be gated on the feature: with no queue configured there is nowhere
    /// to re-park, so `requeue_capacity_denied` would revoke the tokens, clean
    /// up the launch, fail to find a `QueueCfg`, and return an error from a
    /// path whose whole contract is to return `Ok(())` — turning a provider
    /// error into a confusing one. Ungated, a deployment that never asked for
    /// queueing would behave differently from before the feature existed,
    /// which is the one thing this epic promises never to do.
    #[test]
    fn the_capacity_bounce_is_gated_on_the_feature() {
        let src = production_src();
        let at = src
            .find(concat!("CapacityDenied", " { kind, detail }"))
            .expect("the bounce arm exists");
        let window: String = src[at..].chars().take(200).collect();
        assert!(
            window.contains("queueing_enabled()"),
            "the capacity-bounce arm must be gated on the feature; found: {window}"
        );
    }

    /// `requeue_max` counts REQUEUES the deployment tolerates, so the budget
    /// must be SPENT before exhaustion: with the default of 5, refusals at
    /// attempts 1..=5 all re-park and only the 6th fails. The `>=` this
    /// replaced spent one of them on the failure itself — four delays and
    /// ~7.5 minutes, against the five and ~13 minutes the knob's own
    /// documentation, the chart comment and the runbook all promise.
    #[test]
    fn the_requeue_budget_is_spent_before_exhaustion() {
        let requeue_max: i32 = 5; // config.rs's default, pinned by its own test
        let requeued: Vec<i32> = (1..=6).filter(|a| *a <= requeue_max).collect();
        assert_eq!(requeued, vec![1, 2, 3, 4, 5], "five tolerated refusals");
        let total: i64 = requeued.iter().copied().map(capacity_backoff_secs).sum();
        assert_eq!(
            total, 750,
            "the tolerated refusals must span the ~13 minutes documented"
        );
        // …and the predicate itself, so an edit back to `>=` fails HERE rather
        // than silently shortening the tail an operator was promised.
        assert!(
            production_src().contains(concat!("dispatch_attempts >", " q.requeue_max")),
            "exhaustion must be strictly greater-than: `>=` spends one requeue on the failure"
        );
    }

    /// The backoff floor is DERIVED, not chosen: it must be >= the driver lease
    /// TTL, or a bounced row could be re-claimed while its stale lease still
    /// reads live. Deriving the assertion from the constant means a future TTL
    /// change that breaks the relationship fails here rather than in production.
    #[test]
    fn capacity_backoff_series_floors_at_the_lease_ttl_and_caps_at_five_minutes() {
        assert_eq!(
            [1, 2, 3, 4, 5, 6].map(capacity_backoff_secs),
            [30, 60, 120, 240, 300, 300]
        );
        // Defensive: the first bounce reads attempt 1, but never trust a caller
        // to have incremented.
        assert_eq!(capacity_backoff_secs(0), 30);
        assert_eq!(capacity_backoff_secs(-5), 30);
        // Saturating, not panicking, at the top of the range.
        assert_eq!(capacity_backoff_secs(i32::MAX), 300);

        assert!(
            capacity_backoff_secs(1) >= SESSION_LEASE_TTL_SECS,
            "the floor must clear the lease TTL ({SESSION_LEASE_TTL_SECS}s) or a bounced \
             row is re-claimable while its stale lease still reads live"
        );
    }

    /// H5's poster race: /result wins the intent (no quiesce, NULL deadline);
    /// the losing cancel still parked the session in Cancelling. The plan
    /// must go straight to Finalizing — never an instant quiesce timeout
    /// that discards a completed run's diff.
    #[test]
    fn result_wins_cancel_loses_goes_straight_to_finalizing() {
        assert_eq!(
            plan_step(false, None, Cancelling),
            WinddownStep::EnterFinalizing
        );
    }

    /// Cancel's intent persisted but the server crashed before the
    /// Cancelling transition landed: recovery re-materializes the quiesce
    /// path from the row, whatever active state the session is in.
    #[test]
    fn crash_before_transition_rematerializes_cancelling() {
        for st in [
            Created,
            Provisioning,
            Initializing,
            Running,
            AwaitingApproval,
        ] {
            assert_eq!(
                plan_step(true, Some(dl()), st),
                WinddownStep::EnterCancelling
            );
        }
    }

    #[test]
    fn quiesce_intent_in_cancelling_waits_until_its_deadline() {
        let d = dl();
        assert_eq!(
            plan_step(true, Some(d), Cancelling),
            WinddownStep::AwaitQuiesce(d)
        );
    }

    /// A quiesce intent without a deadline is malformed — leave it for
    /// retry, never treat it as an already-expired deadline.
    #[test]
    fn quiesce_without_deadline_is_malformed_not_instant_timeout() {
        assert_eq!(plan_step(true, None, Cancelling), WinddownStep::Malformed);
    }

    /// Completed/failed intents recovered in any active state skip quiesce.
    #[test]
    fn no_quiesce_intent_enters_finalizing_from_any_active_state() {
        for st in [
            Created,
            Provisioning,
            Initializing,
            Running,
            AwaitingApproval,
        ] {
            assert_eq!(plan_step(false, None, st), WinddownStep::EnterFinalizing);
        }
    }

    #[test]
    fn finalizing_collects_regardless_of_intent_shape() {
        assert_eq!(
            plan_step(true, Some(dl()), Finalizing),
            WinddownStep::Collect
        );
        assert_eq!(plan_step(false, None, Finalizing), WinddownStep::Collect);
    }

    /// Terminal sessions with a surviving intent owe cleanup (the crash gap
    /// between the terminal commit and its side effects) — never a
    /// re-finalize, never a release without reconciling.
    #[test]
    fn terminal_with_intent_reconciles_cleanup() {
        for st in [Completed, Failed, Cancelled, BudgetExceeded] {
            assert_eq!(plan_step(true, Some(dl()), st), WinddownStep::Reconcile);
            assert_eq!(plan_step(false, None, st), WinddownStep::Reconcile);
        }
    }

    /// The TTL sweep's listing, through the store the DEFAULT configuration
    /// builds (`ArchiveStoreConfig::Fs` + `data_dir`) — the same expression
    /// `archive_store()` evaluates to, so this is the fs behaviour the archive
    /// path had before it became backend-agnostic.
    #[tokio::test]
    async fn ttl_sweep_removes_only_stale_archives() {
        let tmp = std::env::temp_dir().join(format!("fbx-ttl-{}", uuid::Uuid::now_v7()));
        let archives = tmp.join("archives");
        std::fs::create_dir_all(&archives).unwrap();
        let sid = uuid::Uuid::now_v7();
        std::fs::write(archives.join(format!("{sid}.tar.gz")), b"x").unwrap();
        std::fs::write(archives.join("b.tar.gz"), b"y").unwrap();
        let store = |dir: &std::path::Path| {
            fluidbox_workspace::build_store(
                &fluidbox_workspace::ArchiveStoreConfig::Fs,
                dir,
                reqwest::Client::new(),
            )
        };

        // A generous TTL keeps fresh archives.
        assert!(store(&tmp)
            .stale_candidates(std::time::Duration::from_secs(3600))
            .await
            .unwrap()
            .is_empty());
        assert!(archives.join("b.tar.gz").exists());

        // TTL zero: everything with mtime <= now is a candidate — nothing is
        // DELETED here; the worker decides against session state.
        let mut candidates = store(&tmp)
            .stale_candidates(std::time::Duration::ZERO)
            .await
            .unwrap();
        candidates.sort_by_key(|k| k.to_string());
        assert_eq!(candidates.len(), 2);
        // One is a session's archive, one is not a name this server writes —
        // both are candidates, and `archive_session_id` tells the worker which.
        assert!(candidates
            .iter()
            .any(|k| archive_session_id(k) == Some(sid)));
        assert!(candidates.iter().any(|k| archive_session_id(k).is_none()));
        assert!(archives.join("b.tar.gz").exists());

        // A missing archives dir (Docker provider) is a quiet no-op.
        assert!(store(&tmp.join("nope"))
            .stale_candidates(std::time::Duration::ZERO)
            .await
            .unwrap()
            .is_empty());
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// CONFIRMED FALSE-GREEN CLASS, closed by construction. `archive_store()` is
    /// the ONE place the backend is chosen, and every archive call site
    /// (pack/serve/delete/sweep) goes through it — but nothing in a unit test can
    /// build an `AppState`, so a controller that hardcoded `Fs` or a literal
    /// directory would disable the whole `s3` backend with every server test
    /// still green (exactly the defect this phase already shipped once). Assert
    /// the construction itself reads the CONFIGURED store and the CONFIGURED
    /// data dir. Needles are split so this test is not an occurrence of what it
    /// searches for.
    #[test]
    fn the_archive_store_is_built_from_configuration_not_hardcoded() {
        let src = include_str!("orchestrator.rs");
        let anchor = concat!("pub fn archive_", "store(state: &AppState)");
        let start = src.find(anchor).expect("archive_store must exist");
        let body = &src[start..start + 400];
        for needle in [
            concat!("state.cfg.archive_", "store"),
            concat!("state.cfg.data_", "dir"),
        ] {
            assert!(
                body.contains(needle),
                "archive_store must build from `{needle}` — hardcoding it disables the \
                 configured backend with every test still passing"
            );
        }
        assert!(
            !body.contains(concat!("ArchiveStoreConfig::", "Fs")),
            "archive_store must not pin a backend"
        );
    }

    /// CONFIRMED FALSE-GREEN, closed. A reviewer deleted the lease re-proof that
    /// guards `collect_artifacts` and all 323 tests still passed: the fence is a
    /// two-replica race, so nothing in the suite (and nothing DB-gated) observes
    /// its absence. This guard asserts the statement itself, so removing it fails
    /// immediately, with or without a database.
    ///
    /// What the re-proof buys: `collect_artifacts` reads (and the teardown that
    /// follows destroys) the workspace. A driver whose lease was stolen mid-drive
    /// would otherwise read a worktree the NEW owner is already collecting or has
    /// torn down, and store the loser's diff as the run's audit artifact.
    ///
    /// Sliced to the branch between the runner-exit check and the collect call —
    /// the prose above it names both — and every needle is split so this test is
    /// not itself an occurrence of what it searches for.
    #[test]
    fn the_collect_path_re_proves_the_lease_before_touching_the_workspace() {
        let src = include_str!("orchestrator.rs");
        let branch_anchor = concat!("if !runner_", "gone {");
        let collect_anchor = concat!("state.provider.collect_", "artifacts(");
        let start = src
            .find(branch_anchor)
            .expect("the runner-exit branch exists");
        let end = src[start..]
            .find(collect_anchor)
            .map(|i| start + i)
            .expect("the collect call follows it");
        let needle = concat!("hold_lease(state, scope, id).await != ", "Some(epoch)");
        assert!(
            src[start..end].contains(needle),
            "the collect path must re-prove the driver lease (`{needle}`) before \
             reading the workspace; without it a stale driver whose session was \
             stolen still collects, and stores a losing diff as the audit artifact"
        );
    }

    /// #33 review 3, same class as the guard above and closed the same way. The
    /// lease is proven once before workspace materialization and not re-proven
    /// until the pre-`provision` gate; a clone can take minutes. `set_base_commit`
    /// carries NO epoch or status predicate and `append_event` accepts any seq, so
    /// a driver whose session was cancelled and terminalized on another replica
    /// mid-clone would still stamp a base commit and post `WorkspaceInitialized`
    /// onto a finished run. Only a two-replica race observes that, so this asserts
    /// the statement — needles split so the test is not its own evidence.
    #[test]
    fn the_workspace_writes_re_prove_the_lease_before_mutating_the_session() {
        let src = include_str!("orchestrator.rs");
        let fn_anchor = concat!("async fn materialize_", "workspace(");
        let write_anchor = concat!("fluidbox_db::set_base_", "commit(");
        let start = src.find(fn_anchor).expect("materialize_workspace exists");
        let end = src[start..]
            .find(write_anchor)
            .map(|i| start + i)
            .expect("the base-commit write lives inside it");
        let needle = concat!(
            "hold_lease(state, scope, session_id).await != ",
            "Some(epoch)"
        );
        assert!(
            src[start..end].contains(needle),
            "materialize_workspace must re-prove the driver lease (`{needle}`) after \
             the clone and before the base-commit / WorkspaceInitialized writes; \
             without it a stale driver mutates a session another replica already \
             terminalized"
        );
    }

    /// #33 review 4. The `initializing → running` CAS used to be called for effect
    /// and its boolean dropped, so a refused or errored transition left a LIVE,
    /// already-attached sandbox parked in `initializing` behind a timeline that
    /// said it had launched — and `run()` returned `Ok`, so nothing initiated
    /// recovery until the ~30-minute stale-launch watchdog. Honoring it is a
    /// one-token change and reverts just as easily, so it is asserted here.
    #[test]
    fn the_launch_honors_the_final_running_transition() {
        let src = include_str!("orchestrator.rs");
        let start = src
            .find(concat!("// initializing → ", "running"))
            .expect("the final launch transition is commented");
        let end = src[start..]
            .find(concat!("sandbox launched", " ("))
            .map(|i| start + i)
            .expect("the launched ledger line follows it");
        let needle = concat!("if !transition_", "fenced(");
        assert!(
            src[start..end].contains(needle),
            "the launch must FAIL when the initializing→running transition does not \
             apply (`{needle}`); discarding it reports success over a live sandbox \
             stuck in 'initializing'"
        );
    }

    #[test]
    fn archive_filenames_map_back_to_their_session() {
        use fluidbox_workspace::ArchiveKey;
        let sid = uuid::Uuid::now_v7();
        let local = |s: String| ArchiveKey::Local(std::path::PathBuf::from(s));
        assert_eq!(
            archive_session_id(&local(format!("/data/archives/{sid}.tar.gz"))),
            Some(sid)
        );
        assert_eq!(
            archive_session_id(&local(format!("/data/archives/{sid}.tar.gz.partial"))),
            Some(sid)
        );
        // The same mapping over an object key — the sweep's liveness check must
        // work identically whichever backend produced the candidate.
        assert_eq!(
            archive_session_id(&ArchiveKey::Object(format!("archives/{sid}.tar.gz"))),
            Some(sid)
        );
        assert_eq!(
            archive_session_id(&local("/data/archives/junk.tar.gz".into())),
            None
        );
        assert_eq!(
            archive_session_id(&local("/data/archives/notatar".into())),
            None
        );
    }
}
