#!/usr/bin/env bash
# The fluidbox first run, and the local stack it leaves running.
#
#   ./fluidbox quickstart   start the stack, hand a real agent a sample repo
#                           with a failing test, and show the diff, the test
#                           result, what the gate allowed, and the cost
#   ./fluidbox up           start (or reuse) the stack only
#   ./fluidbox status       what is running
#   ./fluidbox logs         follow the control plane log
#   ./fluidbox down         stop the stack (configuration and data are kept)
#
# This is NOT a demo mode. The run it starts goes through the same
# POST /v1/sessions, the same frozen RunSpec, the same policy gate and the same
# sandbox as any other run — it is `./fluidbox run` with a repo and a task filled
# in, which is why the step after it is the same command with yours.
#
# It needs one credential: a model API key (ANTHROPIC_API_KEY). `just demo` is
# the no-key alternative, and it is a SIMULATION — a recorded run replayed
# through the real gate with no model behind it.
#
# The stack is the ordinary dev stack: the same .env, the same Postgres
# container and volume, the same port as `just dev`. Re-running is safe: healthy
# services are reused, generated secrets are never regenerated, and a value you
# set in .env is never overwritten.
#
# Knobs (environment):
#   ANTHROPIC_API_KEY          the model key; saved to .env on first use
#   FLUIDBOX_QUICKSTART_TASK   override the sample task
#   FLUIDBOX_SKIP_KEY_CHECK=1  skip the pre-flight key check against Anthropic
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/lib/common.sh
. "$ROOT/scripts/lib/common.sh"

START_DIR="$PWD"
cd "$ROOT" || exit 1

STATE="$ROOT/.fluidbox"
ENV_FILE="$ROOT/.env"
PID_FILE="$STATE/server.pid"
LOG_FILE="$STATE/server.log"
FP_FILE="$STATE/server.fingerprint"
SERVER_BIN="$ROOT/target/debug/fluidbox-server"
CLI_BIN="$ROOT/target/debug/fluidbox"
COMPOSE=(docker compose -f "$ROOT/deploy/docker-compose.dev.yml")
DEFAULT_SANDBOX_IMAGE="fluidbox-sandbox-runner:dev"
# How the developer typed the launcher, so every command printed back can be
# pasted as-is.
CLI="${FLUIDBOX_CLI_NAME:-./fluidbox}"

SAMPLE_TASK="${FLUIDBOX_QUICKSTART_TASK:-The test suite in this repository is failing. Find the bug, fix it in the source code (leave the tests alone), and run the tests to confirm they pass.}"

T0=$SECONDS
PHASE_T0=$SECONDS
phase() { PHASE_T0=$SECONDS; say "$1"; }
took()  { printf '%ss' "$((SECONDS - PHASE_T0))"; }

# A path as the developer would type it: relative when they are standing in the
# checkout, absolute otherwise.
show_path() {
  if [ "$START_DIR" = "$ROOT" ]; then
    printf '%s' "${1#"$ROOT"/}"
  else
    printf '%s' "$1"
  fi
}

