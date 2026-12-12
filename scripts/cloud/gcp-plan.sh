#!/usr/bin/env bash
# Hand off only the saved plan between the two protected deploy jobs.
# Raw Terraform output (even diagnostics) must stay out of Actions logs.
set -euo pipefail
umask 077

fail() { echo "::error::$1" >&2; exit 1; }

[[ $GITHUB_EVENT_NAME == workflow_dispatch && $GITHUB_REF == refs/heads/main ]] ||
  fail "Only a manual deployment from main can handle production plans."
[[ $GCP_TF_PLAN_BUCKET == "$GCP_PROJECT_ID-tfplans" && $GCP_TF_PLAN_BUCKET != "$GCP_TF_STATE_BUCKET" ]] ||
  fail "Expected a dedicated bootstrap plan bucket."

# Recompute the object name on both runners. A partial rerun needs a fresh plan.
uri="gs://$GCP_TF_PLAN_BUCKET/$GITHUB_SHA-$GITHUB_RUN_ID-$GITHUB_RUN_ATTEMPT.tfplan"
work=$(mktemp -d "$RUNNER_TEMP/fluidbox-plan.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
plan="$work/tfplan"
tf=(terraform -chdir=deploy/cloud/gcp/platform)
"${tf[@]}" init -lockfile=readonly -backend-config="bucket=$GCP_TF_STATE_BUCKET" \
  -backend-config=prefix=platform >/dev/null 2>&1 || fail "Terraform initialization failed."

case "${1:-}" in
  plan)
    # The planner can only read the state bucket. Apply takes the state lock.
    rc=0
    "${tf[@]}" plan -lock=false -out="$plan" -detailed-exitcode >/dev/null 2>&1 || rc=$?
    case "$rc" in
      0) echo 'changed=false' >> "$GITHUB_OUTPUT"
         echo 'Terraform found no changes.' >> "$GITHUB_STEP_SUMMARY"
         exit 0 ;;
      2) ;;
      *) fail "Planning failed. Inspect privately with an authorized Terraform session." ;;
    esac

    # Use the exit code for output-only changes too. Never print resource
    # names, values, provider diagnostics or the JSON representation.
    counts=$("${tf[@]}" show -json "$plan" 2>/dev/null | jq -er '
      select(.format_version | startswith("1.")) |
      (.resource_changes // []) | map(.change.actions) |
      select(all(.[]; type == "array" and length > 0)) |
      [map(select(. != ["no-op"])) | length, map(select(index("delete"))) | length] | @tsv
    ' 2>/dev/null) || fail "Could not inspect the saved plan."
    read -r changes destructive <<<"$counts"
    [[ $changes =~ ^[0-9]+$ && $destructive =~ ^[0-9]+$ ]] || fail "Invalid plan counts."
    printf 'Terraform resource changes: %s, including %s destroys or replacements.\n' \
      "$changes" "$destructive" >> "$GITHUB_STEP_SUMMARY"
    if [[ $destructive != 0 && ${ALLOW_DESTROY:-false} != true ]]; then
      fail "Destroy or replacement blocked. Review privately and back up before authorizing a new run."
    fi

    digest=$(sha256sum "$plan" | cut -d ' ' -f1)
    gcloud storage cp --if-generation-match=0 "$plan" "$uri" >/dev/null 2>&1 ||
      fail "Private plan upload failed."
    {
      echo "sha256=$digest"
      echo "created=$(date +%s)"
      echo 'changed=true'
    } >> "$GITHUB_OUTPUT"
    ;;
  apply)
    [[ $PLAN_SHA256 =~ ^[0-9a-f]{64}$ && $PLAN_CREATED =~ ^[0-9]{10}$ ]] ||
      fail "Missing or invalid plan metadata."
    age=$(( $(date +%s) - PLAN_CREATED ))
    (( age >= 0 && age < 86400 )) || fail "Plan expired. Run a fresh deployment."
    gcloud storage cp "$uri" "$plan" >/dev/null 2>&1 || fail "Private plan download failed."
    [[ $(sha256sum "$plan" | cut -d ' ' -f1) == "$PLAN_SHA256" ]] ||
      fail "Plan checksum mismatch. Refusing apply."
    # Consume once. If apply fails, start over with current state.
    gcloud storage rm "$uri" >/dev/null 2>&1 || fail "Could not retire the saved plan."
    "${tf[@]}" apply -input=false "$plan" >/dev/null 2>&1 ||
      fail "Apply failed. Reconcile state privately before a fresh plan."
    ;;
  *) fail "Expected plan or apply." ;;
esac
