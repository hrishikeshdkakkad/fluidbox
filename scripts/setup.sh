#!/usr/bin/env bash
# One-command bootstrap for a fresh clone. Idempotent — safe to re-run anytime.
#
#   just setup
#
# Does everything that can be automated:
#   1. verifies the required tools exist (fails fast, lists all missing)
#   2. creates .env from .env.example and generates the local secrets
#      (FLUIDBOX_ADMIN_TOKEN, FLUIDBOX_CREDENTIAL_KEY, LITELLM_MASTER_KEY)
#   3. writes apps/web/.env.local so the dashboard proxy shares the admin token
#   4. installs the dashboard dependencies (pnpm)
#   5. builds the sandbox runner image if it isn't built yet
#   6. runs `just doctor` so what's left (DATABASE_URL, ANTHROPIC_API_KEY)
#      is spelled out with exact fixes
#
# Never overwrites a value you set yourself — only fills placeholders.
#
# This is the CONTRIBUTOR bootstrap (dashboard dependencies included). To just
# try fluidbox, `./fluidbox quickstart` is shorter: it needs no pnpm or node and
# ends with a real run.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/lib/common.sh
. "$ROOT/scripts/lib/common.sh"
ENV="$ROOT/.env"

say "checking tools"
missing=0
for tool in cargo docker just pnpm node python3 openssl; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "  ✗ missing: $tool"; missing=1
  fi
done
if [ "$missing" = 1 ]; then
  echo "install the tools above (see the Prerequisites table in CONTRIBUTING.md) and re-run: just setup"
  exit 1
fi
if ! docker info >/dev/null 2>&1; then
  echo "  ✗ docker daemon not running — start Docker Desktop (or OrbStack / \`colima start\`) and re-run: just setup"
  exit 1
fi
note "all tools present"

# .env from .env.example, the generated local secrets, and the dashboard's env
# file kept in sync with it — the same routine `./fluidbox quickstart` uses, so
# the two entry points cannot drift apart.
say ".env + dashboard env (apps/web/.env.local)"
bootstrap_env "$ROOT"
[ "$FBX_ENV_CREATED" = 1 ] || note ".env already existed — only placeholders were filled"

say "local database"
# The default DATABASE_URL points at this container. Starting it here means a
# fresh clone can boot the server immediately — migrations run on boot, so
# there is nothing else to provision. A hosted deployment overrides
# DATABASE_URL and simply never uses this container.
db_url=$(env_get "$ENV" DATABASE_URL)
case "$db_url" in
  *127.0.0.1:5433*|*localhost:5433*)
    docker compose -f "$ROOT/deploy/docker-compose.dev.yml" up -d --wait postgres
    note "local Postgres up on 127.0.0.1:5433 (named volume: fluidbox-pgdata)"
    ;;
  *)
    note "DATABASE_URL points elsewhere — skipping the local Postgres container"
    ;;
esac

say "dashboard dependencies"
(cd "$ROOT/apps/web" && pnpm install)

say "sandbox runner image"
sandbox_image=$(env_get "$ENV" FLUIDBOX_SANDBOX_IMAGE); sandbox_image=${sandbox_image:-fluidbox-sandbox-runner:dev}
if docker image inspect "$sandbox_image" >/dev/null 2>&1; then
  note "$sandbox_image already built (rebuild after editing images/: just sandbox-build)"
else
  docker build -t "$sandbox_image" -f "$ROOT/images/sandbox-runner/Dockerfile" "$ROOT/images"
  note "built $sandbox_image"
fi
note "optional harness images can be built with just codex-build, just fx-build, just pi-build or just perplexity-build"

say "what's left"
bash "$ROOT/scripts/doctor.sh" || true
