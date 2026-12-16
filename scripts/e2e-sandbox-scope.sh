#!/usr/bin/env bash
# Sandbox scope isolation — two control planes, ONE Docker daemon, two
# databases (FLUIDBOX_SANDBOX_SCOPE). MAINTAINER-RUN as part of `just e2e`;
# also runnable alone, and safe beside a running `just dev`.
#
# The reaper (workers.rs: `boot_orphan_sweep` at boot, `reconcile_managed`
# every 60 s) terminates any managed sandbox whose session is not in ITS
# database. Before scopes, every control plane on a daemon stamped the same
# label (`fluidbox.managed=1`), so two planes with different databases — `just
# demo` beside `just dev`, any hermetic suite beside either — reaped each
# other's sandboxes within a minute, and the victim's run then failed with
# "sandbox died (stale heartbeat)" or simply sat `running` with no container.
# This phase proves the scope ends that, in both directions and on both reaper
# paths, WITHOUT costing a plane the ability to find and reap its own sandboxes
# after a restart.
#
# ZERO KEYS, ZERO MODEL SPEND. The "sandbox" is the replay image with its
# entrypoint replaced by `sleep`: the reaper only ever looks at a container's
# labels and its session row, never at what the container runs, and a runner
# that neither finishes nor heartbeats is exactly the long-lived, undisturbed
# target this needs.
#
# ISOLATED like the demo and the queue-live phase:
#   * compose projects fluidbox-scope-a / fluidbox-scope-b (own Postgres volumes)
#   * ports 19796/19797/15437 (plane A) and 19798/19799/15438 (plane B)
#   * scopes UNIQUE TO THIS RUN — nothing here carries `fluidbox.managed=1`, so
#     the phase can neither see nor be seen by any other control plane. That is
#     also why it never starts a plane in the DEFAULT scope: an unscoped plane
#     on a throwaway database would reap a developer's real sandboxes. (The
#     default scope's byte-compatibility is pinned by the provider's unit tests;
#     its boot sweep by `scripts/e2e-failures.sh` F3.)
#   * state under .scope-e2e/, cleared at the end
#
# Phases:
#   S1  B boots while A has a live sandbox → B's boot sweep spares it
#   S2  one reconcile period, both ways    → each plane reaps an orphan planted
#                                            in its OWN scope (so the reaper
#                                            demonstrably ran) and spares the
#                                            other plane's live sandbox
#   S3  A restarts                         → spares B's sandbox, KEEPS its own
#                                            live one, reaps its own orphan
#   S4  B cancels its run                  → B still reaps its own sandbox
#   S5  CONTROL: B restarts into A's scope → B reaps A's sandbox. The original
#                                            bug, reproduced on purpose: it
#                                            proves this harness can see it and
#                                            that the scope is the only thing
#                                            that held the reaper back in S1-S3.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WORK="$ROOT/.scope-e2e"
REPLAY_IMAGE="${FLUIDBOX_REPLAY_IMAGE:-fluidbox-replay-runner:dev}"
SLEEPER="fluidbox-scope-e2e-sleeper:$$"
SCOPE_A="scope-e2e-a-$$"
SCOPE_B="scope-e2e-b-$$"
API_A=19796; INT_A=19797; DB_A=15437
API_B=19798; INT_B=19799; DB_B=15438
# `reconcile_managed` ticks every 60 s (workers.rs). S2 waits for the reaper to
# ACT rather than sleeping a period blind, so this is only the give-up bound.
RECONCILE_WAIT=90

pass=0; fail=0
ok()  { printf "    \033[1;32m✓\033[0m %s\n" "$1"; pass=$((pass+1)); }
no()  { printf "    \033[1;31m✗\033[0m %s\n" "$1"; fail=$((fail+1)); }
say() { printf "\n  \033[1;36m-- %s --\033[0m\n" "$1"; }
j() { python3 -c "import sys,json;d=json.load(sys.stdin);print(d$1)" 2>/dev/null; }
compose() { # a|b, args…
  local p="$1"; shift
  docker compose -p "fluidbox-scope-$p" -f "$ROOT/deploy/docker-compose.demo.yml" "$@"
}

stop_plane() { # a|b
  local f="$WORK/$1/server.pid" pid
  [ -f "$f" ] || return 0
  pid=$(cat "$f")
  kill "$pid" 2>/dev/null
  for _ in $(seq 1 40); do kill -0 "$pid" 2>/dev/null || break; sleep 0.25; done
  kill -9 "$pid" 2>/dev/null
  rm -f "$f"
}

