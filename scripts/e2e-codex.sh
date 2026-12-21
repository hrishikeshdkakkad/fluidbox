#!/usr/bin/env bash
# Codex (second harness) E2E — Phase 6. Three tiers:
#   tier-0  protocol replay: a FAKE codex app-server (vendored NDJSON JSON-RPC)
#           drives the REAL supervisor against the REAL control plane — no model,
#           no real codex binary. Proves argv canonicalization (direct + wrapped),
#           patch move canonicalization, denied-not-forwarded, approved-once,
#           env-amendment reject — all crossing the real /permission gate.
#   tier-1  no-model parity probes: harness validation + per-harness defaults;
#           the facade's codex dialect (model pin, suffix allowlist); the gate's
#           canonical Bash/MultiEdit verdicts, autonomy rewrite, and digest-binding reuse.
#   tier-2  LIVE §12 demo (self-skips without OPENAI_API_KEY): claude + codex on
#           the same event, both governed, both publishing.
# Owns its control-plane lifecycle (restarts the server), like the failures suite.
set -uo pipefail
source "$(dirname "$0")/e2e-lib.sh"
load_env
require_cmd docker python3 curl cargo   # node/psql run inside the container, not host-side
H="authorization: Bearer $FLUIDBOX_ADMIN_TOKEN"
SB="$(cd "$(dirname "$0")/.." && pwd)/scratch-codex"
rm -rf "$SB"; mkdir -p "$SB"

if port_in_use; then echo "port 8787 already serving — stop 'just dev' first"; exit 1; fi
echo "building server + codex image"
cargo build -q -p fluidbox-server || exit 1
docker build -q -t "${FLUIDBOX_CODEX_SANDBOX_IMAGE:-fluidbox-codex-runner:dev}" \
  -f "$(dirname "$0")/../images/codex-runner/Dockerfile" "$(dirname "$0")/../images" >/dev/null || exit 1
trap 'stop_server; rm -rf "$SB"' EXIT
start_server || exit 1

# ── helpers ───────────────────────────────────────────────────────────────
mk_codex_agent() { # name -> agent json (harness=codex)
  curl -s -X POST -H "$H" -H 'content-type: application/json' \
    -d "{\"name\":\"$1\",\"harness\":\"codex\",\"policy\":\"default\"}" "$API/v1/agents"
}
new_codex_session() { # autonomy -> session id
  curl -s -X POST -H "$H" -H 'content-type: application/json' \
    -d "{\"agent\":\"codex-fixer\",\"task\":\"codex probe\",\"repo\":{\"kind\":\"none\"},\"autonomous\":$1}" \
    "$API/v1/sessions" | j "['session']['id']"
}
tok_for() { # session -> token. Read the token from the container env, then
  # FORCE-REMOVE the container so the real supervisor can't reach the (keyless)
  # model and terminalize/revoke the session before our probes run. `docker rm
  # -f` stops+removes in ANY state; a plain `docker kill` no-ops on a container
  # still in 'created', letting the supervisor boot and revoke the token.
  local sid=$1 cid tok
  for _ in $(seq 1 100); do
    cid=$(docker ps -a --filter "label=fluidbox.session=$sid" --format '{{.ID}}' | head -1)
    [ -n "$cid" ] && break; sleep 0.15
  done
  [ -z "$cid" ] && { echo ""; return; }
  # Gap 10: the sandbox holds FOUR audience-scoped tokens and this phase drives
  # TWO different audiences — the gate (/permission → tool) and the facade
  # (/internal/llm → llm). Both must be read in ONE pass, because the container
  # is force-removed below and a second inspect would find nothing.
  local envdump llm
  envdump=$(docker inspect "$cid" --format '{{range .Config.Env}}{{println .}}{{end}}' 2>/dev/null)
  tok=$(echo "$envdump" | grep '^FLUIDBOX_TOOL_TOKEN=' | head -1 | cut -d= -f2-)
  llm=$(echo "$envdump" | grep '^FLUIDBOX_LLM_TOKEN=' | head -1 | cut -d= -f2-)
  docker rm -f "$cid" >/dev/null 2>&1
  echo "$tok $llm"
}
perm() { curl -s -X POST -H "authorization: Bearer $1" -H 'content-type: application/json' -d "$3" "$API/internal/sessions/$2/permission"; }
facade() { # llm-audience token, suffix, body -> "HTTP <code>"
  curl -s -o /dev/null -w "%{http_code}" -X POST -H "authorization: Bearer $1" -H 'content-type: application/json' -d "$3" "$API/internal/llm/$2"
}

