# The CLI

Install it, type `fluidbox`, and say what you want done. The agent runs on the
server; your terminal shows it working and asks you when it needs approval.

## Install

macOS and Linux, without sudo:

```bash
curl -fsSL https://raw.githubusercontent.com/hrishikeshdkakkad/fluidbox/main/install.sh | sh
```

It installs to `~/.local/bin`. Downloads are attached to each release, starting
with the first one after 0.8.0. From a checkout, `./fluidbox` is the same CLI
and signs you in to the local server by itself.

## Sign in

```bash
fluidbox login --url https://fluidbox.example.com
```

Your browser opens, shows who you are signed in as and which computer is asking,
and you approve. Later commands use that server until you sign in to another.
`fluidbox whoami` shows where you are, and `fluidbox logout` signs out on this
computer.

A server without user accounts has no browser sign-in. Give it the admin token
instead:

```bash
fluidbox login --url http://127.0.0.1:8787 --with-token < token-file
```

Sign-ins are kept in `~/.fluidbox/credentials.json`, readable only by you. Each
token is used only for the server that issued it.

## A session

```text
$ fluidbox

  fluidbox  fluidbox.example.com
  claude-fixer
  each message starts a fresh run · /help for commands · Ctrl-D to leave

› check the disk health of this computer
```

**Each message starts a fresh run.** The agent does not remember the previous
message, so say everything it needs in one.

| Command | What it does |
| --- | --- |
| `/agent [name]` | choose who does the work |
| `/device [name\|off]` | choose which enrolled computer to work on |
| `/repo [owner/name\|url\|folder\|off]` | choose which code to work on |
| `/auto [on\|off]` | run without asking for approvals |
| `/runs`, `/show`, `/watch`, `/stop` | look at runs, follow one, stop one |
| `/diff`, `/apply [folder]` | see what the last run changed, and take it |
| `/login`, `/logout`, `/help`, `/exit` | |

Tab completes commands, agents and computers. Press Ctrl-C during a run to stop
it or to leave it running; a run you leave keeps going on the server.

`/repo .` depends on where the server is. A server on your own computer copies
the folder. A server elsewhere cannot read it, so the CLI uses the folder's
GitHub remote instead and tells you that unpushed changes are not included.

## One task

```bash
fluidbox "Summarize what changed in the last release" --repo acme/api
```

The exit status is 0 if the run completed, 2 if it ended any other way, and 1 if
the CLI could not do what was asked. For scripts, `fluidbox run` has more
options and a stable first line; see [Runs](./runs.md).

A single word is never treated as a task, so a mistyped command does not start a
run.

## Settings

| Variable | Effect |
| --- | --- |
| `FLUIDBOX_API_URL` | the server, instead of the one you signed in to |
| `FLUIDBOX_ADMIN_TOKEN` | a token, instead of your sign-in. With no server named it means a local one |
| `FLUIDBOX_NO_BROWSER` | print the sign-in address without opening it |
| `FLUIDBOX_CREDENTIALS` | where sign-ins are kept |
| `NO_COLOR` | plain text |