teardown() {
  stop_plane a; stop_plane b
  # Scoped to THIS run's two scopes — the whole point of the feature — so a
  # sandbox of any other control plane on this daemon is never touched.
  for scope in "$SCOPE_A" "$SCOPE_B"; do
    for c in $(docker ps -aq --filter "label=fluidbox.managed=$scope" 2>/dev/null); do
      docker rm -f "$c" >/dev/null 2>&1
    done
  done
  if [ -f "$WORK/sessions" ]; then
    while read -r sid; do
      [ -n "$sid" ] && docker network rm "fluidbox-net-$sid" >/dev/null 2>&1
    done < "$WORK/sessions"
  fi
  compose a down -v >/dev/null 2>&1
  compose b down -v >/dev/null 2>&1
  docker rmi "$SLEEPER" >/dev/null 2>&1
  rm -rf "$WORK"
}
trap teardown EXIT

# ── preflight ──────────────────────────────────────────────────────────────
say "preflight"
for c in docker python3 curl lsof; do
  command -v "$c" >/dev/null 2>&1 || { no "missing required command: $c"; exit 1; }
done
# The CLI honours `docker context`; the server's client (bollard) reads
# DOCKER_HOST and otherwise the default socket. Resolve once and pass it on, or
# every check below can pass against one daemon while the planes provision
# against another (see scripts/e2e-queue-live.sh).
if [ -z "${DOCKER_HOST:-}" ]; then
  DOCKER_EP=$(docker context inspect "$(docker context show 2>/dev/null || echo default)" \
                --format '{{.Endpoints.docker.Host}}' 2>/dev/null || true)
  [ -n "$DOCKER_EP" ] && export DOCKER_HOST="$DOCKER_EP"
fi
docker info >/dev/null 2>&1 \
  && ok "docker endpoint: ${DOCKER_HOST:-default socket}" \
  || { no "the docker daemon is not reachable"; exit 1; }
for p in $API_A $INT_A $DB_A $API_B $INT_B $DB_B; do
  if lsof -nP -iTCP:"$p" -sTCP:LISTEN >/dev/null 2>&1; then
    no "port $p is already in use — this phase owns 19796-19799 and 15437/15438"; exit 1
  fi
done
ok "ports are free"

SERVER_BIN="${FLUIDBOX_SERVER_BIN:-$ROOT/target/debug/fluidbox-server}"
[ -x "$SERVER_BIN" ] || (cd "$ROOT" && cargo build -q -p fluidbox-server) \
  || { no "cargo build failed"; exit 1; }

rm -rf "$WORK"; mkdir -p "$WORK/a/data" "$WORK/b/data"
: > "$WORK/sessions"
if ! docker image inspect "$REPLAY_IMAGE" >/dev/null 2>&1; then
  docker build -q -t "$REPLAY_IMAGE" -f "$ROOT/images/replay-runner/Dockerfile" "$ROOT/images" \
    >/dev/null || { no "replay image build failed"; exit 1; }
fi
printf 'FROM %s\nENTRYPOINT ["sleep","3600"]\n' "$REPLAY_IMAGE" \
  | docker build -q -t "$SLEEPER" - >/dev/null \
  && ok "sleeper sandbox image ready (the replay image, entrypoint = sleep)" \
  || { no "sleeper image build failed"; exit 1; }

FLUIDBOX_DEMO_DB_PORT=$DB_A compose a up -d --wait --quiet-pull postgres >/dev/null 2>&1 \
  && FLUIDBOX_DEMO_DB_PORT=$DB_B compose b up -d --wait --quiet-pull postgres >/dev/null 2>&1 \
  && ok "two isolated Postgres clusters healthy (:$DB_A, :$DB_B) — two DIFFERENT databases" \
  || { no "Postgres failed to start"; exit 1; }

TOKEN=$(python3 -c "import secrets;print(secrets.token_hex(32))")
H="authorization: Bearer $TOKEN"

