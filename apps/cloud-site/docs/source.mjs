// Everything the docs say. build.mjs turns this into the page, the Markdown and
// commands.json. Edit here and run `node docs/build.mjs`. Text may use `code`.
// Options and exit codes come from the CLI's own --help.

export const intro = {
  title: "FluidBox docs, all on one page",
  text: "FluidBox Cloud gives you a fleet of agents, from one helper to thousands. You direct it with one command, `fluidbox`. There is nothing else to learn, and nothing to set up.",
  notOpen: "It isn’t open yet. Sign up below and you’ll get an invitation with the install command.",
};

export const ideas = [
  ["Agent", "Does one job, in its own microVM, and has a name. You use the name to follow it, change its course or stop it."],
  ["Swarm", "One lead agent and everyone it calls in. You talk to the lead. It splits the work."],
  ["Harness and model", "The software that drives an agent, such as Codex or the Claude Agent SDK, and the model it thinks with. A swarm can mix them."],
  ["Budget", "The most a job may spend. You see it before anything starts, and one budget covers a whole swarm."],
];

export const steps = [
  { say: "Sign in. Your browser opens and you approve.", run: "fluidbox login" },
  { say: "Say what you want done. You see the limit, and nothing starts until you agree.", run: 'fluidbox swarm "Read every support ticket from this year and tell us what to fix first" --budget 200' },
  { say: "See who is working.", run: "fluidbox get agent tickets --tree" },
  { say: "Change course at any time.", run: 'fluidbox steer tickets "Leave out anything we fixed in March"' },
  { say: "Take the result.", run: "fluidbox collect tickets --out ./results" },
];

const start = [
  ["--budget USD", "The most it may spend"],
  ["--name NAME", "What to call it. Taken from the task if you leave it out"],
  ["-l, --label KEY=VALUE", "A label to find it by later. Repeat for more"],
  ["--repo REPO", "Code to work on: owner/name or a URL"],
  ["--detach", "Start it and return at once"],
  ["-y, --yes", "Start without asking"],
];
const which = [
  ["-l, --selector KEY=VALUE", "Only agents with this label"],
  ["-n, --workspace NAME", "Another workspace than your current one"],
];
const json = ["-o json", "Structured output"];

