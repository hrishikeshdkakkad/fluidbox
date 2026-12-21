import { execFile } from "node:child_process";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { runTask, RunnerError } from "../runner-lib/run-task.mjs";

await runTask("Perplexity Search", async (env, client, signal) => {
  const verdict = await client.requestPermission("WebSearch", { query: env.TASK }, "perplexity-web");
  if (verdict.decision !== "allow") {
    throw new RunnerError("WebSearch denied. Select a policy that permits WebSearch.");
  }
  // Isolated mode excludes /workspace from module discovery. No control
  // credential, model token, system prompt or workspace content to the SDK.
  const { stdout } = await promisify(execFile)("python3", [
    "-I", fileURLToPath(new URL("./search.py", import.meta.url)),
  ], {
    signal,
    timeout: 120_000,
    cwd: "/tmp",
    env: {
      PATH: process.env.PATH,
      PPLX_SDK_API_KEY: env.TOOL_TOKEN,
      PPLX_SDK_BASE_URL: env.CONTROL.replace(/\/$/, "") + "/internal/perplexity",
      FLUIDBOX_TASK: env.TASK,
    },
  });
  return stdout.trim();
});
