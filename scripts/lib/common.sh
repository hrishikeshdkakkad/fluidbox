# shellcheck shell=bash
# shellcheck disable=SC2034  # the FBX_* variables are read by the scripts that source this
#
# Shared helpers for the local-stack scripts (quickstart.sh, setup.sh, the
# ./fluidbox launcher). Source it; it defines functions and sets nothing else.
#
# Portability floor: bash 3.2 (what macOS ships as /bin/bash) and the BSD
# userland. No associative arrays, no `mapfile`, no GNU-only flags, and no
# python — a first run should not need an interpreter just to edit a .env file.

if [ -t 1 ] && [ -z "${NO_COLOR:-}" ]; then
  FBX_BOLD=$'\033[1m'; FBX_DIM=$'\033[2m'; FBX_RED=$'\033[1;31m'; FBX_GREEN=$'\033[1;32m'
  FBX_YELLOW=$'\033[1;33m'; FBX_CYAN=$'\033[1;36m'; FBX_RESET=$'\033[0m'
else
  FBX_BOLD=""; FBX_DIM=""; FBX_RED=""; FBX_GREEN=""; FBX_YELLOW=""; FBX_CYAN=""; FBX_RESET=""
fi

say()  { printf "\n%s== %s ==%s\n" "$FBX_CYAN" "$1" "$FBX_RESET"; }
ok()   { printf "  %s✓%s %s\n" "$FBX_GREEN" "$FBX_RESET" "$1"; }
note() { printf "  %s→%s %s\n" "$FBX_GREEN" "$FBX_RESET" "$1"; }
warn() { printf "  %s⚠%s %s\n" "$FBX_YELLOW" "$FBX_RESET" "$1"; }
dim()  { printf "  %s%s%s\n" "$FBX_DIM" "$1" "$FBX_RESET"; }

# die "headline" ["detail line"...] — print and exit 1 (or $FBX_EXIT if set).
die() {
  printf "\n  %s✗ %s%s\n" "$FBX_RED" "$1" "$FBX_RESET"
  shift || true
  for line in "$@"; do printf "    %s\n" "$line"; done
  printf "\n"
  exit "${FBX_EXIT:-1}"
}

have() { command -v "$1" >/dev/null 2>&1; }

# ── .env files ───────────────────────────────────────────────────────────
#
# Read and edit KEY=VALUE files WITHOUT sourcing them: a .env is data, and a
# value containing `$(…)` or a backtick must stay data.

# env_get FILE KEY → the value of the first KEY= line (empty if absent).
env_get() {
  [ -f "$1" ] || return 0
  FBX_K="$2" awk 'index($0, ENVIRON["FBX_K"] "=") == 1 { print substr($0, length(ENVIRON["FBX_K"]) + 2); exit }' "$1"
}

# env_set FILE KEY VALUE → replace the first KEY= line, or append one. The
# value travels through the environment, not `awk -v`, so backslashes in it are
# not interpreted. Rewrites in place (same inode, same mode).
env_set() {
  local file=$1 tmp
  [ -f "$file" ] || : > "$file"
  tmp=$(mktemp "${file}.XXXXXX") || return 1
  FBX_K="$2" FBX_V="$3" awk '
    !done && index($0, ENVIRON["FBX_K"] "=") == 1 { print ENVIRON["FBX_K"] "=" ENVIRON["FBX_V"]; done = 1; next }
    { print }
    END { if (!done) print ENVIRON["FBX_K"] "=" ENVIRON["FBX_V"] }
  ' "$file" > "$tmp" && cat "$tmp" > "$file"
  local rc=$?
  rm -f "$tmp"
  return $rc
}

# env_export FILE → export every KEY=VALUE in FILE that is not ALREADY set in
# the environment (so `export X=…; ./fluidbox up` overrides the file, the same
# precedence `just` and docker compose use). Nothing is evaluated.
env_export() {
  local line key val
  [ -f "$1" ] || return 0
  while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in ''|'#'*) continue ;; esac
    case "$line" in *=*) ;; *) continue ;; esac
    key=${line%%=*}
    val=${line#*=}
    case "$key" in ''|*[!A-Za-z0-9_]*|[0-9]*) continue ;; esac
    case "$val" in
      \"*\") val=${val#\"}; val=${val%\"} ;;
      \'*\') val=${val#\'}; val=${val%\'} ;;
    esac
    # `${!key+set}` is empty only when the variable is UNSET — a variable set
    # to the empty string still wins over the file.
    if [ -z "${!key+set}" ]; then
      export "$key=$val"
    fi
  done < "$1"
}

