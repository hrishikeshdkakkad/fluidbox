// One-shot harnesses share the same lifetime, even when the SDK is a child.
import { loadRunnerEnv, requireEnv, RunnerClient } from "./contract.mjs";

export async function runTask(name, run) {
  requireEnv("FLUIDBOX_TOOL_TOKEN");
  const env = loadRunnerEnv();
  delete process.env.FLUIDBOX_SESSION_TOKEN;
  delete process.env.FLUIDBOX_SESSION_TOKEN_FD;
  const client = new RunnerClient(env);
  const controller = new AbortController();
  client.onQuiesce(() => {
    controller.abort();
    // A permission wait can outlive cancellation. The finalizer owns /result.
    process.exit(0);
  });
  client.startHeartbeat();
  client.startTokenRenew();
  let outcome = "completed";
  let summary;
  try {
    await client.emit("harness", {
      type: "agent.message", data: { role: "system", text: name + " starting" },
    });
    summary = await run(env, client, controller.signal);
    if (!summary?.trim()) throw new Error("No final answer");
    await client.emit("agent", {
      type: "agent.message", data: { role: "assistant", text: summary },
    });
  } catch (error) {
    outcome = "failed";
    // Provider error bodies may echo credentials, prompts, or search terms.
    summary = error instanceof RunnerError ? error.message : name + " failed";
  }
  client.stopHeartbeat();
  client.stopTokenRenew();
  try {
    await client.postResult(outcome, summary);
  } catch {
    console.error(name + " could not deliver the result");
    process.exit(1);
  }
  process.exit(outcome === "completed" ? 0 : 1);
}

export class RunnerError extends Error {}
