# Local workspace acceptance

Use disposable local Postgres and a separate data directory and API port.
The fixture image writes known files and calls the normal result endpoint.
It has no model client. Keep the model endpoint on an unused loopback port,
and leave external keys unset. Use a development Docker daemon or a disposable
kind cluster. The server must be reachable from the fixture via
`FLUIDBOX_PUBLIC_CONTROL_URL`. Run commands at the repository root.

```bash
cargo build -p fluidbox-cli -p fluidbox-server
export FLUIDBOX_COLLECTOR_IMAGE=fluidbox-workspaced:fixture
export FLUIDBOX_SANDBOX_IMAGE=fluidbox-ws-fixture:test
just collector-build
docker build -t "$FLUIDBOX_SANDBOX_IMAGE" tests/workspace
docker build --build-arg BASE="$FLUIDBOX_COLLECTOR_IMAGE" \
  -t fluidbox-ws-fault:test -f tests/workspace/fault-worker.Dockerfile tests/workspace
docker run --rm -i --network none --user 10001:10001 --memory=256m \
  --entrypoint /bin/bash "$FLUIDBOX_COLLECTOR_IMAGE" < tests/workspace/worker-pressure.sh
```

For the pressure check, peak is sampled from the worker process in KiB.
The last write to `/dev/full` should fail. The wrapper exits successfully
only if normal captures finish and that write fails. To verify the API,
start the server with the local settings above and an unused data directory.
Set `FLUIDBOX_API_URL` to its loopback HTTP origin and
`FLUIDBOX_ADMIN_TOKEN` to its local operator credential.

```bash
input=$(mktemp -d)
printf 'before\n' > "$input/code"
printf 'remove\n' > "$input/old"
printf 'ignored.*\n' > "$input/.gitignore"
printf 'original\n' > "$input/ignored.txt"
run_fixture() {
  jq -n --arg path "$input" \
    '{agent:"claude-fixer",task:"workspace fixture",autonomous:true,
      workspace:{kind:"local_copy",path:$path}}' |
    curl -fsS -H "Authorization: Bearer $FLUIDBOX_ADMIN_TOKEN" \
      -H 'Content-Type: application/json' --data-binary @- \
      "$FLUIDBOX_API_URL/v1/sessions" | jq -er .session.id
}
run=$(run_fixture)
target/debug/fluidbox outputs "$run"
# Once terminal and reaped
python3 tests/workspace/verify.py "$run"
```

Repeat with the S3 archive configuration pointing to a local test bucket.
For kind load the same images into the test cluster, configure the
Kubernetes provider and make the internal server address reachable from
the pod. Verify the runner and input archive disappear before reading.
The verifier checks opaque pagination, exact bytes, range behavior,
destination safety, legacy artifacts and a real Git apply in temporary
scratch. Use `--other-session ID` for a second visible session to check
that the first run's ID cannot address its files.

## Failure scenarios

* Restart the isolated Docker server with
  `FLUIDBOX_COLLECTOR_IMAGE=fluidbox-ws-fault:test` and create another
  fixture. This delays the worker for 144 seconds and fails patch generation.
  After the first verified block, record its object ID via the query below.
  Stop only the fixture's capture container, identified by its
  `fluidbox.collector=<run UUID>` label. Restart the test server against
  the same database and storage. Allow for stale-claim recovery. Verify
  the object ID is unchanged and the ledger shows one capture publication.
  Run `python3 tests/workspace/verify.py "$run" --git-failed` after cleanup.
* In a disposable bucket, back up a verified block inside the large file,
  replace it with equal-length zeroes, request bytes within that block and
  require failure before any bytes arrive. Restore the block and compare
  the same range. Never change a shared store.
* Revoke a finished fixture twice with DELETE on the outputs route. Expect
  204 both times, no entries, 404 for a range read and a surviving legacy
  diff. Check that the block keys disappear after the sweep. Exercise time
  expiry separately by backdating the fixture's expiry in the test database.

```sql
-- Pass the fixture UUID to psql with -v run="$run".
select b.ordinal, b.object_id, b.created_at
from workspace_blocks b join workspace_outputs o on o.id=b.output_id
where o.session_id=:'run' and o.representation='capture' and b.verified
order by b.ordinal;
select occurred_at, payload from events
where session_id=:'run' and type='workspace.output' order by seq;
```
