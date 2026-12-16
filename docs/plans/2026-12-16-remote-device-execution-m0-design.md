# Remote device execution, M0 — one governed tool on an enrolled computer

> **Status:** M0 implemented and verified behind `FLUIDBOX_DEVICES=1` (default off); not deployed, not enabled anywhere · **Date:** 2026-12-16 · **Verified against:** `main` @ `0959c1d`
> **North star:** `FluidBox_Autonomous_Enterprise_IT_Strategy.md` — the strategy document this work started from, kept outside the repository history. It is a direction, not a specification; §4 below records where the code disagrees with it.
> **Companion:** the quickstart and the implementation report are §9 and §10 of this file.

---

## 1. Summary

**Claim to prove:** an existing fluidbox agent, running in its existing sandbox, can call a tool that executes on an explicitly enrolled remote computer, through the existing brokered tool path, under the existing gate, with the existing audit trail.

**Finding:** the codebase already contains the primitive. A *brokered* tool is a tool the control plane executes on the agent's behalf, behind one gate, wrapped in a durable execution claim. Everything above the final dispatch call is indifferent to where the tool runs. A remote computer is therefore a second *dispatch target*, not a new subsystem.

**The delta:** one new connection provider (`device`), one routing hook at the broker's dispatch point, one small token-authenticated long-poll plane, one CLI subcommand. Zero migrations, zero new tables, zero new services, zero new runtime dependencies in the server. The run model, RunSpec, gate, policy engine, approvals, claims, ledger, runner images and runner contract are unchanged.

**Inert by default.** With `FLUIDBOX_DEVICES` unset a device cannot be enrolled, the device plane answers 404, and no code path reaches the new dispatch branch.

---

## 2. Current architecture — how a brokered tool call travels (verified in code)

Sandbox side (unchanged by this work):

1. `orchestrator.rs::runner_capability_manifest` turns each frozen `BrokeredSurface` into `{class:"brokered", name: <slot>, tools:[…]}`; the URL, binding id and digests never enter the sandbox.
2. The runner registers one stdio MCP server per brokered slot (`images/runner-lib/broker-shim.mjs`), so the model sees `mcp__<slot>__<tool>`.
3. The shim forwards each call as `POST /internal/sessions/{id}/tools/call` with the session's `tool`-audience token and a `tool_call_id` minted once per logical call (3 transport attempts, same id).

Control plane (`crates/fluidbox-server/src/internal.rs`):

4. `tool_call` → `decide_tool_call` → `gate_tool_call`, in this order: intent registration (`tool.requested`) → tool-call budget → **frozen-set availability** → **frozen-schema argument validation** → policy → trust tier → approvals. Every verdict is ledgered as `tool.decision` with its `source`.
5. `find_session_binding` + `broker::recheck_binding`: the run's binding row must still match the frozen surface, and the connection must still be `active`, at the same `authorization_generation`, with the same owner, and the invoker must still hold authority. **`recheck_binding` never looks at the connection's provider.**
6. `execute_with_claim`: a durable `tool_execution_claims` row keyed `(session, tool_call_id, input_digest)` with states `claimed → succeeded | failed_upstream | failed_before_send | ambiguous`. Only `failed_before_send` (positive proof nothing was sent) is re-claimable.
7. `BrokerDispatch::run` → `broker::call_tool_for_conn` → MCP-over-HTTP. It returns a target-agnostic `DispatchOutcome { Definitive | NeverSent | Ambiguous }`.
8. `record_brokered_exec` appends `tool.brokered` (latency, result digest, outcome — never payloads).

The only code that assumes "the target is an MCP HTTP server" sits at and below step 7 (`brokered_auth_for_conn` refuses any provider but `mcp_http`; URL-keyed governor; MCP session registry; `initialize`; SSE parsing) plus one predicate at binding resolution (`bindings.rs::connection_matches_connector`).

How a run chooses *which* connection a slot uses already exists too: an agent revision declares `connection_requirements` by slot; `POST /v1/sessions` may pin a slot with `bindings: {"<slot>": "<connection id>"}`; `bindings::resolve_run_bindings` verifies and freezes one `run_resource_bindings` row per slot before provisioning. That is the "target".

---

## 3. Delta analysis

