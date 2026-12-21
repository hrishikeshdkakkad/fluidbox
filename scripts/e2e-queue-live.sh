#!/usr/bin/env bash
# Live queue admission on the REPLAY tier (run admission design 2026-08-23 §12,
# layer 4). MAINTAINER-RUN as part of `just e2e`.
#
# This is the wiring proof the hermetic suite deliberately cannot give. The
# hermetic `scripts/e2e-queue.sh` runs against a provider that provisions
# NOTHING, so it proves the admission LOGIC. This phase runs the same logic
# against REAL Docker provisioning with the replay-runner image — the `just
# demo` machinery — so it also proves that a dispatched run reaches a real
# sandbox, that a queued run has none, and that a cancel while queued winds
# down with nothing to reap.
#
# Still ZERO KEYS and ZERO MODEL SPEND: the replay runner is a scripted agent,
# and the LLM upstream points at a closed port so a model call cannot happen
# even by accident.
#
# ISOLATED like the demo and the recipes phase, so the shared `just e2e`
# control plane on :8787 is never touched:
#   * compose project fluidbox-queue-live (its own Postgres volume)
#   * ports 19794 (API) / 19795 (internal) / 15436 (Postgres)
#   * sandbox scope `queue-live` — without it this plane and the shared one
#     each reap the other's sandboxes as orphans (different databases)
#   * state under .queue-live/, cleared at the end
#
# Phases:
#   L1  cap 1: A dispatches to a REAL container; B and C park with no sandbox
#   L2  depth bound 2: the next create answers 429
#   L3  cancel while queued: C winds down without ever having been provisioned
#   L4  FIFO through real provisioning: freeing the slot dispatches B
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WORK="$ROOT/.queue-live"
PORT="${FLUIDBOX_QUEUE_LIVE_PORT:-19794}"
INTERNAL_PORT="${FLUIDBOX_QUEUE_LIVE_INTERNAL_PORT:-19795}"
DB_PORT="${FLUIDBOX_QUEUE_LIVE_DB_PORT:-15436}"
REPLAY_IMAGE="${FLUIDBOX_REPLAY_IMAGE:-fluidbox-replay-runner:dev}"
API="http://127.0.0.1:$PORT"
COMPOSE=(docker compose -p fluidbox-queue-live -f "$ROOT/deploy/docker-compose.demo.yml")

pass=0; fail=0
ok()  { printf "    \033[1;32m✓\033[0m %s\n" "$1"; pass=$((pass+1)); }
no()  { printf "    \033[1;31m✗\033[0m %s\n" "$1"; fail=$((fail+1)); }
say() { printf "\n  \033[1;36m-- %s --\033[0m\n" "$1"; }

j() { python3 -c "import sys,json;d=json.load(sys.stdin);print(d$1)" 2>/dev/null; }
q() { psql "postgres://fluidbox:fluidbox@127.0.0.1:$DB_PORT/fluidbox" -tAc "$1" 2>/dev/null \
        | sed 's/^[[:space:]]*//;s/[[:space:]]*$//'; }

teardown() {
  if [ -f "$WORK/server.pid" ]; then
    kill "$(cat "$WORK/server.pid")" 2>/dev/null
    wait "$(cat "$WORK/server.pid")" 2>/dev/null
  fi
  # The control plane reaps its own sandboxes on the terminal path; this is the
  # backstop for a phase that failed before reaching one. Scoped to the session
  # ids THIS phase created (recorded as they are made) so a concurrently-running
  # `just dev` sandbox is never touched.
  if [ -f "$WORK/sessions" ]; then
    while read -r sid; do
      [ -n "$sid" ] || continue
      for c in $(docker ps -aq --filter "label=fluidbox.session=$sid" 2>/dev/null); do
        docker rm -f "$c" >/dev/null 2>&1
      done
    done < "$WORK/sessions"
  fi
  "${COMPOSE[@]}" down -v >/dev/null 2>&1
  rm -rf "$WORK"
}
trap teardown EXIT

# ── preflight ──────────────────────────────────────────────────────────────
say "preflight"
docker info >/dev/null 2>&1 || { no "docker daemon not running"; exit 1; }

# Make the docker CLI and the control plane talk to the SAME daemon, before the
# first image operation. They resolve it differently: the CLI honours `docker
# context` (colima, OrbStack and Docker Desktop each install one), while the
# server's client is bollard, which reads DOCKER_HOST and otherwise falls back
# to /var/run/docker.sock — it does not know contexts exist. On a machine whose
# active context is not the default socket, every check below would pass against
# one daemon while the server provisioned against another (or against nothing).
# Resolving once and EXPORTING is what `scripts/demo.sh` does, for the same
# reason; the launch block passes it through explicitly, because `env -i` there
# inherits nothing.
if [ -z "${DOCKER_HOST:-}" ]; then
  DOCKER_CTX=$(docker context show 2>/dev/null || echo default)
  DOCKER_EP=$(docker context inspect "$DOCKER_CTX" \
                --format '{{.Endpoints.docker.Host}}' 2>/dev/null || true)
  [ -n "$DOCKER_EP" ] && export DOCKER_HOST="$DOCKER_EP"
