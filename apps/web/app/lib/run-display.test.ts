import { describe, it, expect } from "vitest";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { EventRow } from "./api";
import { actionableApprovals, deniedActions, originLabel, reportText, runFeedback, toolLabel } from "./run-display";
import { RunReport } from "../components/RunReport";
import { buildCron, parseCron, describeSchedule } from "../components/ScheduleBuilder";

const event = (type: string, data: Record<string, unknown>): EventRow => ({
  type, payload: { data }, seq: 1, actor: "test", occurred_at: "2026-01-01T00:00:00Z",
});

describe("run status and tool evidence", () => {
  it("ignores model statements and allowed calls", () => {
    expect(deniedActions([
      event("agent.message", {text: "Tool access denied", verdict: "deny"}),
      event("tool.decision", {verdict: "allow", original_verdict: "require_approval"}),
    ])).toEqual({ count: 0, tools: [], needsHuman: false });
  });

  it("counts a refusal per decision and lists each tool once", () => {
    const denial = { verdict: "deny", source: "autonomy_rewrite", original_verdict: "require_approval", tool: "Read" };
    expect(deniedActions([event("tool.decision", denial), event("tool.decision", denial)]))
      .toEqual({ count: 2, tools: ["Read"], needsHuman: true });
  });

  it("does not suggest a supervised retry for hard policy denials", () => {
    const events = [event("tool.decision", { source: "policy", verdict: "deny", tool: "Write" })];
    expect(deniedActions(events)).toEqual({ count: 1, tools: ["Write"], needsHuman: false });
  });

  it("distinguishes Run now from a manually created run", () => {
    expect(originLabel({kind: "manual", subscription_id: "1"}, "daily")).toBe("daily · Run now");
    expect(originLabel({kind: "manual", actor: "operator"})).toBe("manual");
    expect(originLabel(null)).toBe("manual");
    expect(originLabel({kind: "schedule", subscription_id: "1", actor: "schedule:daily"})).toBe("daily · schedule");
  });

  it("displays the tool and server without guessing the action's risk", () => {
    expect(toolLabel("mcp__docs__get_overview")).toBe("Get overview · docs");
    expect(toolLabel("Bash")).toBe("Bash");
  });

  it("keeps minute offsets and the schedule timezone", () => {
    expect(describeSchedule(parseCron("0 * * * *"), "UTC")).toBe("Every hour on the hour, UTC");
    expect(describeSchedule(parseCron("1 * * * *"), "UTC")).toBe("1 minute past every hour, UTC");
    expect(describeSchedule(parseCron("30 * * * *"), "Europe/Paris")).toBe("30 minutes past every hour, Europe/Paris");
  });
});

describe("agent-authored report", () => {
  const render = (text: string) => renderToStaticMarkup(createElement(RunReport, { text, id: "run" }));

  it("renders structured headings, tables, lists and literal code", () => {
    const html = render("## Update\n\n- **done**\n\n| Name |\n| --- |\n| A |\n\n```\n**raw**\n```");
    for (const tag of ["<h3>", "<ul>", "<strong>done</strong>", "<table>", "<th scope=\"col\">", "<code>**raw**</code>"]) {
      expect(html).toContain(tag);
    }
  });

  it("escapes HTML and keeps local paths and unsafe links inert", () => {
    const html = render("<script>bad</script> [file](/workspace/log) [bad](javascript:example) [docs](https://example.com)");
    expect(html).not.toContain("<script>");
    expect(html).not.toContain('href="/workspace');
    expect(html).not.toContain('href="javascript:');
    expect(html).toContain('href="https://example.com"');
  });
});
describe("schedule picker and server agreement", () => {
  it("sends unambiguous weekdays and maps Rust cron's 1-based day numbers", () => {
    expect(buildCron(parseCron("0 7 * * 2-6"))).toBe("0 7 * * MON-FRI");
    expect(buildCron(parseCron("0 7 * * 1,2,7"))).toBe("0 7 * * SUN,MON,SAT");
    expect(describeSchedule(parseCron("0 7 * * 1"), "UTC")).toContain("Sunday");
    expect(describeSchedule(parseCron("0 7 * * 1-5"), "UTC")).toBe(
      "Every Monday, Tuesday, Wednesday, Thursday and Sunday at 07:00, UTC"
    );
    expect(describeSchedule(parseCron("0 7 * * MON-FRI"), "UTC")).toContain("Monday to Friday");
    expect(describeSchedule(parseCron("0 7 * * sun,wed"), "UTC")).toContain("Wednesday and Sunday");
  });

  it("does not turn an incomplete choice into an enabled schedule", () => {
    const base = parseCron("0 7 * * MON");
    expect(buildCron({ ...base, days: [] })).toBe("");
    expect(buildCron({ ...base, time: "" })).toBe("");
    expect(buildCron({ ...base, frequency: "monthly", dayOfMonth: 29 })).toBe("");
    expect(buildCron({ ...base, frequency: "hourly", minute: "60" })).toBe("");
    expect(buildCron(parseCron(""))).toBe("");
  });

  it("preserves custom clocks beyond the presets", () => {
    for (const cron of ["0/15 * * * * *", "15 9 * * TUE-THU", "0 7 31 * *"]) {
      expect(buildCron(parseCron(cron))).toBe(cron);
    }
  });
});

describe("run feedback", () => {
  it("hides stale approval actions after cancellation including historical rows", () => {
    const rows = [{status:"pending"}, {status:"approved_once"}];
    expect(actionableApprovals("awaiting_approval", rows)).toEqual([rows[0]]);
    for (const status of [undefined, "cancelling", "cancelled", "finalizing", "failed", "completed", "budget_exceeded"]) {
      expect(actionableApprovals(status, rows)).toEqual([]);
    }
  });
  it("keeps whitespace in exported reports and last messages", () => {
    const text = "  # Example\r\n" + "🙂".repeat(4200) + "  \n";
    expect(reportText(text, "fallback")).toBe(text);
    expect(reportText("   ", text)).toBe(text);
    expect(runFeedback({status: "completed", result_summary: null}, [
      event("agent.message", {role: "assistant", text}),
    ]).message).toBe(text);
  });
  it("does not attribute a late worker error to a cancelled run", () => {
    expect(runFeedback({status: "cancelled", status_reason: "Stopped", result_summary: null}, [
      event("run.error", {message: "workspace already removed"}),
    ]).reason).toBe("Stopped");
  });
  it("does not confuse the last assistant message with a final report or a system event", () => {
    const feedback = runFeedback({ status: "completed", result_summary: "Summary" }, [
      event("agent.message", {role: "assistant", text: "Update"}),
      event("agent.message", {role: "assistant", text: "Report"}),
      event("agent.message", {role: "system", text: "Done"}),
      event("run.error", {message: "Recovered"}),
    ]);
    expect(feedback.message).toBe("Report");
    expect(feedback.reason).toBe("");
    expect(feedback.title).toBe("");
  });
  it("shows launch errors without depending on a summary artifact", () => {
    const failed = { status: "failed", status_reason: "provider error: No such image", result_summary: null };
    expect(runFeedback(failed, [])).toMatchObject({ title: "Sandbox setup failed", reason: failed.status_reason });
    expect(runFeedback(failed, [event("run.error", {message: "Token expired"})])).toMatchObject({
      title: "Run failed", reason: "Token expired",
    });
    expect(runFeedback({ status: "cancelled", result_summary: null }, []).title).toBe("Run cancelled");
    expect(runFeedback({ status: "budget_exceeded", result_summary: null }, []).title).toBe("Budget reached");
  });
});