| Component | Current implementation | Required change | Reuse | M0? |
|---|---|---|---|---|
| Agent runtime, sandbox, runner images, broker shim | Harness-agnostic runner contract; brokered tools arrive via `FLUIDBOX_CAPABILITIES` | **None.** A device surface is just another brokered slot | 100% | — |
| Permission gate (`internal.rs::gate_tool_call`) | Budget → frozen set → schema → policy → trust tier → approvals | **None.** Device tools are `mcp__device__*` names in a frozen surface | 100% | — |
| Policy engine (`fluidbox-core::policy`) | Seed policies send every `mcp__*` to approval; rules match by name/prefix | **None.** Allow rules are written per agent policy | 100% | — |
| Execution claim + ledger (`tool_executions.rs`, `record_brokered_exec`) | Four-state claim; `tool.requested/decision/brokered` | **None** | 100% | — |
| Binding recheck (`broker::recheck_binding`) | Status, generation, owner, invoker — provider-agnostic | **None.** This is what makes revocation take effect mid-run | 100% | — |
| Dispatch (`internal.rs::BrokerDispatch::run`, Binding arm) | Calls `broker::call_tool_for_conn` (MCP HTTP only) | **Small modification:** call a router that picks device vs MCP by the connection's provider. Net-zero lines — `internal.rs` is at its size-ledger cap | Extension | **Yes** |
| Connector matching (`bindings.rs::connection_matches_connector`) | `provider == "mcp_http"` + URL containment | **Small modification:** a `device` connection matches only the reserved connector `fluidbox://device`. Net-zero lines (file at cap) | Extension | **Yes** |
| Requirement validation (`fluidbox-core::capability::validate_requirements`) | `connector.url` must be http(s) | **Small modification:** also accept exactly `fluidbox://device` | Extension | **Yes** |
| Connection create (`connections.rs::create`) | `github \| github_app \| mcp_http` | **Extension:** a `device` arm → enroll | Extension | **Yes** |
| Tool snapshot (`connection_tool_snapshots`) | Photographed from a remote server's `tools/list` | **Extension:** written from the static device catalog via the existing `insert_connection_tool_snapshot` | Table + insert reused | **Yes** |
| Device identity + credential | — | **Reuse, no schema change:** a device is an `integration_connections` row; its token's SHA-256 is sealed in the existing `credential_sealed` column. Resolution mirrors webhook ingress (`events.rs`): id in the path, secret on the row | Existing custody + reseal | **Yes** |
| Capability catalog | MCP tools are discovered, never declared (`tools.rs`) | **New, small:** `fluidbox-core::device` — a closed `const` table + wire types + the pure device-side admission check | New pure module | **Yes** |
| Device transport | Control plane dials out (hardened egress) | **New, small:** the device dials in. Two routes on the public plane; in-memory rendezvous | New module `devices.rs` | **Yes** |
| Endpoint client | — | **New, small:** `fluidbox endpoint enroll \| run` in the existing CLI crate | New module `endpoint.rs` | **Yes** |
| Redaction | `fbx_(sess\|trig\|web\|pat)_` scrubbed in ledger, log and runner-log redactors | **Small modification:** add `dev` to all three + the shared corpus | Existing parity tests | **Yes** |
| Database | 34 migrations; RLS on 37 tables | **None in M0** | — | — |
| Cross-replica dispatch, durable operation queue | Approvals use DB row + `pg_notify` | Not built. The rendezvous is replica-local (§7 residual) | — | M3 |
| Dashboard, OpenAPI, catalog entry | — | Not built | — | Later |

**Does remote execution change the broker's semantics?** No. The claim contract is preserved exactly: `NeverSent` only when the operation was withdrawn before any device leased it; `Ambiguous` once leased with no answer in time; `Definitive` for an explicit device result. A device call is replay-safe and idempotent by the same `(session, tool_call_id, input_digest)` key as an MCP call.

---

## 4. Where the code disagrees with the strategy document

