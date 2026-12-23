//! The one internal run-creation service (design doc §4). Every entry point
//! — manual UI/CLI (`POST /v1/sessions`), API triggers, and later schedules
//! and events — converges here. It resolves and freezes: the immutable
//! agent revision, the effective workspace, autonomy, tightened budgets,
//! the invocation context, and the result destinations. An invocation may
//! narrow the agent's authority; nothing here can widen it.

use crate::api::LocalPathAuthority;
use crate::bindings::{self, BindingInputs, WorkspaceBindingInput};
use crate::error::{ApiError, ApiResult};
use crate::netgrant;
use crate::orchestrator;
use crate::state::AppState;
use fluidbox_core::capability::{
    narrow_bundles, server_collision, BundleRef, CapabilityBundleDef, FrozenBundle,
};
use fluidbox_core::policy::Policy;
use fluidbox_core::schedule::ConcurrencyPolicy;
use fluidbox_core::spec::{
    Autonomy, Budgets, InvocationContext, InvocationKind, ResultDestination, RunSpec, TrustTier,
    WorkspaceSpec,
};
use fluidbox_core::state::SessionStatus;

/// What a shed 429 tells the caller to wait. One dispatcher tick is 1 s, so any
/// value large enough to be worth obeying is arbitrary; 30 s is the same scale
/// as the capacity-bounce backoff floor and is short enough that a human
/// retrying by hand is not misled about the deployment being wedged.
const QUEUE_SHED_RETRY_AFTER_SECS: u64 = 30;
use fluidbox_db::TenantScope;
use fluidbox_obs::field::error_kind as EK;
use std::collections::HashMap;
use uuid::Uuid;

pub enum RevisionSelector {
    /// The agent's current (latest) revision — what manual runs use today.
    Latest,
    /// Optimistic concurrency precondition for a just-reviewed manual run.
    Expected(i32),
    /// A subscription-pinned revision; must belong to the agent.
    Pinned(Uuid),
}

pub struct CreateRun {
    /// Agent id or name.
    pub agent: String,
    pub revision: RevisionSelector,
    pub task: String,
    /// Validated workspace the invocation supplies explicitly (precedence:
    /// event-derived/explicit > revision default > scratch). Callers
    /// validate their own inputs (admin API: resolve_workspace_input;
    /// triggers: narrowing; events: connector normalization).
    pub explicit_workspace: Option<WorkspaceSpec>,
    /// Whether THIS invocation may materialize a `local_copy` workspace (a
    /// control-plane host path). `resolve_workspace_input` gates only the
    /// EXPLICIT input, so create_run re-gates the EFFECTIVE workspace: without
    /// this, a member invoking an agent whose STORED default is a local_copy
    /// (operator-authored — e.g. before SSO was enabled) would have the host
    /// path copied into a sandbox its own task drives. API runs derive it from
    /// the invoking principal; trigger/schedule/event runs carry `Operator`
    /// (the stored default passed the operator-only save gate, subscription
    /// wiring is admin-gated, and invoke overrides can never name a local
    /// path).
    pub local_path_authority: LocalPathAuthority,
    pub autonomy: Autonomy,
    /// Frozen into the RunSpec and enforced at the permission gate. Fork /
    /// untrusted event sources arrive pre-downgraded to ReadOnly (§7.3);
    /// nothing downstream can widen it back.
    pub trust_tier: TrustTier,
    pub budget_override: Option<Budgets>,
    /// Per-run capability keep-list (§3.5 narrowing, bundle names). None =
    /// keep everything the revision attaches (after the subscription's own
    /// keep-list). Removal-only by construction — an intersection can never
    /// add a bundle the revision lacks.
    pub capability_selection: Option<Vec<String>>,
    pub invocation: InvocationContext,
    /// The authenticated user who initiated this run, when one exists (admin/UI
    /// path once identity lands). None for operator-token, trigger, schedule,
    /// and webhook invocations. Stamped onto `sessions.invoked_by_user_id`.
    pub invoked_by_user_id: Option<Uuid>,
    /// The exact trigger TOKEN that invoked an API-trigger run (design :741/:748).
    /// Frozen as the run's `trigger` invoking principal so the binding recheck can
    /// fail closed on a revoked/expired token, not merely a disabled subscription
    /// (E1). Only the trigger-invoke path sets this; None everywhere else.
    pub invoking_token_id: Option<Uuid>,
    /// The sanctioned explicit binding override: requirement slot → connection
    /// id (design "Explicit binding", `:513-523`). Only the manual/UI path
    /// supplies one; binding resolution verifies each entry (tenant, caller may
    /// use it, connector match, snapshot). Empty for triggers/schedules/events
    /// (invoke overrides only narrow — never introduce a new connection).
    pub explicit_bindings: HashMap<String, Uuid>,
    pub result_destinations: Vec<ResultDestination>,
    /// Idempotency claim bound atomically with session creation (same DB
    /// transaction) — a crash can never leave a created run unclaimed, so a
    /// stale-claim takeover can never duplicate it. None for manual runs.
    pub bound_invocation: Option<Uuid>,
    /// Event fan-out claim (trigger_dispatches), bound in the same
    /// transaction — same crash-safety argument as bound_invocation.
    pub bound_dispatch: Option<Uuid>,
    /// Per-run narrowing of the revision's declared network request. May only
    /// SHRINK it (`NetworkRequest::narrowed_by`): a smaller mode, a subset of
    /// the declared targets, a shorter lifetime. A target the revision never
    /// declared is dropped, so this can never introduce reach.
    pub network_override: Option<fluidbox_core::network::NetworkRequest>,
}

