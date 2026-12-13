#!/bin/bash
# Run inside the Linux worker image, with disposable writable scratch.
set -eu
export FLUIDBOX_WORKSPACE=/tmp/fixture FLUIDBOX_COLLECTOR_DIR=/collector
mkdir "$FLUIDBOX_WORKSPACE"
workspaced index >/collector/initial
cd "$FLUIDBOX_WORKSPACE"
mkdir nested
(
  cd nested
  i=0
  while [ "$i" -lt 500 ]; do
    mkdir long-directory
    cd -P long-directory
    i=$((i+1))
  done
  echo deep > leaf
)
touch "$(printf '\377')"
ulimit -n 32
i=0
for workload in '1000 16' '10000 128' '100000 512'; do
  set -- $workload
  while [ "$i" -lt "$1" ]; do : > "file$i"; i=$((i+1)); done
  truncate -s "$2"M binary
  workspaced capture 0 >/dev/null &
  pid=$!
  peak=0
  while [ -r "/proc/$pid/status" ]; do
    rss=$(awk '/VmHWM/ { print $2 }' "/proc/$pid/status" 2>/dev/null || true)
    if [ "${rss:-0}" -gt "$peak" ]; then peak=$rss; fi
    sleep 0.01
  done
  wait "$pid"
  echo "$1 files + $2 MiB: peak $peak KiB"
done
if workspaced capture 0 >/dev/full; then exit 1; fi
echo "storage full surfaced"
