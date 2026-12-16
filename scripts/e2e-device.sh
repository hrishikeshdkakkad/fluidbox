#!/usr/bin/env bash
# Hermetic remote-device E2E (design docs/plans/2026-12-16-remote-device-execution-m0-design.md,
# §7 increment 4; §5 is the behaviour proven here).
#
# Real HTTP, real Postgres, the REAL endpoint client (`fluidbox endpoint run`)
# reading THIS machine — and ZERO sandboxes, ZERO model spend, ZERO keys.
# FLUIDBOX_PROVIDER=null (feature-gated) gives every run a synthetic handle so it
# reaches `running` and stays there; the script then plays the in-sandbox broker
# shim itself: it forges a session token (exactly how the orchestrator mints one)
# and calls `POST /internal/sessions/{id}/tools/call`, the same route the shim
# uses. Everything from the gate down — frozen set, schema, policy, approvals,
# the binding recheck, the execution claim, the ledger, the device plane — is the
# production code path.
#
# SELF-ISOLATED BY CONSTRUCTION (copied from scripts/e2e-queue.sh):
#   * its own database (fluidbox_device_e2e), dropped and recreated per run
#   * its own ports (18795 public / 18796 internal)
#   * its own data dir (mktemp), removed on exit, with every child process killed
#   * the server AND every CLI invocation run from that scratch dir under
#     `env -i`: both binaries call dotenvy::dotenv(), which reads `.env` from the
#     WORKING DIRECTORY — started at the repo root they would read the
#     operator's real settings (and the CLI would talk to the dev stack on :8787).
#     Every CLI call also passes --url/--token explicitly.
#
# The only credentials are throwaway: a dummy LiteLLM key (no model call is
# possible — the null provider starts no agent) and a fresh random
# FLUIDBOX_CREDENTIAL_KEY (connections, and therefore devices, need a sealer).
#
# Phases:
#   P0  inert by default: FLUIDBOX_DEVICES unset ⇒ enrollment 400, device plane 404
#   P1  enrollment: CLI enroll, private identity file, connection + snapshot,
#       hash-at-rest custody, and the enrollment refusals
#   P2  credential confusion: every wrong-token / wrong-plane combination is 401
#   P3  the governed happy path, ledger trail, content boundary, replay adoption
#   P4  every layer can say no (surface, schema, policy, device, human, autonomy)
#   P5  connection failure ⇒ failed_before_send ⇒ re-claim on retry
#   P6  isolation between devices
#   P7  revocation mid-run
#   P8  CLI targeting (`run --bind device=<name>`)
#
# The 40 s "leased but never answered → ambiguous" path is covered by unit tests
# in crates/fluidbox-server/src/devices.rs; set E2E_DEVICE_SLOW=1 to also drive
# it here (adds ~40 s).
# `ok`/`no` always return 0, so `test && ok || no` is a true if/else here.
# shellcheck disable=SC2015
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1
REPO=$PWD

