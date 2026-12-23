"use client";

import Link from "next/link";
import { useState } from "react";
import { CalendarClock, Check, ChevronDown, CircleAlert, CircleDashed, Clock3, LoaderCircle, X } from "lucide-react";
import { type Agent, type Session, type TriggerSubscription, workspaceLabel } from "../lib/api";
import { dayLabel, runGroup, splitTask } from "../lib/activity";
import { originLabel } from "../lib/run-display";
import { useRecentDecisions } from "../lib/useRecentDecisions";
import { AgentMark } from "./AgentMark";
import { RepeatRun } from "./RepeatRun";
import { short, timeAgo } from "./bits";

export function RecentRuns({ sessions, agents, triggers, history }: {
  sessions: Session[];
  agents?: Agent[];
  triggers?: TriggerSubscription[];
  history?: { agents?: ReadonlyMap<string, string>; automations: ReadonlyMap<string, string> };
}) {
  const [expanded, setExpanded] = useState<string | null>(null);
  const flags = useRecentDecisions(sessions);
  return (
    <div className="work-feed">
      {sessions.map((run, index) => {
        const flag = flags.get(run.id);
        const subscription = run.trigger?.subscription_id;
        const source = originLabel(run.trigger, history?.automations.get(subscription ?? "") ??
          triggers?.find(t => t.id === subscription)?.name);
        const name = history?.agents?.get(run.agent_id) ?? agents?.find(a => a.id === run.agent_id)?.name ?? run.run_spec?.agent_name;
        const day = dayLabel(run.created_at);
        const showDay = history && (index === 0 || day !== dayLabel(sessions[index - 1].created_at));
        const group = runGroup(run.status);
        const state = flag?.count ? "attention" : group;
        const Icon = { attention: CircleAlert, completed: Check, live: LoaderCircle, cancelled: CircleDashed, failed: X }[state];
        const open = expanded === run.id;
        const label = flag?.count ? "Access denied" : run.status.replace(/_/g, " ");
        const href = "/app/sessions/" + run.id;
        return (
          <article className="work-entry" key={run.id}>
            {showDay && <div className="run-day-label">{day}</div>}
            <div className="work-row">
              <span className={`work-symbol ${state}`} aria-hidden="true"><Icon size={16} strokeWidth={2.2} /></span>
              <div className="work-copy">
                <Link className="work-title" href={href} title={run.task}>{splitTask(run.task).headline}</Link>
                <div className="work-meta">
                  {name && <Link href={"/app/agents/" + run.agent_id}><AgentMark name={name} size={16} />{name}</Link>}
                  {run.trigger?.subscription_id
                    ? <Link href={"/app/automations/" + run.trigger.subscription_id}><CalendarClock size={13} />{source}</Link>
                    : <span>{source}</span>}
                  {history && <span className="mono">{short(run.id)}</span>}
                  {history && run.autonomy === "autonomous" && <span>Autonomous</span>}
                </div>
              </div>
              <span className={`work-state ${state}`}>{label}</span>
              <time dateTime={run.created_at} title={new Date(run.created_at).toLocaleString()}>{timeAgo(run.created_at)}</time>
              <button className="task-icon" aria-expanded={open}
                aria-label={`${open ? "Hide" : "Preview"} run from ${new Date(run.created_at).toLocaleString()}`}
                title={open ? "Hide preview" : "Preview run"} onClick={() => setExpanded(open ? null : run.id)}>
                <ChevronDown size={16} />
              </button>
            </div>
            {open && <div className="work-preview">
              <p>{run.task}</p>
              <div className="preview-meta">{run.status.replace(/_/g, " ")} · {run.autonomy} · {workspaceLabel(run.repo_source)} · {new Date(run.created_at).toLocaleString()}</div>
              {!!flag?.count && <p className="access-warning">{flag.needsHuman
                ? "The run finished without permission to use a tool. A supervised retry can pause for approval."
                : "The run finished with denied tool requests. Open the timeline to review them."}</p>}
              {run.result_summary && <div className="work-result"><p>{run.result_summary}</p></div>}
              <div className="work-links">
                <Link className="btn sm" href={href}><Clock3 size={14} />Open run</Link>
                {group !== "live" && group !== "attention" && <RepeatRun session={run} supervised={flag?.needsHuman} />}
              </div>
            </div>}
          </article>
        );
      })}
    </div>
  );
}
