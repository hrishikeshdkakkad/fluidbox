# Docker

Two Docker paths: the **eval stack** (published images, one command, nothing
built locally) and the **from-source stack** (`just` recipes around a local
build). Both run the same control plane; the difference is posture.

## Eval stack — fastest path

No Rust toolchain, no Node, no external Postgres:

```bash
git clone https://github.com/hrishikeshdkakkad/fluidbox.git
cd fluidbox
export FLUIDBOX_ADMIN_TOKEN=$(openssl rand -hex 32)   # required FIRST; there is no default
docker compose -f deploy/docker-compose.eval.yml pull sandbox-runner
ANTHROPIC_API_KEY=sk-ant-... docker compose -f deploy/docker-compose.eval.yml up -d
```

The token export has to come before `pull`: Compose interpolates the whole file
for every command, so `pull` refuses with `required variable
FLUIDBOX_ADMIN_TOKEN is missing a value` if it is not set yet.

Open <http://localhost:3000> — the dashboard lives at `/app`, the control
plane API at <http://localhost:8787>.

What that starts:

| Service | Image | Role |
| --- | --- | --- |
| `postgres` | `postgres:16` | bundled database (volume `fluidbox-pg`) |
| `litellm` | pinned gateway image | holds the inference provider keys |
| `server` | `ghcr.io/hrishikeshdkakkad/fluidbox-server` | the Rust control plane, `:8787` |
| `web` | `ghcr.io/hrishikeshdkakkad/fluidbox-web` | the dashboard + public site, `:3000` |

`pull sandbox-runner` fetches the **runner image** for the Claude Agent SDK into
the host daemon. Runner images are not services: the server spawns them as
sibling containers over the mounted Docker socket, so each must exist host-side
before its first run. For another runtime, pull its image too: `codex-runner`,
`fx-runner`, `pi-runner` or `perplexity-runner`.

> The fx, Pi and Perplexity images are published from the release after 0.8.0.
> Until then, pulling them (or the whole `runners` profile) fails with an access
> error. Build them from source with `just fx-build`, `just pi-build` or
> `just perplexity-build`.

Two quirks worth knowing rather than debugging:

- **The data directory must be the same absolute path on the host and in the
  server container.** Workspace directories under it are bind-mounted into
  sandbox containers by the *host* daemon, which resolves host paths.
- The server binds `0.0.0.0:8787` and publishes the port because sandboxes
  reach the control plane via `host.docker.internal` — a loopback bind is
  unreachable from inside a container.

**Eval only.** Defaults favor zero-setup over hardening: a bundled Postgres
and no credential key (so credential-backed integrations and webhook ingress
stay disabled). The admin token you exported is the only control in front of
an API port published on all interfaces. Try the run loop with it; do not
expose it to a network. The server runs in a container, so it cannot copy a
repository path from your machine — give its runs a git URL.

## From source

The shortest path from a clone to a real run needs only Docker and a Rust
toolchain:

```bash
export ANTHROPIC_API_KEY=sk-ant-...
./fluidbox quickstart    # Postgres + control plane + runner image, then a live agent on a sample repo
./fluidbox run --repo /path/to/your/repo --task "what you want done"
```

`./fluidbox up`, `status`, `logs` and `down` manage that stack afterwards. The
[getting started](./getting-started.md) guide walks it end to end.

The full developing-and-operating loop adds the dashboard and the model
gateway — real secrets, your database, rebuilt images:

```bash
just setup          # idempotent: .env + secrets, web env, pnpm install, runner image
just doctor         # preflight — validates every environment gotcha, prints the fix
just dev            # Postgres + (gateway, if .env routes through it) + control plane + dashboard
```

Both use the same `.env`, the same Postgres container and the same port, so
they are one stack rather than two: stop `./fluidbox`'s control plane
(`./fluidbox down`) before `just dev` starts its own on `:8787`.

`just sandbox-build`, `just codex-build`, `just fx-build`, `just pi-build` and `just perplexity-build` rebuild the runner images after
editing `images/` (`./fluidbox up` rebuilds the Claude runner image for you).

## Where the isolation actually is

Each run gets a **fresh container** from the harness's runner image, with a
bind-mounted workspace copy and a per-session token disguised as its model
API key. The workload **needs** no network access: model calls terminate at
the control plane's facade, credentialed git happened before the sandbox
existed, and brokered tools execute control-plane-side.

It still **has** access by default. The `host-dev` network mode leaves the
internet open and can reach your host, which is convenient for development and
is not a boundary. Set `FLUIDBOX_NETWORK_MODE=hardened` to put each run on an
internal network instead. Docker here is the development-grade provider; the same `ExecutionProvider` seam backs the
[Kubernetes provider](./kubernetes.md), where each run is a Pod with
NetworkPolicy-enforced zero egress.

## Published images

Releases after 0.8.0 publish eight images to GHCR (`server`, `web`, `sandbox-runner`,
`codex-runner`, `fx-runner`, `pi-runner`, `perplexity-runner`, `workspaced`, plus the Helm chart as OCI). Pin runner images to the
release you deploy — the runner contract is versioned with the server, and
a mismatched pair refuses loudly rather than degrading silently.

## Next

- [Kubernetes](./kubernetes.md) — the production-shaped deployment
- [Security model](./security.md) — what the sandbox can and cannot reach
- [Getting started](./getting-started.md) — first governed run