# Hermetic launch — the pattern and the reasons are scripts/e2e-queue-live.sh's:
# `env -i` plus an allowlist, run from a directory holding an EMPTY `.env` so
# dotenvy's parent walk cannot re-populate what was just cleared. The scope is
# an ARGUMENT because S5 restarts plane B inside plane A's.
start_plane() { # a|b, api-port, internal-port, db-port, scope
  local rundir="$WORK/$1/run"
  mkdir -p "$rundir"; : > "$rundir/.env"
  local envv=(
    PATH="$PATH" HOME="$HOME" TMPDIR="${TMPDIR:-/tmp}"
    DATABASE_URL="postgres://fluidbox:fluidbox@127.0.0.1:$4/fluidbox"
    FLUIDBOX_ADMIN_TOKEN="$TOKEN"
    FLUIDBOX_BIND="0.0.0.0:$2"
    FLUIDBOX_INTERNAL_BIND="127.0.0.1:$3"
    FLUIDBOX_PUBLIC_CONTROL_URL="http://host.docker.internal:$2"
    FLUIDBOX_DATA_DIR="$WORK/$1/data"
    FLUIDBOX_PROVIDER=docker
    FLUIDBOX_SANDBOX_SCOPE="$5"
    FLUIDBOX_SANDBOX_IMAGE="$SLEEPER"
    LITELLM_MASTER_KEY="scope-e2e-unused-no-model-calls"
    LLM_UPSTREAM_URL="http://127.0.0.1:9"
    RUST_LOG="${RUST_LOG:-info}"
  )
  [ -n "${DOCKER_HOST:-}" ] && envv+=(DOCKER_HOST="$DOCKER_HOST")
  ( cd "$rundir" && exec env -i "${envv[@]}" "$SERVER_BIN" ) >> "$WORK/$1/server.log" 2>&1 &
  echo $! > "$WORK/$1/server.pid"
  # Health answers only AFTER `boot_orphan_sweep` — the sweep runs before the
  # port opens — so "healthy" below also means "this plane's boot sweep is done".
  for _ in $(seq 1 120); do
    curl -fsS -m 2 "http://127.0.0.1:$2/v1/health" >/dev/null 2>&1 && return 0
    kill -0 "$(cat "$WORK/$1/server.pid")" 2>/dev/null || break
    sleep 0.5
  done
  echo "    plane $1 never became healthy; last log lines:"; tail -20 "$WORK/$1/server.log"
  return 1
}
new_run() { # api-port -> session id (recorded, for teardown)
  local sid
  sid=$(curl -s -X POST -H "$H" -H 'content-type: application/json' \
          -d '{"agent":"claude-fixer","task":"scope probe","repo":{"kind":"none"}}' \
          "http://127.0.0.1:$1/v1/sessions" | j "['session']['id']")
  [ -n "$sid" ] && echo "$sid" >> "$WORK/sessions"
  echo "$sid"
}
status_of() { curl -s -H "$H" "http://127.0.0.1:$1/v1/sessions/$2" | j "['session']['status']"; }
running_sandbox() { docker ps -q --filter "label=fluidbox.session=$1" 2>/dev/null | head -1; }
await_sandbox() { # sid, seconds
  local deadline=$(( $(date +%s) + $2 )) c
  while [ "$(date +%s)" -lt "$deadline" ]; do
    c=$(running_sandbox "$1"); [ -n "$c" ] && { echo "$c"; return 0; }
    sleep 1
  done
  return 1
}
exists() { [ -n "$(docker ps -aq --no-trunc --filter "id=$1" 2>/dev/null)" ]; }
await_gone() { # container, seconds
  local deadline=$(( $(date +%s) + $2 ))
  while [ "$(date +%s)" -lt "$deadline" ]; do exists "$1" || return 0; sleep 1; done
  return 1
}
scope_of() { docker inspect "$1" --format '{{index .Config.Labels "fluidbox.managed"}}' 2>/dev/null; }
# A sandbox in `scope` whose session exists in NO database: what a crashed or
# reset control plane leaves behind, and what its reaper must still collect.
plant_orphan() { # scope -> container id
  docker run -d --label "fluidbox.managed=$1" \
    --label "fluidbox.session=$(python3 -c 'import uuid;print(uuid.uuid4())')" \
    "$SLEEPER" 2>/dev/null
}

# ── S1 ─────────────────────────────────────────────────────────────────────
say "S1 — B boots while A has a live sandbox"
start_plane a $API_A $INT_A $DB_A "$SCOPE_A" || { no "plane A failed to boot"; exit 1; }
grep -q "sandboxes are scoped" "$WORK/a/server.log" \
  && ok "plane A up on its own database, scope $SCOPE_A" \
  || no "plane A did not announce its scope — see $WORK/a/server.log"
SA=$(new_run $API_A)
[ -n "$SA" ] || { no "plane A could not create a run"; exit 1; }
CA=$(await_sandbox "$SA" 120) || { no "A's run never got a sandbox (status $(status_of $API_A "$SA"))"; exit 1; }
[ "$(scope_of "$CA")" = "$SCOPE_A" ] \
  && ok "A's sandbox is stamped fluidbox.managed=$SCOPE_A" \
  || no "A's sandbox carries fluidbox.managed='$(scope_of "$CA")', expected $SCOPE_A"

start_plane b $API_B $INT_B $DB_B "$SCOPE_B" || { no "plane B failed to boot"; exit 1; }
ok "plane B up on a DIFFERENT database, scope $SCOPE_B (its boot sweep has run)"
[ -z "$(status_of $API_B "$SA")" ] \
  && ok "…and B's database has never heard of A's session (the reaper's 'orphan' test)" \
  || no "B unexpectedly knows A's session — the two planes are not on different databases"