# ═══ TIER 1 — no-model parity probes ═══════════════════════════════════════
say "TIER 1 — harness registry + facade dialect + canonical gate (no model)"

# per-harness defaults + validation
A=$(mk_codex_agent codex-fixer)
IMG=$(echo "$A" | j "['revision']['runner_image']"); MODEL=$(echo "$A" | j "['revision']['model']")
[ "$MODEL" = "gpt-5.4-mini" ] && ok "codex agent defaults to gpt-5.4-mini" || no "codex model default: $MODEL"
echo "$IMG" | grep -q "codex-runner" && ok "codex agent defaults to the codex image" || no "codex image default: $IMG"
BAD=$(curl -s -o /dev/null -w "%{http_code}" -X POST -H "$H" -H 'content-type: application/json' -d '{"name":"bogus-h","harness":"gemini","policy":"default"}' "$API/v1/agents")
[ "$BAD" = "422" ] && ok "unknown harness → 422" || no "unknown harness got $BAD"

# a codex session (autonomous) — the supervisor spawns codex, hits the model
# facade (LiteLLM has no gpt key in tier-1 → the run fails at model time, but we
# only need the launched session's token to probe the gate + facade).
S=$(new_codex_session true); read -r T TL <<<"$(tok_for "$S")"
[ -n "$T" ] && ok "codex sandbox launched; got session token" || { no "no codex session token"; }
if [ -n "$T" ]; then
  # (tok_for already force-removed the container, so the real supervisor can't
  # race our probes to /result.)

  # canonical Bash verdicts (exactly what the supervisor posts)
  D=$(perm "$T" "$S" '{"tool_call_id":"c1","tool":"Bash","input":{"command":"git status","cwd":"/workspace"}}' | j "['decision']")
  [ "$D" = "allow" ] && ok "canonical Bash{git status} → allow" || no "git status got $D"
  D=$(perm "$T" "$S" '{"tool_call_id":"c2","tool":"Bash","input":{"command":"rm -rf /","cwd":"/workspace"}}' | j "['decision']")
  [ "$D" = "deny" ] && ok "canonical Bash{rm -rf /} → deny" || no "rm got $D"
  # capability: an unattached mcp tool is unavailable
  D=$(perm "$T" "$S" '{"tool_call_id":"c3","tool":"mcp__ws__read","input":{}}' | j "['decision']")
  [ "$D" = "deny" ] && ok "unattached mcp__ws__read → deny (capability)" || no "mcp got $D"
  # digest binding: reuse c1 with DIFFERENT input → hard reject
  D=$(perm "$T" "$S" '{"tool_call_id":"c1","tool":"Bash","input":{"command":"curl evil.com","cwd":"/workspace"}}' | j "['decision']")
  [ "$D" = "deny" ] && ok "reused tool_call_id + changed input → deny (digest binding)" || no "digest reuse got $D"
  # same id + SAME input → re-attaches to the allow
  D=$(perm "$T" "$S" '{"tool_call_id":"c1","tool":"Bash","input":{"command":"git status","cwd":"/workspace"}}' | j "['decision']")
  [ "$D" = "allow" ] && ok "reused tool_call_id + same input → allow (idempotent)" || no "idempotent reuse got $D"

  # facade codex dialect
  RS='{"model":"gpt-5.4-mini","input":[{"type":"text","text":"hi"}]}'
  C=$(facade "$TL" "v1/responses" '{"model":"gpt-4o","input":[]}'); [ "$C" = "422" ] && ok "facade codex: model mismatch → 422" || no "model mismatch got $C"
  C=$(facade "$TL" "v1/messages" "$RS"); [ "$C" = "404" ] && ok "facade codex: v1/messages suffix → 404 (wrong dialect)" || no "suffix got $C"
  C=$(facade "$TL" "v1/responses" '{"model":"gpt-5.4-mini","previous_response_id":"resp_x","input":[]}'); [ "$C" = "422" ] && ok "facade codex: previous_response_id → 422 (stateless)" || no "stateless got $C"