| Strategy document | What the code says | M0 decision |
|---|---|---|
| Introduce `ToolExecutor` trait with `LocalSandboxExecutor` / `RemoteEndpointExecutor` / `EnterpriseApiExecutor` | The split already exists and is the security model: *sandbox* tools run in the container, *brokered* tools run in the control plane. There is deliberately no trait registry (DEVELOPING.md, §17 #8 — "a plain match") | One `if` on the connection's provider at the single dispatch point. No trait |
| New `Device`, `Capability`, `Operation`, `Approval`, `PolicyDecision`, `ExecutionResult`, `AuditEvent` tables | Connection, tool snapshot, run binding, execution claim, approval and event tables already carry every one of these facts | No new tables |
| `agent.run(task, target="employee-macbook-124")` | Target = a per-run binding of a requirement slot to a connection, verified and frozen before provisioning | `bindings: {"device": "<connection>"}`; CLI sugar `--bind device=<name>` |
| Tool names `device.get_health` | Canonical vocabulary is `mcp__<server>__<tool>`; model APIs reject dots in tool names | `mcp__device__get_health` (slot `device`, tool `get_health`) |
| Rust endpoint client as a separate signed service; gRPC bidi over mTLS; Redis routing; NATS JetStream; Temporal | Backend is 100% Rust already; the stack has reqwest + axum and nothing else is needed to prove the primitive | HTTPS long-poll from the existing CLI binary; in-memory rendezvous |
| "Independent local authorization" via a local policy engine | A closed, compiled-in capability set + a local allowlist + stateless admission checks is the whole decision for argument-free read-only tools | `fluidbox_core::device::admit_operation` (pure) + a replay cache |
| Capability registry recording schema, platforms, privilege, idempotency, timeout | Three read-only tools need a name, a description and an empty input schema | A `const` table; richer metadata when a tool needs it |

---

## 5. M0 design

### 5.1 Objects

- **Device** = `integration_connections` row: `provider="device"`, `owner_type="organization"` (personal ownership refused), `auth_kind="static"`, `status="active"`, `metadata.device = {platform, client_version}`. Enrolling requires the same authority as creating any organization connection (admin/owner).
- **Device token** = `fbx_dev_<64 hex>`, shown once at enrollment. The control plane stores only `seal(sha256(token))` in `credential_sealed` (family `ConnectionCredential`) — hash-at-rest semantics on the existing custody column, so KMS envelope sealing and the re-seal job cover it with no new sealed family.
- **Tool surface** = a `connection_tool_snapshots` row built from `fluidbox_core::device::catalog_tools(advertised)`; `protocol_version=""` (→ JSON Schema 2020-12). Tools: `get_system_info`, `get_health`, `get_disk_usage`; every input schema is `{"type":"object","properties":{},"additionalProperties":false}`.
- **Requirement** on the agent revision: `{slot:"device", connector:{url:"fluidbox://device"}, required_tools:[…], binding_mode:"organization"}`. With exactly one enrolled device it binds implicitly; with several the run must name one (`pick_one` refuses to guess).

### 5.2 Device plane (public listener, `/v1`)

| Route | Auth | Behaviour |
|---|---|---|
| `POST /v1/connections` `{provider:"device", display_name, capabilities[], platform, client_version}` | Principal (admin/owner) | Enroll. Returns `{connection, snapshot, device_token}` — the token appears in this response only |
| `POST /v1/connections/{id}/revoke` | Principal | Existing route. Status → `revoked`; the hub drops the device |
| `POST /v1/devices/{id}/poll` | `Bearer fbx_dev_…` | Long-poll ≤ 25 s. `200 {operation}` or `204` |
| `POST /v1/devices/{id}/operations/{op}/result` | `Bearer fbx_dev_…` | Deliver a result for an operation leased by **this** device |

Device authentication resolves the connection by the path id through the existing cross-tenant loader (`system_worker::get_connection`), requires `provider="device"` and `status="active"`, opens the sealed digest and compares it to `sha256(bearer)`. A `TenantScope` exists only after that comparison succeeds. Every *credential* failure (malformed id, missing or foreign bearer, a cookie alongside it, unknown row, wrong provider, not active, digest mismatch) is the same `401`. A database or custody failure is a `5xx` instead — the client treats `401` as "revoked" and exits, so an outage must not look like a revocation. A revoked device's parked poll is woken at once, and its next poll is `401`.

### 5.3 Dispatch semantics (`devices::dispatch`)

```
gate allow → recheck_binding (fresh: active? same generation?) → claim won
  → enqueue DeviceOperation{operation_id, device_id, session_id, tool, arguments, issued_at, expires_at}
  → wait ≤ PICKUP (10 s) for a poller to lease it
        not leased → withdraw atomically → NeverSent("device is not connected")     [re-claimable]
  → wait ≤ RESULT (30 s) for the result
        none      → Ambiguous("device did not answer in time")                       [terminal]
        ok        → Definitive{content:[text json], structured: output, is_error:false}
        refused   → Definitive{content:[text reason], is_error:true}                 [terminal]
```

Worst case 40 s, far inside the 600 s claim TTL and the shim's 12.5 min timeout. Result bodies are capped at 64 KiB on both sides.

### 5.4 Endpoint client (`fluidbox endpoint …`, macOS first)

- `enroll --name <n>` — admin-authenticated; creates the connection and writes `{control_url, device_id, name, token, capabilities}` to a `0600` file (created with that mode, never chmod-ed after). `run` — needs only that file; loops `poll → admit → execute → result`, backs off 1 s → 30 s on transport errors, exits with code 3 on `401`/`404`. `status` — prints the local identity, no network, never the token.
- Targeting from the CLI: `fluidbox run … --bind device=<name or id>` pins the slot for one run (`bind.rs`); `--no-repo` starts a run with a scratch workspace, since a device inspection has no repository.
- Admission is `fluidbox_core::device::admit_operation` (protocol, addressed-to-me, closed capability set, local allowlist, empty arguments, expiry ± 60 s skew) plus a bounded seen-operation cache. Refusals are reported as results, so they are ledgered centrally.
- Execution uses the `sysinfo` crate (MIT) — no shell, no subprocess, no file reads beyond what the OS statistics APIs expose. No process list, no usernames, no directory contents.
- Supported and tested on macOS. The same code is expected to work on Linux; that is untested and unclaimed.

---

## 6. Security and governance

**Guaranteed by reused machinery (not re-implemented):**

- *Only enrolled, authorized devices receive operations.* Dispatch happens only for a frozen binding whose connection `recheck_binding` just re-read as `active` at the frozen generation.
- *Agents cannot widen their device permissions or pick another device.* The device is fixed by the run's binding before provisioning. No tool argument carries a device or tenant id — M0 tools take no arguments at all, enforced by the frozen-schema gate server-side and again on the device.
- *Every call passes the gate.* There is no device path that bypasses `decide_tool_call`; the hub is reachable only from inside a won execution claim.
- *Revocation.* `POST /v1/connections/{id}/revoke` → the next call is refused with `source=binding`; the device's next poll is `401`.
- *Audit.* `tool.requested → tool.decision → tool.brokered` per call, with the binding id joining the event to the device. Logs carry ids, classification and timing — never tool output (the content boundary).
- *Tenant isolation.* The connection row is tenant-owned under RLS; a device token resolves exactly one connection; a result is accepted only into the in-flight set of the device that presented the token.

**Added by this change:**

- *Device-side independent check* (§5.4): a compromised or buggy control plane cannot make the client run anything outside the closed, read-only, locally-enabled set.
- *Fail closed.* Unknown capability, disabled capability, unexpected arguments, wrong addressee, expired or replayed operation → refused, never executed.
- *Time limits and bounds.* Operation validity 40 s; device execution timeout 10 s; 64 KiB result cap; one long-poll per request with a 25 s server hold.

**Residual risks (disclosed, not solved in M0):**

1. **The device trusts the control plane it polls.** Operations are authenticated by TLS + the device token, not individually signed. A compromised control plane can invoke any *locally enabled* capability. That is why the set is closed and read-only, and why adding a mutating capability must come with per-operation signing or a stronger device-side policy.
2. **Plain-HTTP control URLs.** Local development uses `http://127.0.0.1`. Over plain HTTP on a real network the token and operations are observable and forgeable. The client warns on a non-loopback `http://` URL; do not enroll real devices that way.
3. **Replica-local rendezvous.** A device polling replica A cannot receive an operation dispatched on replica B; the call fails `NeverSent` and is retried by the agent. Correct but unavailable. A DB-backed queue + `pg_notify` (the approvals pattern) is the M3 fix. **Do not enable on a multi-replica deployment.**
4. **Token at rest on the device** is a `0600` file, not a keychain item. Theft of that file lets an attacker impersonate the device (read operations, post false results) until revoked.
5. **A compromised device can lie.** Results are self-reported. An agent must treat device output as untrusted input, like any tool result.
6. **Hostname is disclosed.** `get_system_info` returns the machine's hostname, which often contains a person's name. It is the identity IT asked for, but it is personal data in the ledger's result digest path and in the model's context.
7. **No rate limit on the device plane beyond the body limit**, and no `last_seen` persistence: "is this device online" is answered only by attempting a call.
8. **Enrollment hands the caller an admin-minted token.** There is no one-time enrollment-code flow yet, so enrolling a second machine means carrying the token to it out of band.

---

## 7. Engineering plan

Each increment is independently verifiable. Capped files (`internal.rs`, `bindings.rs`) receive net-zero edits; everything else is new files or unledgered files.

| # | Increment | Files | Tests / acceptance | Effort |
|---|---|---|---|---|
| 1 | Shared contract + redaction | NEW `fluidbox-core/src/device.rs`; `capability.rs`, `event.rs`; `fluidbox-obs/{redact,field}.rs`; `runner-lib/log.mjs` | Catalog, schema, admission, serde, redaction-parity unit tests | 0.5 d |
| 2 | Device plane + routing hook | NEW `fluidbox-server/src/devices.rs`; `connections.rs` (+arm, revoke hook), `main.rs` (routes, flag), `state.rs` (hub); net-zero edits in `internal.rs`, `bindings.rs` | Hub rendezvous tests (lease, withdraw, timeout, late/foreign result); architecture ledger stays green; full workspace suite | 1.5 d |
| 3 | Endpoint client | NEW `fluidbox-cli/src/endpoint.rs`; `main.rs` (subcommand, `--bind`), `client.rs`; `sysinfo` dep | Admission + replay + config-permission unit tests; command tree test | 1 d |
| 4 | Hermetic end-to-end | NEW `scripts/e2e-device.sh` (null provider, own DB and ports, real endpoint process) | Allow, policy deny, not-in-surface deny, schema deny, local-disable refusal, replay adoption, offline → `failed_before_send` → retry, revoke, cross-device result refusal, token-kind confusion, flag off | 1 d |
| 5 | Live demonstration + docs | §9, §10 of this file; DEVELOPING.md invariant | A real agent run reporting this machine's real facts | 0.5 d |

**Out of scope for M0 (unchanged from the brief):** Intune, Jamf, CrowdStrike, ServiceNow; helpdesk flows; remediation or any mutating capability; shell or script execution; remote desktop; cross-platform parity; fleet dashboards; multi-device targeting; hardware integrations; billing.

**Next smallest increments, in order:** (a) one-time enrollment code so the admin token never touches the device; (b) persist `last_seen` and surface device status in `GET /v1/connections`; (c) DB-backed operation queue for multi-replica; (d) OpenAPI + dashboard row; (e) the first *approved* mutating capability, gated on per-operation signing.

---

## 8. Configuration

| Variable | Default | Meaning |
|---|---|---|
| `FLUIDBOX_DEVICES` | unset (off) | Only the exact string `1` enables device enrollment and the device plane |
| `FLUIDBOX_ENDPOINT_CONFIG` (client) | `~/.fluidbox/endpoint.json` | Where the endpoint client keeps its identity |

Device connections also require connections to be enabled at all (`FLUIDBOX_CREDENTIAL_KEY` or KMS sealing), like every other connection.

---

## 9. Developer quickstart

Everything below was executed on macOS against a local stack on 2026-12-16 (§10 has the transcript). `./fluidbox <cmd>` is the launcher that loads the admin token and URL from `.env` and execs `target/debug/fluidbox`; on a machine without this checkout, run the `fluidbox` binary directly.

**1 — Enable the device plane (default off) and restart the control plane.**

```bash
echo 'FLUIDBOX_DEVICES=1' >> .env
./fluidbox down && ./fluidbox up        # or: just server
```

The boot log prints `device endpoints enabled (FLUIDBOX_DEVICES=1); the device rendezvous is replica-local — run a single replica`.

**2 — Enroll this computer.** Needs an admin/owner credential. Writes the device identity to `~/.fluidbox/endpoint.json` (mode `0600`); the token is never printed.

```bash
./fluidbox endpoint enroll --name dev-machine-01
```

**3 — Run the endpoint client.** Needs only the identity file. Leave it running; it prints one audit line per operation.

```bash
./fluidbox endpoint run
# locally refuse a capability for this process, whatever the control plane allows:
#   ./fluidbox endpoint run --disable get_disk_usage
```

**4 — Create a policy and an agent (once).** The policy is what makes "attach ≠ allow" visible: the agent's surface contains all three tools, the policy allows two.

```bash
API=http://127.0.0.1:8787
H="authorization: Bearer $(grep '^FLUIDBOX_ADMIN_TOKEN=' .env | cut -d= -f2-)"

cat > /tmp/device-readonly-demo.yaml <<'YAML'
name: device-readonly-demo
defaults:
  tool_action: deny
budgets:
  max_wall_clock_secs: 300
  max_tokens: 400000
  max_cost_usd: 0.75
  max_tool_calls: 20
autonomy:
  permitted: true
  on_approval_rule: deny
tools:
  - match: ["mcp__device__get_disk_usage"]
    action: deny
    risk: disk inventory is not approved for this agent
  - match: ["mcp__device__get_system_info", "mcp__device__get_health"]
    action: allow
  - match: ["TodoWrite", "ToolSearch"]
    action: allow
YAML
python3 -c 'import json,sys; print(json.dumps({"name": "device-readonly-demo", "yaml": open(sys.argv[1]).read()}))' \
    /tmp/device-readonly-demo.yaml \
  | curl -s -X POST "$API/v1/policies" -H "$H" -H 'content-type: application/json' -d @-

curl -s -X POST "$API/v1/agents" -H "$H" -H 'content-type: application/json' -d '{
  "name": "device-inspector",
  "policy": "device-readonly-demo",
  "system_prompt": "You are an IT diagnostics agent. You inspect ONE enrolled remote computer, only through the mcp__device__* tools. The sandbox you are running in is NOT the machine under inspection, so never use shell or file tools to answer questions about the device. If a tool call is denied, do not retry it: say plainly that you were not permitted. Keep the final report short and factual.",
  "connection_requirements": [{
    "slot": "device",
    "connector": { "url": "fluidbox://device", "slug": "device" },
    "required_tools": ["get_system_info", "get_health", "get_disk_usage"],
    "binding_mode": "organization"
  }]
}'
```

**5 — Run the agent against the device.**

```bash
./fluidbox run --agent device-inspector --no-repo --bind device=dev-machine-01 --autonomous \
  --task "Inspect the health of the enrolled computer: identify the machine, report its current CPU and memory load, and check its disk usage. Summarize what you found, and list anything you were not permitted to check."
```

With exactly one enrolled device `--bind` is optional; with several it is required (binding never guesses). Expect two tool calls allowed and executed on the device, one denied by policy, and a report containing the machine's real facts.

**6 — Read the audit trail.**

```bash
./fluidbox show <session id>                       # timeline + every gate decision + frozen spec
curl -s "$API/v1/sessions/<session id>/events?limit=500" -H "$H"   # tool.requested / tool.decision / tool.brokered
```

**7 — Revoke.** The endpoint client exits on its own (code 3); the device can no longer be targeted, and a run already bound to it is refused at its next call (`source=binding`).

```bash
curl -s -X POST "$API/v1/connections/<device id>/revoke" -H "$H"
```

**The hermetic proof** (no Docker, no model key, ~35 s, own database and ports — safe to run beside a live stack):

```bash
bash scripts/e2e-device.sh
```

---

## 10. Implementation report (2026-12-16)

### 10.1 What was built

| File | Role | Lines (non-test) |
|---|---|---|
| NEW `crates/fluidbox-core/src/device.rs` | Closed capability table, wire types, the pure device-side admission check | 541 (277) |
| NEW `crates/fluidbox-server/src/devices.rs` | In-memory rendezvous, device auth, poll/result handlers, enrollment, the dispatch router | 1127 (775) |
| NEW `crates/fluidbox-cli/src/endpoint.rs` | `fluidbox endpoint enroll \| run \| status`; identity file; local decision; the three capabilities | 1460 (1057) |
| NEW `crates/fluidbox-cli/src/bind.rs` | `--bind SLOT=CONNECTION` parsing and name resolution | 157 (118) |
| NEW `scripts/e2e-device.sh` | Hermetic end-to-end proof, 78 assertions | 613 |
| 17 pre-existing source files | Hooks, redaction, one tenant-less credential reader | +193 / −58 in total |

The hooks, exactly: `internal.rs` (dispatch call → router; file went 2685 → 2677), `bindings.rs` (`connection_matches_connector`; 2039 → 2038), `connections.rs` (`device` arm, three optional request fields, revoke hook, personal-ownership refusal), `snapshots.rs` (`record_snapshot` extracted so a snapshot can be written without discovery; `tools/refresh` answers 400 for a device), `main.rs` (flag, hub, two routes), `state.rs` (one field), `system_worker.rs` (`connection_credential_sealed`, inventoried), `capability.rs` (reserved connector url), `event.rs` / `redact.rs` / `field.rs` / `log.mjs` (`fbx_dev_` scrubbed in all three redactors + the shared corpus), `catalog.rs` (three `None`s), `auth.rs` (one visibility change, same line). Also `fluidbox-cli/src/main.rs` (subcommand, `--bind`, `--no-repo`), root `Cargo.toml` (`sysinfo` 0.40, MIT, `system` + `disk` features only), `.env.example`, `DEVELOPING.md`.

**No migration. No new table. No new service. No change to the runner images, the runner contract, RunSpec, the gate, the policy engine, approvals, the claim table or the ledger.**

### 10.2 What was reused unchanged

The sandbox broker shim and manifest; `decide_tool_call` and every gate stage; `recheck_binding`; `execute_with_claim` and the claim sweeper; `record_brokered_exec`; `resolve_run_bindings` / `pick_one` / explicit bindings; `connection_tool_snapshots`; the connection table, its RLS, its sealing family and re-seal coverage; `POST /v1/connections`, `GET /v1/connections`, `/revoke`; the request log and the redactors' parity tests.

### 10.3 Verification

All run on macOS (Apple M3 Pro), this branch, 2026-12-16.

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | exit 0 |
| `cargo clippy --workspace --all-targets -- -D warnings` | exit 0 |
| `cargo test --workspace` (with `DATABASE_URL`, local container Postgres) | 21 suites, **1197 passed, 0 failed**, 2 ignored |
| `cargo test -p fluidbox-server --test architecture` (size ledger, bypass inventory) | 5 passed |
| `node --test images/runner-lib/*.test.mjs` | 39 passed, 0 failed, 2 skipped |
| `bash scripts/e2e-device.sh` | **78 passed, 0 failed**, 35 s; five consecutive green runs across the session; `E2E_DEVICE_SLOW=1` (leased-never-answered → `ambiguous`) 79/0 |
| Live agent run (below) | completed |

What the hermetic suite proves against a real `fluidbox endpoint run` process: inert by default (400 / 404, no row written); enrollment (token never printed, `0600` identity file, sealed credential, duplicate name 409, personal 400, unknown capability 400); credential confusion (device token on the API, admin token on the device plane, device A's token on B's route, forged session token — all 401); real data from this machine (`cpu_cores` and `total_memory_bytes` equal `sysctl`); ledger order `tool.requested → tool.decision → tool.brokered` with `server=device`, `outcome=succeeded`, binding id and result digest, and neither the hostname nor the token anywhere in the events table; replay adopted from the claim without re-execution; same id with different input refused (`protocol_violation`); a refusal from each layer — frozen surface (`capability`), schema, policy, the device's own allowlist (`failed_upstream`), human approval (blocks, then returns the device's real result once approved), autonomous rewrite; offline → `failed_before_send` in 10 s → same `tool_call_id` succeeds on retry (`attempt` 2); two devices never see each other's operations and a result posted under the wrong device is 404; revocation stops the client in under a second and refuses the next call (`source=binding`) and any new run; `fluidbox run --bind device=<name>` freezes the right binding.

