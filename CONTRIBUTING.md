# Contributing to fluidbox

Thanks for your interest in fluidbox! Contributions of every kind are welcome: bug reports, reproductions, documentation fixes, tests, and code. This document gets you from a fresh clone to a merged PR.

## Ground rules

- Be kind. We follow the [Code of Conduct](./CODE_OF_CONDUCT.md).
- **Security issues go through [SECURITY.md](./SECURITY.md)**, never a public issue.
- [`PLAN.md`](./PLAN.md) is the authoritative design document. Read it before proposing architectural changes — every change must preserve the **convergence invariants in §2** (frozen RunSpecs, append-only agents, the always-wired permission callback, redaction-enforced ledger, credential inversion, and friends).
- For anything larger than a bounded bug fix, **open an issue first** so we can agree on the approach before you invest time.

## Hard constraints (non-negotiable)

These are locked project decisions, not style preferences:

- The fluidbox-authored backend is **100% Rust**. The only sanctioned non-Rust payloads are the runner harnesses inside sandbox images (`images/`).
- The Next.js dashboard is **presentation-only** — all logic lives in the Rust API.
- The database is **Neon Postgres** (any direct-connection Postgres works for development).
- Everything here is MIT-licensed; by contributing you agree your work is too (inbound = outbound).

## Development setup

### Prerequisites