PGBASE=${PGBASE:-postgres://fluidbox:fluidbox@127.0.0.1:5433}
DB=fluidbox_device_e2e
PORT=18795
INTERNAL_PORT=18796
API="http://127.0.0.1:$PORT"
IAPI="http://127.0.0.1:$INTERNAL_PORT"
TOKEN=device-e2e-admin-token
H="authorization: Bearer $TOKEN"
CT='content-type: application/json'

pass=0; fail=0
ok()  { printf "  \033[1;32m✓\033[0m %s\n" "$1"; pass=$((pass+1)); }
no()  { printf "  \033[1;31m✗\033[0m %s\n" "$1"; fail=$((fail+1)); }
say() { printf "\n\033[1;36m== %s ==\033[0m\n" "$1"; }

j() { python3 -c "import sys,json;d=json.load(sys.stdin);print(d$1)" 2>/dev/null; }
q() { psql "$PGBASE/$DB" -tAc "$1" 2>/dev/null | sed 's/^[[:space:]]*//;s/[[:space:]]*$//'; }

T0=$(date +%s)
DATA_DIR=$(mktemp -d "${TMPDIR:-/tmp}/fbx-device-e2e.XXXXXX")
DATA_DIR=$(cd "$DATA_DIR" && pwd -P)
CLI_HOME="$DATA_DIR/home"; mkdir -p "$CLI_HOME"
B="$DATA_DIR/body.json"
SRV_BIN="$REPO/target/debug/fluidbox-server"
CLI_BIN="$REPO/target/debug/fluidbox"
CRED_KEY=$(openssl rand -hex 32)
SRV=""
EP_A=""
BGPIDS=()

# shellcheck disable=SC2329  # invoked by the EXIT trap
cleanup() {
  for p in "$EP_A" "${BGPIDS[@]:-}"; do
    [ -n "$p" ] && kill "$p" 2>/dev/null
  done
  [ -n "$SRV" ] && kill "$SRV" 2>/dev/null
  wait 2>/dev/null
  if [ "${E2E_DEVICE_KEEP:-}" = 1 ]; then echo "kept $DATA_DIR"; else rm -rf "$DATA_DIR"; fi
}
trap cleanup EXIT

reset_db() {
  psql "$PGBASE/postgres" -c "drop database if exists $DB with (force)" >/dev/null 2>&1 \
    || { echo "cannot reach Postgres at $PGBASE — start it with: docker compose -f deploy/docker-compose.dev.yml up -d postgres"; return 1; }
  psql "$PGBASE/postgres" -c "create database $DB" >/dev/null
}

start_server() { # extra "K=V" env assignments
  [ -n "$SRV" ] && { kill "$SRV" 2>/dev/null; wait "$SRV" 2>/dev/null; SRV=""; }
  (
    cd "$DATA_DIR" || exit 1
    exec env -i \
      PATH="$PATH" HOME="$CLI_HOME" \
      DATABASE_URL="$PGBASE/$DB" \
      FLUIDBOX_BIND="127.0.0.1:$PORT" \
      FLUIDBOX_INTERNAL_BIND="127.0.0.1:$INTERNAL_PORT" \
      FLUIDBOX_PUBLIC_URL="$API" \
      FLUIDBOX_ADMIN_TOKEN="$TOKEN" \
      FLUIDBOX_PROVIDER=null \
      FLUIDBOX_DATA_DIR="$DATA_DIR" \
      FLUIDBOX_CREDENTIAL_KEY="$CRED_KEY" \
      LITELLM_MASTER_KEY=device-e2e-unused-no-model-call-is-possible \
      "$@" \
      "$SRV_BIN"
  ) >>"$DATA_DIR/server.log" 2>&1 &
  SRV=$!
  for _ in $(seq 1 60); do
    curl -fsS -m 2 "$API/v1/health" >/dev/null 2>&1 && return 0
    kill -0 "$SRV" 2>/dev/null || { echo "server died:"; tail -20 "$DATA_DIR/server.log"; return 1; }
    sleep 0.5
  done
  echo "server never became healthy:"; tail -20 "$DATA_DIR/server.log"; return 1
}

# The CLI, hermetically: scratch cwd (no .env to find), empty environment,
# explicit --url/--token. Extra args are the subcommand.
cli() {
  ( cd "$DATA_DIR" && exec env -i PATH="$PATH" HOME="$CLI_HOME" \
      "$CLI_BIN" --url "$API" --token "$TOKEN" "$@" )
}

# Start the REAL endpoint for an identity file; sets the named PID variable.
# stdout = one audit line per operation; stderr = diagnostics.
start_endpoint() { # config-path log-prefix [extra run args...]
  local cfg=$1 log=$2; shift 2
  ( cd "$DATA_DIR" && exec env -i PATH="$PATH" HOME="$CLI_HOME" \
      "$CLI_BIN" endpoint run --config "$cfg" "$@" ) >>"$log.out" 2>>"$log.err" &
  EP_A=$!
  # It prints "serving …" before its first poll; wait for that, then a beat so
  # the first poll is parked server-side.
  for _ in $(seq 1 40); do
    grep -q "^serving" "$log.err" 2>/dev/null && { sleep 0.5; return 0; }
    kill -0 "$EP_A" 2>/dev/null || return 1
    sleep 0.25
  done
  return 1
}
stop_endpoint() {
  [ -n "$EP_A" ] && { kill "$EP_A" 2>/dev/null; wait "$EP_A" 2>/dev/null; EP_A=""; }
}
audits() { sleep 0.3; cat "$DATA_DIR/ep-a.out" 2>/dev/null | grep -c 'verdict='; }

# HTTP helpers: status code on stdout, body in $B.
get()  { curl -s -o "$B" -w '%{http_code}' -H "$H" "$API/v1$1"; }
post() { curl -s -o "$B" -w '%{http_code}' -X POST -H "$H" -H "$CT" -d "$2" "$API/v1$1"; }
poll_as() { # bearer device-id body → code
  curl -s -o "$B" -w '%{http_code}' -m 5 -X POST -H "authorization: Bearer $1" -H "$CT" \
    -d "$3" "$API/v1/devices/$2/poll"
}
POLL_BODY='{"protocol":1,"client_version":"e2e","platform":"e2e","capabilities":["get_system_info","get_health","get_disk_usage"]}'

# Play the broker shim: one /tools/call on the INTERNAL listener. Body → $2 file.
call() { # sid out-file tool_call_id tool input-json [max-secs]
  curl -s -o "$2" -w '%{http_code}' -m "${6:-60}" -X POST \
    -H "authorization: Bearer $(stok "$1")" -H "$CT" \
    -d "{\"tool_call_id\":\"$3\",\"tool\":\"$4\",\"input\":$5}" \
    "$IAPI/internal/sessions/$1/tools/call"
}

# Forge a session token exactly how the orchestrator mints one (kind 'session',
# sha256 at rest, audience defaulting to 'all'). The plaintext never prints.
stok() { cat "$DATA_DIR/tok-$1" 2>/dev/null; }
forge_token() { # sid
  local tok sha tid
  tok="fbx_sess_$(openssl rand -hex 32)"
  sha=$(printf '%s' "$tok" | openssl dgst -sha256 | awk '{print $NF}')
  tid=$(q "select tenant_id from sessions where id='$1'")
  psql "$PGBASE/$DB" -q >/dev/null 2>&1 <<SQL
begin;
set local fluidbox.bypass = 'system_worker';
insert into api_tokens (id, tenant_id, kind, session_id, token_sha256, expires_at)
values (gen_random_uuid(), '$tid', 'session', '$1', '$sha', now() + interval '2 hours');
commit;
SQL
  ( umask 077; printf '%s' "$tok" >"$DATA_DIR/tok-$1" )
}

await_status() { # sid regex secs
  local deadline=$(( $(date +%s) + $3 )) s
  while [ "$(date +%s)" -lt "$deadline" ]; do
    s=$(q "select status from sessions where id='$1'")
    [[ "$s" =~ $2 ]] && { echo "$s"; return 0; }
    sleep 0.3
  done
  q "select status from sessions where id='$1'"; return 1
}

# Create a run; echo the session id (empty on failure, body in $B).
new_run() { # agent autonomous(true|false) bindings-json-or-empty
  local bind=""
  [ -n "${3:-}" ] && bind=",\"bindings\":$3"
  curl -s -o "$B" -X POST -H "$H" -H "$CT" \
    -d "{\"agent\":\"$1\",\"task\":\"device e2e\",\"repo\":{\"kind\":\"none\"},\"autonomous\":$2$bind}" \
    "$API/v1/sessions"
  j "['session']['id']" < "$B"
}
# A run that is live and callable: created, running, with a forged tool token.
live_run() { # agent autonomous bindings → sid
  local sid
  sid=$(new_run "$1" "$2" "$3")
  [ -n "$sid" ] || { echo ""; return 1; }
  await_status "$sid" '^running$' 30 >/dev/null || { echo ""; return 1; }
  forge_token "$sid"
  echo "$sid"
}

# The ledger for one tool_call_id: "type|field…" lines in seq order.
ledger() { # sid tool_call_id
  q "select type || '|' || coalesce(payload->'data'->>'verdict','') || '|' || coalesce(payload->'data'->>'source','')
       || '|' || coalesce(payload->'data'->>'ok','') || '|' || coalesce(payload->'data'->>'server','')
       || '|' || coalesce(payload->'data'->>'outcome','')
     from events where session_id='$1' and payload->'data'->>'tool_call_id'='$2' order by seq"
}
decision_source() { # sid tool_call_id
  q "select payload->'data'->>'source' from events where session_id='$1' and type='tool.decision'
       and payload->'data'->>'tool_call_id'='$2' order by seq desc limit 1"
}
claim_state() { q "select state from tool_execution_claims where session_id='$1' and tool_call_id='$2'"; }
res() { python3 -c "import sys,json;d=json.load(open('$1'));print(d$2)" 2>/dev/null; }

if [ "$(uname)" = Darwin ]; then
  HOST_CORES=$(sysctl -n hw.logicalcpu); HOST_MEM=$(sysctl -n hw.memsize)
  file_mode() { stat -f %Lp "$1"; }
else
  HOST_CORES=$(nproc); HOST_MEM=""
  file_mode() { stat -c %a "$1"; }
fi

# ── setup ─────────────────────────────────────────────────────────────────────
say "setup"
for p in $PORT $INTERNAL_PORT; do
  if lsof -nP -iTCP:"$p" -sTCP:LISTEN >/dev/null 2>&1; then
    no "port $p is already in use — refusing to run against someone else's listener"; exit 1
  fi
done
ok "ports $PORT/$INTERNAL_PORT are free"
reset_db || exit 1
ok "throwaway database $DB created"
cargo build -q -p fluidbox-server --features test-provider || { no "server build"; exit 1; }
cargo build -q -p fluidbox-cli || { no "cli build"; exit 1; }
ok "server (test-provider) and CLI built"

# ── P0 ────────────────────────────────────────────────────────────────────────
say "P0 — inert by default: FLUIDBOX_DEVICES unset"
start_server || exit 1
CODE=$(post /connections '{"provider":"device","display_name":"e2e-should-not-enroll"}')
[ "$CODE" = 400 ] && grep -q FLUIDBOX_DEVICES "$B" \
  && ok "enrolling answers 400 naming the flag" || no "enroll with the flag off → $CODE: $(cat "$B")"
CODE=$(poll_as "fbx_dev_$(openssl rand -hex 32)" "$(uuidgen | tr '[:upper:]' '[:lower:]')" "$POLL_BODY")
[ "$CODE" = 404 ] && ok "POST /v1/devices/<uuid>/poll answers 404 (the plane does not exist)" \
  || no "poll with the flag off → $CODE"
[ "$(q "select count(*) from integration_connections where provider='device'")" = 0 ] \
  && ok "no device row was written" || no "a device row exists with the flag off"
start_server FLUIDBOX_DEVICES=1 || exit 1
grep -q "device endpoints enabled" "$DATA_DIR/server.log" \
  && ok "restarted with FLUIDBOX_DEVICES=1 (boot announces it)" || no "boot did not announce devices"

# ── P1 ────────────────────────────────────────────────────────────────────────
say "P1 — enrollment"
NAME_A=e2e-dev-a; NAME_B=e2e-dev-b
CFG_A="$DATA_DIR/ep-a.json"; CFG_B="$DATA_DIR/ep-b.json"
cli endpoint enroll --name "$NAME_A" --config "$CFG_A" >"$DATA_DIR/enroll-a.out" 2>&1
RC=$?
[ "$RC" = 0 ] && ok "CLI enroll exits 0" || no "CLI enroll exit $RC: $(cat "$DATA_DIR/enroll-a.out")"
grep -q fbx_dev_ "$DATA_DIR/enroll-a.out" \
  && no "enroll output contains a device token!" || ok "enroll output does not contain fbx_dev_"
[ "$(file_mode "$CFG_A")" = 600 ] && ok "identity file mode is 600" || no "identity file mode $(file_mode "$CFG_A")"
TOK_A=$(res "$CFG_A" "['token']"); DEV_A=$(res "$CFG_A" "['device_id']")
[[ "$TOK_A" == fbx_dev_* ]] && ok "identity file holds a fbx_dev_ token" || no "identity file has no device token"

CODE=$(get /connections)
python3 - "$B" "$DEV_A" <<'PY' && ok "GET /v1/connections lists A as provider=device, status=active" || no "A not listed as an active device: $(cat "$B")"
import sys, json
d = json.load(open(sys.argv[1]))
m = [c for c in d.get("connections", []) if c.get("id") == sys.argv[2]]
sys.exit(0 if m and m[0]["provider"] == "device" and m[0]["status"] == "active" else 1)
PY
CODE=$(get "/connections/$DEV_A/tools")
TOOLS=$(python3 -c "import sys,json;print(','.join(sorted(t['name'] for t in json.load(open('$B'))['snapshot']['tools'])))" 2>/dev/null)
[ "$CODE" = 200 ] && [ "$TOOLS" = "get_disk_usage,get_health,get_system_info" ] \
  && ok "GET /v1/connections/{id}/tools lists exactly the three tools" || no "tools → $CODE: $TOOLS"

SHA_A=$(printf '%s' "$TOK_A" | openssl dgst -sha256 | awk '{print $NF}')
CLEAR=$(q "select credential_sealed is not null
             and position(convert_to('$TOK_A','UTF8') in credential_sealed) = 0
             and position(convert_to('$SHA_A','UTF8') in credential_sealed) = 0
             and position(decode('$SHA_A','hex') in credential_sealed) = 0
           from integration_connections where id='$DEV_A'")
[ "$CLEAR" = t ] && ok "stored credential holds neither the token nor its sha256 in the clear" \
  || no "credential custody check: '$CLEAR'"

CODE=$(post /connections "{\"provider\":\"device\",\"display_name\":\"$NAME_A\"}")
[ "$CODE" = 409 ] && ok "a second enroll with the same name → 409" || no "duplicate name → $CODE"
CODE=$(post /connections '{"provider":"device","display_name":"e2e-personal","owner":"personal"}')
[ "$CODE" = 400 ] && ok "\"owner\":\"personal\" → 400" || no "personal device → $CODE"
CODE=$(post /connections '{"provider":"device","display_name":"e2e-bad-cap","capabilities":["run_shell"]}')
[ "$CODE" = 400 ] && ok "an unknown capability → 400" || no "unknown capability → $CODE"
CODE=$(post "/connections/$DEV_A/tools/refresh" '{}')
[ "$CODE" = 400 ] && ok "POST /v1/connections/{id}/tools/refresh → 400 (surface fixed at enrollment)" \
  || no "refresh → $CODE"

cli endpoint enroll --name "$NAME_B" --config "$CFG_B" >"$DATA_DIR/enroll-b.out" 2>&1 \
  && ok "device B enrolled" || no "enroll B: $(cat "$DATA_DIR/enroll-b.out")"
TOK_B=$(res "$CFG_B" "['token']"); DEV_B=$(res "$CFG_B" "['device_id']")

# ── P2 ────────────────────────────────────────────────────────────────────────
say "P2 — credential confusion"
CODE=$(curl -s -o "$B" -w '%{http_code}' -H "authorization: Bearer $TOK_A" "$API/v1/sessions")
[ "$CODE" = 401 ] && ok "a device token on GET /v1/sessions → 401" || no "device token on /v1 → $CODE"
CODE=$(poll_as "$TOKEN" "$DEV_A" "$POLL_BODY")
[ "$CODE" = 401 ] && ok "the admin token on the poll route → 401" || no "admin token on poll → $CODE"
CODE=$(poll_as "$TOK_A" "$DEV_B" "$POLL_BODY")
[ "$CODE" = 401 ] && ok "device A's token on device B's poll path → 401" || no "A on B → $CODE"
CODE=$(poll_as "fbx_dev_$(openssl rand -hex 32)" "$DEV_A" "$POLL_BODY")
[ "$CODE" = 401 ] && ok "a garbage fbx_dev_ bearer → 401" || no "garbage dev bearer → $CODE"
CODE=$(poll_as "not-a-token" "$DEV_A" "$POLL_BODY")
[ "$CODE" = 401 ] && ok "a garbage non-device bearer → 401" || no "garbage bearer → $CODE"
CODE=$(poll_as "$TOK_B" "$DEV_B" '{"protocol":99,"client_version":"e2e","platform":"e2e","capabilities":[]}')
[ "$CODE" = 400 ] && ok "a poll with a wrong protocol → 400" || no "wrong protocol → $CODE"
# (A forged SESSION token on the poll route is checked in P3, once a run exists.)

# ── fixtures: policies + agents ───────────────────────────────────────────────
policy() { # name yaml-body
  local py
  py=$(python3 -c 'import json,sys;print(json.dumps(sys.stdin.read()))' <<<"$2")
  post /policies "{\"name\":\"$1\",\"yaml\":$py}"
}
REQ='[{"slot":"device","connector":{"url":"fluidbox://device","slug":"device"},"required_tools":["get_system_info","get_health","get_disk_usage"],"binding_mode":"organization"}]'
agent() { post /agents "{\"name\":\"$1\",\"policy\":\"$2\",\"connection_requirements\":$REQ}"; }

C1=$(policy dev-allow "name: dev-allow
defaults:
  tool_action: deny
autonomy:
  permitted: true
  on_approval_rule: deny
tools:
  - match: [\"mcp__device__*\"]
    action: allow")
C2=$(policy dev-deny-health "name: dev-deny-health
defaults:
  tool_action: deny
autonomy:
  permitted: true
  on_approval_rule: deny
tools:
  - match: [\"mcp__device__get_health\"]
    action: deny
    risk: e2e denies health
  - match: [\"mcp__device__*\"]
    action: allow")
C3=$(agent dev-allow dev-allow); C4=$(agent dev-deny dev-deny-health); C5=$(agent dev-default default)
[ "$C1$C2$C3$C4$C5" = 200200200200200 ] \
  && ok "fixtures: policies dev-allow / dev-deny-health, agents dev-allow / dev-deny / dev-default (seed policy)" \
  || { no "fixtures: $C1 $C2 $C3 $C4 $C5: $(cat "$B")"; exit 1; }

# ── P3 ────────────────────────────────────────────────────────────────────────
say "P3 — the governed happy path"
start_endpoint "$CFG_A" "$DATA_DIR/ep-a" --disable get_disk_usage \
  && ok "device A's endpoint is serving (get_disk_usage disabled locally)" \
  || { no "endpoint A did not start: $(cat "$DATA_DIR/ep-a.err")"; exit 1; }
S1=$(live_run dev-allow true "{\"device\":\"$DEV_A\"}")
[ -n "$S1" ] && ok "autonomous run bound to A is running" || { no "run S1: $(cat "$B")"; exit 1; }

CODE=$(poll_as "$(stok "$S1")" "$DEV_A" "$POLL_BODY")
[ "$CODE" = 401 ] && ok "(P2) a forged SESSION token on the poll route → 401" || no "session token on poll → $CODE"

N0=$(audits)
R="$DATA_DIR/c1.json"
CODE=$(call "$S1" "$R" c1 mcp__device__get_system_info '{}')
[ "$CODE" = 200 ] && [ "$(res "$R" "['ok']")" = True ] && [ "$(res "$R" "['result']['is_error']")" = False ] \
  && ok "get_system_info → ok:true, not an error" || no "get_system_info → $CODE: $(cat "$R")"
SC="['result']['structured_content']"
[ "$(res "$R" "${SC}['cpu_cores']")" = "$HOST_CORES" ] \
  && ok "cpu_cores = $HOST_CORES (this machine)" || no "cpu_cores $(res "$R" "${SC}['cpu_cores']") ≠ $HOST_CORES"
if [ -n "$HOST_MEM" ]; then
  [ "$(res "$R" "${SC}['total_memory_bytes']")" = "$HOST_MEM" ] \
    && ok "total_memory_bytes = hw.memsize ($HOST_MEM)" || no "memory $(res "$R" "${SC}['total_memory_bytes']") ≠ $HOST_MEM"
else
  [ "$(res "$R" "${SC}['total_memory_bytes'] > 0")" = True ] && ok "total_memory_bytes > 0" || no "memory not > 0"
fi
HOSTNAME_SEEN=$(res "$R" "${SC}['hostname']"); OSN=$(res "$R" "${SC}['os_name']")
[ -n "$HOSTNAME_SEEN" ] && [ -n "$OSN" ] && ok "hostname and os_name are non-empty" || no "hostname='$HOSTNAME_SEEN' os='$OSN'"
N1=$(audits)
[ "$N1" = $((N0+1)) ] && ok "the endpoint logged exactly one audit line" || no "audit lines $N0 → $N1"

R2="$DATA_DIR/c2.json"
CODE=$(call "$S1" "$R2" c2 mcp__device__get_health '{}')
[ "$(res "$R2" "['ok']")" = True ] && [ "$(res "$R2" "['result']['structured_content']['memory']['total_bytes'] > 0")" = True ] \
  && ok "get_health → ok, memory.total_bytes > 0" || no "get_health → $CODE: $(cat "$R2")"

L=$(ledger "$S1" c1)
TYPES=$(echo "$L" | cut -d'|' -f1 | tr '\n' ' ' | sed 's/ $//')
[ "$TYPES" = "tool.requested tool.decision tool.brokered" ] \
  && ok "ledger for c1, in order: $TYPES" || no "ledger for c1: $TYPES"
echo "$L" | grep -q '^tool.decision|allow|' && ok "tool.decision is allow" || no "decision: $(echo "$L" | grep decision)"
echo "$L" | grep -q '^tool.brokered|||true|device|succeeded$' \
  && ok "tool.brokered ok=true, server=device, outcome=succeeded" || no "brokered: $(echo "$L" | grep brokered)"
[ "$(q "select (payload->'data'->>'binding_id') is not null and (payload->'data'->>'result_digest') is not null
        from events where session_id='$S1' and type='tool.brokered' and payload->'data'->>'tool_call_id'='c1'")" = t ] \
  && ok "tool.brokered carries a binding_id and a result_digest" || no "binding_id/result_digest missing"
HN_HITS=$(q "select count(*) from events where session_id='$S1' and strpos(payload::text, \$\$$HOSTNAME_SEEN\$\$) > 0")
TK_HITS=$(q "select count(*) from events where strpos(payload::text, '$TOK_A') > 0 or strpos(payload::text, 'fbx_dev_') > 0")
[ "$HN_HITS" = 0 ] && [ "$TK_HITS" = 0 ] \
  && ok "content boundary: the events table holds neither the hostname nor the device token" \
  || no "content boundary breached: hostname hits=$HN_HITS token hits=$TK_HITS"

R3="$DATA_DIR/c1-replay.json"
call "$S1" "$R3" c1 mcp__device__get_system_info '{}' >/dev/null
[ "$(res "$R" "['result']")" = "$(res "$R3" "['result']")" ] && [ -n "$(res "$R3" "['result']")" ] \
  && ok "REPLAY: same tool_call_id + input → the same answer" || no "replay differs: $(cat "$R3")"
N2=$(audits)
[ "$N2" = $((N1+1)) ] && ok "…adopted from the claim: the endpoint did not execute it again" \
  || no "audit lines after replay: $N2 (expected $((N1+1)), c2 only)"

R4="$DATA_DIR/c1-diff.json"
call "$S1" "$R4" c1 mcp__device__get_system_info '{"x":1}' >/dev/null
[ "$(res "$R4" "['ok']")" = False ] && [ "$(res "$R4" "['denied']")" = True ] \
  && ok "same tool_call_id with a DIFFERENT input → denied" || no "reused id → $(cat "$R4")"
[ "$(decision_source "$S1" c1)" = protocol_violation ] \
  && ok "…ledgered source=protocol_violation" || no "source: $(decision_source "$S1" c1)"
[ "$(audits)" = "$N2" ] && ok "…and the device saw nothing" || no "the device executed a protocol violation"

# ── P4 ────────────────────────────────────────────────────────────────────────
say "P4 — every layer can say no"
N=$(audits)
R="$DATA_DIR/p4.json"
call "$S1" "$R" d1 mcp__device__run_shell '{}' >/dev/null
[ "$(res "$R" "['denied']")" = True ] && [ "$(decision_source "$S1" d1)" = capability ] \
  && ok "not in the frozen surface: run_shell → denied, source=capability" || no "run_shell → $(cat "$R") src=$(decision_source "$S1" d1)"
call "$S1" "$R" d2 mcp__device__get_health '{"cmd":"id"}' >/dev/null
[ "$(res "$R" "['denied']")" = True ] && [ "$(decision_source "$S1" d2)" = schema ] \
  && ok "schema: get_health {\"cmd\":\"id\"} → denied, source=schema" || no "schema → $(cat "$R") src=$(decision_source "$S1" d2)"

S2=$(live_run dev-deny true "{\"device\":\"$DEV_A\"}")
[ -n "$S2" ] || no "deny-policy run: $(cat "$B")"
call "$S2" "$R" d3 mcp__device__get_health '{}' >/dev/null
[ "$(res "$R" "['denied']")" = True ] && [ "$(decision_source "$S2" d3)" = policy ] \
  && ok "policy: an agent whose policy denies get_health → denied, source=policy" || no "policy → $(cat "$R") src=$(decision_source "$S2" d3)"
[ "$(audits)" = "$N" ] && ok "…the device saw none of the three" || no "audit lines $N → $(audits)"

call "$S1" "$R" d4 mcp__device__get_disk_usage '{}' >/dev/null
[ "$(res "$R" "['ok']")" = True ] && [ "$(res "$R" "['result']['is_error']")" = True ] \
  && res "$R" "['result']['content'][0]['text']" | grep -q "has not enabled" \
  && ok "the device itself: get_disk_usage (allowed centrally, disabled locally) → an error RESULT" \
  || no "local disable → $(cat "$R")"
[ "$(claim_state "$S1" d4)" = failed_upstream ] && ok "…claim state failed_upstream (terminal)" || no "claim: $(claim_state "$S1" d4)"
grep -q 'tool=get_disk_usage verdict=refused:capability_disabled' "$DATA_DIR/ep-a.out" \
  && ok "…endpoint log shows refused:capability_disabled" || no "no refusal in the endpoint log"

S3=$(live_run dev-default false "{\"device\":\"$DEV_A\"}")
[ -n "$S3" ] || no "supervised run: $(cat "$B")"
N=$(audits)
RA="$DATA_DIR/approve.json"
( call "$S3" "$RA" h1 mcp__device__get_health '{}' 120 >/dev/null ) & APID=$!; BGPIDS+=("$APID")
AID=""
for _ in $(seq 1 40); do
  AID=$(curl -s -H "$H" "$API/v1/approvals" | python3 -c "import sys,json
a=[x for x in json.load(sys.stdin).get('approvals',[]) if x.get('session_id')=='$S3']
print(a[0]['id'] if a else '')" 2>/dev/null)
  [ -n "$AID" ] && break; sleep 0.25
done
kill -0 "$APID" 2>/dev/null && [ -n "$AID" ] \
  && ok "human approval: the call blocks and an approval appears in GET /v1/approvals" || no "no pending approval (aid='$AID')"
[ "$(audits)" = "$N" ] && ok "…the device saw nothing while it waited" || no "the device ran before approval"
CODE=$(post "/approvals/$AID/decision" '{"decision":"approved_once"}')
[ "$CODE" = 200 ] && ok "approved" || no "approve → $CODE: $(cat "$B")"
wait "$APID"
[ "$(res "$RA" "['ok']")" = True ] && [ "$(res "$RA" "['result']['structured_content']['memory']['total_bytes'] > 0")" = True ] \
  && ok "…the blocked call returned the device's real result" || no "post-approval → $(cat "$RA")"

S4=$(live_run dev-default true "{\"device\":\"$DEV_A\"}")
N=$(audits)
call "$S4" "$R" h2 mcp__device__get_health '{}' >/dev/null
[ "$(res "$R" "['denied']")" = True ] && [ "$(decision_source "$S4" h2)" = autonomy_rewrite ] \
  && ok "the same agent AUTONOMOUS → denied, source=autonomy_rewrite" || no "autonomous → $(cat "$R") src=$(decision_source "$S4" h2)"
[ "$(audits)" = "$N" ] && ok "…without reaching the device" || no "the device ran an autonomy-denied call"

# ── P5 ────────────────────────────────────────────────────────────────────────
say "P5 — connection failure"
stop_endpoint
R="$DATA_DIR/off.json"
t=$(date +%s)
call "$S1" "$R" off1 mcp__device__get_system_info '{}' >/dev/null
dt=$(( $(date +%s) - t ))
[ "$(res "$R" "['ok']")" = False ] && res "$R" "['error']" | grep -q "not connected" && [ "$dt" -le 15 ] \
  && ok "endpoint stopped: a call returns ok:false \"not connected\" in ${dt}s" || no "offline call (${dt}s) → $(cat "$R")"
[ "$(claim_state "$S1" off1)" = failed_before_send ] && ok "…claim row is failed_before_send" \
  || no "claim: $(claim_state "$S1" off1)"
start_endpoint "$CFG_A" "$DATA_DIR/ep-a" --disable get_disk_usage || no "endpoint A did not restart"
call "$S1" "$R" off1 mcp__device__get_system_info '{}' >/dev/null
[ "$(res "$R" "['ok']")" = True ] && [ "$(res "$R" "['result']['is_error']")" = False ] \
  && ok "restarted: retrying the SAME tool_call_id + input now succeeds" || no "retry → $(cat "$R")"
[ "$(q "select state || ':' || attempt from tool_execution_claims where session_id='$S1' and tool_call_id='off1'")" = succeeded:2 ] \
  && ok "…the claim was re-claimed: state succeeded, attempt 2" \
  || no "claim row: $(q "select state || ':' || attempt from tool_execution_claims where session_id='$S1' and tool_call_id='off1'")"

if [ "${E2E_DEVICE_SLOW:-}" = 1 ]; then
  stop_endpoint
  R="$DATA_DIR/amb.json"
  ( call "$S1" "$R" amb1 mcp__device__get_system_info '{}' 90 >/dev/null ) & P=$!; BGPIDS+=("$P")
  sleep 1
  CODE=$(poll_as "$TOK_A" "$DEV_A" "$POLL_BODY")   # lease it, never answer
  wait "$P"
  [ "$CODE" = 200 ] && [ "$(claim_state "$S1" amb1)" = ambiguous ] && res "$R" "['error']" | grep -q ambiguous \
    && ok "(slow) leased but never answered → ambiguous" || no "(slow) ambiguous: $CODE $(claim_state "$S1" amb1) $(cat "$R")"
  start_endpoint "$CFG_A" "$DATA_DIR/ep-a" --disable get_disk_usage || no "endpoint A did not restart"
fi

# ── P6 ────────────────────────────────────────────────────────────────────────
say "P6 — isolation between devices"
BEFORE=$(q "select count(*) from sessions")
SX=$(new_run dev-allow true "")
[ -z "$SX" ] && [ "$(q "select count(*) from sessions")" = "$BEFORE" ] \
  && ok "two active devices, no explicit binding → creation fails before any session exists ($(head -c 160 "$B"))" \
  || no "an unbound run was created ($SX): $(cat "$B")"

BP="$DATA_DIR/b-poll.code"
( curl -s -o "$DATA_DIR/b-poll.json" -w '%{http_code}' -m 6 -X POST -H "authorization: Bearer $TOK_B" \
    -H "$CT" -d "$POLL_BODY" "$API/v1/devices/$DEV_B/poll" >"$BP" ) & P=$!; BGPIDS+=("$P")
sleep 0.5
R="$DATA_DIR/iso.json"
call "$S1" "$R" iso1 mcp__device__get_system_info '{}' >/dev/null
wait "$P"
[ "$(res "$R" "['ok']")" = True ] && ok "a call on the A-bound run succeeded (A's endpoint answered)" || no "iso call → $(cat "$R")"
case "$(cat "$BP")" in
  204|000) ok "fake device B polling its own route never received it (B's poll: $(cat "$BP"))";;
  *) no "B's poll answered $(cat "$BP"): $(cat "$DATA_DIR/b-poll.json")";;
esac

stop_endpoint
RX="$DATA_DIR/x.json"
( call "$S1" "$RX" x1 mcp__device__get_health '{}' 60 >/dev/null ) & P=$!; BGPIDS+=("$P")
sleep 0.5
CODE=$(poll_as "$TOK_A" "$DEV_A" "$POLL_BODY")
OP=$(res "$B" "['operation']['operation_id']")
[ "$CODE" = 200 ] && [ -n "$OP" ] && ok "a fake device A (curl) leased the real operation" || no "fake-A lease → $CODE $(cat "$B")"
FORGED="{\"operation_id\":\"$OP\",\"ok\":true,\"output\":{\"answered_by\":\"e2e-fake-a\"}}"
CODE=$(curl -s -o "$B" -w '%{http_code}' -X POST -H "authorization: Bearer $TOK_B" -H "$CT" -d "$FORGED" \
  "$API/v1/devices/$DEV_B/operations/$OP/result")
[ "$CODE" = 404 ] && ok "answering it as device B (B's route + token) → 404" || no "B answering A's op → $CODE"
CODE=$(curl -s -o "$B" -w '%{http_code}' -X POST -H "authorization: Bearer $TOK_A" -H "$CT" -d "$FORGED" \
  "$API/v1/devices/$DEV_A/operations/$OP/result")
[ "$CODE" = 200 ] && ok "answering it as A → 200" || no "A answering → $CODE $(cat "$B")"
wait "$P"
[ "$(res "$RX" "['result']['structured_content']['answered_by']")" = e2e-fake-a ] \
  && ok "…and the blocked /tools/call returned exactly that payload" || no "blocked call → $(cat "$RX")"

# ── P7 ────────────────────────────────────────────────────────────────────────
say "P7 — revocation"
start_endpoint "$CFG_A" "$DATA_DIR/ep-a" --disable get_disk_usage || no "endpoint A did not restart"
REVPID=$EP_A
sleep 1   # let it park in a poll
CODE=$(post "/connections/$DEV_A/revoke" '{}')
[ "$CODE" = 200 ] && ok "POST /v1/connections/{A}/revoke → 200" || no "revoke → $CODE: $(cat "$B")"
EXITED=""; t=$(date +%s)
for _ in $(seq 1 40); do kill -0 "$REVPID" 2>/dev/null || { EXITED=1; break; }; sleep 0.25; done
dt=$(( $(date +%s) - t ))
if [ -n "$EXITED" ]; then wait "$REVPID"; RC=$?; else RC=running; fi
EP_A=""
[ "$RC" = 3 ] && ok "A's running endpoint (parked in a poll) exited with code 3 after ${dt}s" \
  || { no "endpoint after revoke: $RC"; tail -3 "$DATA_DIR/ep-a.err"; kill "$REVPID" 2>/dev/null; }
R="$DATA_DIR/rev.json"
call "$S1" "$R" rev1 mcp__device__get_health '{}' >/dev/null
[ "$(res "$R" "['denied']")" = True ] && [ "$(decision_source "$S1" rev1)" = binding ] \
  && ok "a new call on the still-running A-bound run → denied, source=binding" || no "post-revoke → $(cat "$R") src=$(decision_source "$S1" rev1)"
[ "$(q "select count(*) from tool_execution_claims where session_id='$S1' and tool_call_id='rev1'")" = 0 ] \
  && ok "…and no operation was claimed or queued" || no "a claim exists for a revoked device"
BEFORE=$(q "select count(*) from sessions")
SR=$(new_run dev-allow true "{\"device\":\"$DEV_A\"}")
[ -z "$SR" ] && [ "$(q "select count(*) from sessions")" = "$BEFORE" ] \
  && ok "a NEW run bound to A fails at creation ($(head -c 160 "$B"))" || no "a run bound to a revoked device was created: $SR"

# ── P8 ────────────────────────────────────────────────────────────────────────
say "P8 — CLI targeting"
cli run --agent dev-allow --task "device e2e via cli" --no-repo --bind "device=$NAME_B" --detach \
  >"$DATA_DIR/cli-run.out" 2>&1
RC=$?
SC8=$(sed -n 's/^▶ session \([0-9a-f-]\{36\}\).*/\1/p' "$DATA_DIR/cli-run.out" | head -1)
[ "$RC" = 0 ] && [ -n "$SC8" ] && ok "fluidbox run --bind device=$NAME_B --detach → session $SC8" \
  || no "cli run exit $RC: $(cat "$DATA_DIR/cli-run.out")"
[ "$(q "select count(*) from sessions, jsonb_array_elements(run_spec->'brokered') s
        where s->>'slot'='device' and s->>'url'='fluidbox://device' and id='$SC8'")" = 1 ] \
  && ok "its frozen RunSpec has a brokered surface with slot=device" \
  || no "run_spec.brokered: $(q "select run_spec->'brokered' from sessions where id='$SC8'")"
[ "$(q "select connection_id from run_resource_bindings where session_id='$SC8' and requirement_slot='device'")" = "$DEV_B" ] \
  && ok "its run_resource_bindings row points at device B" \
  || no "binding row: $(q "select connection_id from run_resource_bindings where session_id='$SC8'")"
BEFORE=$(q "select count(*) from sessions")
cli run --agent dev-allow --task "nope" --no-repo --bind "device=no-such-device" --detach \
  >"$DATA_DIR/cli-bad.out" 2>&1
RC=$?
[ "$RC" != 0 ] && grep -q "no active connection is named 'no-such-device'" "$DATA_DIR/cli-bad.out" \
  && [ "$(q "select count(*) from sessions")" = "$BEFORE" ] \
  && ok "--bind device=<unknown name> fails clearly (exit $RC) and creates no session" \
  || no "unknown bind: exit $RC: $(cat "$DATA_DIR/cli-bad.out")"

# ── result ────────────────────────────────────────────────────────────────────
say "result"
[ -n "$SRV" ] && { kill "$SRV" 2>/dev/null; wait "$SRV" 2>/dev/null; SRV=""; }
psql "$PGBASE/postgres" -c "drop database if exists $DB with (force)" >/dev/null 2>&1
printf "  %d passed, %d failed  (%ss)\n" "$pass" "$fail" "$(( $(date +%s) - T0 ))"
[ "$fail" -gt 255 ] && fail=255
exit "$fail"
