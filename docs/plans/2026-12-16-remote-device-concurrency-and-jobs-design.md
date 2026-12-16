# Remote devices, M1 — parallel calls, durable jobs, and staying up

> **Status:** proposed design, not implemented · **Date:** 2026-12-16 · **Verified against:** `feat/remote-device-execution-m0` @ `821ce13` (PR #239)
> **Builds on:** `docs/plans/2026-12-16-remote-device-execution-m0-design.md` (M0). Nothing here changes M0's governance model; it changes what happens after the gate has said yes.

---

## 1. Summary

M0 proved that an agent can call a governed tool on an enrolled computer. It did so with three instant, argument-free reads, executed one at a time. Three things the product needs next break that shape:

- **Agents issue tool calls in parallel.** The sandbox side already forwards them concurrently; the device runs them serially, and a call stuck behind a slow one is reported as "device is not connected".
- **Real work on a machine takes as long as it takes** — seconds, hours or days; nobody can estimate it. Nothing today can run past 10 s on the device or 10 minutes anywhere in the brokered path.
- **Computers restart.** A reboot, a closed lid, a day offline must not lose work in progress.

This design answers them with five changes, in dependency order:

1. **Tools declare how they behave** — reads or changes, parallel or exclusive, a call or a job — and the three global timeouts go away.
2. **The client becomes concurrent, and "busy" stops looking like "offline".**
3. **Long-running work becomes a job: a durable object of its own, not part of a run.** A run starts it; it survives the run ending, the client restarting and the device going offline; it ends when it finishes, is cancelled, or reaches its deadline (at most 7 days).
4. **A finished job starts a new run.** Completion is an event on the existing connected-service event spine, so a configured agent is run again — exactly once — with access to that job's result.
5. **The operation queue for ordinary calls moves to Postgres** when, and only when, a second control-plane replica is restored.

**The central decision:** a run and a job have different lifetimes, so neither owns the other. A run is at most minutes long by default and its sandbox cannot be suspended; a job may run for a week. The link between them is a recorded fact — *this run started this job*, *this run was started by this job finishing* — not containment (§5.5).

**What does not change:** the gate, policy, approvals, the execution claim and its outcome contract, the sandbox side, and the transport. Long-polling stays (§5.10). `internal.rs`, `bindings.rs`, `orchestrator.rs` and `workers.rs` are not edited.

---

## 2. Where M0 stands (verified in code)

**Parallel calls.** `images/runner-lib/broker-shim.mjs` registers an async `CallTool` handler that awaits `forward()`, so concurrent tool calls become concurrent `POST /internal/sessions/{id}/tools/call` requests. Each passes the gate and takes its own claim, then enters that device's FIFO in `devices::DeviceHub`. `fluidbox endpoint run` is a strict `poll → handle → poll` loop: one operation in flight per device.

**Limits.**

| Limit | Value | Where |
|---|---|---|
| Wait to be picked up | 10 s | `devices.rs::PICKUP_TIMEOUT` |
| Wait for a result after pickup | 30 s | `devices.rs::RESULT_TIMEOUT` |
| Execution on the device | 10 s | `endpoint.rs::EXEC_TIMEOUT` |
| Any single brokered call | 600 s | `internal.rs::TOOL_EXECUTION_CLAIM_TTL_SECS` (the stale-claim sweeper) |
| A run, by default | 1800 s | `Budgets::max_wall_clock_secs` in `fluidbox-core::spec` |
| Result size | 64 KiB | `fluidbox_core::device::MAX_RESULT_BYTES` |

**A run cannot wait for a long job.** Its wall-clock budget defaults to 30 minutes, and no execution provider implements suspend or resume. A run that blocked for two days would hold a sandbox and an idle model context for two days.

**What goes wrong with a slow tool.** A call queued behind it is withdrawn at 10 s and classified `NeverSent("device is not connected …")`. That is the right *class* (it provably never left, so a retry is safe) with the wrong *reason*. The shim relays a decided failure verbatim and does not retry it.

**Staying up.** The queue is in-memory and replica-local. Hosted production runs `replicas: 1` with `strategy: Recreate` (`deploy/cloud/gcp/values/production.yaml`), so this is correct as deployed, and wrong the moment two replicas run. Nothing prevents that today.

**Already there to build on.**

- The poll body carries `client_version`, `platform` and `capabilities`; the server parses and discards them.
- `events.rs::process_delivery` turns an event from a connection into runs: it stores the event once (`trigger_deliveries`, unique on connection + external event id), matches the connection's event subscriptions, and binds each dispatch to its run in the same transaction (`trigger_dispatches`, unique on delivery + subscription). A webhook retried ten times produces one run.
- `append_event()` has no terminal-state check, and `callback.delivered` is already appended after a run has ended. A run's ledger can record things that happen later.

---

## 3. Goals and non-goals

**Goals**

- Parallel tool calls to one device run in parallel when the tools allow it, and never when they do not.
- A caller is told the truth, immediately where possible: *offline*, *busy*, or *in progress*.
- A job may take seconds or days. It survives its run ending, any number of client restarts and reboots, and the device being offline for part of its life.
- Every job has a hard deadline of at most 7 days from the moment it was requested.
- When a job finishes, an agent can be run again with its result — exactly once.
- No job runs twice. A recorded outcome is never wrong (it may be *unknown*). The authority that started a job can still stop it days later.
- Enabling devices on more than one replica is either safe or refused.
- Existing enrolled (protocol v1) clients keep working.

**Non-goals**

- Jobs that change the machine. This design makes room for one (§8) and adds none.
- Results larger than 64 KiB, or file artifacts.
- Handing an existing job to a run a person starts by hand. Operators get a read API; attaching is a later addition (§12).
- One completion subscription for a whole fleet. M1 subscriptions are per device, like every event subscription today (§12).
- Streaming output to a person in real time (§5.8).
- A new transport, a message broker, or a workflow engine.
- Windows and Linux verification, enrollment codes, fleet fan-out — the installation and fan-out tracks. One piece of that track becomes a prerequisite here: the client must start at boot (§9).

---

## 4. Principles

1. **Durable state is the truth; a connection is a doorbell.** Already how approvals and the event stream work here.
2. **Reconcile; do not message.** For anything that must survive a restart or an offline day, the device reports what it has and is told what it should have. A lost message is then impossible, because there is no message to lose.
3. **Different lifetimes, separate objects.** A run and a job are linked by recorded facts, never by one containing the other.
4. **The control plane schedules; the device verifies.**
5. **Behaviour is declared per tool, in the shared catalog.** Retry, parallelism, restart behaviour and deadlines follow from the declaration.
6. **Authority does not expire into nothing.** Whatever authorized a job to start is re-examined for as long as it runs.
7. **"Unknown" is an allowed answer; "wrong" is not.**

---

## 5. Design

### 5.1 Capability metadata

`fluidbox_core::device::DeviceCapability` grows from `{name, description}` to:

| Field | Values | Drives |
|---|---|---|
| `effect` | `read` \| `change` \| `control` | Whether anything is ever redelivered automatically; which preconditions apply (§8) |
| `concurrency` | `shared` \| `exclusive` | Scheduling (§5.2). `change` implies `exclusive` |
| `mode` | `call` \| `job` | Whether the tool returns a result or a job id |
| `timeout_secs` (calls) | ≤ 60 | Device-side kill; how long the control plane waits |
| `max_duration` (jobs) | ≤ 7 days | The job's deadline, counted from the request |
| `on_restart` (jobs) | `resume` \| `rerun` \| `fail` | What the client does with an unfinished job when it starts (§5.6) |
| `input_schema` | JSON Schema | The frozen-schema gate, and the device's own check |
| `min_protocol` | 1 \| 2 | Which clients may advertise it at enrollment |

The three M0 tools are `read / shared / call / 10 s / empty schema / protocol 1`; their behaviour is unchanged. One constant, `MAX_JOB_DEADLINE = 7 days`, caps every `max_duration`, and a test pins it. Durations are **not estimated**: a job has no expected length, only a deadline.

Capabilities added, all read-only:

| Tool | Class | Purpose |
|---|---|---|
| `start_performance_sample` `{duration_secs: 5..=86400, note?}` | `read / shared / job / resume` | Sample CPU, memory and load once a second for up to a day. The proving job: long enough to cross a reboot, and useless to fake |
| `get_job` `{job_id, wait_secs?: 0..=30}` | `control / call` | State, progress, and the result once finished. Answered by the control plane (§5.7) |
| `cancel_job` `{job_id}` | `control / call` | Request cancellation. Answered by the control plane (§5.7) |

These are the first tools with arguments. The gate's frozen-schema stage validates them server-side; the device's admission check changes from "arguments must be empty" to "arguments must satisfy this capability's schema", using the `schema_guard` the client already links through `fluidbox-core`.

### 5.2 Concurrent client and scheduling

**Client.** `fluidbox endpoint run` keeps **one long-poll outstanding at all times** and executes on worker tasks: up to `max_parallel` (default 4) calls and `max_jobs` (default 2) jobs. The poll must never stop while the device is busy — it is how every instruction reaches it — so each poll reports `free_slots`, and work is handed out only when that is non-zero.

**Scheduling of calls** happens on the control plane, over the device's in-flight set:

- at most `free_slots` operations are handed out;
- strict FIFO: the oldest waiting operation is offered, or nothing is;
- an `exclusive` operation is handed out only when nothing else is in flight, and while it is in flight nothing else is.

Strict FIFO is deliberate: letting reads overtake a waiting exclusive operation would let a stream of reads starve it forever. **The device verifies** — an operation that would overlap an exclusive one is refused, not run.

### 5.3 Busy is not offline

The control plane records when each device last polled. A device is *online* if it polled within 60 s — more than two poll cycles.

| Situation (ordinary calls) | Outcome | Reason shown to the agent |
|---|---|---|
| Not online | `NeverSent`, immediately; nothing is queued | `device_offline` |
| Online, queue at its depth cap (16) | `NeverSent`, immediately | `device_busy` |
| Queued, not handed out within 30 s | Withdrawn → `NeverSent` | `device_busy`, or `device_offline` if it stopped polling |
| Handed out, no result within the tool's timeout + 10 s | `Ambiguous` | unchanged |
| Device answers | `Definitive` | unchanged |

Every "never sent" row keeps the property that makes a retry safe: the operation provably never reached a device. The reason is a stable prefix on the existing error string, so the ledger records it with no new field. Device dispatch also passes the existing rate limiter (`Governor::check`, then `check_durable`), which M0 skipped.

**Jobs do not use this table at all.** Starting a job is not a delivery that can fail; it is a durable request the device converges to (§5.6).

### 5.4 Durable state

Each table below is tenant-owned and follows the standing rule: `ENABLE` + `FORCE` row-level security, a `tenant_isolation` policy, and an explicit grant to the runtime role resolved from `current_setting('fluidbox.runtime_role')`.

**`device_presence`** (Stage 2) — one narrow row per device: `connection_id` (pk), `tenant_id`, `last_seen_at`, `client_version`, `platform`, `protocol`, `free_slots`. Written once per poll. It is separate from `integration_connections` on purpose: that row carries the sealed credential and is re-read on every brokered call. This row is also the **per-device lock** — every scheduling and reconciliation decision starts with `select … for update` on it.

**`device_jobs`** (Stage 2) — the job itself:

| Column | Purpose |
|---|---|
| `id` | Job id. Minted by the control plane, so a start is idempotent everywhere |
| `tenant_id`, `connection_id` | Whose job, on which device |
| `origin_session_id`, `origin_tool_call_id` | The run and call that created it. Unique together, immutable |
| `origin_binding_id`, `agent_id`, `agent_revision_id` | The authority it started under (§8) |
| `tool`, `arguments`, `note` | What was asked; a short note the starting agent leaves for whoever reads the result |
| `depth` | How many job-completions deep this job is (§5.5) |
| `state` | `requested → running → succeeded \| failed \| cancelled \| expired \| lost` |
| `cancel_requested_at`, `cancel_reason` | Desired state: this job should stop |
| `start_by`, `deadline_at` | Start window; hard deadline (≤ 7 days from the request) |
| `attempt`, `progress`, `reported_at` | What the device last said |
| `result`, `result_digest`, `finished_at` | The outcome, ≤ 64 KiB, kept after the device is gone |
| `completion_emitted_at` | The completion event has been handed to the event spine |

**`device_operations`** (Stage 3) — the queue for ordinary calls: `id`, `tenant_id`, `connection_id`, `session_id`, `tool`, `arguments`, `concurrency`, `state`, `result`, `issued_at`, `expires_at`, `lease_deadline`.

```
queued ──handed out──▶ leased ──(device confirms)──▶ started ──result──▶ answered
   │                      │                              │
   └─ deadline            └────────── deadline ──────────┘
      ▼                               ▼
   withdrawn  (never sent)         abandoned  (outcome unknown)
```

Every transition is one conditional update on one row; the presence-row lock serializes scheduling for a device across replicas. Without that lock, two polls from one device on two replicas would each see "nothing in flight" under `READ COMMITTED` — the same class of race this codebase already closed for LLM budget reservations. `started` exists for the confirm-before-execute step (§8) and is in the table now so the first change tool needs no migration.

One new `LISTEN` channel, `fluidbox_device_ops`, wakes a device's parked polls and a waiting tool call; every waiter also re-reads on a ≤ 2 s floor. A small janitor, spawned from the device module because `workers.rs` is at its size cap, expires what has passed its deadline and re-emits any completion event that was not handed over.

### 5.5 Runs and jobs

A **job is its own object**. It belongs to a tenant and a device. Runs relate to it in exactly two ways, both recorded by the control plane and neither chosen by the agent.

**Origin.** The run whose gated `start_*` call created the job. There is exactly one, it never changes, and it is where the job's authority comes from: that run's frozen policy decided the call, and any human approval was given there. The job row keeps the session, the tool call, the binding and the agent revision.

**Continuation.** A run created *because the job finished*. When a job reaches a terminal state the control plane emits an event from the device's connection into the existing event spine:

- external event id `job:<job id>:<state>` — the spine's first uniqueness key, so the same completion reported twice is stored once;
- event type `job.succeeded`, `job.failed`, `job.cancelled` or `job.expired`;
- template context: job id, tool, state, device name.

Event subscriptions on that device's connection are matched exactly as GitHub subscriptions are today, and each matching subscription produces **one run, bound to the dispatch in the same transaction**. That run's frozen `InvocationContext` names the event, and therefore the job.

**Who may touch a job.** A run may read or cancel a job if and only if, from frozen and recorded state alone:

- it is the job's origin; or
- its frozen invocation is the completion event of that job;

and in both cases the run is bound to the job's device. Nothing else — not the same agent, not the same tenant, not a guessed id. The check runs in the control plane before anything else happens.

```
run A ──start──▶ job J ───────── runs for hours or days ──────────▶ finished
  │                                                                     │
  └─ ends (minutes later); J keeps going                     event job:J:succeeded
                                                                        │
                                                       subscription ──▶ run B (may read J)
```

**What the two runs share.** Nothing but the job. Run B is a fresh sandbox and a fresh model context. What carries intent across is the job's `note` — a few hundred characters the starting agent writes for whoever reads the result — returned by `get_job` as tool output, never injected into a prompt.

**A run that can wait, waits.** For a job that finishes in seconds or a couple of minutes, the origin run simply calls `get_job` with `wait_secs`. The model is the same; only who reads the result differs. The `start_*` answer says whether a completion subscription exists for this device, so the agent knows whether leaving is safe.

**Chains are bounded.** A continuation run may start another job, whose completion may start another run. Each job records its `depth` (zero when its origin was started by a person, a schedule or an API call; one more than the job that triggered its origin otherwise), and a start beyond depth 3 is refused. A loop of jobs and runs cannot grow without limit.

**When no subscription matches,** nothing runs. The result stays on the job row for 30 days and is readable through an operator API.

### 5.6 A job's life on the device

Starting a job is **not a message**. The control plane holds, per device, the set of jobs that should exist; the device converges to it.

**Check-in.** Every poll carries a bounded report: `[{job_id, state, attempt, progress}]`. Under the presence-row lock, the control plane updates the rows from the report and answers with at most one instruction — the client re-polls at once for the next:

- **start** a job that is `requested`, inside its start window, and absent from the report;
- **cancel** a reported job that should not be running (§5.7);
- or an ordinary operation, or nothing.

A start is therefore offered at every check-in until the device reports the job. It is idempotent because the id was minted centrally: a device that already has the job ignores the offer.

**The journal.** One file per job in the client's data directory, written by atomic rename: the job's arguments and deadline, its state, its restart count, a capability-defined checkpoint, its progress, and its final result. It is the device's memory.

**Restarts — as many as it takes.** When the client starts, every unfinished journal entry is examined:

| Condition | What happens |
|---|---|
| Past `deadline_at` | Marked `expired`. Time spent powered off counts |
| Capability says `resume` | Continued from its checkpoint |
| Capability says `rerun` | Started again from the beginning; safe because it is declared repeatable |
| Capability says `fail` | Marked `failed: interrupted` |
| Restarted more than 20 times | Marked `failed`, so a job that crashes the client cannot loop for a week |

Sleep needs nothing: the process is frozen and continues. An offline device keeps working; its job can finish while disconnected.

**The result is delivered until acknowledged.** A finished job's result is posted to the control plane and retried until it answers; only then is the journal entry eligible for pruning. The post is a conditional update from `running` to the terminal state, so a repeat is harmless, and the completion event is emitted by the update that wins.

**A lost journal** (disk replaced, client reinstalled) shows up as a job the control plane believes is running and the device does not report. For `resume` and `rerun` capabilities the job is simply offered again; otherwise it becomes `lost`.

**Prerequisite.** None of this helps if the client is not running after a reboot. Installing it as a background service that starts at boot moves from the installation track into Stage 2 (§9).

### 5.7 Observing and cancelling

Neither needs the device to be reachable.

**`get_job`** is answered from the job row: state, the last reported progress and when it was reported, whether the device is currently online, and — once finished — the result and the note. `wait_secs` blocks on the row for up to 30 s. A continuation run reading a result two days later does not depend on the laptop being open at that moment.

**`cancel_job`** sets `cancel_requested_at` and wakes the device's parked poll. It answers `{state: "cancelling"}` at once.

**"Should this job still be running?"** is recomputed at every check-in. The answer is no when:

| Reason | Detail |
|---|---|
| Cancellation was requested | By the agent in an entitled run, or by an operator |
| The deadline has passed | Enforced by the device's clock too |
| The origin run was cancelled by a person | Not when it merely completed — that is the normal hand-off (§11) |
| The authority it started under is gone | The origin binding is re-checked with the existing `recheck_binding`, at most every few minutes per job: connection revoked, re-authorized under a new generation, or the invoking user deactivated |
| The control plane has no such job | An orphan |

Revocation needs no check-in at all: the client gets `401`, stops its jobs, and exits.

A lost cancel cannot happen — the next check-in recomputes it. Cancelling a finished job is a no-op: terminal states are final on both sides.

### 5.8 Progress

"Progress" has two audiences.

**The agent** needs control back so it can wait, do something else, leave, or cancel. A model sees a tool result only when the call returns, so streaming into a blocked call does not help it. `get_job` is the answer, and it is the shape the harness already uses for background shell commands (`BashOutput` and `KillShell` are in this repository's canonical tool vocabulary).

**A person** sees two things. The agent's `get_job` calls appear on the timeline as ordinary tool events. And the job's own life is appended to **its origin run's ledger** as one new event type, `job.state_changed` (job id, tool, from, to, reason, result digest) — so the run that started something shows what became of it, even days after that run ended.

A live view of a job's output is a non-goal. It would put tool output on the timeline, and the ledger deliberately records digests, not content.

### 5.9 Protocol version 2

| Message | Change |
|---|---|
| Poll request | adds `free_slots` and the job report |
| Poll response | one of `{operation}`, `{job}` (a start offer), `{cancel}`; `204` when there is nothing |
| Job result | new: `POST /v1/devices/{id}/jobs/{job}/result`, retried until acknowledged |
| Operation | adds `timeout_secs` |
| Enrollment | the client states its `protocol`; a capability is accepted only if `min_protocol` allows it |

The control plane speaks both versions, chosen by the `protocol` field each poll already carries. A version-1 client is served exactly as today and cannot be enrolled with a job tool. No enrolled device needs to be touched for the control plane to upgrade.

### 5.10 Transport

Long-polling stays. Once the client keeps a poll outstanding while it works, every instruction rides the next poll within milliseconds and everything else travels as ordinary requests from the device. Jobs make the transport matter *less*: nothing about a multi-day job depends on a connection staying up.

It should be replaced when a tool needs to stream high-volume output, or at several thousand devices where re-checking a credential on every poll becomes the dominant cost.

---

## 6. Correctness

**Invariants**

1. A job id starts at most one execution per `attempt`, and a `change` job is never started twice at all.
2. A job's terminal state is recorded once and never changes; its completion event produces at most one run per subscription.
3. A run reads or cancels a job only if it is the origin or the continuation of that job (§5.5).
4. No job is running after its deadline, and no deadline is later than 7 days from the request.
5. A job whose starting authority has been withdrawn is told to stop at its next check-in.
6. `NeverSent` is reported only for an operation that was never handed out, or never queued.
7. An exclusive operation never overlaps another operation on the same device.
8. In-flight operations, jobs, queue depth and continuation depth are bounded.

**Races, and what decides them**

| Race | Decided by | Result |
|---|---|---|
| Start offered twice | The job id | Second offer ignored |
| Two polls for one device on two replicas | The presence-row lock | One after the other |
| `cancel_job` vs the job finishing | Terminal states are final | The agent sees what actually happened |
| Result posted twice | Conditional update on the job's state | One transition, one event |
| Completion event emitted twice (crash after the update) | The spine's unique keys | One delivery, one run per subscription |
| Deadline vs result arriving | Conditional update | Whichever landed first |
| Withdraw at deadline vs hand-out (calls) | Conditional update | Exactly one happens |

**Failures**

| What fails | What happens |
|---|---|
| Client crashes or the machine reboots mid-job | Resumed, rerun or failed per the capability, on next start |
| Device offline for hours mid-job | The job continues; `get_job` shows the last report and "offline"; the result arrives on return |
| Device offline when the job is requested | The job waits as `requested` until `start_by`, then `expired` |
| Device never returns | `expired` at the deadline |
| Origin run ends | Nothing — the job continues |
| Control plane restarts | Rows survive; devices re-poll and are reconciled |
| Control plane dies between recording a result and emitting its event | The janitor re-emits; the spine deduplicates |
| Journal lost | Re-offered if restartable; otherwise `lost` |
| A notification is missed | The ≤ 2 s re-read floor and the next poll cover it |

---

## 7. Limits and backpressure

| Layer | Limit | Default | Enforced by |
|---|---|---|---|
| Runs | Concurrent runs deployment-wide | off; `FLUIDBOX_MAX_CONCURRENT_RUNS` | Existing run queue |
| Calls | Tool calls per run | policy `max_tool_calls` | Existing gate |
| Calls | Rate per tenant and per connection | existing governor defaults | Governor, newly applied |
| Queue | Waiting operations per device | 16 | Control plane, refuse immediately |
| Queue | Time waiting to be handed out | 30 s | Control plane |
| Device | Parallel calls | 4 | Scheduling, then the device |
| Device | Call duration | per tool, ≤ 60 s | Device |
| Jobs | Running per device | 2 | Scheduling, then the device |
| Jobs | Requested and waiting per device | 8 | Control plane, refuse at start |
| Jobs | Deadline | per tool, ≤ 7 days | Device and control plane, independently |
| Jobs | Start window | 15 min | Control plane |
| Jobs | Restarts | 20 | Device |
| Jobs | Continuation depth | 3 | Control plane, refuse at start |
| Result | Size | 64 KiB | Both sides |
| Result | Kept on the control plane | 30 days | Janitor |

M0's backpressure was implicit: the agent blocks on every call. A job removes that — the agent returns at once — which is why job count, waiting jobs, deadline and depth are all capped explicitly.

---

## 8. Governance and security

- **Nothing bypasses the gate.** `start_*`, `get_job` and `cancel_job` are ordinary tools in a frozen surface. A policy can allow observing while requiring approval to start.
- **An approval covers the job it approved.** A human who approves a `start_*` call is approving work that may run for up to the tool's deadline; the approval card must say so.
- **Authority is re-examined while the job runs** (§5.7). Revoking a device, re-authorizing its connection, or deactivating the user who invoked the origin run stops the job at its next check-in. Authority that was valid on Monday is not assumed on Thursday.
- **A job cannot be reached by guessing.** Access is derived from the origin record and from a run's frozen invocation, both written by the control plane.
- **Continuations are an administrator's decision.** A subscription names which agent runs when a job finishes; an agent cannot arrange its own re-invocation, and depth is capped.
- **Device output is untrusted input.** Results and notes reach an agent as tool results, never as part of a task or system prompt.
- **The content boundary holds.** `job.state_changed` carries a digest. The result itself lives on the tenant-scoped job row, as tool results already live on the execution claim.
- **Preconditions for the first `change` job** — a checklist, not a redesign:
  1. confirm-before-execute for calls, and for jobs a start that is never repeated (`on_restart: fail` unless the work is proven repeatable);
  2. per-operation authentication, and a device-held key in place of a bearer token on disk;
  3. device groups and staged rollout, so a change is tried on a few machines first.

---

## 9. Staging

Each stage ships on its own and leaves the system working.

| Stage | Delivers | Changes | Exit criterion |
|---|---|---|---|
| **0 — Split, no behaviour change** | Room to work | `devices.rs` (1127 lines) and `endpoint.rs` (1460) become module directories; both are near the 1500-line budget | Suites green |
| **1 — Parallel and honest** | Parallel calls; busy vs offline; safe to enable | Capability metadata; concurrent client and protocol 2 polls; in-memory scheduling and last-seen; depth cap; rate limiter; the flag is added to the Helm chart, which refuses it with more than one replica; `e2e-device.sh` in CI; OpenAPI | Parallel calls overlap on the device; a busy device says busy |
| **2a — Durable jobs** | A job that outlives its run and survives restarts | Migration: `device_presence`, `device_jobs`. Check-in reconciliation; the journal; result delivery until acknowledged; `get_job` / `cancel_job`; the deadline; `job.state_changed`; **the client installs as a background service** | A sample runs across a client kill and a restart; its origin run ends and it continues; it is cancelled, and separately expires, as designed |
| **2b — Continuations** | A finished job runs an agent again | A `device` arm in `connectors/mod.rs`; completion events into `process_delivery`; the access rule for continuation runs; depth; the operator read API | One completion, reported twice, starts exactly one run, and that run reads the result with the device offline |
| **3 — More than one replica** | The second server, for ordinary calls | Migration: `device_operations`; the chart guard is lifted | A device polling one replica answers a call made on another |
| **Gate — first change tool** | Not built here | §8's preconditions | — |

Jobs do not wait for Stage 3. Their state is in Postgres from Stage 2a and reconciliation is per check-in, so they are already correct across replicas; only ordinary calls still depend on the in-memory queue.

**Constraints carried from the codebase.** `orchestrator.rs`, `workers.rs`, `auth.rs`, `config.rs` and the database crate root sit exactly at their size-ledger caps; `internal.rs` and `bindings.rs` are within a few lines of theirs. This design edits none of `internal.rs`, `bindings.rs`, `orchestrator.rs` or `workers.rs`. `events.rs` must stay provider-ignorant (an e2e greps it for provider names), so everything device-shaped lives behind the `connectors/mod.rs` dispatch. New repository functions need two wiring lines in the database crate root — a reviewed cap raise — or a home in an existing module. Migrations are additive.

**To verify before building 2b** (read from the code, not yet exercised):

- that `process_delivery` can be entered for an internally generated event, as the app-level GitHub ingress already does after resolving its connection;
- that an event-triggered run can be bound to the connection the event came from. Today `dispatch_one` passes no explicit bindings, so with more than one device enrolled the continuation's device requirement would be ambiguous. The provider-neutral rule proposed is: *an event-triggered run binds the event's own connection to any requirement that connection satisfies*;
- that binding resolution accepts a subscription as the principal for an organization-owned device connection.

**To verify before building 2a:** whether the agent harness imposes its own timeout on a tool call, and that a 30 s `wait_secs` sits inside it.

---

## 10. Testing

- **State machines under paused time:** scheduling; every deadline; the start window; restart handling for each `on_restart` value; the restart cap; depth.
- **Conditional updates against Postgres** (self-skipping without a database): every race in §6, including two concurrent polls for one device and a result posted twice.
- **The device:** journal atomicity; idempotent start; resume from a checkpoint after a kill; expiry on start-up when the deadline passed while it was off; result retried until acknowledged.
- **`scripts/e2e-device.sh`**, with a real client process, gains phases for: parallel calls overlapping; busy and offline as distinct, immediate answers; a job that survives `kill -9` of the client and continues; a job whose origin run has ended; cancellation by the agent, by a cancelled run, by revocation and by deadline; a job id from an unrelated run refused; a completion that starts exactly one continuation run, which reads the result while the client is stopped; a version-1 client against a version-2 control plane; and, in Stage 3, two control-plane processes on one database.

---

## 11. Decisions for the owner

1. **Does cancelling a run cancel the jobs it started?** Proposed: yes when a person cancels it; no when it completes, fails or runs out of budget. Completion is the normal hand-off, and a run that crashed after starting two days of work should not take the work with it.
2. **How long may a job wait for an offline device before it starts?** Proposed: 15 minutes by default, declared per tool, never more than 24 hours.
3. **How long is a result kept?** Proposed: 30 days.
4. **Continuation depth.** Proposed: 3.
5. **The proving job.** `start_performance_sample` is proposed because it is read-only, can be made to span a reboot, and cannot be faked.
6. **Defaults in §7.**

---

## 12. What this does not solve

- **A person handing an existing job to a run they start.** It needs a `jobs` field on run creation, verified and frozen like a binding; `api.rs` is at its size cap. Until then operators read job state and results through the API.
- **One completion subscription for many devices.** Event subscriptions are per connection today. A fleet needs either a subscription created at enrollment or a provider-wide subscription; that belongs with device groups in the fan-out track.
- **Memory between runs** beyond the job's note. A continuation is a fresh agent.
- **A tool call whose control-plane process dies mid-wait** still ends as "outcome unknown" — true of every brokered tool. Jobs are unaffected, since starting one is a durable write.
- **"Handed out" is not "received"** for ordinary read calls. The confirm step is designed in and switched on with the first change tool.
- **Getting the client onto machines** — enrollment codes and packaging — beyond the background service this design now requires.
