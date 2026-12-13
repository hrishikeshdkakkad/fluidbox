#!/bin/sh
set -eu
case "$1" in
  patch) exit 42 ;;
  capture)
    # Every 16 seconds a block advances, beyond both the legacy timeout
    # and multiple session leases. A real worker computes all frame hashes.
    /usr/local/bin/real-worker "$@" | {
      for n in 1 2 3 4 5 6 7 8 9; do
        dd iflag=fullblock bs=1048576 count=1 status=none
        sleep 16
      done
      cat
    }
    ;;
  *) exec /usr/local/bin/real-worker "$@" ;;
esac
