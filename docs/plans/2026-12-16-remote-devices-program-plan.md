# Remote devices — program plan, from M0 to prime time

> **Status:** proposed · **Date:** 2026-12-16 · **Scope:** the whole remote-device feature, from the merged M0 proof to general availability
> **Design docs this plan sequences:** `2026-12-16-remote-device-execution-m0-design.md` (M0, lands with #239) and `2026-12-16-remote-device-concurrency-and-jobs-design.md` (M1).

**How to read this.** This document is the map: what "prime time" means, the phases that get there, and the rules for tracking and maintaining the feature. It changes only when the plan changes. Day-to-day status lives on the phase issues (§5). Every number that has not been measured is written `___`; a threshold here is a proposal until the owner confirms it (§8).

---

## 1. What "prime time" means

**Prime time is the point at which an organization can enroll its computers and rely on agents to work on them daily, without us watching.** Concretely: 100 enrolled devices used every day, read-only tools and long-running jobs, on the hosted deployment, with the flag on by default for entitled tenants.

It is reached when every gate below is met and evidenced. "Evidenced" means a command, a test or a dated acceptance write-up — never a statement.

| Gate | Proposed threshold | Evidence instrument | Measured |
|---|---|---|---|
| **Correct** | Zero duplicate executions and zero outcomes recorded wrongly across the soak test with injected faults; every invariant in both design docs has a named, passing test | Invariant table (§6.1); soak report in `docs/reviews/` | `___` |
| **Scale** | 100 devices enrolled, used daily for 14 consecutive days; a 24-hour run at 10× (1,000 simulated clients) with no degradation | Load and soak report | `___` |
| **Reliable** | Calls to online devices succeed ≥ 99.5% over 7 days; p95 round trip < 1 s excluding tool time; job completion → continuation run p95 < 60 s | Operational metrics | `___` |
| **Recovers** | A client is back within 60 s of a control-plane restart and within 2 min of a reboot; a job survives 20 forced client restarts and a 24-hour offline gap | `e2e-device.sh` phases; soak report | `___` |
| **Secure** | Threat model covers the device plane and has been reviewed; an independent red-team pass has no open P0 or P1; device credentials are in the OS keychain; non-loopback control URLs are TLS-only; no admin credential ever sits on a device; revocation takes effect within 30 s | `docs/security/threat-model.md`; red-team write-up | `___` |
| **Operable** | Metrics and alerts live; each runbook exercised once in a game day; every kill switch tested | `docs/hosted/` runbook; game-day write-up | `___` |
| **Deployable** | One command and a one-time code to enroll; a signed, notarized macOS package; a new user reaches a first successful call in under 5 minutes | Pilot installation observations | `___` |
| **Compatible** | The previous client version works against the current control plane, in CI; upgrade and rollback are documented and rehearsed | CI job; `docs/release/upgrade-and-rollback.md` | `___` |
| **Honest** | Every public claim about devices is in the claims matrix with a command that proves it; every supported platform is marked validated or expected | `docs/release/claims-matrix.md`, `compatibility-matrix.md` | `___` |
| **Proven with users** | A pilot with at least 2 organizations and 25 devices runs 14 days without tripping a halt criterion | Pilot scorecard | `___` |

Tools that change a machine are **not** part of prime time. They are a separate, gated program (§4, phase DX).

---

## 2. Where it stands today

| Fact | State |
|---|---|
| M0 — one governed read-only tool on an enrolled computer | Built and verified; open as #239, not merged |
| Flag | `FLUIDBOX_DEVICES`, off by default; not enabled anywhere |
| Tools | Three instant, argument-free reads |
| Client | A CLI subcommand run in a terminal; macOS only; verified on one machine |
| Control plane | Correct for one replica only; nothing yet refuses a second |
| M1 design — parallel calls, durable jobs, continuations | Written; on branch `docs/remote-devices-m1-design`; not implemented |
| Tests | `scripts/e2e-device.sh`, 78 assertions, hermetic; not yet in CI |
| Known reds | The `deny` check fails on `main` from advisory drift, unrelated to devices; a fix is in flight. #239 and #240 touch five files in common, so the second to merge needs a merge from `main` |

---

## 3. The phases

One phase is in flight at a time, except where marked. A phase is not started without its design section and not closed without its acceptance write-up (§5).

| Phase | Delivers | Depends on | Exit evidence |
|---|---|---|---|
| **D0 — Foundation** | M0 merged, inert | — | #239 merged; `e2e-device.sh` green on `main` |
| **D1 — Parallel and honest** | Parallel calls; busy told apart from offline; presence; safe to switch on with one replica | D0 | M1 design stages 0–1 exit criteria |
| **D2 — Durable jobs** | Jobs that outlive their run, survive restarts, and start a continuation run when they finish; the client runs as a background service | D1 | M1 design stages 2a–2b exit criteria |
| **D3 — Real machines** *(may overlap D2)* | Enrollment by one-time code; signed and notarized package; keychain storage; version reporting and a minimum-version rule; clean uninstall | D1 | A person outside the team installs and enrolls unaided |
| **D4 — Fleet** | Device groups; run an agent across a group; one completion subscription for many devices; a fleet view; operator job API | D2, D3 | A daily check runs across 25 real devices for 7 days |
| **D5 — Hosted readiness** | The remaining gates in §1: durable call queue or an enforced single replica; metrics, alerts, runbooks; load and soak; security and privacy review; claims, compatibility and upgrade docs | D4 | Go/no-go document with no open P0 or P1 |
| **D6 — Pilot and launch** | Rollout stages R1 → R4 (§4) | D5 | Pilot scorecard passes; flag default changes |
| **DX — First change tool** *(separate, gated)* | The first tool that modifies a machine | Prime time, plus the M1 design's §8 preconditions | Its own design and go/no-go |

### What each phase must leave behind

Building the feature is half of a phase. The other half is the standing material that keeps it maintainable, and it is part of the exit, not a follow-up:

| Artifact | Updated in |
|---|---|
| Design section in `docs/plans/` | Before the phase starts |
| Phases in `scripts/e2e-device.sh`, running in CI | Every phase |
| Invariant → test table (§6.1) | Every phase that adds an invariant |
| `DEVELOPING.md` load-bearing invariants and environment notes | Every phase |
| `docs/api/openapi.yaml` | Every phase that adds a route (owed since D0) |
| `docs/security/threat-model.md` | D1, D2, D3, D5 |
| `docs/release/compatibility-matrix.md` — client platforms, validated vs expected | D3 onward |
| `docs/release/claims-matrix.md` — each device claim with its proving command | D5 |
| `docs/release/upgrade-and-rollback.md` — client and protocol version skew | D2, D3 |
| Operator runbook under `docs/hosted/` | D5 |
| Acceptance write-up in `docs/reviews/` | End of every phase |

---

## 4. Rollout stages

Who is allowed to use it, separately from what has been built.

| Stage | Who | Entry gate | Cap | Halt and roll back if |
|---|---|---|---|---|
| **R0 — Developers** | Our own machines, local stacks | D0 | — | — |
| **R1 — Internal dogfood** | Our own machines against hosted, flag on for our tenant only | D2 and D3 | 10 devices | Any wrong outcome; any job that runs past its deadline; any device that cannot be revoked |
| **R2 — Design-partner pilot** | 2 or more organizations, read-only tools | D5 go/no-go | 25 devices each | A halt criterion in the pilot plan; a P0 from any source |
| **R3 — Limited availability** | Tenants enabled one at a time | Pilot scorecard passes | 100 devices per tenant | Reliability below threshold for 24 hours |
| **R4 — Prime time** | Entitled tenants by default | Every gate in §1 measured and met | — | — |

Two rules hold at every stage. The flag stays off for a tenant until someone decides otherwise and that decision is recorded on the epic with a date. And **nothing is ever rolled to every device at once** — a new client version, a new capability or a changed default reaches a few devices first. That is the lesson other fleet products paid for.

---

## 5. How it is tracked

This repository already runs large features this way; the device feature uses the same instruments.

| Question | Where the answer lives |
|---|---|
| What is the plan, and what does done mean? | This document |
| What is happening now? | The **epic, #242**, and one **issue per phase** (#243–#250) whose checklist is the live status, all labelled `remote-devices` |
| Why was it built this way? | The dated design docs in `docs/plans/` |
| Is the phase really finished? | A dated acceptance write-up in `docs/reviews/` that someone else could reproduce |
| What may we claim publicly? | `docs/release/claims-matrix.md` |
| Where has it actually been run? | `docs/release/compatibility-matrix.md` |
| What blocks launch? | A go/no-go document in the style of `docs/launch/launch-blockers.md`, written at D5 |
| How is the pilot judged? | A plan and scorecard in the style of `docs/beta/` |
| Where is it on the public roadmap? | One row in `ROADMAP.md` |

**Rules**

1. **The issue is the status; the document is the plan.** Nobody updates this file to say a box was ticked.
2. **No design, no start. No acceptance write-up, no close.**
3. **Every pull request names its phase issue** and uses the `devices` scope in its title, so the changelog groups the feature by itself.
4. **A claim enters the claims matrix only with the command that proves it.**
5. **Numbers are measured.** `___` stays `___` until there is a measurement, and a threshold is not edited after its measurement is known.
6. **Decisions are recorded where they were made:** on the epic, dated, with who decided. §8 lists the ones outstanding.
7. **Once a week, one comment on the epic:** what moved, what is blocked, what needs a decision.

---

## 6. How it is kept healthy

### 6.1 Invariants and the tests that hold them

An invariant without a named test is a hope. This table is extended in the same pull request that introduces an invariant.

| Invariant | Held by |
|---|---|
| Every device call passes the one gate | `e2e-device.sh` P3, P4 |
| The device is fixed by the run's binding, never by an argument | P6, P8 |
| A result is accepted only from the device it was addressed to | P6; `devices::tests` |
| "Never sent" is reported only when nothing was handed out | P5; `devices::tests` |
| Revocation stops the client and refuses the next call | P7 |
| Tool output and device tokens never reach the ledger | P3 |
| A device token cannot be used as any other credential, nor any other as it | P2 |
| The device independently refuses what it should not run | P4; `fluidbox-core::device` tests |
| *M1:* an exclusive operation never overlaps another | to be added in D1 |
| *M1:* a job starts at most once per attempt and its terminal state never changes | to be added in D2 |
| *M1:* a run touches a job only as its origin or its continuation | to be added in D2 |
| *M1:* no job outlives its deadline or its starting authority | to be added in D2 |
| *M1:* one completion starts at most one run per subscription | to be added in D2 |

### 6.2 Compatibility

- The control plane supports the current protocol version and the one before it. A compatibility test with an older client runs in CI from D1.
- Clients report their version on every check-in from D1. A minimum supported version is enforced from D3, with a refusal that tells the user what to do.
- Dropping a protocol version is a decision recorded on the epic, announced one release ahead.

### 6.3 Switches

Each must exist before the stage that needs it, and be tested, not assumed.

| Switch | Scope | Needed by |
|---|---|---|
| `FLUIDBOX_DEVICES` | Whole deployment | Exists |
| Refuse devices with more than one replica | Deployment configuration | D1 |
| Per-tenant enablement | One tenant | R1 |
| Revoke one device | One device | Exists |
| Disable one capability everywhere | One tool | D5 |
| Cancel every job for a tenant or device | Operator action | D4 |

### 6.4 Operational signals

Wired into the existing metrics registry by D5; alerts on the ones marked.

| Signal | Alert |
|---|---|
| Devices online, by client version | Sudden drop |
| Poll authentication failures | Spike |
| Call outcomes by class: succeeded, failed, never sent (offline / busy), ambiguous | Ambiguous above baseline |
| Time waiting to be handed out | p95 above threshold |
| Jobs by state; jobs past deadline; jobs marked lost | Any past deadline |
| Completion event → run created lag | p95 above threshold |
| Cancellations by reason, including authority withdrawn | — |

Runbooks, each exercised once before R2: many devices offline at once; a job that will not stop; a bad client release; revoking a tenant's fleet; restoring after a control-plane restart.

### 6.5 Standing hygiene

- **Dependencies.** The device client adds to the dependency tree. `cargo deny` must be green on `main` before D1 starts, and stay green.
- **File size.** `devices.rs` and `endpoint.rs` are near the size budget; splitting them is D1's first step, before any feature work.
- **Security review.** The threat model is updated in the phases listed in §3, and an independent adversarial pass is done once at D5 and again before DX.
- **Privacy.** A short, plain data inventory — what a device reports, where it is stored, for how long — is written at D3 and kept current. It is what an employer will be asked for.
- **Ownership.** `CODEOWNERS` names one person for everything today. Before R2, a second person must be able to operate the feature from the runbooks alone.

---

## 7. Risks

| Risk | Why it matters | Mitigation | Watch for |
|---|---|---|---|
| The feature grows into an endpoint-management product | The strategy document describes one; this program does not build one | The non-goals in each design doc; DX kept separate | A phase gaining scope after its design is agreed |
| A bad client release cuts devices off | A client that cannot connect cannot be fixed remotely | Staged client rollout; previous-version compatibility in CI; no automatic fleet-wide update | Online count by version after any release |
| Signing and notarization take longer than the code | Apple developer enrollment and notarization are external dependencies | Start the account and a notarized "hello" package at the beginning of D3 | — |
| The continuation path rests on unexercised assumptions | Three points in the M1 design are read from code, not run | Verify them first in D2, before building on them | — |
| A device credential is stolen | It lets someone impersonate that device until revoked | Keychain storage in D3; revocation already works; tools are read-only | Authentication from unexpected networks |
| Employees object to what is collected | The product runs on people's work computers | The data inventory; no process lists, usernames or file names by design; a visible local log | Pilot feedback |
| One person holds all the context | Nothing here is operable by anyone else yet | Runbooks; the second-operator rule before R2 | — |
| A red check on `main` becomes normal | Gates stop meaning anything | Fix `deny` before D1; treat any red on `main` as a stop | — |
| Demand for Windows arrives early | Managed fleets are mostly Windows | Decide the platform scope for prime time now (§8); keep the client code portable | First pilot conversations |

---

## 8. Decisions outstanding

| # | Decision | Needed by | Proposed |
|---|---|---|---|
| 1 | Confirm the prime-time thresholds in §1 | D1 | As written |
| 2 | Where day-to-day tracking lives | **Decided 2026-12-16** | GitHub: epic #242 and its phase issues, as for earlier features |
| 3 | Platform scope for prime time | D3 | macOS only; Windows as the first follow-on |
| 4 | Does cancelling a run cancel the jobs it started? | D2 | Yes when a person cancels it; no when it completes or fails |
| 5 | How long a job may wait for an offline device before starting | D2 | 15 minutes by default, per tool, never over 24 hours |
| 6 | How long a job's result is kept | D2 | 30 days |
| 7 | Client updates: manual, or assisted with staged rollout | D3 | Manual until R2; staged and assisted after |
| 8 | Hosted at launch: one replica enforced, or two with the durable queue | D5 | Decide from the pilot's availability data |
| 9 | Who the design partners are | D4 | — |

The M1 design doc's §11 carries the detail behind decisions 4–6.

---

## 9. Not in this program

- Tools that change a machine (DX), and everything that depends on them: remediation, software installation, patching.
- Integrations with device-management, security or ticketing products.
- Remote desktop or any interactive session.
- Streaming a job's live output to a person.
- Billing and packaging.

---

## Appendix — the issues

Opened 2026-12-16, labelled `remote-devices`. Each phase issue's checklist starts from that phase's row in §3 and the matching "what it must leave behind" rows.

| Issue | Phase |
|---|---|
| #242 | **EPIC** — remote devices: governed execution on enrolled computers, to prime time |
| #243 | D0 — foundation: merge M0, inert by default |
| #244 | D1 — parallel and honest: concurrent client, busy vs offline, single-replica guard |
| #245 | D2 — durable jobs: outlive the run, survive restarts, continue on completion |
| #246 | D3 — real machines: enrollment codes, signed package, keychain, version policy |
| #247 | D4 — fleet: groups, fan-out, fleet-wide subscriptions, fleet view |
| #248 | D5 — hosted readiness: metrics, runbooks, load and soak, security review, go/no-go |
| #249 | D6 — pilot and launch: R1 to R4 |
| #250 | DX — first change tool (gated; not part of prime time) |
