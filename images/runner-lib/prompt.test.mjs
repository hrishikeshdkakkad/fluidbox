// Tests for the workspace note the harness appends to the task prompt.
//
// What is pinned here is the contract, not the wording: the task survives
// byte-for-byte, the note names the workspace the control plane actually
// mounted, and the shipped Claude runner really uses it. The last one is
// structural for the same reason gate.test.mjs is — a helper nobody calls
// fixes nothing, and no assertion about its output would notice.
//
// Zero dependencies, node's built-in runner. From the repo root:
//     node --test images/runner-lib/

import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { taskPrompt, workspaceNote } from "./contract.mjs";

const LIB_DIR = fileURLToPath(new URL(".", import.meta.url)).replace(/\/$/, "");
const CLAUDE_RUNNER = path.join(LIB_DIR, "..", "sandbox-runner", "runner", "index.mjs");

test("the task is passed through unmodified, ahead of the note", () => {
  const task = "Fix the failing test.\n\nDo not edit tests/.";
  const prompt = taskPrompt(task, "/workspace");
  assert.ok(prompt.startsWith(task), "the frozen task text must lead the prompt verbatim");
  assert.equal(prompt, `${task}\n\n${workspaceNote("/workspace")}`);
});

test("the note names the mounted workspace, not a hardcoded path", () => {
  const note = workspaceNote("/mnt/run-42");
  assert.match(note, /working directory is \/mnt\/run-42\./);
  assert.ok(!note.includes("/workspace"), "a non-default workspace must not leak the default");
});

test("the note says that work outside the workspace is not collected", () => {
  // The failure this prevents is a COMPLETED run with an empty diff.
  assert.match(workspaceNote("/workspace"), /Only changes inside \/workspace are collected/);
});

test("the Claude runner builds its prompt with taskPrompt", () => {
  const src = fs.readFileSync(CLAUDE_RUNNER, "utf8");
  assert.match(src, /prompt:\s*taskPrompt\(env\.TASK,\s*env\.WORKSPACE\)/);
  assert.ok(!/prompt:\s*env\.TASK\b/.test(src), "the bare task must not be passed to the SDK");
});
