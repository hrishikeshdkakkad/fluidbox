"""The person at the keyboard for e2e-cli-session.sh.

Drives the real CLI on a pseudo-terminal: signs in (playing the browser), then
types into the session. Writes one `ok|no<TAB>what` line per check to
$WORK/results and the raw screen to $WORK/screen.
"""

import hashlib
import json
import os
import pty
import re
import secrets
import select
import subprocess
import threading
import time
import urllib.parse
import urllib.request

E = os.environ
API, IAPI, WORK = E["API"], E["IAPI"], E["WORK"]
results = open(f"{WORK}/results", "w")
screen = open(f"{WORK}/screen", "wb")


def check(good, what):
    results.write(f"{'ok' if good else 'no'}\t{what}\n")
    results.flush()
    return good


def call(url, body=None, headers=None):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(url, data, {"content-type": "application/json", **(headers or {})})
    with urllib.request.urlopen(req, timeout=60) as r:
        text = r.read().decode()
    try:
        return json.loads(text)
    except ValueError:
        return text


def sql(statement):
    out = subprocess.run(["psql", E["DBURL"], "-tAqc", statement], capture_output=True, text=True)
    return out.stdout.strip()


class Terminal:
    def __init__(self, *args):
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.chdir(WORK)
            env = {"PATH": E["PATH"], "HOME": E["HOME"], "TERM": "xterm", "FLUIDBOX_NO_BROWSER": "1"}
            os.execve(E["CLI"], [E["CLI"], *args], env)
        self.seen = ""

    def until(self, pattern, secs=15):
        """Text up to and including `pattern`, consumed; None on timeout."""
        end = time.time() + secs
        while time.time() < end:
            plain = re.sub(r"\x1b\[[0-9;?]*[A-Za-z]", "", self.seen)
            m = re.search(pattern, plain)
            if m:
                self.seen = plain[m.end():]
                return plain[: m.end()]
            if select.select([self.fd], [], [], 0.1)[0]:
                try:
                    chunk = os.read(self.fd, 65536)
                except OSError:  # the other end is closed
                    time.sleep(0.05)
                    return None
                screen.write(chunk)
                screen.flush()
                self.seen += chunk.decode(errors="replace")
        return None

    def prompt(self):
        """Wait for an EMPTY prompt. Its hint is the marker: the bare `› ` is
        also redrawn while a line is being edited."""
        return self.until(r"/ for commands")

    def type(self, text):
        os.write(self.fd, text.encode())

    def exit_code(self, secs=10):
        end = time.time() + secs
        while time.time() < end:
            # Keep reading: a process that exits with output still unread on a
            # terminal waits for it to drain.
            self.until(r"(?!)", 0.1)
            pid, status = os.waitpid(self.pid, os.WNOHANG)
            if pid:
                return os.waitstatus_to_exitcode(status)
            time.sleep(0.05)
        os.kill(self.pid, 9)
        return None


# ── Signing in ────────────────────────────────────────────────────────────
t = Terminal("login", "--url", API)
shown = t.until(r"/v1/auth/cli\?\S+\s") or ""
link = re.search(r"\S+/v1/auth/cli\?\S+", shown)
if not check(link, "login prints the address to open"):
    raise SystemExit
asked = dict(urllib.parse.parse_qsl(urllib.parse.urlparse(link.group()).query))
asked["port"] = int(asked["port"])
cookie = {"cookie": f"__Host-fbx_web={E['WEB']}", "x-fluidbox-csrf": "1"}
sent = call(f"{API}/v1/auth/cli/approve", asked, cookie)
page = call(sent["redirect"])
check("go back to your terminal" in page, "the browser is told to go back")
check(t.until(r"signed in as dana@acme\.test"), "the CLI says who it signed in")
check(t.exit_code() == 0, "login exits 0")

# ── The session ───────────────────────────────────────────────────────────
t = Terminal()
check(t.until(r"each message starts a fresh run"), "the session opens without asking to sign in")
t.prompt()


def latest():
    return sql("select id || ' ' || status from sessions order by created_at desc limit 1").split(" ")


def start(task):
    t.type(task + "\r")
    t.until(r"● running", 30)
    return latest()[0]


run = start("check the disk health of this computer")
check(latest()[1] == "running", "a typed message starts a run and follows it")

# Play the sandbox: ask the gate for something the policy sends to a person.
token = f"fbx_sess_{secrets.token_hex(32)}"
digest = hashlib.sha256(token.encode()).hexdigest()
sql(
    "begin; set local fluidbox.bypass = 'system_worker';"
    "insert into api_tokens (id, tenant_id, kind, session_id, token_sha256, expires_at)"
    f" select gen_random_uuid(), tenant_id, 'session', id, '{digest}', now() + interval '1 hour'"
    f" from sessions where id = '{run}'; commit;"
)
verdict = {}


def ask_gate():
    try:
        verdict.update(
            call(
                f"{IAPI}/internal/sessions/{run}/permission",
                {"tool_call_id": "t1", "tool": "Bash", "input": {"command": "curl https://example.com"}},
                {"authorization": f"Bearer {token}"},
            )
        )
    except Exception as e:  # reported by the check below
        verdict["error"] = str(e)


gate = threading.Thread(target=ask_gate)
t.type("typed too early\r")  # must not become the answer
time.sleep(0.3)
gate.start()
check(t.until(r"APPROVAL NEEDED"), "an approval interrupts the timeline")
t.until(r"\[d\] deny")
time.sleep(0.2)
check(not verdict, "text typed before the question does not answer it")
t.type("a\r")
gate.join(20)
check(verdict.get("decision") in ("allow", "allowed", "approved") or verdict.get("behavior") == "allow",
      f"answering in place lets the call through ({json.dumps(verdict)[:120]})")

t.until(r"approved_once", 10)
t.type("\x03")
check(t.until(r"\[l\] leave it running"), "Ctrl-C asks what to do")
t.type("s\r")
check(t.until(r"✖ cancelled", 40), "stopping it ends in one closing line")
check(latest() == [run, "cancelled"], "the run was really stopped")

# The reader for approvals must be gone: the next line is a new message.
t.prompt()
second = start("now check it again please")
check(second != run and latest()[1] == "running", "the next message starts another run")
t.type("\x03")
t.until(r"\[l\] leave it running")
t.type("l\r")
check(t.until(r"still running as"), "a run can be left going")
t.prompt()
t.type("/runs\r")
check(t.until(second), "/runs lists it")
t.prompt()
t.type("/nonsense here\r")
check(t.until(r"there is no /nonsense"), "an unknown command is refused")
check(latest()[0] == second, "and starts nothing")
t.prompt()
t.type("/stop\r")
check(t.until(r"stopping"), "/stop ends the last run")
t.prompt()
t.type("\x04")
check(t.exit_code() == 0, "the session ends cleanly")