# ── preflight ────────────────────────────────────────────────────────────
preflight() {
  phase "preflight"
  local missing=""
  have docker || missing="$missing
    docker  — a container runtime: Docker Desktop, OrbStack, or colima (https://docs.docker.com/get-docker/)"
  have cargo  || missing="$missing
    cargo   — the Rust toolchain: https://rustup.rs (rust-toolchain.toml pins the version)"
  have git    || missing="$missing
    git     — the control plane snapshots workspaces with it"
  have curl   || missing="$missing
    curl    — used to wait for the control plane"
  if [ -n "$missing" ]; then
    die "missing prerequisites:$missing" "" "Install them, then re-run:  $CLI quickstart"
  fi
  if ! docker info >/dev/null 2>&1; then
    die "Docker is installed but not running ($(docker_endpoint_desc))." \
        "Start it — Docker Desktop, OrbStack, or \`colima start\` — wait until \`docker info\` works," \
        "then re-run:  $CLI quickstart"
  fi
  docker compose version >/dev/null 2>&1 \
    || die "docker compose v2 is missing." "It ships with Docker Desktop and OrbStack; on Linux install the docker-compose-plugin package."
  ok "docker is running — $(docker_endpoint_desc)"
  ok "cargo, git, curl found"
}

# ── configuration ────────────────────────────────────────────────────────
no_model_key() {
  FBX_EXIT=2 die "No model credential — fluidbox needs one to run a real agent." \
    "" \
    "Which:  ANTHROPIC_API_KEY, an Anthropic API key" \
    "        (create one at https://console.anthropic.com/settings/keys)" \
    "Why:    the agent is a live model. The control plane calls the model on the" \
    "        agent's behalf; the sandbox never receives this key — it gets a" \
    "        per-run session token that only the control plane can exchange." \
    "Where:  export it, or put it in .env (gitignored) as ANTHROPIC_API_KEY=…" \
    "" \
    "    export ANTHROPIC_API_KEY=sk-ant-…" \
    "    $CLI quickstart" \
    "" \
    "No key at hand? \`just demo\` replays a recorded run through the same policy" \
    "gate. It is a simulation — no model is called — but it needs no credential."
}

# Ask the provider whether the key works BEFORE the slow steps: a rejected key
# found here costs a second; found at the run's first model call it costs the
# whole build. The request is a free metadata call (no tokens).
check_model_key() {
  # Who holds the key depends on the model path; a sandbox never does.
  local held="the control plane holds it; it never enters a sandbox"
  [ "$USE_GATEWAY" = 1 ] && held="the model gateway holds it; it never enters a sandbox"
  if [ -n "${FLUIDBOX_SKIP_KEY_CHECK:-}" ]; then
    ok "model credential: ANTHROPIC_API_KEY (not checked — FLUIDBOX_SKIP_KEY_CHECK) — $held"
    return 0
  fi
  local code
  code=$(curl -s -m 15 -o /dev/null -w '%{http_code}' https://api.anthropic.com/v1/models \
           -H "x-api-key: $ANTHROPIC_API_KEY" -H "anthropic-version: 2023-06-01" 2>/dev/null)
  case "$code" in
    200) ok "model credential: ANTHROPIC_API_KEY, accepted by Anthropic — $held" ;;
    401|403)
      FBX_EXIT=2 die "Anthropic rejected ANTHROPIC_API_KEY (HTTP $code)." \
        "The key is set but not valid: check for a truncated paste or a revoked key" \
        "(https://console.anthropic.com/settings/keys), fix it in your shell or in .env," \
        "then re-run:  $CLI quickstart" ;;
    *)
      warn "model credential: ANTHROPIC_API_KEY is set, but api.anthropic.com could not be reached to check it (HTTP ${code:-none}) — continuing"
      dim "if the run fails at its first model call, this is why. FLUIDBOX_SKIP_KEY_CHECK=1 silences this check." ;;
  esac
}

