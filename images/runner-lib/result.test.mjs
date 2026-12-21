import { test } from "node:test";
import assert from "node:assert/strict";
import { RunnerClient } from "./contract.mjs";

const client = new RunnerClient({ CONTROL: "http://127.0.0.1", SESSION: "test" });

test("postResult preserves report bytes and Unicode around the old preview boundary", async t => {
  const sent = [];
  t.mock.method(globalThis, "fetch", async (_url, init) => {
    sent.push(JSON.parse(init.body));
    return new Response(null, { status: 204 });
  });
  for (const n of [3998, 3999, 4000, 4001, 4321]) {
    const summary = " ".repeat(n) + "🎁\n\n  sentinel  \n";
    await client.postResult("completed", summary);
    assert.deepEqual(sent.at(-1), { outcome: "completed", summary });
  }
  await client.postResult("failed", "\ud83d");
  assert.equal(sent.at(-1).summary, "\ufffd");
});

test("only a size rejection gets an explicit omission receipt", async t => {
  const sent = [];
  t.mock.method(globalThis, "fetch", async (_url, init) => {
    sent.push(JSON.parse(init.body));
    return new Response(null, { status: [413, 204, 400][sent.length - 1] });
  });
  await client.postResult("completed", "🐝".repeat(500));
  assert.match(sent[1].summary, /Report omitted: 2000 bytes/);
  assert.equal(sent[1].outcome, "completed");
  await assert.rejects(client.postResult("failed", "other"), { status: 400 });
  assert.equal(sent.length, 3);
});
