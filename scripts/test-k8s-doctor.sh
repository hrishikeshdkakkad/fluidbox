#!/usr/bin/env bash
# Hermetic regressions for preflight discovery. Never run against a real cluster.
set -euo pipefail
script_dir=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/bin"

cat > "$tmp/bin/helm" <<'STUB'
#!/usr/bin/env bash
exit 0
STUB

cat > "$tmp/bin/kubectl" <<'STUB'
#!/usr/bin/env bash
# No real kubectl fallback. Reject calls outside the scenario.
set -eu
emit_list() {
  local mode=$1 match=$2 other=$3
  case "$mode" in
    missing) printf '%s\n' "$other"; return 0 ;;
    stream|failed) printf '%s\n' "$match" ;;
    *) exit 99 ;;
  esac
  # Let a quit-on-match reader close the pipe, then write beyond its buffer.
  sleep 0.1
  awk -v line="$other" 'BEGIN { for (i=0; i<20000; i++) print line }'
  if [[ "$mode" == failed ]]; then
    printf 'simulated API list failure\n' >&2
    return 42
  fi
}
case "$*" in
  'config current-context') printf 'hermetic-doctor\n' ;;
  'version -o json') printf '{}\n' ;;
  'get sc -o jsonpath='*) emit_list "$SC_MODE" true false ;;
  '-n kube-system get ds') emit_list "$CNI_MODE" calico-node kindnet ;;
  '-n doctor-fixture get secret fluidbox-secrets') ;;
  *) printf 'unexpected kubectl invocation: %s\n' "$*" >&2; exit 99 ;;
esac
STUB
chmod +x "$tmp/bin/kubectl" "$tmp/bin/helm"

run_case() {
  local name=$1 expected=$2 sc_mode=$3 cni_mode=$4 needle=$5 status=0
  env -i PATH="$tmp/bin:/usr/bin:/bin" SC_MODE="$sc_mode" CNI_MODE="$cni_mode" \
    bash "$script_dir/k8s-doctor.sh" doctor-fixture >"$tmp/output" 2>&1 || status=$?
  if [[ "$status" != "$expected" ]] || ! grep -Fq "$needle" "$tmp/output"; then
    printf 'FAIL %s (expected exit %s, got %s)\n' "$name" "$expected" "$status"
    cat "$tmp/output"
    return 1
  fi
  printf 'PASS %s (exit %s)\n' "$name" "$status"
}

run_case stream-success 0 stream stream 'k8s preflight OK'
run_case missing-storage-class 1 missing stream 'no default StorageClass'
run_case missing-cni 1 stream missing 'no Calico/Cilium/VPC-CNI DaemonSet seen'
run_case late-storage-list-failure 1 failed stream 'could not list StorageClasses'
run_case late-cni-list-failure 1 stream failed 'could not list kube-system DaemonSets'