[ -n "$(running_sandbox "$SA")" ] \
  && ok "B's boot sweep spared A's sandbox" || no "B's boot sweep REAPED A's sandbox"

# ── S2 ─────────────────────────────────────────────────────────────────────
say "S2 — one reconcile period, both directions (up to ${RECONCILE_WAIT}s)"
SB=$(new_run $API_B)
[ -n "$SB" ] || { no "plane B could not create a run"; exit 1; }
CB=$(await_sandbox "$SB" 120) || { no "B's run never got a sandbox (status $(status_of $API_B "$SB"))"; exit 1; }
[ "$(scope_of "$CB")" = "$SCOPE_B" ] \
  && ok "B's sandbox is stamped fluidbox.managed=$SCOPE_B" \
  || no "B's sandbox carries fluidbox.managed='$(scope_of "$CB")', expected $SCOPE_B"
# The witnesses. A blind 60 s sleep would pass just as happily if the reaper
# never ran; an orphan in each plane's OWN scope has to be collected by that
# plane's periodic reconcile, so its disappearance times the tick for us.
OA=$(plant_orphan "$SCOPE_A"); OB=$(plant_orphan "$SCOPE_B")
[ -n "$OA" ] && [ -n "$OB" ] || { no "could not plant the witness orphans"; exit 1; }
await_gone "$OA" "$RECONCILE_WAIT" \
  && ok "A's reconcile ran: it reaped the orphan planted in A's scope" \
  || no "A's reconcile never reaped its own orphan — the reaper is not running"
await_gone "$OB" "$RECONCILE_WAIT" \
  && ok "B's reconcile ran: it reaped the orphan planted in B's scope" \
  || no "B's reconcile never reaped its own orphan — the reaper is not running"
[ -n "$(running_sandbox "$SA")" ] \
  && ok "…and B's reconcile spared A's live sandbox" || no "A's sandbox was REAPED during the period"
[ -n "$(running_sandbox "$SB")" ] \
  && ok "…and A's reconcile spared B's live sandbox" || no "B's sandbox was REAPED during the period"

# ── S3 ─────────────────────────────────────────────────────────────────────
say "S3 — A restarts: its boot sweep still finds its own, and only its own"
OA2=$(plant_orphan "$SCOPE_A")
stop_plane a
start_plane a $API_A $INT_A $DB_A "$SCOPE_A" || { no "plane A failed to restart"; exit 1; }
exists "$OA2" \
  && no "A's boot sweep missed an orphan in its own scope" \
  || ok "A's boot sweep reaped the orphan in its own scope"
[ -n "$(running_sandbox "$SA")" ] \
  && ok "A's boot sweep kept A's own live sandbox" || no "A's boot sweep reaped A's own live sandbox"
[ -n "$(running_sandbox "$SB")" ] \
  && ok "A's boot sweep spared B's sandbox" || no "A's boot sweep REAPED B's sandbox"
STA=$(status_of $API_A "$SA")
[[ "$STA" =~ ^(initializing|running)$ ]] \
  && ok "A's session is still live after the restart ($STA)" \
  || no "A's session after the restart: $STA"

# ── S4 ─────────────────────────────────────────────────────────────────────
say "S4 — a plane still reaps its own sandbox"
curl -s -o /dev/null -X POST -H "$H" "http://127.0.0.1:$API_B/v1/sessions/$SB/cancel"
await_gone "$CB" 60 \
  && ok "B cancelled its run and reaped its own sandbox" \
  || no "B's sandbox survived its own cancel"
[ -n "$(running_sandbox "$SA")" ] \
  && ok "…leaving A's sandbox alone" || no "A's sandbox disappeared when B cancelled"

# ── S5 ─────────────────────────────────────────────────────────────────────
say "S5 — CONTROL: B restarts into A's scope, and the original bug returns"
stop_plane b
start_plane b $API_B $INT_B $DB_B "$SCOPE_A" || { no "plane B failed to restart"; exit 1; }
await_gone "$CA" 15 \
  && ok "sharing a scope across two databases reaped A's sandbox — the harness sees the bug" \
  || no "A's sandbox survived a same-scope plane: S1-S3 proved nothing (was the reaper running?)"
# Informational, not an assertion: this is what made the bug expensive to find.
printf "    · A still reports that run as: %s\n" "$(status_of $API_A "$SA")"

printf "\n  sandbox scope phase: %d passed, %d failed\n" "$pass" "$fail"
[ "$fail" -eq 0 ] || exit 1