configure() {
  phase "configuration"
  bootstrap_env "$ROOT"
  if [ "$FBX_ENV_CREATED" = 1 ]; then
    # A .env this script just created gets the shortest working model path:
    # the control plane calls Anthropic directly. The LiteLLM gateway (the
    # .env.example default) is a 3 GB image the first run does not need.
    env_set "$ENV_FILE" LLM_UPSTREAM_URL "https://api.anthropic.com"
    note "model calls go straight from the control plane to api.anthropic.com (no gateway container)"
  else
    ok ".env already exists — keeping it (only missing values are filled in)"
    # A hand-written .env (often a single line holding the model key) never
    # chose a model path. Leaving LLM_UPSTREAM_URL absent would fall through to
    # the server's built-in default, the gateway, and pull its 3 GB image for
    # someone who never asked for it. A .env copied from .env.example names the
    # gateway explicitly and is left alone.
    if [ -z "${LLM_UPSTREAM_URL:-}" ] && ! grep -q '^LLM_UPSTREAM_URL=' "$ENV_FILE"; then
      env_set "$ENV_FILE" LLM_UPSTREAM_URL "https://api.anthropic.com"
      note "no model path was set — using api.anthropic.com directly (no gateway container)"
    fi
  fi

  # Which model path this stack uses — the shell wins over .env, as everywhere.
  case "${LLM_UPSTREAM_URL:-$(env_get "$ENV_FILE" LLM_UPSTREAM_URL)}" in
    https://api.anthropic.com|https://api.anthropic.com/|https://api.openai.com|https://api.openai.com/) USE_GATEWAY=0 ;;
    *) USE_GATEWAY=1 ;;
  esac

  # The model key: the shell wins; otherwise .env. A key given in the shell is
  # saved to .env only when .env has none, so a later start needs no export.
  local file_key
  file_key=$(env_get "$ENV_FILE" ANTHROPIC_API_KEY)
  case "$file_key" in "sk-ant-api03-..."|"sk-ant-...") file_key="" ;; esac
  if [ -n "${ANTHROPIC_API_KEY:-}" ]; then
    if [ -z "$file_key" ]; then
      env_set "$ENV_FILE" ANTHROPIC_API_KEY "$ANTHROPIC_API_KEY"
      note "saved ANTHROPIC_API_KEY to .env (gitignored, mode 600) — later starts need no export"
    fi
  elif [ -n "$file_key" ]; then
    export ANTHROPIC_API_KEY="$file_key"
  else
    no_model_key
  fi
  check_model_key

  env_export "$ENV_FILE"
  # A log a person will read with `tail`, unless they asked for something else.
  export FLUIDBOX_LOG_FORMAT="${FLUIDBOX_LOG_FORMAT:-text}"

  local bind="${FLUIDBOX_BIND:-0.0.0.0:8787}"
  PORT="${bind##*:}"
  API="${FLUIDBOX_API_URL:-http://127.0.0.1:$PORT}"
  API="${API%/}"
  SANDBOX_IMAGE="${FLUIDBOX_SANDBOX_IMAGE:-$DEFAULT_SANDBOX_IMAGE}"
  case "${FLUIDBOX_DATA_DIR:-./data}" in
    /*) DATA_DIR="$FLUIDBOX_DATA_DIR" ;;
    *)  DATA_DIR="$ROOT/${FLUIDBOX_DATA_DIR:-./data}" ;;
  esac
  port_claim
}

# Is the control plane's port ours to use? Asked HERE, before the build, so a
# conflict costs a second instead of surfacing after minutes of compiling.
# Three answers are fine: free, held by the control plane this script started,
# or held by one that accepts this checkout's token (`just dev` in another
# terminal — the same stack).
port_claim() {
  [ -n "$(server_pid)" ] && return 0
  if healthy; then
    local code
    code=$(curl -s -m 5 -o /dev/null -w '%{http_code}' -H "authorization: Bearer ${FLUIDBOX_ADMIN_TOKEN:-}" "$API/v1/agents")
    [ "$code" = 200 ] && return 0
    die "port $PORT already serves a different fluidbox control plane (it rejects this checkout's admin token)." \
        "Listener: $(port_listener "$PORT")" \
        "That is usually another fluidbox checkout's stack. Stop it there (./fluidbox down), or give" \
        "this checkout its own port: set FLUIDBOX_BIND, FLUIDBOX_API_URL and FLUIDBOX_PUBLIC_CONTROL_URL" \
        "in .env to the same free port. Then re-run:  $CLI quickstart"
  fi
  local holder
  holder=$(port_listener "$PORT")
  [ -z "$holder" ] || die "port $PORT is in use by $holder — the control plane needs it." \
      "Stop that process, or set FLUIDBOX_BIND, FLUIDBOX_API_URL and FLUIDBOX_PUBLIC_CONTROL_URL in .env" \
      "to a free port. Then re-run:  $CLI quickstart"
}

# Can the daemon actually read this checkout? fluidbox bind-mounts each run's
# workspace from FLUIDBOX_DATA_DIR. A daemon that cannot share that path does
# not fail — it mounts an EMPTY directory, and the run then "completes" with an
# empty diff. colima shares only the paths it was started with (usually $HOME);
# Docker Desktop has an explicit File Sharing list. Probe, do not assume.
PROBED=0
mount_probe() { # IMAGE
  [ "$PROBED" = 1 ] && return 0
  docker image inspect "$1" >/dev/null 2>&1 || return 0
  local probe="$DATA_DIR/.mountprobe-$$" seen
  mkdir -p "$probe" || die "cannot create $probe"
  printf 'fluidbox-mount-probe' > "$probe/marker"
  seen=$(docker run --rm --entrypoint sh -v "$probe:/probe:ro" "$1" -c 'cat /probe/marker 2>/dev/null' 2>/dev/null || true)
  rm -rf "$probe"
  PROBED=1
  if [ "$seen" != "fluidbox-mount-probe" ]; then
    die "the Docker daemon cannot read files under this checkout." \
        "It mounted $DATA_DIR as an EMPTY directory, so an agent would see an empty" \
        "workspace and the run would 'complete' having changed nothing." \
        "" \
        "Cause: the daemon shares only certain host paths." \
        "  colima          shares \$HOME by default — move the checkout under \$HOME, or" \
        "                  restart colima with:  colima start --mount \"$ROOT:w\"" \
        "  Docker Desktop  add this directory in Settings → Resources → File Sharing" \
        "" \
        "This checkout: $ROOT"
  fi
  ok "the daemon can read this checkout (workspace bind mount verified)"
}

# ── services ─────────────────────────────────────────────────────────────
services() {
  phase "services"
  case "${DATABASE_URL:-}" in
    *127.0.0.1:5433*|*localhost:5433*)
      if [ "$("${COMPOSE[@]}" ps --status running -q postgres 2>/dev/null | wc -l | tr -d ' ')" != 0 ]; then
        "${COMPOSE[@]}" up -d --wait postgres >/dev/null 2>&1 \
          || die "the local Postgres container is running but not healthy." "Inspect it:  just db-logs"
        ok "Postgres already running on 127.0.0.1:5433 — reusing it"
      else
        docker image inspect postgres:17-alpine >/dev/null 2>&1 \
          || dim "pulling postgres:17-alpine (about 110 MB) — progress below"
        "${COMPOSE[@]}" up -d --wait postgres \
          || die "the local Postgres container did not start." \
                 "Inspect it:  just db-logs" \
                 "If 127.0.0.1:5433 is taken by something else, stop that or change the port in" \
                 "deploy/docker-compose.dev.yml and DATABASE_URL."
        ok "Postgres up on 127.0.0.1:5433 (data: docker volume deploy_fluidbox-pgdata) — $(took)"
      fi ;;
    "")
      die "DATABASE_URL is empty in .env." "Set it, or delete the line and re-run to get the local default." ;;
    *)
      ok "DATABASE_URL points at an external database — not starting the local Postgres container" ;;
  esac

  if [ "$USE_GATEWAY" = 1 ]; then
    local up_url="${LLM_UPSTREAM_URL:-http://127.0.0.1:4000}"
    case "$up_url" in
      http://127.0.0.1:4000*|http://localhost:4000*)
        if ! curl -fsS -m 2 "$up_url/health/liveliness" >/dev/null 2>&1; then
          docker image inspect "${LITELLM_IMAGE:-ghcr.io/berriai/litellm:v1.114.2@sha256:bbd6a42197374609fba9da8ca2e4a48d96cae2c60662d94ecd4627fe3481bec3}" >/dev/null 2>&1 \
            || dim "pulling the LiteLLM gateway image (about 3 GB — your .env routes model calls through it); progress below"
          "${COMPOSE[@]}" up -d litellm || die "the LiteLLM gateway container did not start." "Inspect it:  docker logs deploy-litellm-1"
          printf "  waiting for the gateway to accept requests "
          local i=0
          until curl -fsS -m 2 "$up_url/health/liveliness" >/dev/null 2>&1; do
            i=$((i + 1))
            if [ "$i" -gt 90 ]; then
              printf "\n"
              die "the LiteLLM gateway did not become ready in 3 minutes." \
                  "Last lines of its log:" "$(docker logs --tail 5 deploy-litellm-1 2>&1 | cut -c1-200)" \
                  "" \
                  "To skip the gateway, set LLM_UPSTREAM_URL=https://api.anthropic.com in .env and re-run."
            fi
            printf "."; sleep 2
          done
          printf "\n"
        fi
        ok "LiteLLM gateway ready on $up_url (your .env routes model calls through it)" ;;
      *) ok "model upstream: $up_url (from .env)" ;;
    esac
  fi
  mount_probe postgres:17-alpine
}

# ── build ────────────────────────────────────────────────────────────────
image_progress() { # print the newest build step, in place on a terminal
  local step
  step=$(grep -E '^#[0-9]+ \[' "$STATE/image-build.log" 2>/dev/null | tail -1 | cut -c1-110)
  [ -n "$step" ] || step="starting"
  if [ -t 1 ]; then
    printf "\r\033[K  %s… sandbox runner image: %s%s" "$FBX_DIM" "$step" "$FBX_RESET"
  else
    printf "  … sandbox runner image: %s\n" "$step"
  fi
}

build() {
  phase "build"
  mkdir -p "$STATE"
  local image_pid=""
  rm -f "$STATE/image-build.exit"
  if [ "$SANDBOX_IMAGE" = "$DEFAULT_SANDBOX_IMAGE" ]; then
    # Always build: with a warm layer cache it takes a second or two, and it is
    # what guarantees the runner image matches THIS checkout's contract. An
    # image left over from an older checkout fails in ways that are slow to
    # diagnose. It runs in the background because it is mostly network, while
    # the compile next to it is mostly CPU.
    (
      docker build -t "$SANDBOX_IMAGE" -f "$ROOT/images/sandbox-runner/Dockerfile" "$ROOT/images" \
        > "$STATE/image-build.log" 2>&1
      echo $? > "$STATE/image-build.exit"
    ) &
    image_pid=$!
    dim "building the sandbox runner image in the background ($SANDBOX_IMAGE)"
  elif ! docker image inspect "$SANDBOX_IMAGE" >/dev/null 2>&1; then
    dim "pulling the sandbox runner image named in .env ($SANDBOX_IMAGE)"
    docker pull "$SANDBOX_IMAGE" || die "could not pull $SANDBOX_IMAGE (FLUIDBOX_SANDBOX_IMAGE in .env)."
  fi

  if [ -x "$SERVER_BIN" ] && [ -x "$CLI_BIN" ]; then
    dim "compiling the control plane and CLI (incremental)"
  else
    dim "compiling the control plane and CLI — first build, usually 1–4 minutes; cargo reports progress"
  fi
  local c0=$SECONDS
  if ! cargo build -p fluidbox-server -p fluidbox-cli; then
    [ -n "$image_pid" ] && kill "$image_pid" 2>/dev/null
    die "cargo build failed." "Fix the error above and re-run:  $CLI quickstart"
  fi
  ok "control plane and CLI built — $((SECONDS - c0))s"

  if [ -n "$image_pid" ]; then
    local announced=0 n=0
    while kill -0 "$image_pid" 2>/dev/null; do
      n=$((n + 1))
      # On a terminal refresh in place every second; in a log, every 10.
      if [ -t 1 ] || [ $((n % 10)) = 1 ]; then image_progress; fi
      announced=1
      sleep 1
    done
    [ "$announced" = 1 ] && [ -t 1 ] && printf "\r\033[K"
    wait "$image_pid" 2>/dev/null
    if [ "$(cat "$STATE/image-build.exit" 2>/dev/null)" != 0 ]; then
      echo "  last lines of the image build:"
      tail -15 "$STATE/image-build.log" | sed 's/^/    /'
      die "building the sandbox runner image failed." \
          "Full log: $STATE/image-build.log" \
          "Re-run it by hand:  docker build -t $SANDBOX_IMAGE -f images/sandbox-runner/Dockerfile images"
    fi
    ok "sandbox runner image ready ($SANDBOX_IMAGE)"
  else
    ok "sandbox runner image present ($SANDBOX_IMAGE)"
  fi
  mount_probe "$SANDBOX_IMAGE"
}

# ── control plane ────────────────────────────────────────────────────────
server_pid() {
  local pid
  pid=$(cat "$PID_FILE" 2>/dev/null || true)
  if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then printf '%s' "$pid"; fi
}

healthy() { curl -fsS -m 2 "$API/v1/health" >/dev/null 2>&1; }

# What a running control plane was started FROM. If any of it changed — a
# rebuilt binary, an edited .env, a different model key or docker endpoint —
# the process is stale and must be restarted rather than reused.
fingerprint() {
  {
    ls -ln "$SERVER_BIN" 2>/dev/null
    cksum < "$ENV_FILE"
    printf '%s' "${ANTHROPIC_API_KEY:-}" | cksum
    printf '%s' "${OPENAI_API_KEY:-}" | cksum
    printf '%s\n' "${DOCKER_HOST:-}" "${DOCKER_CONTEXT:-}" "$(docker context show 2>/dev/null)"
  } | cksum | awk '{ print $1 }'
}

stop_server() {
  local pid
  pid=$(server_pid)
  [ -n "$pid" ] || { rm -f "$PID_FILE" "$FP_FILE"; return 1; }
  kill "$pid" 2>/dev/null
  local i=0
  while kill -0 "$pid" 2>/dev/null && [ "$i" -lt 40 ]; do sleep 0.25; i=$((i + 1)); done
  kill -9 "$pid" 2>/dev/null || true
  rm -f "$PID_FILE" "$FP_FILE"
  return 0
}

start_server() {
  phase "control plane"
  mkdir -p "$STATE" "$DATA_DIR"
  local pid fp
  pid=$(server_pid)
  fp=$(fingerprint)
  if [ -n "$pid" ] && healthy; then
    if [ "$(cat "$FP_FILE" 2>/dev/null)" = "$fp" ]; then
      ok "already running (pid $pid) on $API — reusing it"
      provider_ready
      return 0
    fi
    stop_server
    ok "the binary or .env changed since it started — restarted"
  elif [ -n "$pid" ]; then
    stop_server
  fi

  if healthy; then
    # Something else already answers here and `port_claim` accepted it: a
    # control plane that takes this checkout's token — typically `just dev` in
    # another terminal. It IS this stack; use it.
    port_claim
    ok "a control plane is already running on $API (not started here — e.g. \`just dev\`) — using it"
    provider_ready
    return 0
  fi
  port_claim

  : >> "$LOG_FILE"
  printf '\n──── control plane start %s ────\n' "$(date -u +%FT%TZ)" >> "$LOG_FILE"
  # `set -m` gives the server its own process group, so Ctrl-C in this
  # terminal stops the command you were watching — not the stack.
  ( set -m; nohup "$SERVER_BIN" >> "$LOG_FILE" 2>&1 & echo $! > "$PID_FILE" )
  printf '%s' "$fp" > "$FP_FILE"

  printf "  starting (migrations run on boot) "
  local i=0 up=""
  while [ "$i" -lt 180 ]; do
    if healthy; then up=1; break; fi
    [ -n "$(server_pid)" ] || break
    printf "."; sleep 0.5; i=$((i + 1))
  done
  printf "\n"
  if [ -z "$up" ]; then
    echo "  last lines of $LOG_FILE:"
    tail -15 "$LOG_FILE" | cut -c1-400 | sed 's/^/    /'
    stop_server
    die "the control plane did not start." \
        "The lines above are its own explanation; the full log is $(show_path "$LOG_FILE")." \
        "Fix what it names, then re-run:  $CLI quickstart"
  fi
  ok "running (pid $(server_pid)) on $API — log: $(show_path "$LOG_FILE") — $(took)"
  provider_ready
}

# "The API answers" is not "a run can start". The control plane boots fine with
# no sandbox runtime and then fails every run at provisioning; ask it.
provider_ready() {
  local ready
  ready=$(curl -s -m 10 "$API/v1/health/ready" 2>/dev/null)
  case "$ready" in
    *'"provider_ok":true'*) ok "sandbox runtime reachable from the control plane (docker)" ;;
    *)
      echo "  what the control plane logged about it:"
      grep -i "docker endpoint\|provider health probe\|cannot reach the Docker" "$LOG_FILE" 2>/dev/null | tail -3 | cut -c1-400 | sed 's/^/    /'
      die "the control plane is up but cannot reach its sandbox runtime — a run would fail at provisioning." \
          "It reported: ${ready:-no answer from /v1/health/ready}" \
          "This shell's docker CLI is using: $(docker_endpoint_desc)" \
          "Make both point at the same running daemon (export DOCKER_HOST=… if needed), then:  $CLI up" ;;
  esac
}

up() {
  preflight
  configure
  services
  build
  start_server
}

# ── the sample run ───────────────────────────────────────────────────────
SAMPLE="$STATE/quickstart/repo"
AFTER="$STATE/quickstart/after"

prepare_sample() {
  rm -rf "$STATE/quickstart"
  mkdir -p "$STATE/quickstart"
  cp -R "$ROOT/examples/quickstart" "$SAMPLE"
  # A real repository, so the diff has a base commit and `apply` has a root.
  (
    cd "$SAMPLE" || exit 1
    git -c init.defaultBranch=main init -q
    git add -A
    git -c user.name="fluidbox quickstart" -c user.email="quickstart@fluidbox.invalid" \
        -c commit.gpgsign=false commit -qm "quickstart sample: one failing test"
  ) || die "could not prepare the sample repository at $SAMPLE"
}

run_cli() {
  FLUIDBOX_CLI_NAME="$CLI" FLUIDBOX_API_URL="$API" FLUIDBOX_ADMIN_TOKEN="${FLUIDBOX_ADMIN_TOKEN:-}" "$CLI_BIN" "$@"
}

run_sample() {
  phase "the run — a live agent, a sample repo with one failing test"
  prepare_sample
  local repo_arg
  repo_arg=$(show_path "$SAMPLE")
  printf "  %s\$ %s run --repo %s \\\\%s\n" "$FBX_BOLD" "$CLI" "$repo_arg" "$FBX_RESET"
  printf "  %s      --task \"%s\"%s\n\n" "$FBX_BOLD" "$SAMPLE_TASK" "$FBX_RESET"
  run_cli run --repo "$SAMPLE" --task "$SAMPLE_TASK"
  RUN_RC=$?
}

# Pass/fail counts from `node --test` in a throwaway container: no network, the
# directory mounted read-only. Sets T_PASS, T_FAIL.
count_tests() { # DIR
  local out
  out=$(docker run --rm --network none -v "$1:/workspace:ro" -w /workspace \
          --entrypoint node "$SANDBOX_IMAGE" --test --test-reporter=tap 2>&1)
  T_PASS=$(printf '%s\n' "$out" | awk '/^# pass / { print $3 }')
  T_FAIL=$(printf '%s\n' "$out" | awk '/^# fail / { print $3 }')
  [ -n "$T_PASS" ] && [ -n "$T_FAIL" ]
}

verify_sample() {
  phase "independent check — not the agent's word for it"
  dim "the run's diff is applied to a clean copy of the sample and the tests are re-run in a fresh container"
  count_tests "$SAMPLE" || die "could not run the sample's tests in a container ($SANDBOX_IMAGE)."
  local before_pass=$T_PASS before_fail=$T_FAIL
  rm -rf "$AFTER"
  cp -R "$SAMPLE" "$AFTER"
  local applied
  if ! applied=$(run_cli apply --to "$AFTER" 2>&1); then
    printf '%s\n' "$applied" | sed 's/^/    /'
    die "the run's diff could not be applied to a clean copy of the sample."
  fi
  case "$applied" in *"nothing to apply"*)
    printf "  before   %s passed, %s failed\n" "$before_pass" "$before_fail"
    die "the run completed but changed no files, so the failing test is still failing." \
        "See what the agent did:  $CLI show" ;;
  esac
  count_tests "$AFTER" || die "could not run the patched sample's tests in a container."
  printf "  before   %s passed, %s failed\n" "$before_pass" "$before_fail"
  if [ "$T_FAIL" = 0 ]; then
    printf "  after    %s passed, %s failed   %s✔ the agent's change fixes the suite%s\n" "$T_PASS" "$T_FAIL" "$FBX_GREEN" "$FBX_RESET"
  else
    printf "  after    %s passed, %s failed   %s✗ still failing%s\n" "$T_PASS" "$T_FAIL" "$FBX_RED" "$FBX_RESET"
  fi
  # A change that makes tests pass by editing the tests proves much less.
  if ! diff -rq "$SAMPLE/test" "$AFTER/test" >/dev/null 2>&1; then
    warn "the diff also changes files under test/ — read it before trusting the green result:  $CLI diff"
  fi
  [ "$T_FAIL" = 0 ]
}

next_steps() {
  phase "your repo, your task"
  cat <<EOF
  The command above is the whole interface. Point it at your work:

    ${FBX_BOLD}$CLI run --repo /path/to/your/repo --task "what you want done"${FBX_RESET}

  Your repo is copied into the sandbox and never modified; the result comes
  back as a diff you inspect ($CLI diff) and take when you want it ($CLI apply).
  If the agent asks for something the policy does not pre-approve, the run
  pauses and asks you — right here in the terminal.

  The stack stays up between runs:
    $CLI status      what is running          $CLI logs    the control plane log
    $CLI down        stop it (your .env and database are kept)
  Dashboard (optional, needs pnpm):  just web   →  http://localhost:3000/app
EOF
}

quickstart() {
  up
  local setup_secs=$((SECONDS - T0))
  local run_t0=$SECONDS
  run_sample
  local run_secs=$((SECONDS - run_t0))
  case "$RUN_RC" in
    0) ;;
    2)
      FBX_EXIT=2 die "the run did not complete — the summary above says why." \
          "The full timeline:        $CLI show" \
          "The control plane's log:  $(show_path "$LOG_FILE")" \
          "Nothing is wrong with the stack itself; fix what the run reports and re-run:  $CLI quickstart" ;;
    *)
      die "the CLI could not finish (exit $RUN_RC) — its message is above." \
          "The stack is still up; check it with:  $CLI status" ;;
  esac
  local verified=1
  verify_sample || verified=0
  if [ "$verified" = 1 ]; then next_steps; fi
  printf "\n  %sstack ready in %ss · run + summary %ss · total %ss%s\n\n" \
    "$FBX_DIM" "$setup_secs" "$run_secs" "$((SECONDS - T0))" "$FBX_RESET"
  [ "$verified" = 1 ] || FBX_EXIT=3 die "the run completed but its change does not make the sample's tests pass." \
      "Look at what it changed:  $CLI diff      and what it did:  $CLI show"
}

# ── status / down / logs ─────────────────────────────────────────────────
status() {
  say "fluidbox local stack"
  [ -f "$ENV_FILE" ] || { warn "not set up yet — run:  $CLI quickstart"; return 0; }
  env_export "$ENV_FILE"
  local bind="${FLUIDBOX_BIND:-0.0.0.0:8787}"
  PORT="${bind##*:}"
  API="${FLUIDBOX_API_URL:-http://127.0.0.1:$PORT}"; API="${API%/}"
  local pid
  pid=$(server_pid)
  if healthy; then
    local ready
    ready=$(curl -s -m 5 "$API/v1/health/ready" 2>/dev/null)
    ok "control plane: up on $API${pid:+ (pid $pid, log $(show_path "$LOG_FILE"))}"
    case "$ready" in
      *'"provider_ok":true'*) ok "sandbox runtime: reachable (docker)" ;;
      *) warn "sandbox runtime: NOT reachable from the control plane — runs will fail at provisioning" ;;
    esac
  else
    warn "control plane: not running — start it with:  $CLI up"
  fi
  if have docker && docker info >/dev/null 2>&1; then
    local line
    line=$("${COMPOSE[@]}" ps --format '{{.Service}}: {{.Status}}' 2>/dev/null | tr '\n' ';' | sed 's/;$//; s/;/ · /g')
    ok "containers: ${line:-none running}"
  else
    warn "docker: not running"
  fi
  case "${LLM_UPSTREAM_URL:-http://127.0.0.1:4000}" in
    https://api.anthropic.com|https://api.anthropic.com/|https://api.openai.com|https://api.openai.com/) ok "Direct provider access from the control plane" ;;
    *) ok "model upstream: ${LLM_UPSTREAM_URL:-http://127.0.0.1:4000} (LiteLLM gateway)" ;;
  esac
  if [ -n "$(env_get "$ENV_FILE" ANTHROPIC_API_KEY)" ]; then ok "model credential: ANTHROPIC_API_KEY is set in .env"; else warn "model credential: ANTHROPIC_API_KEY is not in .env"; fi
  if healthy && [ -x "$CLI_BIN" ]; then
    printf "\n  recent runs:\n"
    run_cli sessions 2>/dev/null | head -5 | sed 's/^/    /'
  fi
  echo
}

down() {
  say "stopping the fluidbox local stack"
  if stop_server; then ok "control plane stopped"; else ok "control plane was not running"; fi
  if have docker && docker info >/dev/null 2>&1; then
    "${COMPOSE[@]}" stop postgres litellm >/dev/null 2>&1 && ok "Postgres (and the gateway, if any) stopped"
  fi
  dim "kept: .env, the database volume (deploy_fluidbox-pgdata), run workspaces under data/"
  dim "start again: $CLI up      wipe the database: just db-reset"
  echo
}

logs() {
  [ -f "$LOG_FILE" ] || die "no control plane log yet — start the stack with:  $CLI up"
  exec tail -n 80 -f "$LOG_FILE"
}

case "${1:-quickstart}" in
  quickstart) quickstart ;;
  up)
    up
    printf "\n  %sstack ready in %ss%s — start a run:  %s run --repo <path> --task \"…\"\n\n" \
      "$FBX_DIM" "$((SECONDS - T0))" "$FBX_RESET" "$CLI"
    ;;
  status) status ;;
  down) down ;;
  logs) logs ;;
  *) die "unknown command: $1" "use: quickstart | up | status | logs | down" ;;
esac