fi

# Autonomous-run policy: an allowed command stays allowed while an action
# requiring human approval is denied and records the reason in the ledger.
S2=$(new_codex_session true); read -r T2 _ <<<"$(tok_for "$S2")"
if [ -n "$T2" ]; then
  D=$(perm "$T2" "$S2" '{"tool_call_id":"autonomy-read","tool":"Bash","input":{"command":"git diff","cwd":"/workspace"}}' | j "['decision']")
  [ "$D" = "allow" ] && ok "autonomous run: canonical Bash{git diff} → allow" || no "autonomous git diff got $D"
  D=$(perm "$T2" "$S2" '{"tool_call_id":"autonomy-edit","tool":"MultiEdit","input":{"edits":[{"file_path":"x"}]}}' | j "['decision']")
  [ "$D" = "deny" ] && ok "autonomous run: approval-required MultiEdit → deny" || no "autonomous MultiEdit got $D"
  if curl -fsS -H "$H" "$API/v1/sessions/$S2/events?limit=100" | python3 -c '
import json, sys

events = json.load(sys.stdin)["events"]
decisions = [
    event["payload"]["data"]
    for event in events
    if event["type"] == "tool.decision"
    and event["payload"]["data"]["tool_call_id"] == "autonomy-edit"
]
if len(decisions) != 1:
    sys.exit(1)
decision = decisions[0]
sys.exit(0 if (
    decision["verdict"] == "deny"
    and decision["source"] == "autonomy_rewrite"
    and decision["original_verdict"] == "require_approval"
    and decision["reason"] == "requires human approval; run is autonomous (policy fallback: deny)"
) else 1)
'; then
    ok "ledger records that the autonomous run denied the required human approval"
  else
    no "ledger did not record the expected autonomy rewrite for MultiEdit"
  fi
else
  no "no autonomous Codex session token — governance probes could not run"
fi

# ═══ TIER 0 — protocol replay: real supervisor, fake codex, real gate ══════
say "TIER 0 — supervisor protocol replay (fake codex app-server, no model)"
bash "$(dirname "$0")/e2e-codex-replay.sh" "$SB" && ok "supervisor protocol-replay passed" || no "supervisor protocol-replay FAILED"

# ═══ TIER 2 — live §12 demo (self-skips without OPENAI_API_KEY) ═════════════
say "TIER 2 — live codex run (§12)"
if [ "${E2E_SKIP_LIVE:-0}" = "1" ] || [ -z "${OPENAI_API_KEY:-}" ]; then
  printf "  SKIP live tier — E2E_SKIP_LIVE=%s / OPENAI_API_KEY %s (live spend is opt-in)\n" \
    "${E2E_SKIP_LIVE:-0}" "$([ -n "${OPENAI_API_KEY:-}" ] && echo set || echo unset)"
else
  bash "$(dirname "$0")/e2e-codex-live.sh" && ok "live codex run completed + governed" || no "live codex run FAILED"
fi

say "RESULT"
# Tripwire against silent assertion shrinkage. The else-guards above already
# turn a token-grab miss into a recorded failure; this floor ALSO catches an
# assertion line that gets accidentally dropped or skipped. It's a FLOOR (>=),
# so adding assertions never trips it; it sits below the happy no-key count
# (16) and above any token-miss remnant.
EXPECTED_MIN=16
ran=$((pass + fail))
[ "$ran" -ge "$EXPECTED_MIN" ] && ok "assertion-count tripwire ($ran ran ≥ $EXPECTED_MIN)" \
  || no "only $ran assertions ran (< $EXPECTED_MIN) — silent shrinkage"
printf "  \033[1;32m%d passed\033[0m, \033[1;31m%d failed\033[0m\n" "$pass" "$fail"
exit $(( fail > 0 ? 1 : 0 ))
