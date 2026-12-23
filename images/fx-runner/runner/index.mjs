import { createFxEngine } from "libfx";
import { requireEnv, taskPrompt } from "../../runner-lib/contract.mjs";
import { runTask, RunnerError } from "../../runner-lib/run-task.mjs";
import { connectTools, workspaceTools } from "../../runner-lib/coding-tools.mjs";

function fxTool(tool) {
  return {
    ...tool,
    async execute(...args) {
      const result = await tool.execute(...args);
      return result?.isError ? { type: "libfx.tool-result", images: [], ...result } : result;
    },
  };
}

// libfx requires HTTPS for non-loopback custom providers. Its fetch hook maps
// this single logical URL to the deployment's internal HTTP(S) listener.
const BASE = "https://fluidbox.invalid/v1";
await runTask("fx", async (env, client, signal) => {
  const token = requireEnv("FLUIDBOX_LLM_TOKEN");
  delete process.env.FLUIDBOX_LLM_TOKEN;
  const clients = [];
  let engine;
  let requests = 0;
  try {
    engine = await createFxEngine({
      provider: {
        name: "fluidbox", baseUrl: BASE,
        models: { [env.MODEL]: {
          contextWindow: 128000, maxOutputTokens: 8192,
          supportsToolUse: true, outputLimitField: "max_completion_tokens",
        } },
      },
      model: env.MODEL,
      instructions: env.SYSTEM_PROMPT || "Complete the coding task with the available tools. Verify changes and report the result.",
      tools: [...workspaceTools(env, client, "fx"), ...await connectTools(env, clients)].map(fxTool),
      fetch(url, init) {
        if (String(url) !== BASE + "/chat/completions" || init.method !== "POST" || ++requests > env.MAX_TURNS) {
          return new Response("Unexpected fx request or turn limit", { status: 400 });
        }
        return fetch(env.CONTROL.replace(/\/$/, "") + "/internal/llm/v1/chat/completions", {
          method: "POST", body: init.body, redirect: "manual", signal: init.signal || signal,
          headers: { "content-type": "application/json", authorization: "Bearer " + token },
        });
      },
    });
    const turn = engine.prompt(taskPrompt(env.TASK, env.WORKSPACE), { signal });
    let answer = "";
    for await (const event of turn) {
      if (event.type === "text_delta") answer += event.delta;
      if (event.type === "tool_start" && answer) {
        await client.emit("agent", { type: "agent.message", data: { role: "assistant", text: answer } });
        answer = "";
      }
    }
    const { stopReason } = await turn.result;
    if (stopReason !== "end_turn") throw new RunnerError("fx stopped: " + stopReason);
    return answer;
  } finally {
    await engine?.close();
    await Promise.allSettled(clients.map(c => c.close()));
  }
});
