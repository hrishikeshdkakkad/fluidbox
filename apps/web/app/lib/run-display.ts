import { isTerminal, type EventRow, type Session } from "./api";

// Older servers could leave a pending approval on a completed session. Keep
// its history, but never offer decisions after finalization has started.
export function actionableApprovals<T extends {status: string}>(status: string | undefined, rows: T[]) {
  if (!status || isTerminal(status) || status === "cancelling" || status === "finalizing") return [];
  return rows.filter(row => row.status === "pending");
}

export function toolLabel(name: string) {
  if (name === "network.grant") return "Network access";
  const match = /^mcp__(.+?)__(.+)$/.exec(name);
  if (!match) return name;
  const action = match[2].replace(/_/g, " ");
  return action.charAt(0).toUpperCase() + action.slice(1) + " · " + match[1];
}

// Only ledger decisions establish a denial. A model may discuss a denial
// without having experienced one, or recover and finish useful work.
export function deniedActions(events: EventRow[]) {
  const denied = events.filter(e => e.type === "tool.decision" && e.payload?.data?.verdict === "deny");
  const needsHuman = denied.some(e => e.payload.data?.source === "autonomy_rewrite" &&
    e.payload.data?.original_verdict === "require_approval");
  const tools = [...new Set(denied.map(e => String(e.payload.data?.tool || "")).filter(Boolean))];
  return { count: denied.length, needsHuman, tools };
}

export function originLabel(trigger: Session["trigger"], automation?: string) {
  const kind = trigger?.kind || "manual";
  if (!trigger?.subscription_id) return trigger?.actor && kind !== "manual" ? trigger.actor : kind;
  const source = automation || (kind === "schedule" && trigger.actor?.startsWith("schedule:")
    ? trigger.actor.slice(9) : "Automation");
  return source + (kind === "manual" ? " · Run now" : " · " + kind);
}
/** Keep runner diagnostics separate from model messages and completed output. */
export function reportText(...sources: (string | null | undefined)[]) {
  // Test for visible content without changing the exported Markdown.
  return sources.find(text => text?.trim());
}

export function runFeedback(session: Pick<Session, "status" | "status_reason" | "result_summary">, events: EventRow[]) {
  const last = (type: string, key: string, role?: string) => {
    for (let i = events.length - 1; i >= 0; i--) {
      const row = events[i];
      const data = row.payload?.data;
      if (row.type !== type || (role && data?.role !== role)) continue;
      const value = data?.[key];
      if (typeof value === "string" && value.trim()) return value;
    }
    return "";
  };
  const message = last("agent.message", "text", "assistant");
  const reason = session.status === "cancelled"
    ? session.status_reason?.trim() || ""
    : last("run.error", "message") || session.status_reason?.trim() || session.result_summary?.trim() || "";
  switch (session.status) {
    case "failed": {
      const launch = /provision|create_container|create_network|no such image|sandbox.*(start|image)|docker/i.test(reason);
      return {
        message, reason,
        title: launch ? "Sandbox setup failed" : "Run failed",
        help: launch
          ? "Check the sandbox provider and runner image before trying again."
          : "Check the timeline for the last successful step. Use Re-run to review the task and try again.",
      };
    }
    case "budget_exceeded":
      return { message, reason, title: "Budget reached", help: "Check usage in Details and the agent’s limits before trying again." };
    case "cancelled":
      return { message, reason, title: "Run cancelled", help: "Any output collected before cancellation may be incomplete." };
    default:
      return { message, reason: "", title: "", help: "" };
  }
}