fi
docker info >/dev/null 2>&1 \
  && ok "docker endpoint: ${DOCKER_HOST:-default socket} (server and CLI agree)" \
  || { no "the resolved docker endpoint is not reachable: ${DOCKER_HOST:-default socket}"; exit 1; }
for p in "$PORT" "$INTERNAL_PORT" "$DB_PORT"; do
  if lsof -nP -iTCP:"$p" -sTCP:LISTEN >/dev/null 2>&1; then
    no "port $p is already in use — set FLUIDBOX_QUEUE_LIVE_{PORT,INTERNAL_PORT,DB_PORT}"
    exit 1
  fi
done
ok "ports $PORT/$INTERNAL_PORT/$DB_PORT are free"

mkdir -p "$WORK/data"
: > "$WORK/sessions"
if ! docker image inspect "$REPLAY_IMAGE" >/dev/null 2>&1; then
  docker build -q -t "$REPLAY_IMAGE" -f "$ROOT/images/replay-runner/Dockerfile" "$ROOT/images" \
    >/dev/null || { no "replay image build failed"; exit 1; }
fi
ok "replay runner image ready ($REPLAY_IMAGE)"

# The demo's mount probe, for the demo's reason: a daemon that cannot share this
# checkout does not FAIL the bind mount, it mounts an EMPTY directory — and the
# run then "succeeds" while proving nothing. Cheap to check, expensive to debug.
printf 'fluidbox-mount-probe' > "$WORK/data/.marker"
SEEN=$(docker run --rm --entrypoint sh -v "$WORK/data:/probe" "$REPLAY_IMAGE" \
         -c 'cat /probe/.marker 2>/dev/null' 2>/dev/null || true)
[ "$SEEN" = "fluidbox-mount-probe" ] \
  && ok "the daemon can read this checkout (workspace bind mount verified)" \
  || { no "the daemon mounted an EMPTY workspace — see scripts/demo.sh for the colima / File Sharing fix"; exit 1; }

FLUIDBOX_DEMO_DB_PORT="$DB_PORT" "${COMPOSE[@]}" up -d --wait --quiet-pull postgres >/dev/null 2>&1 \
  || { no "queue-live Postgres failed to start"; exit 1; }
ok "isolated Postgres healthy on 127.0.0.1:$DB_PORT"

TOKEN=$(python3 -c "import secrets;print(secrets.token_hex(32))")
H="authorization: Bearer $TOKEN"

# The server must see EXACTLY the environment below and NOTHING else. The
# `env -u <list>` this replaced could not deliver that, and failed silently in
# two ways:
#
#   1. The server calls `dotenvy::dotenv()`, which searches its working
#      directory and then EVERY PARENT for a `.env`. Under the normal `just e2e`
#      invocation (cwd = the repository root) it therefore found the repository
#      `.env` and re-populated every variable `env -u` had just removed —
#      dotenvy skips variables that are already set, so the only ones it filled
#      in were precisely the ones this phase had cleared on purpose. The
#      "isolated, zero-key" server could boot with SSO, KMS and real
#      credentials.
#   2. Anything not NAMED in the list was inherited outright.
#      `FLUIDBOX_PROVIDER` is the sharpest case: a maintainer whose `.env` sets
#      `kubernetes` ran this Docker phase against a cluster.
#
# Both halves are needed, so both are here: `env -i` starts from nothing and
# allowlists what a replay-tier server genuinely uses (PATH and HOME for the git
# subprocess, TMPDIR, and the resolved docker endpoint), and the server runs
# from a directory holding an EMPTY `.env`, which terminates dotenvy's parent
# walk at the first file it finds. Neither alone is sufficient — `env -i` does
# not stop the file walk, and the empty `.env` does not stop inheritance.
#
# FLUIDBOX_BIND is 0.0.0.0, NOT loopback: sandboxes reach the control plane via
# host.docker.internal, which resolves to the host's gateway IP — a 127.0.0.1
# bind is unreachable from inside a container. (The hermetic suite CAN use
# loopback precisely because its null provider starts no container.)
RUNDIR="$WORK/run"
mkdir -p "$RUNDIR"
: > "$RUNDIR/.env"