export const commands = [
  {
    id: "start", want: "Give one agent a job", words: "run task launch begin new ask do",
    use: 'fluidbox "TASK"',
    text: "Shows who will do it and what it may cost, asks, then follows the work to its end. Press Ctrl-C to stop watching. The agent keeps going.",
    options: [["-a, --agent NAME", "Who does the job"], ...start],
    example: 'fluidbox "Summarize the June tickets" --budget 5',
    costs: true, asks: true,
  },
  {
    id: "swarm", want: "Start a swarm", words: "many fleet thousands parallel split big team launch",
    use: 'fluidbox swarm "TASK"',
    text: "A lead agent splits the job and calls in others to do the parts. You don’t choose how many.",
    options: [...start, ["--lead NAME", "Choose the lead yourself"], ["--with NAMES", "Choose who works, separated by commas"]],
    example: 'fluidbox swarm "Read every support ticket from this year and tell us what to fix first" --budget 200',
    costs: true, asks: true,
  },
  {
    id: "get", want: "See everyone who is working", words: "list status show agents watch running",
    use: "fluidbox get agents",
    text: "One line for each agent you started. The ones they called in stay under their lead.",
    options: [["-w, --watch", "Stay open and show each change"], ["--all", "Every page, not only the first 50"], ...which, json],
    example: "fluidbox get agents",
    output: `NAME         STATUS    AGE     CURRENT WORK
tickets      Running   6m      Grouping what the readers found
onboarding   Running   8h14m   Drafting the welcome guide
digest       Waiting   11m     Waiting for the July figures`,
  },
  {
    id: "tree", want: "See inside a swarm", words: "children workers who delegated tree",
    use: "fluidbox get agent NAME --tree",
    text: "The lead, and every agent it called in.",
    options: [["--all", "Every page, not only the first 50"], json],
    example: "fluidbox get agent tickets --tree",
    output: `NAME             STATUS      AGE   CURRENT WORK
tickets          Running     6m    Grouping what the readers found
└─ billing-1     Completed   5m    Read 40 tickets
└─ delivery-1    Running     4m    Reading tickets about late parcels
… 2140 more. Use --all or -l`,
  },
  {
    id: "board", want: "See a swarm’s task list", words: "tasks todo plan progress retry add",
    use: "fluidbox board NAME",
    text: "Each task, who has it, and what was said about it.",
    options: [["-w, --watch", "Stay open and show each change"], ['--add "TASK"', "Give the swarm one more task"], ["--retry NUMBER", "Try a failed task again"], json],
    example: 'fluidbox board tickets --add "Check the refunds from May too"',
  },
  {
    id: "describe", want: "Look closely at one agent", words: "detail goal budget events why waiting",
    use: "fluidbox describe agent NAME",
    text: "Its goal, state, budget and recent events, and what it is waiting for.",
    options: [json],
    example: "fluidbox describe agent digest",
  },
  {
    id: "logs", want: "Read what an agent wrote", words: "output follow tail stream history",
    use: "fluidbox logs NAME",
    text: "Prints what it wrote so far.",
    options: [["-f, --follow", "Keep going as new lines arrive"], ["--tail N", "Only the last N records"], ["--since TIME", "Only newer than this: 90s, 10m, 2h or 1d"], ["--timestamps", "Put the time before each line"], ...which, json],
    example: "fluidbox logs -f tickets --tail 20",
  },
  {
    id: "steer", want: "Change what an agent is doing", words: "tell instruct message redirect correct update",
    use: 'fluidbox steer NAME "INSTRUCTION"',
    text: "The agent takes it in at its next safe step. Name several agents to tell them all the same thing.",
    options: [["--all", "Everyone you started"], ["-l, --selector KEY=VALUE", "Everyone with this label"], ["-m, --message TEXT", "The instruction, when it is a single word"], ["-y, --yes", "Send to several without asking"]],
    example: 'fluidbox steer tickets "Leave out anything we fixed in March"',
    costs: true, asks: "when it goes to more than one agent",
  },
  {
    id: "collect", want: "Take the results", words: "download files output finish save result",
    use: "fluidbox collect [NAME]",
    text: "Shows what each agent has produced so far, finished or not. With `--out` it also saves the files. It never replaces a file you already have.",
    options: [["--out DIR", "Save the files here, one folder for each agent"], ["--all", "Everyone whose results are kept"], ["--fresh", "Ask working agents for something newer first"], ["--json", "Structured output"]],
    example: "fluidbox collect tickets --out ./results",
  },
  {
    id: "usage", want: "See what it cost", words: "money spend price budget bill dollars",
    use: "fluidbox usage NAME",
    text: "Spent, set aside and the limit.",
    options: [["--detail", "Split it by agent"], json],
    example: "fluidbox usage tickets --detail",
  },
  {
    id: "resume", want: "Pick a job up again", words: "continue restart follow-up more again",
    use: 'fluidbox resume NAME ["WHAT NEXT"]',
    text: "Brings an agent back with its files. Say what to do next, or leave it out to let it carry on.",
    options: [],
    example: 'fluidbox resume tickets "Now draft a reply for the top three problems"',
    costs: true,
  },
  {
    id: "stop", want: "Stop it", words: "cancel kill end quit halt",
    use: "fluidbox stop NAME",
    text: "Stops the agent and everyone it called in. What they finished is kept.",
    options: [],
    example: "fluidbox stop tickets",
  },
  {
    id: "login", want: "Sign in or out", words: "account auth logout whoami token",
    use: "fluidbox login",
    text: "Opens your browser. `fluidbox whoami` says who you are, and `fluidbox logout` signs you out on this computer.",
    options: [["--with-token", "Read a token from standard input, for a computer with no browser"]],
    example: "fluidbox login",
  },
];

export const rules = [
  "Ask your user before you start anything, and set `--budget`. Starting costs money.",
  "Pass `--yes` once they agree. With no terminal, a command that needs a yes stops and says so. It never waits.",
  "Use `-o json` for data. Data goes to stdout and remarks go to stderr.",
  "Use names, not ids. A name always means the same agent.",
  "If a start says it may have started, run `fluidbox get agents` before you try again.",
  "One word is never taken as a task. For a task that is one word, write `fluidbox -- summarize`.",
];

export const exits = [
  [0, "Done"],
  [1, "The command could not do what was asked"],
  [2, "The job it followed did not complete"],
  [3, "Several were asked for, and some failed"],
];

export const states = [
  ["queued", "Accepted, and not started yet"],
  ["starting", "Getting ready"],
  ["running", "Working"],
  ["waiting", "Waiting for something. `reason` says what"],
  ["paused", "Holding, and able to go on"],
  ["blocked", "Needs someone to act"],
  ["interrupted", "Stopped short. `resume` brings it back"],
  ["stopping", "Being stopped"],
  ["completed", "Finished"],
  ["failed", "Ended without finishing"],
  ["stopped", "Someone stopped it"],
];

export const sample = `{
  "name": "tickets",
  "session_id": "01988a00-0000-7000-8000-000000000001",
  "state": "running",
  "reason": null,
  "attention": false,
  "current_work": "Grouping what the readers found",
  "children": 2144,
  "spent_usd": "161.2000",
  "labels": { "team": "support" }
}`;
