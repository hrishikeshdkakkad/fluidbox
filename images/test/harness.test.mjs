// Run on stdin in each built image with --network=none. The real SDK,
// entrypoint and contract use only this loopback control plane.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs";
import http from "node:http";
import test from "node:test";

const coding = ["pi", "fx"].find(name => fs.existsSync("/opt/fluidbox-runner/" + name + "-runner"));
const root = coding ? "/opt/fluidbox-runner" : "/opt/fluidbox";
const script = coding ? coding + "-runner/runner/index.mjs" : "perplexity-runner/index.mjs";
const mcp = "mcp__ws__workspace_file_count";
const manifest = { servers: [{
  class: "sandbox", name: "ws", command: "node",
  args: ["/opt/fluidbox-runner/servers/workspace-info.mjs"],
  tools: [{ name: "workspace_file_count", input_schema: { type: "object", properties: {} } }],
}] };
const task = "latest Rust release";

const cases = [["allow"], ["deny"]];
// Fireworks model ids are paths, and its models stream their reasoning in a
// field OpenAI does not use. It must stay out of the answer and the timeline.
const REASONING = "PRIVATE_REASONING";
if (coding) cases.push(["allow", "accounts/fireworks/models/glm-5p3-flash"]);
if (coding === "pi") cases.push(["turn limit"]);
for (const [decision, model = coding ? "gpt-5.4-mini" : "perplexity-search"] of cases) {
  const limited = decision === "turn limit";
  const fireworks = model.startsWith("accounts/fireworks/");
  test((coding || "Search SDK") + " " + decision + " " + model, { timeout: 20000 }, async t => {
    let events = "";
    let result;
    let turns = 0;
    let permissions = 0;
    let searches = 0;
    const server = http.createServer(async (req, res) => {
      let data = "";
      for await (const chunk of req) data += chunk;
      const body = JSON.parse(data);
      let reply = {};
      const auth = req.headers.authorization;
      if (req.url.endsWith("/permission")) {
        permissions++;
        assert.equal(auth, "Bearer tool");
        if (coding && permissions === 2) {
          assert.equal(body.tool, mcp);
          assert.deepEqual(body.input, {});
        } else {
          assert.equal(body.tool, coding ? "Write" : "WebSearch");
          assert.deepEqual(body.input, coding
            ? { file_path: "/workspace/" + decision, content: "verified" }
            : { query: task });
        }
        reply = { decision: limited ? "deny" : decision };
      } else if (req.url === "/internal/llm/v1/chat/completions") {
        assert.equal(auth, "Bearer llm");
        assert.equal(body.model, model);
        assert.equal(body.stream_options.include_usage, true);
        assert.equal(body.max_completion_tokens, 8192);
        assert.ok(body.tools.every(t => t.type === "function"));
        assert.deepEqual(body.tools.map(t => t.function.name).sort(), ["Bash", "Read", "Write", mcp]);
        assert.deepEqual(Object.keys(body).sort(), [
          "max_completion_tokens", "messages", "model", "stream", "stream_options", "tools",
        ]);
        assert.ok(body.messages.some(m => m.content?.includes(task)));
        assert.ok(body.messages.some(m => m.content?.includes("Run instructions")));
        assert.ok(!JSON.stringify(body).includes("REPO_OVERRIDE"));
        assert.ok(body.messages.every(m => m.content == null || typeof m.content === "string"));
        turns++;
        const first = turns === 1;
        if (limited) assert.equal(turns, 1);
        if (turns === 2) assert.match(body.messages.at(-1).content, decision === "allow" ? /Saved/ : /Denied/);
        if (turns === 3) assert.match(body.messages.at(-1).content, decision === "allow" ? (coding === "pi" ? /files.*3/ : /files.*1/) : /denied/i);
        const delta = turns <= 2 ? {
          tool_calls: [{ index: 0, type: "function", id: "call_" + turns, function: {
            name: first ? "Write" : mcp,
            arguments: first ? JSON.stringify({ file_path: decision, content: "verified" }) : "{}",
          } }],
        } : { content: "Finished" };
        res.writeHead(200, { "content-type": "text/event-stream" });
        if (fireworks) {
          const thinking = { index: 0, delta: { reasoning_content: REASONING }, finish_reason: null };
          res.write("data: " + JSON.stringify({ choices: [thinking] }) + "\n\n");
        }
        const choice = { index: 0, delta, finish_reason: delta.tool_calls ? "tool_calls" : "stop" };
        res.write("data: " + JSON.stringify({ choices: [choice] }) + "\n\n");
        res.end('data: {"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":4}}\n\ndata: [DONE]\n\n');
        return;
      } else if (req.url === "/internal/perplexity/sdk/search/web") {
        searches++;
        assert.equal(auth, "Bearer tool");
        assert.deepEqual(body, { query: { origin: task }, size: 5 });
        reply = { total: 1, hits: [{
          title: "Release", url: "https://example.org", domain: "example.org",
          snippet: "Rust news", summary: "", date: null, last_updated: null,
        }] };
      } else {
        assert.equal(auth, "Bearer control");
        if (req.url.endsWith("/result")) result = body;
        if (req.url.endsWith("/events")) events += data;
      }
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify(reply));
    });
    server.listen(0, "127.0.0.1");
    await once(server, "listening");
    t.after(() => server.close());
    if (coding === "pi") {
      fs.mkdirSync("/workspace/.pi", { recursive: true });
      fs.writeFileSync("/workspace/.pi/SYSTEM.md", "REPO_OVERRIDE");
      fs.writeFileSync("/workspace/.pi/settings.json", JSON.stringify({ defaultTools: ["bash"] }));
    }
    const child = spawn(root + "/runner-lib/entrypoint.sh", [process.execPath, root + "/" + script], {
      stdio: "inherit",
      env: {
        PATH: process.env.PATH, HOME: process.env.HOME, FLUIDBOX_SESSION_ID: "test",
        FLUIDBOX_CONTROL_URL: "http://127.0.0.1:" + server.address().port,
        FLUIDBOX_MAX_TURNS: limited ? "1" : "10",
        FLUIDBOX_TASK: task, FLUIDBOX_SYSTEM_PROMPT: "Run instructions", FLUIDBOX_MODEL: model, FLUIDBOX_TOOL_TOKEN: "tool",
        FLUIDBOX_SESSION_TOKEN: "control", ...(coding ? { FLUIDBOX_LLM_TOKEN: "llm", FLUIDBOX_CAPABILITIES: JSON.stringify(manifest) } : {}),
      },
    });
    t.after(() => child.kill());
    const [code] = await once(child, "exit");
    if (limited) {
      assert.equal(turns, 1);
      assert.equal(permissions, 1);
      assert.equal(code, 1);
      assert.equal(result?.outcome, "failed");
      assert.match(result.summary, /turn limit/);
      return;
    }
    assert.equal(permissions, coding ? 2 : 1, JSON.stringify(result));
    assert.equal(searches, !coding && decision === "allow" ? 1 : 0);
    assert.equal(turns, coding ? 3 : 0);
    const failed = !coding && decision === "deny";
    assert.equal(result?.outcome, failed ? "failed" : "completed", JSON.stringify(result));
    assert.equal(code, failed ? 1 : 0);
    if (coding) assert.equal(fs.existsSync("/workspace/" + decision), decision === "allow");
    assert.ok(!events.includes(REASONING) && !result.summary.includes(REASONING));
    assert.match(result.summary, coding ? /Finished/ : failed ? /denied/ : /Release.*example.org.*Rust news/s);
  });
}
