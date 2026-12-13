# Runs & the timeline

A run is one governed execution of an agent: an immutable specification, a
fresh sandbox, a live event timeline, and a terminal record with a diff and
a cost report. The API calls runs *sessions*; the two words mean the same
object.

## Start a run

```bash
RUN=$(curl -sX POST "$FLUIDBOX_URL/v1/sessions" \
  -H "Authorization: Bearer $FLUIDBOX_ADMIN_TOKEN" \
  -H 'content-type: application/json' \
  -d '{
        "agent": "fixer",
        "task": "Fix the failing test in crates/fluidbox-core.",
        "workspace": { "kind": "local_copy", "path": "'"$PWD"'" }
      }' | jq -r .session.id)
```

- `agent` — name or id; the run uses the agent's **latest revision**.
- `task` — what to do *this time* (the system prompt lives on the revision).
- `workspace` — optional; falls back to the revision's default:
  - `{"kind":"scratch"}` — an empty directory;
  - `{"kind":"local_copy","path":"/abs/path"}` — copies the path. The
    original is never touched;
  - `{"kind":"git_repository","connection_id":"…","repository":"acme/widgets","ref":"main"}`
    — fetched **control-plane-side** through the connection's credential,
    before the agent exists. The sandbox sees a bind-mounted copy at
    `/workspace` and needs no network egress.
- `autonomous: true` — no human in the loop: `approve` verdicts are
  rewritten to the policy's fallback *inside* the engine (both verdicts
  recorded). A policy may forbid autonomy outright.

## What freezes at creation

The **RunSpec**: the revision's model and system prompt, the task, a **full
policy snapshot**, the resolved workspace, the effective budgets (policy ∩
revision ∩ run — tightening only), the exact tool surface (sandbox tool
schemas and brokered bindings with their tool snapshots), and the invocation
context (who or what started this run). Everything the run is judged by is
in that snapshot; nothing that happens later can rewrite it.

## The lifecycle

`initializing` (workspace prepared control-plane-side) → `running` →
`awaiting_approval` (paused on a human decision, possibly repeatedly) → one
of four terminal states: `completed`, `failed`, `cancelled`,
`budget_exceeded`. The **server is the single status writer** — the runner
only reports; a crashed sandbox is noticed by the heartbeat watchdog, a
stuck run by the wall-clock sweeper.

```bash
curl -sX POST "$FLUIDBOX_URL/v1/sessions/$RUN/cancel" \
  -H "Authorization: Bearer $FLUIDBOX_ADMIN_TOKEN"
```

## Follow the timeline

Streaming:

```bash
curl -N "$FLUIDBOX_URL/v1/sessions/$RUN/events/stream" \
  -H "Authorization: Bearer $FLUIDBOX_ADMIN_TOKEN"
```

Every event carries a **gapless per-session `seq`**. The stream is
resumable — reconnect with `Last-Event-ID: <last seq>` and delivery
continues exactly where it stopped. Under the hood a database notification
is only a wakeup; the sequence catch-up query is the delivery source of
truth, so polling and streaming are exact about each other:

```bash
curl -s "$FLUIDBOX_URL/v1/sessions/$RUN/events?after=42" \
  -H "Authorization: Bearer $FLUIDBOX_ADMIN_TOKEN"
```

The vocabulary you will see, in the order a governed tool call produces it:

| Event | Meaning |
| --- | --- |
| `tool.requested` | The agent asked to use a tool (arguments digested, never stored raw). |
| `tool.decision` | The gate's verdict — allow, deny, or "ask a human" — with its source (budget, capability, schema, trust tier, policy, approval). |
| `approval.requested` / `approval.decided` | The pause and the human (or expiry) decision. |
| `tool.brokered` | A control-plane-executed tool call completed: latency and a result digest, never payloads. |
| usage events | Metered model usage as the facade tees the stream. |

Prompts and file contents never appear — the ledger only accepts redacted
events, and that is enforced by construction, not convention.

## Read the outcome

```bash
curl -s "$FLUIDBOX_URL/v1/sessions/$RUN"           -H "Authorization: Bearer $FLUIDBOX_ADMIN_TOKEN" | jq .session.status
curl -s "$FLUIDBOX_URL/v1/sessions/$RUN/cost"      -H "Authorization: Bearer $FLUIDBOX_ADMIN_TOKEN"
curl -s "$FLUIDBOX_URL/v1/sessions/$RUN/artifacts" -H "Authorization: Bearer $FLUIDBOX_ADMIN_TOKEN"
```

Artifacts include the workspace **diff** — what the agent actually changed,
reviewable before anything leaves the machine. Cost is **measured, not
estimated**: usage is teed off the streaming model response by the facade as
it passes through, and the same numbers back the budget stop.

## Download private workspace files

New runs preserve the final contents of the run-owned workspace, including
unchanged files, ignored files, repository metadata and unfamiliar formats.
**Assume the snapshot contains secrets.** Keep credentials outside the
workspace. The runner can copy anything it can read into its outputs.
Only the invoking user with run visibility or an authorized operator can
list or fetch raw entries. For machine-initiated runs without an invoking
user, use operator access. Raw names and bodies stay out of timeline events,
callbacks and dashboard previews. The usual summary and review diff keep
their existing visibility and retention.

