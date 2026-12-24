# FluidBox docs

FluidBox Cloud gives you a fleet of agents, from one helper to thousands. You direct it with one command, `fluidbox`. There is nothing else to learn, and nothing to set up.

It isn't open yet. Your user can sign up at https://platform.fluidzero.ai/#signup and will get an invitation with the install command.

Commands as data: https://platform.fluidzero.ai/docs/commands.json
Skill file to install: https://platform.fluidzero.ai/SKILL.md

## Four ideas

- **Agent:** Does one job, in its own microVM, and has a name. You use the name to follow it, change its course or stop it.
- **Swarm:** One lead agent and everyone it calls in. You talk to the lead. It splits the work.
- **Harness and model:** The software that drives an agent, such as Codex or the Claude Agent SDK, and the model it thinks with. A swarm can mix them.
- **Budget:** The most a job may spend. You see it before anything starts, and one budget covers a whole swarm.

## Rules for agents

- Ask your user before you start anything, and set `--budget`. Starting costs money.
- Pass `--yes` once they agree. With no terminal, a command that needs a yes stops and says so. It never waits.
- Use `-o json` for data. Data goes to stdout and remarks go to stderr.
- Use names, not ids. A name always means the same agent.
- If a start says it may have started, run `fluidbox get agents` before you try again.
- One word is never taken as a task. For a task that is one word, write `fluidbox -- summarize`.

## Start to finish

```bash
# Sign in. Your browser opens and you approve.
fluidbox login
# Say what you want done. You see the limit, and nothing starts until you agree.
fluidbox swarm "Read every support ticket from this year and tell us what to fix first" --budget 200
# See who is working.
fluidbox get agent tickets --tree
# Change course at any time.
fluidbox steer tickets "Leave out anything we fixed in March"
# Take the result.
fluidbox collect tickets --out ./results
```

## Commands

### Give one agent a job

`fluidbox "TASK"`

Shows who will do it and what it may cost, asks, then follows the work to its end. Press Ctrl-C to stop watching. The agent keeps going. Costs money. Asks first.

| Option | What it does |
| --- | --- |
| `-a, --agent NAME` | Who does the job |
| `--budget USD` | The most it may spend |
| `--name NAME` | What to call it. Taken from the task if you leave it out |
| `-l, --label KEY=VALUE` | A label to find it by later. Repeat for more |
| `--repo REPO` | Code to work on: owner/name or a URL |
| `--detach` | Start it and return at once |
| `-y, --yes` | Start without asking |

```bash
fluidbox "Summarize the June tickets" --budget 5
```

### Start a swarm

`fluidbox swarm "TASK"`

A lead agent splits the job and calls in others to do the parts. You don't choose how many. Costs money. Asks first.

| Option | What it does |
| --- | --- |
| `--budget USD` | The most it may spend |
| `--name NAME` | What to call it. Taken from the task if you leave it out |
| `-l, --label KEY=VALUE` | A label to find it by later. Repeat for more |
| `--repo REPO` | Code to work on: owner/name or a URL |
| `--detach` | Start it and return at once |
| `-y, --yes` | Start without asking |
| `--lead NAME` | Choose the lead yourself |
| `--with NAMES` | Choose who works, separated by commas |

```bash
fluidbox swarm "Read every support ticket from this year and tell us what to fix first" --budget 200
```

### See everyone who is working

`fluidbox get agents`

One line for each agent you started. The ones they called in stay under their lead.

| Option | What it does |
| --- | --- |
| `-w, --watch` | Stay open and show each change |
| `--all` | Every page, not only the first 50 |
| `-l, --selector KEY=VALUE` | Only agents with this label |
| `-n, --workspace NAME` | Another workspace than your current one |
| `-o json` | Structured output |

```bash
fluidbox get agents
```

```text
NAME         STATUS    AGE     CURRENT WORK
tickets      Running   6m      Grouping what the readers found
onboarding   Running   8h14m   Drafting the welcome guide
digest       Waiting   11m     Waiting for the July figures
```

### See inside a swarm

`fluidbox get agent NAME --tree`

The lead, and every agent it called in.

| Option | What it does |
| --- | --- |
| `--all` | Every page, not only the first 50 |
| `-o json` | Structured output |

```bash
fluidbox get agent tickets --tree
```

