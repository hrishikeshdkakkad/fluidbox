import {
  createAgentSession, DefaultResourceLoader, ModelRuntime, SessionManager, SettingsManager,
} from "@earendil-works/pi-coding-agent";
import { requireEnv, taskPrompt } from "../../runner-lib/contract.mjs";
import { runTask, RunnerError } from "../../runner-lib/run-task.mjs";
import { connectTools, workspaceTools } from "../../runner-lib/coding-tools.mjs";

function piTool(tool) {
  return {
    name: tool.name, label: tool.name, description: tool.description,
    parameters: tool.inputSchema,
    async execute(_id, args, signal) {
      const result = await tool.execute(args, { signal });
      if (result?.isError) throw new Error(result.text);
      // A connected tool may also return images or embedded resources. Only
      // pass text across FluidBox's text-only Chat Completions route.
      const text = typeof result === "string" ? result
        : result.filter(item => item.type === "text").map(item => item.text).join("\n");
      return { content: [{ type: "text", text: text || "(no text)" }], details: {} };
    },
  };
}

function chatMessage(message) {
  if (!Array.isArray(message.content)) return message;
  if (message.content.some(part => part.type !== "text")) throw new Error("Expected text");
  return { ...message, content: message.content.map(part => part.text).join("\n") };
}

await runTask("Pi", async (env, client) => {
  const token = requireEnv("FLUIDBOX_LLM_TOKEN");
  delete process.env.FLUIDBOX_LLM_TOKEN;
  const clients = [];
  let session;
  try {
    const customTools = [
      ...workspaceTools(env, client, "pi"), ...await connectTools(env, clients),
    ].map(piTool);
    const modelRuntime = await ModelRuntime.create({ modelsPath: null, refreshOnCreate: false });
    modelRuntime.registerProvider("fluidbox", {
      name: "FluidBox", api: "openai-completions", apiKey: token,
      baseUrl: env.CONTROL.replace(/\/$/, "") + "/internal/llm/v1",
      models: [{
        id: env.MODEL, name: env.MODEL, input: ["text"], reasoning: false,
        contextWindow: 128000, maxTokens: 8192,
        // FluidBox accounts for costs using the gateway's authoritative usage.
        cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
      }],
    });
    const model = modelRuntime.getModel("fluidbox", env.MODEL);
    if (!model) throw new RunnerError("Pi could not load the run model");
    const settingsManager = SettingsManager.inMemory({
      retry: { enabled: false, provider: { maxRetries: 0 } },
      compaction: { enabled: false }, cacheWarming: "off",
    });
    // Discover no executable configuration, prompt files or tools from the checkout.
    const agentDir = import.meta.dirname;
    const resourceLoader = new DefaultResourceLoader({
      cwd: agentDir, agentDir, settingsManager, noExtensions: true, noSkills: true,
      noPromptTemplates: true, noThemes: true, noContextFiles: true,
      systemPrompt: "", appendSystemPrompt: [],
      systemPromptOverride: () => env.SYSTEM_PROMPT || "Complete the coding task using the available tools. Verify changes and report the result.",
    });
    await resourceLoader.reload();
    ({ session } = await createAgentSession({
      cwd: env.WORKSPACE, agentDir, settingsManager, resourceLoader, modelRuntime, model,
      sessionManager: SessionManager.inMemory(env.WORKSPACE), thinkingLevel: "off",
      customTools, noTools: "builtin",
    }));
    const allowed = new Set(customTools.map(t => t.name));
    const active = session.getActiveToolNames();
    if (active.length !== allowed.size || active.some(name => !allowed.has(name))) {
      throw new RunnerError("Pi tools differ from the approved manifest");
    }
    let requests = 0;
    session.agent.onPayload = payload => {
      if (++requests > env.MAX_TURNS) throw new Error("Turn limit reached");
      return {
        model: env.MODEL, messages: payload.messages.map(chatMessage), tools: payload.tools,
        stream: true, stream_options: { include_usage: true }, max_completion_tokens: 8192,
      };
    };
    session.subscribe(async event => {
      if (event.type !== "message_end" || event.message.role !== "assistant" ||
          event.message.stopReason !== "toolUse") return;
      const text = event.message.content.filter(c => c.type === "text").map(c => c.text).join("");
      if (text) await client.emit("agent", { type: "agent.message", data: { role: "assistant", text } });
    });
    await session.prompt(taskPrompt(env.TASK, env.WORKSPACE), { expandPromptTemplates: false });
    if (requests > env.MAX_TURNS) throw new RunnerError("Pi reached the model turn limit");
    const last = session.messages.at(-1);
    if (last?.role !== "assistant" || last.stopReason !== "stop") {
      throw new RunnerError("Pi stopped without a completed response");
    }
    return session.getLastAssistantText();
  } finally {
    session?.dispose();
    await Promise.allSettled(clients.map(c => c.close()));
  }
});
