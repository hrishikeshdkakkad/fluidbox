import { afterEach, describe, expect, it, vi } from "vitest";
import { preferredAgent, rememberAgent } from "./agent-selection";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { TaskBox } from "../components/TaskBox";
import { AgentMark } from "../components/AgentMark";

const noop = () => {};
function markup(task: string, blocker = "", busy = false) {
  return renderToStaticMarkup(createElement(TaskBox, {
    agent: "review", agents: [{ name: "review", id: "1", created_at: "", description: null }],
    autonomous: false, autonomyForbidden: true, task, blocker, busy, error: "",
    notice: null, details: null, recent: [], firstRun: true,
    onAgent: noop, onAutonomy: noop, onTask: noop, onSchedule: noop, onSubmit: noop, onAdvanced: noop,
  }));
}

describe("inline task launcher", () => {
  it("offers a sample for an empty first run without overwriting a task", () => {
    expect(markup("")).toContain("Try a sample task");
    expect(markup("my draft")).not.toContain("Try a sample task");
    expect(markup("my draft")).toContain("Schedule this task");
  });
  it("keeps the drawing clear of the operator’s task", () => {
    expect(markup("")).toContain("workspace-drawing");
    const html = markup("<hello>");
    expect(html).not.toContain("workspace-drawing");
    expect(html).toContain("&lt;hello&gt;");
  });
  it("respects the run gate and prevents re-submission", () => {
    const disabled = /aria-label="Start run"[^>]*disabled/;
    expect(markup("  ")).toMatch(disabled);
    expect(markup("review", "Agent loading")).toMatch(disabled);
    expect(markup("review", "", true)).toMatch(disabled);
    expect(markup("review")).not.toMatch(disabled);
  });
  it("disables autonomous mode when the selected policy forbids it", () => {
    expect(markup("review")).toMatch(/<option[^>]*value="auto"[^>]*disabled/);
  });
  it("uses a consistent agent mark across surfaces", () => {
    const mark = (name: string) => renderToStaticMarkup(createElement(AgentMark, { name }));
    expect(mark("review")).toEqual(mark("review"));
    expect(mark("review")).not.toEqual(mark("maintenance"));
  });
});
describe("agent selection", () => {
  afterEach(() => vi.unstubAllGlobals());
  const agents = ["starter", "reviewer"].map(name => ({ name, id: name + "-id", created_at: "", description: null }));

  it("uses only a previously selected id still visible in this workspace", () => {
    const storage = new Map<string, string>();
    vi.stubGlobal("sessionStorage", { setItem: storage.set.bind(storage), getItem: storage.get.bind(storage) });
    rememberAgent(agents[1].id);
    expect([...storage.values()]).toEqual(["reviewer-id"]);
    expect(preferredAgent(agents)).toBe(agents[1]);
    expect(preferredAgent([agents[0]])).toBe(agents[0]);
  });

  it("still works when storage is unavailable", () => {
    vi.stubGlobal("sessionStorage", undefined);
    expect(() => rememberAgent("reviewer-id")).not.toThrow();
    expect(preferredAgent(agents)).toBe(agents[0]);
  });
});
