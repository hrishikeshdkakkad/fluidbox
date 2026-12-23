<div align="center">

# fluidbox

### The open-source control plane for AI agents

**Connect any event on the web to an agent that runs sandboxed, policy-gated, and audited.**

[![Release](https://img.shields.io/github/v/release/hrishikeshdkakkad/fluidbox?display_name=tag&sort=semver)](https://github.com/hrishikeshdkakkad/fluidbox/releases/latest)
[![CI](https://github.com/hrishikeshdkakkad/fluidbox/actions/workflows/ci.yml/badge.svg)](https://github.com/hrishikeshdkakkad/fluidbox/actions/workflows/ci.yml)
[![Kubernetes provider](https://github.com/hrishikeshdkakkad/fluidbox/actions/workflows/k8s.yml/badge.svg)](https://github.com/hrishikeshdkakkad/fluidbox/actions/workflows/k8s.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](./LICENSE)

[Documentation](./docs) · [Architecture](./docs/ARCHITECTURE.md) · [Kubernetes](./docs/guides/kubernetes.md) · [Issues](https://github.com/hrishikeshdkakkad/fluidbox/issues)

</div>

https://github.com/user-attachments/assets/579df2f1-9c55-4946-988b-952d15feb35d

*The product film (2:56): one incident, followed through frozen authority, a disposable sandbox, the policy gate, and human review to a delivered pull request.*

## What is fluidbox?

fluidbox sits between an external event and an AI agent. Register a versioned agent once, then borrow it from a pull request, a cron schedule, a scoped API call, a webhook, or a manual run — every invocation becomes the same governed run: configuration frozen at start, workspace isolated in a fresh sandbox, tool actions routed through the server-side policy gate, and the outcome recorded and delivered.

The control plane is written in Rust. It runs the Claude Agent SDK, Codex, fx and Pi behind one runner contract, executes on Docker or Kubernetes, and keeps every upstream credential — model keys, git credentials, MCP secrets — out of the sandbox.

```mermaid
flowchart LR
    S["Dashboard · CLI · API<br/>schedule · GitHub event"] --> CP
    subgraph CP["Control plane (Rust)"]
        F["Freeze the RunSpec"] --> G["Permission gate<br/>budget · policy · approval"]
        L["Model facade<br/>and tool broker"]
        R["Ledger · diff · cost"]
    end
    CP -->|"workspace copy +<br/>session tokens"| SB["Disposable sandbox<br/>agent runtime"]
    SB -->|every tool call| G
    SB -->|model and brokered calls| L
    L -->|real credentials| U["Model providers<br/>MCP servers"]
    H["You"] -->|approve or deny| G
```

## Get started quickly

One command takes a fresh clone to a real agent run: a live model fixing a failing test inside a sandbox, with every tool call decided by the policy gate.

```bash
git clone https://github.com/hrishikeshdkakkad/fluidbox.git
cd fluidbox
export ANTHROPIC_API_KEY=sk-ant-...   # the one credential — what it is for is below
./fluidbox quickstart
```

**You need** Docker running (Docker Desktop, OrbStack, or colima), a Rust toolchain ([rustup](https://rustup.rs)), `git`, and `curl`. Nothing else: no Node, no `just`, no database to provision.

The command starts Postgres and the control plane, builds the sandbox image, and hands an agent a [sample repository](./examples/quickstart) with one failing test. You watch it work, and it ends with the result. This is a real run, abridged:

```text
▶ session 01a2590c-5643-7c71-aa2d-7f2a37beb824  (agent=claude-fixer, autonomy=supervised)
  task     The test suite in this repository is failing. Find the bug, fix it in the source code …
  repo     a copy of …/.fluidbox/quickstart/repo (the original is never modified)
  agent    claude-fixer · claude-haiku-4-5
  policy   "default" v1 · frozen for this run
  budget   $2.50 · 100 tool calls · 30m 00s

  ● running
  ✓ Read  /workspace/test/cart.test.js
  ✓ Read  /workspace/src/cart.js
  ✓ Bash  npm test
  ✓ Edit  /workspace/src/cart.js
  ✓ Bash  npm test
  ● completed

  ✔ completed in 20s

  Changed   1 file · +1 −1
            M src/cart.js  +1 −1
  Allowed   9 tool calls — each decided by the control plane before it ran
            9 allowed by policy
            policy "default" v1, supervised — frozen when the run was created
  Cost      $0.0858 · 11 model requests · claude-haiku-4-5  (budget $2.50)

  Inspect   ./fluidbox show 01a2590c-5643-7c71-aa2d-7f2a37beb824
  Diff      ./fluidbox diff 01a2590c-5643-7c71-aa2d-7f2a37beb824
  Apply     ./fluidbox apply 01a2590c-5643-7c71-aa2d-7f2a37beb824

== independent check — not the agent's word for it ==
  before   2 passed, 1 failed
  after    3 passed, 0 failed   ✔ the agent's change fixes the suite
```

Every value there is read back from the control plane for that run. The last block is not the agent grading itself: the quickstart applies the run's diff to a clean copy of the sample and re-runs the tests in a fresh container.

**How long it takes.** Measured on an Apple M3 Pro laptop with nothing cached — an empty cargo registry and an empty Docker daemon, so every crate and image is downloaded: **2 minutes 4 seconds**, about 20 seconds of it the agent's run and most of the rest compiling. Run it again and it takes **21 seconds**: healthy services are reused and only the run happens. A slower machine or connection stretches the first number; each step says what it is doing while it does it.

### Your repo, your task

The quickstart ran `./fluidbox run` with a repo and a task filled in. Change those two arguments:

```bash
./fluidbox run --repo ~/code/my-service --task "Add input validation to the signup handler, with tests"
```

- **Your repository is never modified.** The agent works on a copy inside the sandbox; the change comes back as a diff. `./fluidbox diff` prints it, `./fluidbox apply` writes it into your repo when you decide to take it.
- **If the agent wants something the policy does not pre-approve**, the run pauses and asks you in the same terminal — approve once, approve for the rest of the run, or deny.
- **`./fluidbox show`** replays any run: what was frozen when it started, the timeline, every gate decision, and the cost.

The stack stays up between runs. `./fluidbox status` shows what is running, `./fluidbox down` stops it (your `.env` and database are kept), `./fluidbox up` brings it back.

### The one credential

`ANTHROPIC_API_KEY` is an [Anthropic API key](https://console.anthropic.com/settings/keys). The agent is a live model, and the control plane calls that model on the agent's behalf. The key stays with the control plane: the sandbox receives a per-run session token instead, which only the control plane can exchange for a model call — so code the agent runs cannot read your key. Export it before the first run, or put it in `.env` (gitignored); the quickstart saves an exported key there so later starts need nothing.

Without a key the quickstart stops in about a second and tells you exactly this. A run costs a few cents on the default model, and the default policy stops any single run at $2.50.

To use OpenAI models as well, set `OPENAI_API_KEY` in `.env` and run `./fluidbox up` again. See [choosing a runtime](./docs/guides/agents.md#choosing-a-runtime).

### Other ways in

- **No model key yet — `just demo`.** A *simulation*: a recorded agent transcript replayed through the real control plane, policy gate, and sandbox. No model is called, so nothing is being fixed by an agent — but you see the gate allow, deny, and pause for your approval. Needs Rust, Docker, and [just](https://github.com/casey/just); fully isolated, and `just demo-down` removes every trace.
- **No Rust toolchain — published images.** This starts the control plane and dashboard from Docker images; you start runs from the dashboard at <http://localhost:3000/app>.

  ```bash
  export FLUIDBOX_ADMIN_TOKEN=$(openssl rand -hex 32)   # required first; there is no default
  docker compose -f deploy/docker-compose.eval.yml pull sandbox-runner
  ANTHROPIC_API_KEY=sk-ant-... docker compose -f deploy/docker-compose.eval.yml up -d
  ```

  The eval stack publishes the API port on all interfaces and mounts the Docker socket — the admin token is the control, so run it on a network you trust, not exposed to the internet. It cannot read a repository path on your machine; give runs a git URL instead.
- **Working on fluidbox itself.** See [Contributing](./CONTRIBUTING.md) — `just setup`, `just dev`, and `just doctor` cover the whole loop, dashboard included.
- **Deploying on a cluster.** See the [Kubernetes deployment guide](./docs/guides/kubernetes.md) — the Helm chart is published as an OCI artifact.

## When should I use fluidbox?

Use fluidbox when agents need to act on real systems and you need to answer *when they may run, what authority they receive, where they execute, and what evidence remains afterward*. Ad hoc agent execution inherits ambient credentials and leaves logs; a fluidbox run receives only a session token, executes in a disposable sandbox, and leaves an immutable `RunSpec`, an append-only decision ledger, a diff, and a cost report. If you just want a chat UI, fluidbox is not that — it is the authority layer your automations call.

## Features

### Governed runs

- Immutable [`RunSpec`](./docs/ARCHITECTURE.md) frozen at creation — agent revision, policy snapshot, capabilities, budgets, trust tier
- [YAML policies](./docs/guides/policies.md) with human approvals, autonomous fallbacks, and per-tool overrides
- Budget ceilings checked before every model call; fork PRs get a read-only trust floor approvals cannot widen
- Append-only, redacted audit ledger with a live SSE timeline

### Event sources and delivery

- [Triggers and schedules](./docs/guides/triggers.md): subscription-scoped API tokens, cron, idempotent invocation, HMAC-signed result callbacks
- Native GitHub App events — one stable PR comment and one check per head SHA, updated in place
- Manual runs from the dashboard or CLI; every entry point converges on one `create_run` path
- [Recipes](./docs/guides/recipes.md): versioned templates that create the agents, policy and triggers for a common job in one step

### Sandboxed execution

- Fresh Docker container or Kubernetes Pod per run; the original repository is never the working tree
- No upstream secret enters a sandbox — model, git, and MCP credentials stay control-plane-side
- Five [runtimes](./docs/guides/agents.md#choosing-a-runtime) behind one runner contract: Claude Agent SDK, Codex, fx, Pi, and Perplexity web search
- Models discovered from your provider, with an optional reasoning effort pinned to each agent revision
- [MCP capabilities](./docs/guides/capabilities.md): sandbox-local stdio tools and control-plane-brokered remote tools with frozen schemas

### Hosted multi-user and operations

- Opt-in [hosted posture](./docs/hosted/README.md): per-organization OIDC, RBAC, personal API tokens, PostgreSQL RLS, KMS envelope custody
- Organization- and user-owned connections, OAuth with PKCE, GitHub App installation flow, connector catalog
- Prometheus metrics, S3-compatible archives, multi-replica coordination, and an optional [run queue](./docs/hosted/run-queue-operations.md) that caps concurrent runs
- Experimental and off by default: [remote devices](./docs/guides/capabilities.md#remote-devices-experimental), read-only diagnostics on computers you enroll
- Single-admin mode stays the default; nothing changes until `FLUIDBOX_REQUIRE_SSO` is set

## Security boundaries

- **Credentials stay out of the sandbox** on every provider. It holds only per-run session tokens.
- **The Docker default is not a network boundary.** It leaves internet access open and can reach your host. Kubernetes with `zeroEgress` and Docker in `Hardened` mode close it.
- **Tools the sandbox runs itself** (`Bash`, `Edit`, `Read`) pass the gate because the runner sends them there. That holds against a misled model, not against code that ignores the runner. For such code, the sandbox is the control.

[SECURITY.md](./SECURITY.md) explains each point and how to report a problem.

## Documentation

| To… | Read |
| --- | --- |
| Run your first agent | [Getting started](./docs/guides/getting-started.md) |
| Learn the vocabulary | [Concepts](./docs/guides/concepts.md) |
| Choose a runtime and model | [Agents & revisions](./docs/guides/agents.md) |
| Control what agents may do | [The permission gate](./docs/guides/governance.md) · [Policies](./docs/guides/policies.md) · [Approvals](./docs/guides/approvals.md) |
| Start runs automatically | [Triggers & schedules](./docs/guides/triggers.md) · [Recipes](./docs/guides/recipes.md) |
| Deploy it | [Docker](./docs/guides/docker.md) · [Kubernetes](./docs/guides/kubernetes.md) · [Hosted, multi-user](./docs/hosted/README.md) |
| Understand or change the code | [Architecture](./docs/ARCHITECTURE.md) · [Developer guide](./DEVELOPING.md) · [Plan](./PLAN.md) |

Release history lives in the [changelog](./CHANGELOG.md) and what comes next in the [roadmap](./ROADMAP.md).

fluidbox is pre-1.0: usable, moving quickly, and expecting breaking changes. Read [SECURITY.md](./SECURITY.md) and the hosted [threat model](./docs/hosted/threat-model.md) before operating it outside a local environment.

## Community & Support

- [GitHub Issues](https://github.com/hrishikeshdkakkad/fluidbox/issues) — bugs and feature requests
- [GitHub Discussions](https://github.com/hrishikeshdkakkad/fluidbox/discussions) — questions and ideas
- [Security advisories](https://github.com/hrishikeshdkakkad/fluidbox/security/advisories/new) — report vulnerabilities privately, never in a public issue

## Contributing

Contributions are welcome — code, integrations, policies, documentation, and security hardening. Start with [CONTRIBUTING.md](./CONTRIBUTING.md), run `just check`, and run `just e2e` for changes that touch a governance path. Architectural changes must preserve the convergence invariants in [`PLAN.md` §2](./PLAN.md).

## License

[MIT](./LICENSE) © fluidbox contributors.
