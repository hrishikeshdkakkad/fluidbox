#!/usr/bin/env bash
# Hermetic E2E for `fluidbox login` and the interactive session.
#
# Real HTTP, real Postgres, the REAL CLI. No Docker sandbox, no model, no key,
# no identity provider: the null provider holds every run at `running`, and the
# browser session is seeded directly, because what is proven here starts after
# the org login that identity-e2e.sh already covers. A second script plays the
# person at the keyboard on a pseudo-terminal.
#
# Owns its database (fluidbox_cli_e2e), ports 18797/18798 and a scratch HOME.
# Both binaries read `.env` from their working directory, so everything runs
# from the scratch dir under `env -i`.
#
#   L  sign-in: refusals, approval, one-time redemption, what is stored
#   S  the session: run, approve inline, stop, and keep typing
# shellcheck disable=SC2015
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1
REPO=$PWD
PGBASE=${PGBASE:-postgres://fluidbox:fluidbox@127.0.0.1:5433}
DB=fluidbox_cli_e2e
PORT=18797
API="http://127.0.0.1:$PORT"
IAPI="http://127.0.0.1:18798"

pass=0; fail=0
ok() { printf '  \033[1;32m✓\033[0m %s\n' "$1"; pass=$((pass+1)); }
no() { printf '  \033[1;31m✗\033[0m %s\n' "$1"; fail=$((fail+1)); }
is() { [ "$2" = "$3" ] && ok "$1" || no "$1 — got '$2', want '$3'"; }
say() { printf '\n\033[1;36m== %s ==\033[0m\n' "$1"; }

for t in psql python3 curl openssl; do
  command -v "$t" >/dev/null || { echo "e2e-cli-session: $t is required" >&2; exit 2; }
done

WORK=$(mktemp -d); mkdir -p "$WORK/home" "$WORK/data"; : >"$WORK/.env"
SRV=""
# shellcheck disable=SC2329  # via the trap
cleanup() {
  [ -n "$SRV" ] && kill "$SRV" 2>/dev/null && wait "$SRV" 2>/dev/null
  rm -rf "$WORK"
}
trap cleanup EXIT INT TERM

q() { psql "$PGBASE/$DB" -tAqc "$1"; }
sha() { printf '%s' "$1" | openssl dgst -sha256 | awk '{print $NF}'; }
code() { curl -s -o "$WORK/body" -w '%{http_code}' "$@"; }

if [ -z "${FLUIDBOX_E2E_SKIP_BUILD:-}" ]; then
  cargo build -q -p fluidbox-server -p fluidbox-cli --features fluidbox-server/test-provider || exit 1
fi
SRV_BIN="$REPO/target/debug/fluidbox-server"; CLI="$REPO/target/debug/fluidbox"
psql "$PGBASE/postgres" -qc "drop database if exists $DB" -c "create database $DB" >/dev/null || exit 1

(
  cd "$WORK" && exec env -i PATH="$PATH" HOME="$WORK/home" \
    DATABASE_URL="$PGBASE/$DB" FLUIDBOX_BIND="127.0.0.1:$PORT" \
    FLUIDBOX_INTERNAL_BIND=127.0.0.1:18798 FLUIDBOX_PUBLIC_URL="$API" \
    FLUIDBOX_ADMIN_TOKEN="$(openssl rand -hex 32)" FLUIDBOX_PROVIDER=null \
    FLUIDBOX_DATA_DIR="$WORK/data" FLUIDBOX_CREDENTIAL_KEY="$(openssl rand -hex 32)" \
    FLUIDBOX_REQUIRE_SSO=1 FLUIDBOX_RUNTIME_ROLE=fluidbox_runtime \
    LITELLM_MASTER_KEY=unused-no-model-call-is-possible "$SRV_BIN"
) >"$WORK/server.log" 2>&1 &
SRV=$!
for _ in $(seq 1 100); do curl -fsS -m 2 "$API/v1/health" >/dev/null 2>&1 && break; sleep 0.2; done
curl -fsS "$API/v1/health" >/dev/null || { tail -20 "$WORK/server.log"; exit 1; }

# A signed-in browser, seeded in the boot tenant (which holds the seeded agent).
WEB="fbx_web_$(openssl rand -hex 32)"; WEB2="fbx_web_$(openssl rand -hex 32)"
TEN=$(q "select id from tenants order by created_at limit 1")
psql "$PGBASE/$DB" -q >/dev/null <<SQL || exit 1
begin;
set local fluidbox.bypass = 'system_worker';
with idp as (insert into org_idp_configs (id, tenant_id, issuer, client_id, claim_mappings, status)
  values (gen_random_uuid(), '$TEN', 'https://idp.test', 'c', '{}', 'active') returning id),
u as (insert into users (id, tenant_id, idp_config_id, subject, email, name)
  select gen_random_uuid(), '$TEN', id, 'dana', 'dana@acme.test', 'Dana' from idp returning id, idp_config_id),
m as (insert into org_memberships (id, tenant_id, user_id, roles)
  select gen_random_uuid(), '$TEN', id, '{admin}' from u returning id, user_id)
insert into user_sessions (id, tenant_id, membership_id, user_id, session_token_sha256, idp_config_id, idle_expires_at, absolute_expires_at)
select gen_random_uuid(), '$TEN', m.id, m.user_id, h, u.idp_config_id, now() + interval '1 hour', now() + interval '1 hour'
from m, u, unnest(array['$(sha "$WEB")', '$(sha "$WEB2")']) h;
commit;
SQL

b43() { openssl rand 32 | openssl base64 -A | tr '+/' '-_' | tr -d '='; }
s256() { printf '%s' "$1" | openssl dgst -sha256 -binary | openssl base64 -A | tr '+/' '-_' | tr -d '='; }
VER=$(b43); CH=$(s256 "$VER"); ST=$(b43)
Q="port=49999&state=$ST&challenge=$CH&name=laptop"
BODY="{\"port\":49999,\"state\":\"$ST\",\"challenge\":\"$CH\",\"name\":\"laptop\"}"
JSON='content-type: application/json'
cookie() { printf 'cookie: __Host-fbx_web=%s' "$1"; }
approve() { # web token → code
  curl -s -X POST -H "$(cookie "$1")" -H 'x-fluidbox-csrf: 1' -H "$JSON" -d "$BODY" "$API/v1/auth/cli/approve" |
    python3 -c 'import sys,json,urllib.parse as u;print(u.parse_qs(u.urlparse(json.load(sys.stdin)["redirect"]).query)["code"][0])'
}
redeem() { code -X POST -H "$JSON" -d "{\"code\":\"$1\",\"verifier\":\"$2\"}" "$API/v1/auth/cli/token"; }

say "L1 the approval page"
is "the server offers browser sign-in" "$(curl -s "$API/v1/auth/methods")" '{"browser_login":true}'
is "a signed-out browser is sent to sign in" "$(code "$API/v1/auth/cli?$Q")" 302
is "a malformed request is refused" "$(code -H "$(cookie "$WEB")" "$API/v1/auth/cli?port=80&state=$ST&challenge=$CH&name=x")" 400
is "a signed-in browser sees the page" "$(code -H "$(cookie "$WEB")" "$API/v1/auth/cli?$Q")" 200
grep -q 'dana@acme.test' "$WORK/body" && grep -q '<b>laptop</b>' "$WORK/body" && ok "it names the person and the computer" || no "the page does not name both"

say "L2 a code works once, for its own CLI, while the browser is signed in"
is "approving without the CSRF header is refused" "$(code -X POST -H "$(cookie "$WEB")" -H "$JSON" -d "$BODY" "$API/v1/auth/cli/approve")" 403
is "approving signed out is refused" "$(code -X POST -H "$JSON" -d "$BODY" "$API/v1/auth/cli/approve")" 401
C=$(approve "$WEB")
is "another CLI's verifier is refused" "$(redeem "$C" "$(b43)")" 400
is "the right verifier gets a token" "$(redeem "$C" "$VER")" 200
PAT=$(python3 -c 'import json,sys;print(json.load(open(sys.argv[1]))["token"])' "$WORK/body")
is "the token works" "$(code -H "authorization: Bearer $PAT" "$API/v1/auth/me")" 200
is "the same code again is refused" "$(redeem "$C" "$VER")" 400
is "a token cannot approve another CLI" "$(code -X POST -H "authorization: Bearer $PAT" -H "$JSON" -d "$BODY" "$API/v1/auth/cli/approve")" 403
C2=$(approve "$WEB2"); q "update user_sessions set revoked_at = now() where session_token_sha256 = '$(sha "$WEB2")'"
is "signing out before redemption wins" "$(redeem "$C2" "$VER")" 400
is "exactly one token was minted, and audited" "$(q "select (select count(*) from api_tokens where kind='pat') || '/' || (select count(*) from auth_audit_log where action='cli.login')")" "1/1"

say "L3 and S: the real CLI on a terminal"
env -i PATH="$PATH" HOME="$WORK/home" API="$API" IAPI="$IAPI" CLI="$CLI" WEB="$WEB" WORK="$WORK" \
  DBURL="$PGBASE/$DB" TERM=xterm python3 "$REPO/scripts/lib/cli_session.py"
while IFS=$'\t' read -r verdict what; do
  [ "$verdict" = ok ] && ok "$what" || no "$what"
done <"$WORK/results"
grep -q $'\tthe session ends cleanly' "$WORK/results" || no "the terminal script did not reach its end"
SAVED="$WORK/home/.fluidbox/credentials.json"
is "the saved sign-in is private" "$(python3 -c 'import os,sys;print(oct(os.stat(sys.argv[1]).st_mode & 0o777))' "$SAVED")" 0o600
# "$PAT" is a real issued token; the log must exist for its absence to mean much.
if [ -s "$WORK/server.log" ] && ! grep -qE 'fbx_pat_[0-9a-f]{8}' "$WORK/server.log"; then ok "no token reached the server log"
else no "server log: $(grep -m1 -oE '.{60}fbx_pat_' "$WORK/server.log")"; fi
is "whoami names the person" "$(cd "$WORK" && env -i HOME="$WORK/home" "$CLI" whoami | grep -c dana@acme.test)" 1
( cd "$WORK" && env -i HOME="$WORK/home" "$CLI" --url http://127.0.0.1:1 sessions ) >"$WORK/other" 2>&1
grep -q 'not signed in' "$WORK/other" && ok "the token is not offered to another server" || no "unexpected: $(cat "$WORK/other")"
( cd "$WORK" && env -i HOME="$WORK/home" "$CLI" sesions ) >"$WORK/typo" 2>&1
grep -q "no command 'sesions'" "$WORK/typo" && ok "a mistyped command starts no run" || no "unexpected: $(cat "$WORK/typo")"
( cd "$WORK" && env -i HOME="$WORK/home" "$CLI" logout ) >/dev/null
grep -q fbx_pat_ "$SAVED" && no "logout left the token behind" || ok "logout removes the token"

printf '\n%d passed, %d failed\n' "$pass" "$fail"
[ "$fail" -eq 0 ] || { [ -f "$WORK/screen" ] && { echo '--- screen'; tail -c 3000 "$WORK/screen"; }; grep -E '"level":"ERROR"|ERROR' "$WORK/server.log" | tail -5; exit 1; }
