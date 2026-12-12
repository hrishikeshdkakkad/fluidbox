#!/usr/bin/env bash
# Exercise the actual handoff without a GCP account or Terraform backend.
set -euo pipefail
cd "$(dirname "$0")/../.."

# The handoff tests below cannot see extra workflow steps. Keep Terraform
# commands, artifact actions and direct summary writes out of both jobs.
workflow=.github/workflows/deploy.yml
handoff=$(sed -n '/^  plan:$/,/^  images:$/p' "$workflow")
for stage in plan apply; do
  grep -q "run: bash scripts/cloud/gcp-plan.sh $stage$" <<<"$handoff"
done
if grep -Eq 'actions/(upload|download)-artifact|terraform (plan|apply|show)|GITHUB_STEP_SUMMARY' <<<"$handoff"; then
  echo 'Keep Terraform output inside the private handoff script' >&2
  exit 1
fi
if grep -q '^  push:' "$workflow"; then
  echo 'Deployment must be a manual operation' >&2
  exit 1
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

export RUNNER_TEMP="$tmp" GITHUB_STEP_SUMMARY="$tmp/summary" GITHUB_OUTPUT="$tmp/out"
export GITHUB_REF=refs/heads/main GITHUB_EVENT_NAME=workflow_dispatch
export GITHUB_SHA=abcdef GITHUB_RUN_ID=123 GITHUB_RUN_ATTEMPT=1
export GCP_PROJECT_ID=example GCP_TF_STATE_BUCKET=example-tfstate GCP_TF_PLAN_BUCKET=example-tfplans
export PATH="$tmp:$PATH"
export OBJECT="$tmp/saved" APPLIED="$tmp/applied"
export SENTINEL='fixture-should-stay-private'
export ALLOW_DESTROY=false

cat > "$tmp/terraform" <<'STUB'
#!/usr/bin/env bash
set -eu
echo "$SENTINEL" >&2
case "$2" in
  init) echo "$SENTINEL" ;;
  plan)
    echo "$SENTINEL"
    [[ "$4" == -out=* && "$5" == -detailed-exitcode ]] || exit 1
    echo "$SENTINEL" > "${4#-out=}"
    exit "${EXIT_CODE:-2}" ;;
  show)
    [[ "$3" == -json && -s "$4" ]] || exit 1
    printf '{"format_version":"1.2","resource_changes":[{"address":"%s","change":{"actions":%s}}]}\n' \
      "$SENTINEL" "$ACTIONS" ;;
  apply)
    [[ ! -e "$OBJECT" && $(cat "$4") == "$SENTINEL" ]] || exit 1
    echo "$SENTINEL"
    touch "$APPLIED" ;;
  *) exit 1 ;;
esac
STUB
cat > "$tmp/gcloud" <<'STUB'
#!/usr/bin/env bash
set -eu
uri=gs://example-tfplans/abcdef-123-1.tfplan
case "$*" in
  "storage cp --if-generation-match=0 "*)
    [[ "$5" == "$uri" && ! -e "$OBJECT" ]] || exit 1
    cp "$4" "$OBJECT" ;;
  "storage cp $uri "*) cp "$OBJECT" "$4" ;;
  "storage rm $uri") rm "$OBJECT" ;;
  *) exit 1 ;;
esac
STUB
chmod +x "$tmp/terraform" "$tmp/gcloud"

check() {
  local result=pass
  bash scripts/cloud/gcp-plan.sh "$1" >>"$tmp/log" 2>&1 || result=fail
  if [[ $result != "$2" ]]; then
    echo "Unexpected $1 result: $result, expected $2" >&2
    exit 1
  fi
  if compgen -G "$tmp/fluidbox-plan.*" >/dev/null; then
    echo "Leftover plan workspace" >&2
    exit 1
  fi
}

export ACTIONS='["update"]'
GITHUB_EVENT_NAME=pull_request check plan fail
GITHUB_REF=refs/heads/topic check plan fail
GCP_TF_PLAN_BUCKET=example-tfstate check plan fail
EXIT_CODE=1 check plan fail
EXIT_CODE=0 check plan pass
grep -qx 'changed=false' "$GITHUB_OUTPUT"
ACTIONS=malformed check plan fail
ACTIONS='["create","delete"]' check plan fail
ACTIONS='["delete","create"]' check plan fail
[[ ! -e "$OBJECT" ]]

ACTIONS='["delete"]' ALLOW_DESTROY=true check plan pass
grep -qx 'changed=true' "$GITHUB_OUTPUT"
grep -q 'including 1 destroys or replacements' "$GITHUB_STEP_SUMMARY"
PLAN_SHA256=$(sed -n 's/^sha256=//p' "$GITHUB_OUTPUT")
PLAN_CREATED=$(sed -n 's/^created=//p' "$GITHUB_OUTPUT")
export PLAN_SHA256 PLAN_CREATED
GITHUB_RUN_ATTEMPT=2 check apply fail
PLAN_CREATED=1000000000 check apply fail
PLAN_SHA256=invalid check apply fail
echo 'changed' >> "$OBJECT"
check apply fail
[[ ! -e "$APPLIED" ]]
echo "$SENTINEL" > "$OBJECT"
check apply pass
[[ -e "$APPLIED" && ! -e "$OBJECT" ]]
check apply fail
check plan pass
grep -q 'including 0 destroys or replacements' "$GITHUB_STEP_SUMMARY"

if grep -qF "$SENTINEL" "$tmp/log" "$GITHUB_STEP_SUMMARY" "$GITHUB_OUTPUT"; then
  echo 'Terraform content reached an Actions output' >&2
  exit 1
fi
echo 'ok: private Terraform handoff, destructive gate, expiry, integrity and cleanup'