### 10.4 Live demonstration

A second replica of this build on `:18787` (devices enabled), this Mac enrolled as `dev-machine-01`, the endpoint client running, agent `device-inspector` on policy `device-readonly-demo`, model `claude-haiku-4-5`, real Docker sandbox. Session `01a27da5-cd08-7ec2-aee9-99aed53f798d`:

```
  · capability servers mounted: device (brokered)
  ✓ mcp__device__get_system_info      ↳ … via device · ok · 8 ms
  ✓ mcp__device__get_health           ↳ … via device · ok · 224 ms
  ✗ mcp__device__get_disk_usage  — denied by policy: disk inventory is not approved for this agent
  ✔ completed in 14s      Cost $0.0525 · 3 model requests
```

The agent's report named the real machine — its actual hostname (omitted here: a hostname is personal data, §6 residual 6), Apple M3 Pro, 12 cores, 36 GB — matching `sysctl` (`hw.logicalcpu=12`, `hw.memsize=38654705664`), gave the live load, and stated that disk usage was not permitted.

Ledger for the run:

```
seq 10  tool.requested  mcp__device__get_system_info
seq 11  tool.decision   allow  source=policy
seq 12  tool.brokered   server=device ok=true outcome=succeeded latency_ms=8   binding_id=… result_digest=sha256:6872…
seq 13  tool.requested  mcp__device__get_health
seq 14  tool.decision   allow  source=policy
seq 16  tool.brokered   server=device ok=true outcome=succeeded latency_ms=224 binding_id=… result_digest=sha256:e5b8…
seq 17  tool.requested  mcp__device__get_disk_usage
seq 18  tool.decision   deny   source=policy  reason="disk inventory is not approved for this agent"
```

