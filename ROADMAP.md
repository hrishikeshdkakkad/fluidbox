# Roadmap

The distilled version. [`PLAN.md`](./PLAN.md) is the authoritative design document — its §2 convergence invariants govern every change; this page just tells you where the project is and where help is welcome.

## Shipped

- **The governed vertical slice** — versioned agents, frozen RunSpecs, disposable Docker sandboxes, live SSE timelines, policy gate + human approvals + autonomous mode, budgets, diff + cost reports, append-only redacted ledger.
- **Five runtimes** behind one runner contract: Claude Agent SDK, Codex, fx, Pi and Perplexity web search, with models discovered from the provider.
- **Credential inversion everywhere** — LLM facade, control-plane git fetches, brokered MCP tools, OAuth custody with sealed rotating refresh tokens.
- **Borrow the agent, on demand** — scoped API triggers, cron schedules (exactly-once), signed result webhooks, GitHub App connect + PR fan-out with fork-PR read-only trust.
- **Capability & connector catalogs** — versioned MCP tool bundles pinned at run creation; app-store-style connect.
- **Kubernetes provider and Helm chart** — one Pod per run behind a verified deny-all network policy, with optional, frozen network grants.
- **Multi-user mode** — per-organization sign-in, roles, personal connections, row-level security and envelope encryption, behind explicit flags.
- **Recipes, run queue and dashboard workspace** — one-step templates, an optional cap on concurrent runs, and a home page for starting, scheduling and reviewing work.
- **Remote devices, first milestone** — read-only diagnostics on enrolled computers. Off by default.

## Next

Live status is on the [roadmap issue](https://github.com/hrishikeshdkakkad/fluidbox/issues/262). Current work is [remote devices](https://github.com/hrishikeshdkakkad/fluidbox/issues/242), [reliability](https://github.com/hrishikeshdkakkad/fluidbox/issues/259), [security and supply chain](https://github.com/hrishikeshdkakkad/fluidbox/issues/260) and [documentation](https://github.com/hrishikeshdkakkad/fluidbox/issues/261). The larger steps after that:

| # | What | Why | Status |
|---|------|-----|--------|
| 1 | **Slack vertical** (Phase 7) | second event connector; validates the provider-ignorant event spine before any public connector SDK | not started |
| 2 | **AWS Lambda MicroVM provider + BYOC** (M2) | the production execution substrate: 8h leases with rollover, idle-suspend for days-long autonomous agents, Terraform BYOC | designed (PLAN §7 M2), not started |
| 3 | **Customer-built agents** (M3 remainder) | signed, versioned runner images implementing the runner contract — bring your own agent | after M2 |
| 4 | **Brokered git writes** (design §17 #4) | push/PR-create as brokered operations riding the same broker gateway | explicitly deferred, seam ready |

## Help wanted

Good first contributions carry the [`good first issue`](https://github.com/hrishikeshdkakkad/fluidbox/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22) label. Before picking up anything architectural, read `PLAN.md` §2 (the invariants) and [`CONTRIBUTING.md`](./CONTRIBUTING.md).

Changes land phase-by-phase, fully tested (`just check` + `just e2e`) — see the [changelog](./CHANGELOG.md) for what shipped when.
