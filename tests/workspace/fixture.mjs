// No model, gateway or persistent credential. Only the normal result RPC.
import fs from "node:fs";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
const env = process.env;
const data = Buffer.alloc(9 * 1024 * 1024 + 7);
for (let i = 0; i < data.length; i++) data[i] = i % 251;
fs.writeFileSync("ignored.unknown", data);
fs.writeFileSync("ignored.txt", "changed");
fs.writeFileSync("code", "after\n");
fs.unlinkSync("old");
fs.writeFileSync("empty", "");
fs.mkdirSync("nested/.git", { recursive: true });
fs.writeFileSync("nested/.git/config", "inert\n");
fs.mkdirSync("empty-dir");
fs.symlinkSync("/outside", "link");
fs.writeFileSync("tool", "executable", { mode: 0o755 });
execFileSync("mkfifo", ["pipe"]);
const response = await fetch(
  env.FLUIDBOX_CONTROL_URL + "/internal/sessions/" + env.FLUIDBOX_SESSION_ID + "/result",
  { method: "POST", headers: { authorization: "Bearer " + env.FLUIDBOX_SESSION_TOKEN,
      "content-type": "application/json" },
    body: JSON.stringify({ outcome: "completed", summary: createHash("sha256").update(data).digest("hex") }) },
);
if (!response.ok) throw Error("result HTTP " + response.status);