The device's own audit log shows exactly the two executed operations — the denied call never reached it. Then `POST /v1/connections/{id}/revoke`: the client printed "the control plane … does not authorize this endpoint (HTTP 401)" and exited; `fluidbox run --bind device=dev-machine-01` failed before creating a run.

### 10.5 Verified, assumed, and not done

**Verified by execution:** everything in §10.3 and §10.4.

**Verified by reading code, not by a dedicated test:** behaviour for every existing `mcp_http` connection is unchanged (the router calls `call_tool_for_conn` with the same arguments; the 1197-test suite, which includes the broker and binding tests, is green — but no MCP end-to-end script was re-run, because those need the developer's stack).

**Not verified:**

- Linux. The client is portable `sysinfo` code and is expected to work; it was only run on macOS.
- The dashboard. A `device` row will appear in the Connections list via the existing API; how the UI renders an unknown provider was not looked at.
- Multi-replica behaviour beyond the reasoning in §6 (3).
- A non-loopback or TLS control URL. All runs used `http://127.0.0.1`.
- The `aws` KMS sealing mode with device credentials (the family is the existing `ConnectionCredential`, so it should hold; only `static`/legacy sealing ran).
- `./fluidbox up` with the flag set (the demo booted the server binary directly; the launcher was checked only for the offline `endpoint` subcommands).

**Known gaps, deliberately left:**

- OpenAPI (`docs/api/openapi.yaml`) does not list the two device routes or the `device` provider. Nothing enforces route/spec parity today.
- Recipes cannot target a device (`recipes.rs` accepts only `mcp_http` for an `mcp` parameter). Agent revisions and sessions can.
- The CLI timeline prints a device call as "ran on the control plane via device". Accurate about who dispatched it, misleading about where it ran; `timeline.rs` was left alone.
- `capabilities` and `platform` sent with each poll are parsed and ignored; the surface is fixed at enrollment.
- The duplicate-name check at enrollment is not race-proof. Two simultaneous enrollments of one name would both succeed and then both be refused as ambiguous at binding time — never mis-bound.
- No DB-backed unit test of enrollment or device binding resolution (`bindings.rs` has no line budget for one); the hermetic suite covers both over HTTP.
- `scripts/e2e-device.sh` is not wired into `just e2e` or CI.

### 10.6 Things that happened during this work

- One request reached the developer's running control plane on `:8787`: while checking the missing-token message, the CLI picked the admin token up from the repo `.env` and sent `POST /v1/connections {"provider":"device"}`. That server (an older build) answered `400 unsupported provider 'device'`; nothing was created. Every later CLI invocation ran from a scratch directory with an explicit URL.
- The live demonstration ran as a **second replica against the local dev database**, not an isolated one. Reason: `workers::reconcile_managed` terminates any managed sandbox whose session it cannot find, every 60 s, and the `fluidbox.managed` label is not scoped per control plane — so two control planes on one Docker daemon with different databases reap each other's sandboxes. That is pre-existing behaviour and worth knowing independently of this feature. The replica was stopped afterwards; the developer's server was never stopped or restarted.
- Rows the demonstration left in the dev database: policy `device-readonly-demo`, agent `device-inspector`, one completed session, and the revoked connection `dev-machine-01`. The DB-backed test suites also ran against that database, as DEVELOPING.md prescribes.

### 10.7 The next smallest increment

One-time enrollment codes, so that enrolling a machine never requires an admin credential on it and never moves a long-lived token by hand: an admin mints a short-lived single-use code, the device redeems it for its token. It is the smallest change that makes enrolling a *second* computer reasonable, it touches only `devices.rs` and `endpoint.rs`, and it is the precondition for every later milestone that involves more than one device. After that, in order: persisted `last_seen` + device status in the connection list; the DB-backed operation queue (multi-replica); OpenAPI and the dashboard row; then the first approved mutating capability, gated on per-operation authentication.