random_hex() { # BYTES
  if have openssl; then
    openssl rand -hex "$1"
  else
    head -c "$1" /dev/urandom | od -An -tx1 | tr -d ' \n'
  fi
}

# bootstrap_env ROOT → make sure ROOT/.env exists and carries the generated
# local secrets, and that the dashboard's env file agrees with it. Idempotent:
# it fills placeholders and never overwrites a value someone set.
#
# Sets FBX_ENV_CREATED=1 when it created the file (callers may pick different
# first-run defaults for a file they own than for one a person already wrote).
bootstrap_env() {
  local root=$1 env_file="$1/.env" web_env="$1/apps/web/.env.local" current token
  FBX_ENV_CREATED=0
  if [ ! -f "$env_file" ]; then
    ( umask 077; cp "$root/.env.example" "$env_file" )
    FBX_ENV_CREATED=1
    note "created .env from .env.example (gitignored)"
  fi
  chmod 600 "$env_file" 2>/dev/null || true

  fill_secret() { # KEY PLACEHOLDER VALUE
    current=$(env_get "$env_file" "$1")
    if [ -z "$current" ] || [ "$current" = "$2" ]; then
      env_set "$env_file" "$1" "$3"
      note "generated $1"
    fi
  }
  fill_secret FLUIDBOX_ADMIN_TOKEN    "change-me"            "$(random_hex 32)"
  fill_secret FLUIDBOX_CREDENTIAL_KEY ""                     "$(random_hex 32)"
  fill_secret LITELLM_MASTER_KEY      "sk-litellm-change-me" "sk-litellm-$(random_hex 24)"
  # A hand-written .env (one line with a model key, say) has none of the
  # defaults the server needs. Fill the ones with a single right local answer.
  if [ -z "$(env_get "$env_file" DATABASE_URL)" ]; then
    env_set "$env_file" DATABASE_URL "postgres://fluidbox:fluidbox@127.0.0.1:5433/fluidbox"
    note "set DATABASE_URL to the local Postgres container (127.0.0.1:5433)"
  fi
  if [ -z "$(env_get "$env_file" FLUIDBOX_BIND)" ]; then
    env_set "$env_file" FLUIDBOX_BIND "0.0.0.0:8787"
    note "set FLUIDBOX_BIND=0.0.0.0:8787 (sandboxes reach the control plane via host.docker.internal)"
  fi

  # The dashboard proxy injects the admin token server-side; if the two files
  # drift every dashboard request 401s with no explanation.
  token=$(env_get "$env_file" FLUIDBOX_ADMIN_TOKEN)
  if [ -d "$root/apps/web" ]; then
    [ -f "$web_env" ] || ( umask 077; : > "$web_env" )
    [ -n "$(env_get "$web_env" FLUIDBOX_API_URL)" ] || env_set "$web_env" FLUIDBOX_API_URL "http://127.0.0.1:8787"
    if [ "$(env_get "$web_env" FLUIDBOX_ADMIN_TOKEN)" != "$token" ]; then
      env_set "$web_env" FLUIDBOX_ADMIN_TOKEN "$token"
      note "synced FLUIDBOX_ADMIN_TOKEN into apps/web/.env.local (for the optional dashboard)"
    fi
  fi
}

# ── docker ───────────────────────────────────────────────────────────────

# The endpoint the docker CLI is using, as a string for messages. The control
# plane resolves the same thing itself (fluidbox-provider::endpoint), so this
# is for telling a person which daemon is in play — not for exporting.
docker_endpoint_desc() {
  if [ -n "${DOCKER_HOST:-}" ]; then
    printf '%s (from DOCKER_HOST)' "$DOCKER_HOST"
    return
  fi
  local ctx ep
  ctx=$(docker context show 2>/dev/null || echo default)
  ep=$(docker context inspect "$ctx" --format '{{.Endpoints.docker.Host}}' 2>/dev/null || true)
  if [ -n "$ep" ]; then
    printf "%s (docker context '%s')" "$ep" "$ctx"
  else
    printf 'the default socket'
  fi
}

# port_listener PORT → "pid N: <command line>" of whatever listens there (empty
# if free, or if lsof is unavailable). The full command line, because on a
# machine with two checkouts the PATH of the binary is what tells them apart —
# lsof alone truncates it to nine characters.
port_listener() {
  have lsof || return 0
  local pid
  pid=$(lsof -nP -tiTCP:"$1" -sTCP:LISTEN 2>/dev/null | head -1)
  [ -n "$pid" ] || return 0
  printf 'pid %s: %s' "$pid" "$(ps -o command= -p "$pid" 2>/dev/null | cut -c1-120)"
}