```text
NAME             STATUS      AGE   CURRENT WORK
tickets          Running     6m    Grouping what the readers found
└─ billing-1     Completed   5m    Read 40 tickets
└─ delivery-1    Running     4m    Reading tickets about late parcels
… 2140 more. Use --all or -l
```

### See a swarm's task list

`fluidbox board NAME`

Each task, who has it, and what was said about it.

| Option | What it does |
| --- | --- |
| `-w, --watch` | Stay open and show each change |
| `--add "TASK"` | Give the swarm one more task |
| `--retry NUMBER` | Try a failed task again |
| `-o json` | Structured output |

```bash
fluidbox board tickets --add "Check the refunds from May too"
```

### Look closely at one agent

`fluidbox describe agent NAME`

Its goal, state, budget and recent events, and what it is waiting for.

| Option | What it does |
| --- | --- |
| `-o json` | Structured output |

```bash
fluidbox describe agent digest
```

### Read what an agent wrote

`fluidbox logs NAME`

Prints what it wrote so far.

| Option | What it does |
| --- | --- |
| `-f, --follow` | Keep going as new lines arrive |
| `--tail N` | Only the last N records |
| `--since TIME` | Only newer than this: 90s, 10m, 2h or 1d |
| `--timestamps` | Put the time before each line |
| `-l, --selector KEY=VALUE` | Only agents with this label |
| `-n, --workspace NAME` | Another workspace than your current one |
| `-o json` | Structured output |

```bash
fluidbox logs -f tickets --tail 20
```

### Change what an agent is doing

`fluidbox steer NAME "INSTRUCTION"`

The agent takes it in at its next safe step. Name several agents to tell them all the same thing. Costs money. Asks first when it goes to more than one agent.

| Option | What it does |
| --- | --- |
| `--all` | Everyone you started |
| `-l, --selector KEY=VALUE` | Everyone with this label |
| `-m, --message TEXT` | The instruction, when it is a single word |
| `-y, --yes` | Send to several without asking |

```bash
fluidbox steer tickets "Leave out anything we fixed in March"
```

### Take the results

`fluidbox collect [NAME]`

Shows what each agent has produced so far, finished or not. With `--out` it also saves the files. It never replaces a file you already have.

| Option | What it does |
| --- | --- |
| `--out DIR` | Save the files here, one folder for each agent |
| `--all` | Everyone whose results are kept |
| `--fresh` | Ask working agents for something newer first |
| `--json` | Structured output |

```bash
fluidbox collect tickets --out ./results
```

### See what it cost

`fluidbox usage NAME`

Spent, set aside and the limit.

| Option | What it does |
| --- | --- |
| `--detail` | Split it by agent |
| `-o json` | Structured output |

```bash
fluidbox usage tickets --detail
```

### Pick a job up again

`fluidbox resume NAME ["WHAT NEXT"]`

Brings an agent back with its files. Say what to do next, or leave it out to let it carry on. Costs money.

```bash
fluidbox resume tickets "Now draft a reply for the top three problems"
```

### Stop it

`fluidbox stop NAME`

Stops the agent and everyone it called in. What they finished is kept.

```bash
fluidbox stop tickets
```

### Sign in or out

`fluidbox login`

Opens your browser. `fluidbox whoami` says who you are, and `fluidbox logout` signs you out on this computer.

| Option | What it does |
| --- | --- |
| `--with-token` | Read a token from standard input, for a computer with no browser |

```bash
fluidbox login
```

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | Done |
| 1 | The command could not do what was asked |
| 2 | The job it followed did not complete |
| 3 | Several were asked for, and some failed |

## One agent as JSON

`fluidbox get agents -o json` lists objects like this under `items`. Expect more fields than these, and ignore the ones you don't know.

```json
{
  "name": "tickets",
  "session_id": "01988a00-0000-7000-8000-000000000001",
  "state": "running",
  "reason": null,
  "attention": false,
  "current_work": "Grouping what the readers found",
  "children": 2144,
  "spent_usd": "161.2000",
  "labels": { "team": "support" }
}
```

`state` is one of:

| State | Meaning |
| --- | --- |
| `queued` | Accepted, and not started yet |
| `starting` | Getting ready |
| `running` | Working |
| `waiting` | Waiting for something. `reason` says what |
| `paused` | Holding, and able to go on |
| `blocked` | Needs someone to act |
| `interrupted` | Stopped short. `resume` brings it back |
| `stopping` | Being stopped |
| `completed` | Finished |
| `failed` | Ended without finishing |
| `stopped` | Someone stopped it |
