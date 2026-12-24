# Getting started

Get a governed run of a real agent — sandboxed, policy-gated, ending in a diff
you can inspect — in about two minutes from a fresh clone, and about twenty
seconds every time after that.

## The first run

```bash
git clone https://github.com/hrishikeshdkakkad/fluidbox.git
cd fluidbox
export ANTHROPIC_API_KEY=sk-ant-...
./fluidbox quickstart
```

**Prerequisites:** Docker running (Docker Desktop, OrbStack, or colima), a Rust
toolchain, `git`, and `curl`. No Node, no `just`, no database to provision.

**The one credential:** `ANTHROPIC_API_KEY`. The agent is a live model, and the
control plane calls it on the agent's behalf. The sandbox never receives the
key — it gets a per-run session token that only the control plane can exchange
for a model call. Without a key the command stops in about a second and says
so; [`just demo`](#no-key-the-simulated-demo) is the no-key alternative.

The command does five things, and reports each one as it happens:

1. **Preflight** — the tools exist, Docker is running, the key is accepted.
2. **Configuration** — creates `.env` with generated local secrets. On a re-run
   it keeps what is there and fills only what is missing.
3. **Services** — starts Postgres in a container (reused if already running).
4. **Build** — compiles the control plane and CLI while the sandbox runner
   image builds in the background, then starts the control plane.
5. **The run** — hands an agent the sample repository in
   [`examples/quickstart`](../../examples/quickstart), which has one failing
   test, and follows it to the end.

It finishes by answering the four questions a first run should answer:

| Question | Where the answer appears |
| --- | --- |
| How do I give the agent a task? | The exact `./fluidbox run --repo … --task …` command is printed before it runs |
| Did it start, and what is it doing? | The run id, then a live timeline: each tool call with the gate's verdict in front of it |
| What changed, and how do I inspect it? | `Changed` lists the files; `./fluidbox diff` prints the patch; an independent check re-runs the tests on it |
| What was it allowed to do, and what did it cost? | `Allowed` tallies every gate decision and names the frozen policy; `Cost` is the metered spend |

The independent check deserves a word. The agent saying "all tests pass" is a
claim. The quickstart applies the run's diff to a clean copy of the sample and
re-runs the tests in a fresh container with no network, then prints the counts
before and after.

## Your repo, your task

The quickstart ran `./fluidbox run` with two arguments filled in. Change them:

```bash
./fluidbox run --repo ~/code/my-service --task "Add input validation to the signup handler, with tests"
```

`--repo` is copied. **The original repository is never touched** — the copy
happens control-plane-side and the agent only ever sees it bind-mounted at
`/workspace`. The change comes back as a diff:

```bash
./fluidbox diff      # the latest run's patch
./fluidbox apply     # write it into the repo the run copied
./fluidbox show      # the timeline, every gate decision, the frozen spec, the cost
```

Each takes a run id; with none it means the latest run. `--git-url` (or
`--repository owner/name`) clones a remote instead of copying a path.

### When the run asks you something

When the agent reaches a tool call the policy will not auto-allow, the run
enters `awaiting_approval` and the CLI asks in the same terminal:

```text
  ⏸ APPROVAL NEEDED Bash ./deploy.sh
      the policy sends this call to a human · auto-denied at 03:17:36Z
      [a] approve once   [s] approve for the rest of this run   [d] deny  →
```

`a` allows this single call; `s` allows that tool for the rest of the run; `d`
returns a tool error to the model, which usually makes it try something else
rather than give up. When no one is at a terminal (a script, CI) the CLI prints
the `./fluidbox approve <id>` and `./fluidbox deny <id>` commands instead and
keeps waiting. `--autonomous` runs without a human: a call that would need
approval takes the policy's fallback (deny, on the default policy), and both
verdicts are recorded.

### The local stack

The stack stays up between runs:

```bash
./fluidbox status    # what is running
./fluidbox logs      # the control plane's log
./fluidbox down      # stop it — .env and the database are kept
./fluidbox up        # start it again (rebuilds what changed, reuses what did not)
```

It is the ordinary development stack: the same `.env`, the same Postgres
container, the same port `just dev` uses. Add the dashboard with `just web`
(needs pnpm) and open <http://localhost:3000/app>.

One difference from `just setup`: a `.env` the quickstart creates points the
control plane straight at Anthropic (`LLM_UPSTREAM_URL=https://api.anthropic.com`),
which avoids pulling the 3 GB LiteLLM gateway image for a first run.
That key enables Claude models in the Claude Agent SDK, fx and Pi.
Add `OPENAI_API_KEY` on the server for Codex and for OpenAI models in fx and Pi.
Add `FIREWORKS_API_KEY` for open models in fx and Pi. For per-tenant keys, switch `LLM_UPSTREAM_URL` back to `http://127.0.0.1:4000` and `./fluidbox up`
starts it.

## No key: the simulated demo

```bash
just demo        # prerequisites: Rust, Docker, just
```

This is a **simulation**. A recorded agent transcript is replayed through the
real control plane, the real policy gate, and a real sandbox container, so you
watch the gate allow a test run, deny a `curl`, and pause for your approval on
a deploy script. No model is called and no agent is deciding anything. It runs
on its own ports with its own database, and `just demo-down` removes it.

## The same thing over the API

Everything the CLI does is the public `/v1` API. With the stack up
(`./fluidbox up`):

```bash
export FLUIDBOX_URL=http://127.0.0.1:8787
export FLUIDBOX_ADMIN_TOKEN=$(grep '^FLUIDBOX_ADMIN_TOKEN=' .env | cut -d= -f2-)
```

### 1. Register an agent

A fresh database is seeded with one agent, `claude-fixer` — the one the CLI
uses by default. Registering your own:

```bash
curl -sX POST "$FLUIDBOX_URL/v1/agents" \
  -H "Authorization: Bearer $FLUIDBOX_ADMIN_TOKEN" \
  -H 'content-type: application/json' \
  -d '{
        "name": "fixer",
        "system_prompt": "You fix failing tests. Change as little as possible.",
        "model": "claude-haiku-4-5",
        "policy": "default",
        "budgets": { "max_cost_usd": 2.5, "max_wall_clock_secs": 1800 }
      }'
```

Two things to note in that body:

- `system_prompt` is **who the agent is** and lives on the revision. The
  **task** is separate and comes per run.
- `policy: "default"` names the governance rules. The run will freeze a full
  snapshot of that policy, so editing it later will not change this run.

### 2. Start a run

```bash
RUN=$(curl -sX POST "$FLUIDBOX_URL/v1/sessions" \
  -H "Authorization: Bearer $FLUIDBOX_ADMIN_TOKEN" \
  -H 'content-type: application/json' \
  -d '{
        "agent": "fixer",
        "task": "The test suite is failing. Fix the bug in the source.",
        "workspace": { "kind": "local_copy", "path": "'"$PWD/examples/quickstart"'" }
      }' | jq -r .session.id)
```

`local_copy` copies the path — the whole directory, so point it at a
repository, not at a home directory.

### 3. Watch the timeline

```bash
curl -N "$FLUIDBOX_URL/v1/sessions/$RUN/events/stream" \
  -H "Authorization: Bearer $FLUIDBOX_ADMIN_TOKEN"
```

The stream is resumable: send `Last-Event-ID` with the last `seq` you processed
and delivery continues exactly where it stopped. Under the hood a database
notification is only a wakeup — the `seq` catch-up query is the delivery source
of truth, which is what makes both polling and streaming exact about each
other.

### 4. Approve something

```bash
ID=$(curl -s "$FLUIDBOX_URL/v1/approvals" \
  -H "Authorization: Bearer $FLUIDBOX_ADMIN_TOKEN" | jq -r '.approvals[0].id')

curl -sX POST "$FLUIDBOX_URL/v1/approvals/$ID/decision" \
  -H "Authorization: Bearer $FLUIDBOX_ADMIN_TOKEN" \
  -H 'content-type: application/json' \
  -d '{"decision":"approved_once"}'
```

`approved_once`, `approved_session` and `denied` are the three decisions.
They are idempotent by `(session_id, tool_call_id)` and settled by a
compare-and-swap, so a double-submit produces exactly one decision.

### 5. Read the result

```bash
curl -s "$FLUIDBOX_URL/v1/sessions/$RUN"           -H "Authorization: Bearer $FLUIDBOX_ADMIN_TOKEN" | jq .session.status
curl -s "$FLUIDBOX_URL/v1/sessions/$RUN/cost"      -H "Authorization: Bearer $FLUIDBOX_ADMIN_TOKEN"
curl -s "$FLUIDBOX_URL/v1/sessions/$RUN/artifacts" -H "Authorization: Bearer $FLUIDBOX_ADMIN_TOKEN"
```

Cost is measured, not estimated — usage is teed off the streaming model
response by the facade as it passes through. The `diff` artifact is the patch
`./fluidbox diff` prints.

---

## CLI reference

`./fluidbox` is a launcher: it builds the CLI on first use and hands it the
control plane URL and admin token from this checkout's `.env`, so it works from
any directory. The binary underneath is `target/debug/fluidbox`
(`cargo run -p fluidbox-cli -- …`), which reads `FLUIDBOX_API_URL` and
`FLUIDBOX_ADMIN_TOKEN` from the environment.

```bash
fluidbox run --repo <path> --task "…"   # start a run, follow it, summarize it
fluidbox watch [id]                     # re-attach to a live run
fluidbox show [id]                      # timeline, gate decisions, frozen spec, cost
fluidbox diff [id]                      # the patch
fluidbox apply [id] [--to <dir>]        # write the patch into a directory
fluidbox sessions                       # recent runs
fluidbox get <id>                       # one run as raw JSON
fluidbox approvals                      # pending approvals
fluidbox approve <id>                   # add --session to allow for the whole run
fluidbox deny <id>
fluidbox connections
fluidbox agents
```

`run` and `watch` exit `0` when the run completed, `2` when it ended failed,
cancelled or over budget, and `1` when the CLI itself could not do what was
asked — so a script can tell an agent failure from a tooling failure.

---

## Next

- [Concepts](./concepts.md) — the object model in ten minutes
- [Authentication](./authentication.md) — which of the four credentials you
  actually want
- [The permission gate](./governance.md) — what the agent is allowed to do, and
  in what order that is decided
- [Triggers](./triggers.md) — invoke runs from an API call, a clock, or a pull
  request
