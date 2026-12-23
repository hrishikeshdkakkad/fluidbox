import { describe, expect, it } from "vitest";
import { emptyDraft } from "../components/WorkspacePicker";
import { agentRevisionInput } from "./agent-revision-input";
import type { ConnectionRequirement } from "./api";

const defaults = {
  baseRev: 3,
  harness: "claude-agent-sdk",
  model: "claude-haiku-4-5",
  systemPrompt: "original",
  baseSystemPrompt: "original",
  workspace: emptyDraft("scratch"),
  pins: [],
  requirements: [],
};
const requirement = (slot: string): ConnectionRequirement => ({
  slot, connector: { url: "https://example.test/mcp" }, binding_mode: "organization",
  required_tools: [],
});

describe("agent revisions", () => {
  it("distinguishes inheritance, explicit no reasoning and resetting to the runtime default", () => {
    expect(agentRevisionInput(defaults)).not.toHaveProperty("reasoning_effort");
    expect(agentRevisionInput({ ...defaults, reasoningEffort: "none" }).reasoning_effort).toBe("none");
    expect(agentRevisionInput({ ...defaults, reasoningEffort: "" }).reasoning_effort).toBe("");
  });

  it("omits an unchanged prompt, replaces edited instructions and sends an explicit clear", () => {
    expect(agentRevisionInput(defaults)).not.toHaveProperty("system_prompt");
    expect(agentRevisionInput({ ...defaults, systemPrompt: " edited " }).system_prompt).toBe("edited");
    expect(agentRevisionInput({ ...defaults, systemPrompt: " " }).system_prompt).toBe("");
  });

  it("preserves the revision precondition and serializes the exact edited requirement list", () => {
    const remaining = requirement("remaining");
    expect(agentRevisionInput({ ...defaults, requirements: [remaining] })).toMatchObject({
      base_rev: 3, connection_requirements: [remaining],
    });
    expect(agentRevisionInput(defaults).connection_requirements).toEqual([]);
  });
});