pub enum RunCreation {
    Created(Box<fluidbox_db::SessionRow>),
    /// concurrency_policy = skip_if_running and another run of this
    /// subscription is still active. Nothing was created; the caller
    /// records the skip visibly (claim row → skip_reason, or 409).
    SkippedOverlap {
        running_session_id: Uuid,
    },
    /// concurrency_policy = replace, but the old run's cancellation intent
    /// could not be durably persisted (transient DB failure survived the
    /// inline retries). Nothing was created and nothing is terminal about
    /// this: API invokes release their idempotency claim and 503 (caller
    /// retries); schedules/events record a visible skip (their next firing
    /// retries naturally).
    ReplaceUnpersisted {
        running_session_id: Uuid,
    },
}

pub async fn create_run(
    state: &AppState,
    scope: TenantScope,
    req: CreateRun,
) -> ApiResult<RunCreation> {
    // Netpol run-gate (Kubernetes): refuse to admit a run until the CNI is
    // proven to enforce NetworkPolicy. Fails closed — a non-enforcing cluster
    // never runs an agent with unverified sandbox isolation.
    if state.cfg.require_enforced_netpol
        && !state
            .netpol_verified
            .load(std::sync::atomic::Ordering::SeqCst)
    {
        return Err(ApiError::ServiceUnavailable(
            "sandbox network isolation is not yet verified on this cluster — \
             runs are blocked until the NetworkPolicy enforcement probe passes"
                .into(),
        ));
    }

    // Queue depth backstop (design 2026-08-23 §7.1). Deliberately BEFORE the
    // create transaction and deliberately racy by a bounded amount: two
    // concurrent creates can both pass at depth `bound - 1`. The bound is a
    // protective backstop against a runaway webhook loop or CI storm, not an
    // invariant, and overshoot is limited to the number of in-flight creates.
    // Checking INSIDE the create transaction would put a cross-tenant count
    // into the byte-for-byte-load-bearing tx, which invariant 3 forbids.
    //
    // The count RESERVES: it includes `awaiting_authorization` as well as
    // `queued`, because an authorization-paused run is accepted work that will
    // take a queue slot the moment a human approves it. Counting only `queued`
    // let that state accumulate without limit and then flip to `queued` in a
    // batch, overshooting the bound by an unbounded amount — see
    // `count_admission_pending_sessions` for why the reservation belongs here
    // rather than as a second check on the approval path.
    //
    // Placed ahead of agent resolution so a full queue costs one count rather
    // than the whole resolution path — and so the shed answer does not depend
    // on whether the caller's agent name happened to be valid.
    if let Some(q) = &state.cfg.queue {
        let depth =
            fluidbox_db::system_worker::count_admission_pending_sessions(&state.pool).await?;
        if depth >= q.max_depth {
            tracing::warn!(
                queue_depth = depth,
                max_depth = q.max_depth,
                error_kind = EK::CAPACITY,
                "run queue at its depth bound — shedding"
            );
            state.metrics.queue_shed.inc("depth");
            return Err(ApiError::AtCapacity {
                retry_after_secs: QUEUE_SHED_RETRY_AFTER_SECS,
            });
        }
    }

    // Resolve agent by id or name — SQL-scoped to the caller's tenant.
    let agent = fluidbox_db::get_agent_by_identifier(&state.pool, scope, &req.agent)
        .await?
        .ok_or_else(|| ApiError::BadRequest(format!("unknown agent '{}'", req.agent)))?;

    let rev = match req.revision {
        RevisionSelector::Latest | RevisionSelector::Expected(_) => {
            fluidbox_db::latest_revision(&state.pool, scope, agent.id)
                .await?
                .ok_or_else(|| ApiError::BadRequest("agent has no revisions".into()))?
        }
        RevisionSelector::Pinned(id) => fluidbox_db::get_revision(&state.pool, scope, id)
            .await?
            .filter(|r| r.agent_id == agent.id)
            .ok_or_else(|| {
                ApiError::BadRequest(format!(
                    "revision {id} does not belong to agent '{}'",
                    agent.name
                ))
            })?,
    };
    if let RevisionSelector::Expected(expected) = req.revision {
        verify_reviewed_revision(expected, rev.rev)?;
    }
    // Fail closed at zero spend: a RunSpec only ever freezes a harness the
    // registry knows. Rows predating harness validation (or edited out of
    // band) refuse here rather than launching an image with no contract.
    if !crate::harness::is_known(&rev.harness) {
        return Err(ApiError::UnprocessableEntity(format!(
            "revision harness '{}' is not a known harness ({})",
            rev.harness,
            crate::harness::KNOWN.join(", ")
        )));
    }

    crate::model_catalog::for_runtime(state, &rev.harness)
        .await
        .resolve(
            &rev.harness,
            Some(&rev.model),
            rev.reasoning_effort.as_deref(),
            None,
        )?;

    let policy_row = fluidbox_db::get_policy(&state.pool, scope, rev.policy_id)
        .await?
        .ok_or_else(|| ApiError::Internal("revision policy missing".into()))?;
    // The LATEST version governs future runs (design §4.2); its content is
    // what freezes into the RunSpec below. A policy with zero versions is a
    // bug, not a state — fail closed before any provisioning or model spend.
    let policy_version = fluidbox_db::latest_policy_version(&state.pool, scope, rev.policy_id)
        .await?
        .ok_or_else(|| {
            ApiError::Internal(format!("policy '{}' has no versions", policy_row.name))
        })?;
    let policy: Policy = serde_json::from_value(policy_version.content.clone())
        .map_err(|e| ApiError::Internal(format!("bad stored policy: {e}")))?;

    // Autonomy permission gate: a policy may forbid autonomous runs.
    if req.autonomy == Autonomy::Autonomous && !policy.autonomy.permitted {
        return Err(ApiError::BadRequest(
            "policy does not permit autonomous runs".into(),
        ));
    }

    // The subscription (when the invocation carries one) governs both the
    // §17 #5 concurrency policy and the §3.5 capability keep-list below.
    let subscription = match req.invocation.subscription_id {
        Some(sub_id) => Some(
            fluidbox_db::get_trigger_subscription(&state.pool, scope, sub_id)
                .await?
                .ok_or_else(|| {
                    ApiError::Internal("invocation references a missing subscription".into())
                })?,
        ),
        None => None,
    };

    // §17 #5 (settled 2026-07-10): the subscription's concurrency policy
    // governs EVERY invocation that carries one — API invokes and schedule
    // firings alike. Manual runs carry no subscription and are never gated.
    if let Some(sub) = &subscription {
        let concurrency = ConcurrencyPolicy::parse(&sub.concurrency_policy).ok_or_else(|| {
            ApiError::Internal(format!(
                "bad stored concurrency_policy '{}'",
                sub.concurrency_policy
            ))
        })?;
        if concurrency != ConcurrencyPolicy::Allow {
            let active =
                fluidbox_db::active_subscription_sessions(&state.pool, scope, sub.id).await?;
            match concurrency {
                ConcurrencyPolicy::SkipIfRunning => {
                    if let Some(s) = active.first() {
                        return Ok(RunCreation::SkippedOverlap {
                            running_session_id: s.id,
                        });
                    }
                }
                ConcurrencyPolicy::Replace => {
                    for s in &active {
                        // The replacement must not proceed unless the old
                        // run's cancellation durably persisted: a healthy old
                        // run with no wall-clock budget would otherwise
                        // coexist with its replacement indefinitely. Retry
                        // the transient case inline; if it still will not
                        // persist, record a SKIP — the vocabulary schedulers
                        // and event dispatch already handle — rather than an
                        // error they would treat as a permanently lost
                        // firing.
                        let mut persisted = false;
                        for _ in 0..3u32 {
                            match orchestrator::cancel(
                                state,
                                scope,
                                s.id,
                                "replaced by a newer invocation of this subscription",
                            )
                            .await
                            {
                                orchestrator::FinalizeStart::DbError => {
                                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                                }
                                _ => {
                                    persisted = true;
                                    break;
                                }
                            }
                        }
                        if !persisted {
                            tracing::warn!(
                                session_id = %s.id,
                                error_kind = EK::DB,
                                "replace policy: the cancel intent did not persist after retries"
                            );
                            return Ok(RunCreation::ReplaceUnpersisted {
                                running_session_id: s.id,
                            });
                        }
                    }
                }
                ConcurrencyPolicy::Allow => unreachable!(),
            }
        }
    }

    let agent_budgets: Budgets = serde_json::from_value(rev.budgets.clone()).unwrap_or_default();
    // The policy's budgets are a ceiling: revision defaults and per-run
    // requests may only tighten below them, never widen past them.
    let ceiling = agent_budgets.tightened_by(&policy.budgets);
    let effective_budgets = match &req.budget_override {
        Some(b) => ceiling.tightened_by(b),
        None => ceiling,
    };

    // Workspace precedence (design §3.3): explicit > revision default > scratch.
    let revision_default: Option<WorkspaceSpec> = rev
        .default_workspace
        .as_ref()
        .map(|v| serde_json::from_value(v.clone()))
        .transpose()
        .map_err(|e| ApiError::Internal(format!("bad stored default workspace: {e}")))?;
    // Mutable: binding resolution stamps the `workspace_fetch` binding id in.
    let mut workspace = WorkspaceSpec::resolve(req.explicit_workspace, revision_default);
    if rev.harness == crate::harness::PERPLEXITY && !matches!(workspace, WorkspaceSpec::Scratch) {
        return Err(ApiError::UnprocessableEntity(
            "Perplexity Search only supports scratch workspaces".into(),
        ));
    }
    // Re-gate the EFFECTIVE workspace (see `CreateRun::local_path_authority`):
    // the explicit input was authorized by the caller, but the revision-default
    // fallback was not — and a stored local_copy default must never materialize
    // for a non-operator invocation.
    if matches!(workspace, WorkspaceSpec::LocalCopy { .. })
        && req.local_path_authority != LocalPathAuthority::Operator
    {
        return Err(ApiError::Forbidden(
            "this agent's default workspace is a local_copy (a control-plane host path), \
             which only the operator (admin token) may run — supply an explicit \
             workspace or ask the operator to change the agent's default"
                .into(),
        ));
    }
    // The workspace connection's status/generation/owner and (manual path)
    // caller-may-use are verified inside binding resolution below (invariant 21),
    // replacing the old status-only precheck.

    // Effective capabilities (design §4): revision pins ∩ subscription
    // keep-list ∩ per-run keep-list ∩ trust tier — frozen with full schema
    // snapshots. Narrowing removes, never adds.
    let capabilities = frozen_capabilities(
        state,
        scope,
        &rev,
        subscription.as_ref(),
        req.capability_selection.as_deref(),
        req.trust_tier,
    )
    .await?;

    // Parse + re-validate the revision's connection requirements. They were
    // validated at append time; re-validate cheaply and fail closed on corrupt
    // stored json before any spend (design §"satisfaction: all", `:367-376`).
    let requirements = bindings::load_requirements(&state.pool, scope, &rev).await?;

    // Who resolved this run (design `resolved_by_principal`), derived from the
    // invocation kind: a directly-authenticated principal is a "user" when its
    // id is known, else an "operator"; a trigger invoke is a "trigger", a
    // schedule tick a "schedule", a connector webhook a "webhook".
    let invoked_by_kind = match req.invocation.kind {
        InvocationKind::Manual => {
            if req.invoked_by_user_id.is_some() {
                "user"
            } else {
                "operator"
            }
        }
        InvocationKind::Api => "trigger",
        InvocationKind::Schedule => "schedule",
        InvocationKind::Event => "webhook",
    };
    let principal_id: Option<String> = match invoked_by_kind {
        "user" => req.invoked_by_user_id.map(|u| u.to_string()),
        "operator" => None,
        // A trigger invoke freezes the exact TOKEN as the principal (design
        // "The exact trigger token ID is stored on each invocation") so the
        // recheck fails closed on a revoked/expired token, not just a disabled
        // subscription (E1).
        "trigger" => req.invoking_token_id.map(|t| t.to_string()),
        // schedule / webhook: the subscription is their standing authority.
        _ => req.invocation.subscription_id.map(|s| s.to_string()),
    };
    // Manual (`user`/`operator`) workspaces carry a user-supplied connection id →
    // full explicit-mode verification; server-derived workspaces (trigger/
    // schedule/event) resolve as organization authority.
    let workspace_is_manual = matches!(invoked_by_kind, "user" | "operator");

    let mut result_destinations = req.result_destinations.clone();

    // Resolve every requirement (mcp / workspace_fetch / result_publish) to a
    // frozen, authorized binding BEFORE any sandbox or model work — the design's
    // "resolve each requirement before model spend" (invariants 6, 7, 21). A
    // failure here returns before `create_session`: never a half-created run.
    let inp = BindingInputs {
        requirements: &requirements,
        trust_tier: req.trust_tier,
        principal_kind: invoked_by_kind,
        principal_id: principal_id.clone(),
        invoking_user: req.invoked_by_user_id,
        explicit: &req.explicit_bindings,
        workspace: Some(WorkspaceBindingInput {
            spec: &workspace,
            manual: workspace_is_manual,
        }),
        result_destinations: &result_destinations,
        subscription: subscription.as_ref(),
    };
    let resolved = bindings::resolve_run_bindings(state, scope, &inp).await?;
    // Map to the write-once DB rows (this is `inp`'s last use, so its immutable
    // borrows of the workspace/destinations end here — before they are stamped).
    let binding_rows =
        bindings::to_new_binding_rows(&resolved, inp.principal_kind, inp.principal_id.as_deref())?;

    // Collision-freedom is create_run's job (Task-2 review): a requirement slot
    // must not collide with a frozen sandbox server alias, because
    // `RunSpec::mcp_tool_available` unions brokered surfaces and sandbox servers
    // — a shared alias would let one shadow the other.
    let brokered = bindings::brokered_surfaces(&resolved);
    if let Some(slot) = bindings::slot_collision(&brokered, &capabilities) {
        return Err(ApiError::BadRequest(format!(
            "requirement slot '{slot}' collides with a sandbox capability server of the same alias — rename the slot"
        )));
    }

    // Stamp the resolved binding ids into the workspace + result destinations so
    // every credentialed consumer resolves the binding, never the raw connection
    // id (invariant 21). The RunSpec then references each binding row 1:1.
    bindings::apply_binding_ids(&resolved, &mut workspace, &mut result_destinations);

    // ── Sandbox network authority ────────────────────────────────────────
    //
    // Resolved BEFORE anything is created, so a refusal costs nothing and no
    // pod ever exists for an unresolved grant. The request is what the revision
    // DECLARES, narrowed by any per-run override (remove-only); the policy caps
    // it; the deny order in `fluidbox_core::network` decides.
    let network_request =
        netgrant::effective_request(rev.network.as_ref(), req.network_override.as_ref())
            .map_err(ApiError::UnprocessableEntity)?;
    let network_resolution = netgrant::resolve_for_run(
        &network_request,
        &policy,
        &fluidbox_core::network::ResolutionContext {
            now: chrono::Utc::now(),
            // The grant must outlive the run it governs, so authority cannot
            // lapse mid-flight.
            run_wall_clock_secs: effective_budgets.max_wall_clock_secs,
            // The dangerous pairing is credentials plus reach: a `public` run
            // that also holds brokered tool results is refused unless policy
            // opts in.
            has_brokered_surfaces: !brokered.is_empty(),
            // Ask the PROVIDER, not the config: it is the thing that knows
            // whether an enforcer actually resolved on this cluster. Config
            // alone would admit a grant under `auto` with no Cilium present,
            // or under `cilium` against the Docker provider.
            enforcement_available: state.provider.network_enforcer().supports_egress_grants(),
        },
    )
    // Tail 3 — REFUSE. Nothing has been created; the reason is enumerated.
    .map_err(|reason| {
        state.metrics.network_grant_refusals.inc(reason.code());
        ApiError::UnprocessableEntity(reason.message())
    })?;
    state
        .metrics
        .network_grants
        .inc(if network_resolution.needs_authorization {
            "awaiting_authorization"
        } else {
            "active"
        });
    let network_grant = network_resolution.grant.clone();
    // Captured before `policy` moves into the frozen RunSpec below.
    let approval_ttl_secs = policy.approvals.default_ttl_secs;

    let run_spec = RunSpec {
        agent_id: agent.id,
        agent_revision_id: rev.id,
        agent_name: agent.name.clone(),
        harness: rev.harness.clone(),
        runner_image: rev.runner_image.clone(),
        model: rev.model.clone(),
        reasoning_effort: rev.reasoning_effort.clone(),
        system_prompt: rev.system_prompt.clone(),
        task: req.task.clone(),
        workspace: workspace.clone(),
        autonomy: req.autonomy,
        trust_tier: req.trust_tier,
        budgets: effective_budgets.clone(),
        policy_id: policy_row.id,
        policy_version: policy_version.version,
        policy_snapshot: policy,
        invocation: req.invocation.clone(),
        result_destinations: result_destinations.clone(),
        capabilities,
        // Frozen brokered surfaces from binding resolution (the connection-free
        // successor to embedding a connection_id in a `capabilities` server).
        brokered,
        network: network_grant.clone(),
    };

    // 512 KiB serialized runner-env ceiling (design 2026-07-15): env injection
    // is the v1 config channel and a Kubernetes Secret caps ~1 MiB. Reject a
    // bloated run at creation with a clear 422 + per-component diagnostics,
    // rather than an opaque kubelet/daemon failure at launch. The estimate
    // uses placeholder identity (tiny, bounded); `run()` re-checks for real.
    let est_env = orchestrator::build_runner_env(
        &run_spec,
        &state.cfg.public_control_url,
        Uuid::nil(),
        // Placeholder identity, same shape/size as the real audience-scoped set
        // (four `fbx_sess_` + 32 hex tokens) so the estimate stays faithful.
        &fluidbox_core::traits::SandboxTokens {
            control: "fbx_sess_00000000000000000000000000000000".into(),
            tool: "fbx_sess_00000000000000000000000000000001".into(),
            llm: "fbx_sess_00000000000000000000000000000002".into(),
            workspace: "fbx_sess_00000000000000000000000000000003".into(),
        },
    );
    let env_bytes = orchestrator::serialized_env_len(&est_env);
    if env_bytes > crate::config::MAX_RUNNER_ENV_BYTES {
        return Err(ApiError::UnprocessableEntity(format!(
            "runner environment is {env_bytes} bytes, over the {} byte ceiling — \
             shorten the task/system prompt or narrow capabilities ({})",
            crate::config::MAX_RUNNER_ENV_BYTES,
            orchestrator::env_size_breakdown(&est_env),
        )));
    }

    let session = fluidbox_db::create_session(
        &state.pool,
        scope,
        agent.id,
        rev.id,
        req.autonomy.as_str(),
        run_spec.trust_tier.as_str(),
        &req.task,
        &serde_json::to_value(&workspace)?,
        &serde_json::to_value(&run_spec)?,
        &serde_json::to_value(&effective_budgets)?,
        Some(&serde_json::to_value(&req.invocation)?),
        Some(invoked_by_kind),
        req.invoked_by_user_id,
        req.bound_invocation,
        req.bound_dispatch,
        // The resolved bindings commit in the SAME transaction as the session
        // (design `:391-463`; invariant 21): a run and the frozen record of what
        // it resolved land together, or not at all.
        &binding_rows,
        // Same reasoning for the network grant: a session whose grant row is
        // missing cannot be provisioned (the orchestrator gate fails closed on
        // it), so they commit together.
        Some(&network_resolution.row),
    )
    .await?;

    crate::ledger::record(
        state,
        scope,
        session.id,
        fluidbox_core::event::Actor::System,
        fluidbox_core::event::EventBody::SessionCreated {
            task: req.task.clone(),
            agent: agent.name.clone(),
            autonomy: req.autonomy.as_str().into(),
        },
    )
    .await;

    // Timeline visibility for the frozen capability set (the RunSpec is the
    // authoritative copy).
    if !run_spec.capabilities.is_empty() {
        crate::ledger::record(
            state,
            scope,
            session.id,
            fluidbox_core::event::Actor::System,
            fluidbox_core::event::EventBody::CapabilitiesFrozen {
                bundles: run_spec
                    .capabilities
                    .iter()
                    .map(|b| format!("{}@{}", b.name, b.version))
                    .collect(),
                tools: run_spec
                    .capabilities
                    .iter()
                    .flat_map(|b| &b.servers)
                    .map(|s| s.tools().len() as u64)
                    .sum(),
            },
        )
        .await;
    }

    // Timeline visibility for the frozen network grant. Targets are the
    // operator-authored selectors, never a resolved address.
    if network_grant.grants_egress() || network_resolution.needs_authorization {
        crate::ledger::record(
            state,
            scope,
            session.id,
            fluidbox_core::event::Actor::System,
            fluidbox_core::event::EventBody::NetworkGrantFrozen {
                mode: network_grant.mode.as_str().into(),
                targets: network_grant.targets.iter().map(|t| t.describe()).collect(),
                digest: network_resolution.row.grant_digest.clone(),
                awaiting_authorization: network_resolution.needs_authorization,
                expires_at: network_grant.expires_at.map(|t| t.to_rfc3339()),
            },
        )
        .await;
    }

    if network_resolution.needs_authorization {
        // ── Tail 2 — FREEZE AND PARK ─────────────────────────────────────
        //
        // The spec is frozen; provisioning is not released until a human
        // authorizes THIS digest. The pause is durable state, not an in-memory
        // wait: the `network_grant_gate` worker resumes it, so a restart mid-
        // pause loses nothing and nothing spawns here.
        netgrant::park_for_authorization(
            state,
            scope,
            session.id,
            &network_resolution,
            approval_ttl_secs,
        )
        .await?;
        let parked = fluidbox_db::get_session(&state.pool, scope, session.id)
            .await?
            .unwrap_or(session);
        return Ok(RunCreation::Created(Box::new(parked)));
    }

    // ── Tail 1 — FREEZE, THEN PARK OR SPAWN ──────────────────────────────
    //
    // Queueing enabled: EVERY run parks and the dispatcher admits it (design
    // 2026-08-23 §7.1). The uniform path is deliberate — the rejected
    // fast-path-when-under-cap alternative (§15) buys ≤1 s of latency and
    // costs a create-time headroom check that genuinely races, a second launch
    // path to test, and the orphan class surviving on that path.
    //
    // The park is POST-COMMIT, exactly like the network-grant park above, so
    // the `create_session` transaction stays byte-for-byte untouched
    // (invariant 3) and its exactly-once claim semantics are unaffected. The
    // crash window that opens — a replica dying between the commit and this
    // transition — is the same one the netgrant park already accepts, and
    // unlike netgrant it is HEALED: the dispatcher's adoption arm converts
    // stale `created` rows to `queued`.
    if state.cfg.queueing_enabled() {
        orchestrator::transition(
            state,
            scope,
            session.id,
            SessionStatus::Queued,
            Some("parked at admission: waiting for a capacity slot"),
        )
        .await;
        let parked = fluidbox_db::get_session(&state.pool, scope, session.id)
            .await?
            .unwrap_or(session);
        return Ok(RunCreation::Created(Box::new(parked)));
    }
    orchestrator::spawn_run(state.clone(), session.id);

    Ok(RunCreation::Created(Box::new(session)))
}