```bash
export FLUIDBOX_API_URL="$FLUIDBOX_URL"
fluidbox outputs "$RUN" --limit 50
# Follow a non-null next cursor with --after "$CURSOR".
fluidbox download "$RUN" "$ENTRY_ID" --to ./result.bin
# After an interrupted transfer, use the same directory and entry.
fluidbox download "$RUN" "$ENTRY_ID" --to ./result.bin --resume
```

Use a trusted, existing destination directory without symlink components.
The CLI stores a private `.fluidbox-<sha256>.part` there, checks length and
SHA-256 across the saved prefix and new bytes, and publishes without replacing
an existing file. On a digest mismatch, discard the bad partial before
starting fresh. Treat even verified files as untrusted.

The API mirrors these commands under `/v1/sessions/{id}/outputs`. The list
returns `views`, `review`, `entries` and `next`. Each entry has an opaque ID,
a parent ID (empty at the root), raw component bytes in `name_hex`, and a
display `name` when valid UTF-8. Follow parent IDs across pages to reconstruct
paths. The `change` field compares the actual initial and final trees.
Deleted entries have their original metadata. Links have a hex target.
Directories, special files, links, deletions and unreadable entries have
no downloadable body. Modes record Unix permission bits. Ownership, ACLs,
extended attributes, hard-link topology and sparse extents are outside this
format. Regular files preserve their logical bytes.

Read metadata at `/{entry}` under the list route. Append `/content` for
an attachment. A single `Range: bytes=1048576-` resumes at that byte.
Expect 206 and a matching Content-Range. Invalid ranges return 416.
Check the completed length and the whole-file digest in `X-Content-SHA256`.
A broken response can mean interrupted transport, expiry or corrupt storage.
Each new request checks access again.

### Interpret the result

Run outcome, capture and Git review are independent. Historical runs have
an empty views list and retain the original artifacts endpoint.
A complete capture includes the whole readable tree. An incomplete capture
publishes readable files with explicit per-entry errors. A failed capture
has no published manifest. While pending or in progress, inspect `verified`
and `reason` on each view and the `workspace.output` events.

A complete zero-byte patch means no Git changes. Ignored files can still
have changed. Only a complete capture and complete patch permit patch
download. For `review=full_patch`, pass the patch view's UUID to the same
download command. Review and run `git apply --check` in a clean checkout
of the starting revision before applying. Git runs separately in isolated
scratch. Its own resource or time limits can make review unavailable.
The legacy diff row holds an intact text patch up to 8 MiB or an explicit
marker. Larger or non-text patches stay available as bytes. Never apply a
marker, preview or interrupted download.

### Retention and recovery

The server freezes the private snapshot policy and
`FLUIDBOX_OUTPUT_RETENTION_SECS` (default 604800, seven days) at creation.
Each published view expires from publication. After the run finishes,
`DELETE /v1/sessions/{id}/outputs` revokes both views immediately and
idempotently. The cleanup worker retries physical removal asynchronously.
Deleting private outputs does not delete inline artifacts or summaries.

The worker reads an exited runner's tree without following links or crossing
mounts. The server checkpoints verified 1 MiB blocks, renews ownership during
transfer and publishes the manifest atomically. There is no overall capture
timer. A stalled read or write can fail after 120 seconds. On interruption,
restore the same database, data directory, provider and storage configuration.
Leave the runner and workspace intact. The finalizer automatically reclaims
a stale claim after seven minutes, rechecks the source and verified prefix,
and resumes. Three consecutive capture failures without a new checkpoint
end the attempt. Inspect the recorded reason, restore capacity or connectivity
promptly, and rerun the task if the source has been lost or cleaned up.
Storage capacity, pod lifetime, node loss and filesystem permissions can
prevent capture. Kubernetes shares the pod network and the runner's existing
pod deadline and ephemeral-storage budget. Account for collection when
sizing those infrastructure limits.

### Upgrade and rollback

Drain running sessions before changing versions. Apply migrations 0035 and
0036 with the normal migrator and use matching server and `workspaced` images.
For local Docker run `just collector-build`. The worker has no storage
credentials. The server uses the archive backend settings with separate
`outputs-v1/archives` storage under the data directory or
`workspace-outputs-v1/` under the configured S3 prefix. Keep storage private,
protect backups and exclude the output prefix from input lifecycle policies.
Keep the backend, prefix and data directory stable while references exist.

Before rolling back, finish pending captures and export needed results.
Preserve the new tables and objects. Older servers cannot serve the new
routes and their archive sweep can reclaim nested S3 keys. Isolate those
keys from the old sweep or drain and expire them before rollback. Never run
old and new finalizers against the same sessions.

## Runs started by machines

API triggers, schedules, and connected-service events all converge on the
same creation path and freeze the same RunSpec — with the invocation context
recorded (which subscription, which delivery, which actor). See
[Triggers & schedules](./triggers.md). Results can be delivered outward by
signed, retrying webhooks — decoupled from the run, so a dead receiver never
affects one.

## Next

- [Approvals](./approvals.md) — the pause in the middle
- [The permission gate](./governance.md) — how each `tool.decision` is made
- [API overview](./api.md) — credentials, errors, and the full surface
