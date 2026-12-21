import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { copyFile, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import test from "node:test";

test("the pinned Codex app server accepts the image's governed approval policy", { timeout: 10_000 }, async (t) => {
  const home = await mkdtemp(join(tmpdir(), "fluidbox-codex-startup-"));
  await copyFile(join(process.env.CODEX_HOME, "config.toml"), join(home, "config.toml"));

  const child = spawn("codex", [
    "app-server",
    "-c", "approval_policy=untrusted",
    "-c", "approvals_reviewer=user",
    "-c", `sqlite_home=${JSON.stringify(home)}`,
    "-c", `log_dir=${JSON.stringify(home)}`,
  ], { env: { PATH: process.env.PATH, HOME: home, CODEX_HOME: home } });
  const lines = createInterface({ input: child.stdout });
  const closed = new Promise((resolve) => child.once("close", resolve));
  t.after(async () => {
    lines.close();
    child.kill();
    await closed;
    await rm(home, { recursive: true, force: true });
  });

  let stderr = "";
  child.stderr.setEncoding("utf8").on("data", (data) => { stderr += data; });

  const result = new Promise((resolve, reject) => {
    child.once("error", reject);
    child.stdin.once("error", reject);
    child.once("close", (code) => reject(new Error(`app-server exited (${code}): ${stderr.trim()}`)));
    lines.on("line", (line) => {
      const message = JSON.parse(line);
      if (message.id === 1) resolve(message);
    });
  });

  child.stdin.write(JSON.stringify({
    id: 1,
    method: "initialize",
    params: { clientInfo: { name: "fluidbox-startup-test", version: "1" } },
  }) + "\n");

  assert.match((await result).result?.userAgent ?? "", /^fluidbox-startup-test\/\d+\.\d+\.\d+/);
});