/// Resolve the run's frozen capability set (design §3.6/§8). The revision's
/// §17 #7 pins load the exact registered bundle versions — snapshots and
/// all — then the subscription's and the invocation's keep-lists intersect
/// them (remove-only), the trust tier gets its say, and fail-closed checks
/// run BEFORE any model spend.
async fn frozen_capabilities(
    state: &AppState,
    scope: TenantScope,
    rev: &fluidbox_db::AgentRevisionRow,
    subscription: Option<&fluidbox_db::TriggerSubscriptionRow>,
    manual_keep: Option<&[String]>,
    trust_tier: TrustTier,
) -> ApiResult<Vec<FrozenBundle>> {
    // Fork / untrusted event sources run with ZERO MCP surface (§7.3): the
    // read-only gate would deny every mcp__* call anyway; stripping here
    // means hostile repo content never even meets a capability server.
    if trust_tier == TrustTier::ReadOnly {
        return Ok(vec![]);
    }
    let refs: Vec<BundleRef> = serde_json::from_value(rev.capability_bundles.clone())
        .map_err(|e| ApiError::Internal(format!("bad stored capability pins: {e}")))?;
    let mut bundles = Vec::with_capacity(refs.len());
    for r in refs {
        let row = fluidbox_db::get_capability_bundle(&state.pool, scope, r.id)
            .await?
            .filter(|b| b.name == r.name && b.version == r.version)
            .ok_or_else(|| {
                ApiError::Internal(format!(
                    "pinned capability bundle {}@{} is missing",
                    r.name, r.version
                ))
            })?;
        let def: CapabilityBundleDef = serde_json::from_value(row.definition.clone())
            .map_err(|e| ApiError::Internal(format!("bad stored bundle definition: {e}")))?;
        bundles.push(FrozenBundle {
            id: row.id,
            name: row.name,
            version: row.version,
            definition_digest: row.definition_digest,
            servers: def.servers,
        });
    }
    if let Some(sub) = subscription {
        if let Some(v) = &sub.capability_bundles {
            let keep: Vec<String> = serde_json::from_value(v.clone()).map_err(|e| {
                ApiError::Internal(format!("bad stored subscription capability keep-list: {e}"))
            })?;
            bundles = narrow_bundles(bundles, Some(&keep));
        }
    }
    if manual_keep.is_some() {
        bundles = narrow_bundles(bundles, manual_keep);
    }
    // Shadowing defense: one alias, one server, across the whole frozen set.
    if let Some(name) = server_collision(&bundles) {
        return Err(ApiError::BadRequest(format!(
            "capability server name '{name}' appears in more than one attached bundle — narrow the set or re-bundle"
        )));
    }
    // Phase C cutoff (design `:346-347`): brokered servers no longer ride
    // capability bundles — they are agent connection requirements resolved into
    // run_resource_bindings. A revision still pinning a bundle with a brokered
    // server predates Phase C; refuse rather than run it with an unresolvable
    // (org-wide, shared) embedded connection. Task 7's conversion makes this
    // rare — only an explicitly pinned pre-conversion revision reaches here.
    if let Some((server, bundle, version)) = bindings::first_brokered_server(&bundles) {
        return Err(ApiError::BadRequest(format!(
            "capability server '{server}' (bundle {bundle}@{version}) is brokered — this revision \
             predates connection requirements (Phase C); append a new revision — see \
             docs/guides/capabilities.md"
        )));
    }
    Ok(bundles)
}

fn verify_reviewed_revision(expected: i32, current: i32) -> Result<(), ApiError> {
    if expected <= 0 {
        return Err(ApiError::BadRequest("expected_rev must be positive".into()));
    }
    if current != expected {
        return Err(ApiError::Conflict(format!(
            "The agent changed from version {expected} to {current}. Review the new version before starting a run."
        )));
    }
    Ok(())
}

#[cfg(test)]
mod review_tests {
    use super::*;

    #[test]
    fn a_newer_version_cannot_silently_replace_a_reviewed_run() {
        assert!(verify_reviewed_revision(2, 2).is_ok());
        assert!(matches!(
            verify_reviewed_revision(2, 3),
            Err(ApiError::Conflict(_))
        ));
        assert!(matches!(
            verify_reviewed_revision(0, 1),
            Err(ApiError::BadRequest(_))
        ));
    }
}
