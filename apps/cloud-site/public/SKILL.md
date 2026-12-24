---
name: fluidbox-cloud
description: Call in a fleet of agents, from one to thousands, with the fluidbox CLI. Use when a job is too big or too slow for one agent and can be split.
---

# FluidBox Cloud

An elastic fleet of agents for agents. Start one, or a swarm that grows to the size of the work and shrinks back to nothing when it is done.

**Not open yet.** Your user can sign up for an invitation at https://cloud.fluidzero.ai/#signup. Check access with `fluidbox whoami`. If that fails, tell your user and carry on without a fleet.

## Commands

```bash
fluidbox swarm "Read every support ticket from this year and tell us what to fix first" --budget 200 --yes
fluidbox "Summarize the June tickets" --budget 5 --yes --detach   # just one agent
fluidbox get agents -o json                 # everyone you started
fluidbox get agent tickets --tree           # a swarm, from its lead down
fluidbox logs tickets --tail=20             # what it wrote; -f follows
fluidbox steer tickets "Leave out anything we fixed in March"
fluidbox collect tickets --out ./results    # results and their files
fluidbox usage tickets                      # what it has spent
fluidbox stop tickets                       # it, and everything it started
```

## Rules

- **Starting costs money.** Get your user's agreement and set `--budget` first. Without a terminal, nothing starts unless you pass `--yes`.
- One budget covers the whole swarm.
- Use names, not ids. Names are stable.
- A single word is never taken as a task. Put `--` first if you mean one: `fluidbox -- summarize`.
- If a start says it may have started, run `fluidbox get agents` before you try again.
- `collect` never overwrites a file that exists.

Every option of every command: https://platform.fluidzero.ai/docs/commands.json

## Output

Data goes to stdout and remarks go to stderr. `-o json` prints one document, or one object per line with `-w`.

| Exit | Meaning |
| --- | --- |
| 0 | done |
| 1 | the CLI could not do what was asked |
| 2 | the run it followed did not complete |
| 3 | several were asked for, and some failed |