SERVER_ENV=(
  PATH="$PATH"
  HOME="$HOME"
  TMPDIR="${TMPDIR:-/tmp}"
  DATABASE_URL="postgres://fluidbox:fluidbox@127.0.0.1:$DB_PORT/fluidbox"
  FLUIDBOX_ADMIN_TOKEN="$TOKEN"
  FLUIDBOX_BIND="0.0.0.0:$PORT"
  FLUIDBOX_INTERNAL_BIND="127.0.0.1:$INTERNAL_PORT"
  FLUIDBOX_PUBLIC_CONTROL_URL="http://host.docker.internal:$PORT"
  FLUIDBOX_DATA_DIR="$WORK/data"
  # Named EXPLICITLY rather than left to the default: this phase asserts a real
  # Docker container appears, so the provider must not be inheritable.
  FLUIDBOX_PROVIDER=docker
  # The shared `just e2e` plane on :8787 has a different database. In the
  # default scope its 60 s reconcile terminates THIS phase's sandboxes, and
  # this plane's terminates its (scripts/e2e-sandbox-scope.sh proves both).
  FLUIDBOX_SANDBOX_SCOPE=queue-live
  FLUIDBOX_SANDBOX_IMAGE="$REPLAY_IMAGE"
  FLUIDBOX_MAX_CONCURRENT_RUNS=1
  FLUIDBOX_QUEUE_MAX_DEPTH=2
  FLUIDBOX_QUEUE_MAX_WAIT_SECS=3600
  LITELLM_MASTER_KEY="queue-live-unused-no-model-calls"
  LLM_UPSTREAM_URL="http://127.0.0.1:9"
  FLUIDBOX_LOG_FORMAT=json
  RUST_LOG=info
)
[ -n "${DOCKER_HOST:-}" ] && SERVER_ENV+=(DOCKER_HOST="$DOCKER_HOST")
[ -n "${LANG:-}" ] && SERVER_ENV+=(LANG="$LANG")
[ -n "${RUST_BACKTRACE:-}" ] && SERVER_ENV+=(RUST_BACKTRACE="$RUST_BACKTRACE")

( cd "$RUNDIR" && exec env -i "${SERVER_ENV[@]}" \
    "$ROOT/target/debug/fluidbox-server" ) > "$WORK/server.log" 2>&1 &
echo $! > "$WORK/server.pid"

HEALTHY=""
for _ in $(seq 1 120); do
  curl -fsS -m 2 "$API/v1/health" >/dev/null 2>&1 && { HEALTHY=1; break; }
  kill -0 "$(cat "$WORK/server.pid")" 2>/dev/null || break
  sleep 0.5
done
[ -n "$HEALTHY" ] || { no "control plane never became healthy"; tail -20 "$WORK/server.log"; exit 1; }
python3 "$ROOT/scripts/queue_boot.py" "$WORK/server.log" '{"queueing":true,"max_concurrent_runs":1,"max_depth":2}' \
  && ok "control plane up with admission enabled (cap 1, depth 2)" \
  || no "boot did not announce admission"
# Assert the isolation rather than trusting it: the provider is the variable
# this phase would be silently wrong about if the repository `.env` leaked back
# in (a kubernetes provider would make every container assertion below fail for
# an unrelated reason, or pass against a cluster nobody meant to touch).
python3 "$ROOT/scripts/queue_boot.py" "$WORK/server.log" '{"msg":"execution provider selected","provider":"docker"}' \
  && ok "…on the docker provider (the repository .env did not leak in)" \
  || no "the server did not boot on the docker provider — see $WORK/server.log"

new_run() { # task -> session_id (also recorded, for teardown)
  curl -s -X POST -H "$H" -H 'content-type: application/json' \
    -d "{\"agent\":\"claude-fixer\",\"task\":\"$1\",\"repo\":{\"kind\":\"none\"}}" \
    "$API/v1/sessions" > "$WORK/last.json"
  local sid
  sid=$(j "['session']['id']" < "$WORK/last.json")
  [ -n "$sid" ] && echo "$sid" >> "$WORK/sessions"
  echo "$sid"
}
status_of() { q "select status from sessions where id = '$1'"; }
await_status() { # id, regex, seconds
  local deadline=$(( $(date +%s) + $3 )) s
  while [ "$(date +%s)" -lt "$deadline" ]; do
    s=$(status_of "$1"); [[ "$s" =~ $2 ]] && { echo "$s"; return 0; }
    sleep 1
  done
  status_of "$1"; return 1
}
sandbox_for() { docker ps -aq --filter "label=fluidbox.session=$1" 2>/dev/null | head -1; }
await_sandbox() { # id, seconds
  local deadline=$(( $(date +%s) + $2 )) c
  while [ "$(date +%s)" -lt "$deadline" ]; do
    c=$(sandbox_for "$1"); [ -n "$c" ] && { echo "$c"; return 0; }
    sleep 1
  done
  sandbox_for "$1"; return 1
}