| Tool | Why |
|------|-----|
| [Rust](https://rustup.rs) (stable, pinned by `rust-toolchain.toml`) | the control plane |
| [Docker](https://docs.docker.com/get-docker/) | sandboxes + the LiteLLM gateway |
| [just](https://github.com/casey/just) | task runner (`just --list` shows everything) |
| [pnpm](https://pnpm.io) + Node 24 | the dashboard |
| python3 | `just doctor`'s key check and the e2e scripts |

No database to provision: local development runs Postgres in a container (`just db-up`, started for you by `just setup`).

### First run

If you only want to see fluidbox work, skip this section: `./fluidbox quickstart` (see the [README](./README.md#get-started-quickly)) needs just Docker and Rust and ends with a real run. The steps below add what a contributor needs on top — the dashboard and its dependencies.

```bash
git clone https://github.com/hrishikeshdkakkad/fluidbox.git
cd fluidbox
just setup              # tools check → .env with generated secrets → dashboard env
                        # (apps/web/.env.local) → local Postgres → pnpm install → sandbox runner image
$EDITOR .env            # add ANTHROPIC_API_KEY — a live run fails at its first model call without it
just dev                # Postgres + LiteLLM gateway + Rust server + dashboard
./fluidbox run --repo examples/quickstart --task "Fix the failing test"
```

`just setup` is idempotent — re-run it anytime; it only fills placeholders and never overwrites values you set. When anything misbehaves, run **`just doctor`**: it validates every documented gotcha and prints the exact fix per failure. Its last line tells you whether the stack can merely boot or can actually run an agent.

`just setup` and `./fluidbox quickstart` build one stack, not two: the same `.env`, the same Postgres container, the same port. The one difference is the model path. `.env.example` routes model calls through the LiteLLM gateway (needed for tenant keys); a `.env` the quickstart creates points the control plane straight at Anthropic. `LLM_UPSTREAM_URL` in `.env` is the switch.

The traps doctor checks for (all documented inline in `.env.example`):

- `DATABASE_URL` must be a **direct** Postgres connection — for a hosted Neon database, the non-`-pooler` string. PgBouncer transaction mode breaks sqlx prepared statements and `LISTEN/NOTIFY`. The local container is direct already.
- `FLUIDBOX_BIND` must stay `0.0.0.0:8787` — sandboxes reach the control plane through `host.docker.internal`, which cannot reach a loopback bind.
- `FLUIDBOX_CREDENTIAL_KEY` must decode to 32 bytes, or Connections and event ingress are silently disabled.
- The dashboard proxy reads `FLUIDBOX_ADMIN_TOKEN` from `apps/web/.env.local` (injected server-side, never exposed to the browser) — if it drifts from `.env`, every dashboard request 401s. `just setup` keeps the two in sync.

## Quality bar

All of this runs in CI; save yourself a round trip by running it locally first.

```bash
just check    # cargo fmt + clippy -D warnings + cargo test + web build — must pass on every PR
just e2e      # full acceptance suite — run it if you touched the permission/approval/trigger path
```

CI runs all of that against a real Postgres, **plus** the hermetic acceptance suites (identity, bindings, secrets, hardening, scale), an offline contract test of the Codex, fx, Pi and Perplexity images, the gate proof on the Claude image, and `cargo deny check` (advisories + licenses; config in `deny.toml`). The rest of the no-model e2e suite runs only when a maintainer starts it. The live model tiers never run in CI — they cost real credits and stay a local, maintainer-triggered concern (`just e2e` with keys in `.env`).

Notes:

- `cargo test -p fluidbox-core` is fast and needs no database.
- `cargo test -p fluidbox-db` (and the workspace run) hit a real Postgres via `DATABASE_URL`; the tests **self-skip** when it's absent, so a missing database won't fail you locally — but write DB tests so they keep that property. Two consequences worth knowing:
  - Cargo doesn't read `.env`, so export it first: `set -a; source .env; set +a`. A DB test run that finishes in well under a second skipped; a real run takes noticeably longer.
  - **Stop the dev server before DB tests** — its scheduler worker fires test subscriptions' due schedules against the same database and pollutes assertions.
- `just e2e` owns the full stack (needs port 8787 free — stop `just dev` first). The live-agent phase self-skips without `ANTHROPIC_API_KEY`; the codex live tier self-skips without `OPENAI_API_KEY`. Afterwards, `just db-clean` prunes the run history and test fixtures the suite leaves behind (dry-run by default; `just db-clean apply` commits).
- Behavior changes need tests. Bug fixes need a regression test that fails without the fix.

## Making changes

1. Fork and create a topic branch from `main`.
2. Keep PRs small and focused — one logical change per PR.
3. Follow [Conventional Commits](https://www.conventionalcommits.org) as used throughout the history: `feat(server): …`, `fix(codex): …`, `docs: …`, `chore(db): …`.
4. Update documentation when behavior changes (`README.md`, `docs/`, `.env.example` comments) and run `just docs-sync` after editing `docs/`. Leave `CHANGELOG.md` alone: release-please writes it from your commit messages.
5. Open the PR — the template will walk you through the checklist. CI must be green.

### Where things live

| Change | Start here |
|--------|-----------|
| Domain rules (policy, state machine, events, specs) | `crates/fluidbox-core` — pure, no I/O, tests live next to the code |
| API endpoints, orchestration, approvals, SSE | `crates/fluidbox-server` |
| Persistence | `crates/fluidbox-db` — one module per table family; `lib.rs` only declares and re-exports them — + `migrations/` (append a new migration; never edit an applied one) |
| Sandbox lifecycle | `crates/fluidbox-provider` |
| Agent harnesses / runner images | `images/` (this is sandbox workload — Node is allowed here) |
| Dashboard | `apps/web` (presentation only) |
| Feature designs & research notes | `docs/plans/`, `docs/research/` |

### Extension points

The two seams designed for contribution:

- **New execution backend** → implement `ExecutionProvider` (`crates/fluidbox-core/src/traits.rs`).
- **New agent harness** → a new runner image implementing the HTTP runner contract plus one arm in the `harness.rs` registry.

See [`docs/ARCHITECTURE.md`](./docs/ARCHITECTURE.md) and `PLAN.md` §6.2 before starting either.

## Reporting bugs & requesting features

Use the [issue templates](https://github.com/hrishikeshdkakkad/fluidbox/issues/new/choose). For bugs, include your OS, how you're running fluidbox (`just dev`, CLI, …), and relevant log output — the server logs with `tracing`, so `RUST_LOG=debug` output is gold.

## Questions?

Open an issue with the question label. If you're unsure whether an idea fits the project's direction, check `PLAN.md`'s north star first — and when in doubt, ask before building.
