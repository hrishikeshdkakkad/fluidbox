"use client";

import { useEffect, useRef, useState, type ReactNode } from "react";
import Link from "next/link";
import { ArrowUp, CalendarClock, ChevronDown, History, ShieldCheck, SlidersHorizontal, X, Zap } from "lucide-react";
import type { Agent, Session } from "../lib/api";
import { timeAgo } from "./bits";
import { AgentMark, WorkspaceDrawing } from "./AgentMark";

type TaskBoxProps = {
  agents: Agent[];
  agent: string;
  task: string;
  autonomous: boolean;
  autonomyForbidden: boolean;
  busy: boolean;
  blocker: string;
  error: string;
  notice: ReactNode;
  details: ReactNode;
  recent?: Session[];
  firstRun?: boolean;
  created?: Agent | null;
  onAgent: (agent: string) => void;
  onTask: (task: string) => void;
  onAutonomy: (auto: boolean) => void;
  onAdvanced: () => void;
  onSchedule: () => void;
  onSubmit: () => void;
};

export function TaskBox({
  agents, agent, task, autonomous, autonomyForbidden, busy, blocker, error, notice, details, recent, firstRun, created,
  onAgent, onTask, onAutonomy, onAdvanced, onSchedule, onSubmit,
}: TaskBoxProps) {
  const [panel, setPanel] = useState<"recent" | "options" | null>(null);
  const input = useRef<HTMLTextAreaElement>(null);
  useEffect(() => {
    if (created) input.current?.focus();
  }, [created]);
  const history = recent?.filter((run, index) =>
    recent.findIndex(item => item.task === run.task) === index
  ).slice(0, 5) ?? [];
  const canRun = !busy && !blocker && !!task.trim();
  return (
    <div className="task-launcher">
      {created && <div className="first-task" role="status">
        <span><strong>{created.name}</strong> created.{created.name === agent && !task && " Give it a task to try it out."}</span>
        <Link className="link" href={"/app/agents/" + created.id}>View agent →</Link>
      </div>}
      <div className="task-box">
        <div className="task-entry">
          {!task && recent && <WorkspaceDrawing />}
          <textarea ref={input} data-initial-focus aria-label="Task" disabled={busy} rows={3}
            value={task} onChange={e => onTask(e.target.value)}
            onKeyDown={e => {
              if (e.key === "Enter" && (e.metaKey || e.ctrlKey) && !e.nativeEvent.isComposing) {
                e.preventDefault();
                if (canRun && !e.repeat) onSubmit();
              }
            }}
            placeholder={created ? "What should this agent do on its first run?" : "What would you like your agent to do?"} />
        </div>
        <div className="task-controls">
          <label className="task-choice task-agent">
            <AgentMark name={agent} size={21} />
            <span>{agent || "Select agent"}</span>
            <ChevronDown size={14} />
            <select value={agent} aria-label="Saved agent" disabled={busy || !agents.length}
              onChange={e => onAgent(e.target.value)}>
              <option value="" disabled>Select agent</option>
              {agents.map(a => <option key={a.id} value={a.name}>{a.name}</option>)}
            </select>
          </label>
          <label className="task-choice task-mode" title={autonomyForbidden ? "This policy requires supervision" : "Choose how to handle approval requests"}>
            {autonomous ? <Zap size={15} /> : <ShieldCheck size={16} />}
            <span>{autonomous ? "Autonomous" : "Supervised"}</span><ChevronDown size={14} />
            <select aria-label="Approval mode" value={autonomous ? "auto" : "wait"} disabled={busy}
              onChange={e => onAutonomy(e.target.value === "auto")}>
              <option value="wait">Supervised — ask me for approvals</option>
              <option value="auto" disabled={autonomyForbidden}>Autonomous — apply policy automatically</option>
            </select>
          </label>
          <button type="button" className="task-icon" aria-label="Run settings" title="Run settings"
            aria-expanded={panel === "options"} onClick={() => setPanel(panel === "options" ? null : "options")}>
            <SlidersHorizontal size={16} />
          </button>
          <span className="task-spacer" />
          {history.length > 0 && <button type="button" className="task-icon" aria-label="Reuse a recent task" title="Reuse a recent task"
            aria-expanded={panel === "recent"} disabled={busy} onClick={() => setPanel(panel === "recent" ? null : "recent")}>
            <History size={17} />
          </button>}
          <button type="button" className="task-icon task-schedule" aria-label="Schedule this task" title="Schedule this task" disabled={busy} onClick={onSchedule}>
            <CalendarClock size={16} /><span>Schedule</span>
          </button>
          <button type="button" className="btn primary task-start" aria-label="Start run"
            aria-keyshortcuts="Meta+Enter Control+Enter" disabled={!canRun} onClick={onSubmit}
            title={blocker || "Start run (⌘ / Ctrl + Enter)"}>
            {busy ? "Starting…" : "Run"} <ArrowUp size={16} strokeWidth={2.2} />
          </button>
        </div>
        {panel && <div className="task-options">
          <div className="options-title">
            <strong>{panel === "options" ? "Run settings" : "Reuse task text with the selected agent"}</strong>
            <button type="button" className="task-icon" aria-label="Close panel" onClick={() => setPanel(null)}><X size={16} /></button>
          </div>
          {panel === "options" ? <>
            {details}
            <button type="button" className="btn sm" disabled={busy} onClick={onAdvanced}>Advanced settings</button>
          </> : history.map(run => (
            <button type="button" className="task-history" key={run.id} disabled={busy}
              onClick={() => { onTask(run.task); setPanel(null); input.current?.focus(); }}>
              <span>{run.task}</span><small>{timeAgo(run.created_at)}</small>
            </button>
          ))}
        </div>}
      </div>
      {(firstRun || created) && !task && !busy && <div className="task-example">
        <span>Need a starting point?</span>
        <button type="button" onClick={() => {
          onTask("Summarize these release notes in two bullets for customers. Search is faster, and exports now include dates.");
          input.current?.focus();
        }}>Try a sample task</button>
      </div>}
      {notice}
      {autonomous && <p className="task-message">The policy will handle approval requests automatically. Some actions may be denied.</p>}
      {error ? <p role="alert" className="task-message err">{error}</p>
        : blocker && task.trim() && <p role="status" className="task-message">{blocker}</p>}
    </div>
  );
}