# ── L1 ─────────────────────────────────────────────────────────────────────
say "L1 — cap 1 through REAL provisioning"
A=$(new_run "live queue A"); sleep 1
B=$(new_run "live queue B"); sleep 1
C=$(new_run "live queue C")
[ -n "$A" ] && [ -n "$B" ] && [ -n "$C" ] \
  && ok "three runs created" \
  || { no "create failed: $(cat "$WORK/last.json")"; exit 1; }

# What counts as LAUNCHED. `awaiting_approval` belongs in the set: the replay
# runner's transcript reaches `./deploy.sh`, which the policy gates on a human,
# and on a warm daemon it can get there before the first poll. That state proves
# MORE than `running` does — a container started, the runner attached, and a
# tool call crossed the permission gate — but the old regex excluded it, so the
# phase waited out the full timeout and reported a false L1/L4 failure whenever
# Docker happened to be fast.
LAUNCHED='^(initializing|running|awaiting_approval)$'

# 180s: a real image start on a cold daemon is slow, and this phase is about
# admission, not about how fast Docker is.
SA=$(await_status "$A" "$LAUNCHED" 180)
[[ "$SA" =~ $LAUNCHED ]] \
  && ok "A launched through real Docker provisioning (status $SA)" \
  || no "A never launched (status $SA)"
[ -n "$(await_sandbox "$A" 60)" ] \
  && ok "A has a REAL sandbox container" || no "A has no container"

[ "$(status_of "$B")" = queued ] && ok "B is parked in 'queued'" || no "B: $(status_of "$B")"
[ "$(status_of "$C")" = queued ] && ok "C is parked in 'queued'" || no "C: $(status_of "$C")"
# The whole point of parking BEFORE provisioning: a queued run costs nothing.
# This is the assertion the hermetic suite structurally cannot make.
[ -z "$(sandbox_for "$B")" ] && [ -z "$(sandbox_for "$C")" ] \
  && ok "neither queued run has a container (the park is pre-provisioning)" \
  || no "a queued run has a sandbox — the park is not pre-provisioning"
[ "$(q "select count(*) from api_tokens where session_id in ('$B','$C')")" = 0 ] \
  && ok "…and neither has minted a session token (nothing that could spend)" \
  || no "a queued run holds session tokens"

# ── L2 ─────────────────────────────────────────────────────────────────────
say "L2 — depth bound 2"
RESP=$(curl -s -i -X POST -H "$H" -H 'content-type: application/json' \
  -d '{"agent":"claude-fixer","task":"over the bound","repo":{"kind":"none"}}' \
  "$API/v1/sessions")
echo "$RESP" | head -1 | grep -q " 429 " \
  && ok "a create past the depth bound answers 429" \
  || no "expected 429, got: $(echo "$RESP" | head -1)"
echo "$RESP" | grep -qi "^retry-after:" && ok "…with a Retry-After header" || no "no Retry-After"

# ── L3 ─────────────────────────────────────────────────────────────────────
say "L3 — cancel while queued"
curl -s -o /dev/null -X POST -H "$H" "$API/v1/sessions/$C/cancel"
SC=$(await_status "$C" '^(cancelled|failed|finalizing|cancelling)$' 60)
[[ "$SC" =~ ^(cancelled|failed|finalizing|cancelling)$ ]] \
  && ok "a queued run cancels cleanly (status $SC)" || no "C did not cancel (status $SC)"
[ -z "$(sandbox_for "$C")" ] \
  && ok "…and no sandbox was ever created for it (nothing to reap)" \
  || no "a cancelled queued run left a container behind"

# ── L4 ─────────────────────────────────────────────────────────────────────
say "L4 — FIFO release through real provisioning"
curl -s -o /dev/null -X POST -H "$H" "$API/v1/sessions/$A/cancel"
SB=$(await_status "$B" "$LAUNCHED" 180)
[[ "$SB" =~ $LAUNCHED ]] \
  && ok "freeing the slot dispatched B (status $SB)" || no "B never dispatched (status $SB)"
[ -n "$(await_sandbox "$B" 60)" ] \
  && ok "…with its own real sandbox container" || no "B has no container"
curl -s -o /dev/null -X POST -H "$H" "$API/v1/sessions/$B/cancel"

printf "\n  live queue phase: %d passed, %d failed\n" "$pass" "$fail"
[ "$fail" -eq 0 ] || exit 1
