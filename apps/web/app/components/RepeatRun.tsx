"use client";

import { useState } from "react";
import { useRouter } from "next/navigation";
import { apiPost, errorDetail, type Session } from "../lib/api";
import { rememberAgent } from "../lib/agent-selection";
import { ModalShell } from "./bits";

// This is a fresh manual run. It doesn't replay an event or reuse the
// original run's workspace, frozen revision, delivery targets or approvals.
export function RepeatRun({ session, supervised = false }: { session: Session; supervised?: boolean }) {
  const router = useRouter();
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [task, setTask] = useState(session.task);
  const [autonomous, setAutonomous] = useState(!supervised && session.autonomy === "autonomous");
  async function start() {
    if (busy || !task.trim()) return;
    setBusy(true);
    setError("");
    try {
      const { session: next } = await apiPost<{session: {id: string}}>("/sessions", {
        agent: session.agent_id, task: task.trim(), autonomous,
      });
      rememberAgent(session.agent_id);
      router.push("/app/sessions/" + next.id);
    } catch (e) {
      setError(errorDetail(e));
      setBusy(false);
    }
  }
  return (
    <>
      <button className={supervised ? "btn sm" : "btn ghost sm run-rerun"} type="button"
        onClick={() => setOpen(true)}>{supervised ? "Retry with approval" : "Re-run"}</button>
      {open && <ModalShell title="Review new run" sub="This uses the agent’s current version, default workspace and current permissions. The original run and any schedule stay unchanged."
        onClose={() => { if (!busy) setOpen(false); }} dirty={!busy && task !== session.task}>
        <div className="quick-run">
          <label className="field"><span className="lab">Task</span>
            <textarea data-initial-focus className="inp" rows={4} value={task} onChange={e => setTask(e.target.value)} disabled={busy} />
          </label>
          {!supervised && session.autonomy === "autonomous" && (
            <label className="check"><input type="checkbox" checked={!autonomous} disabled={busy}
              onChange={e => setAutonomous(!e.target.checked)} />Ask me when approval is required</label>
          )}
          <p className="helper">{autonomous ? "The policy decides requests automatically." :
            "Stay available to review approval requests. Policy restrictions still apply."} This is a separate manual run and may incur model costs.</p>
          {error && <div role="alert" className="err">{error}</div>}
          <div className="quick-footer">
            <button type="button" className="btn" onClick={() => setOpen(false)} disabled={busy}>Cancel</button>
            <button type="button" className="btn primary" onClick={start} disabled={busy || !task.trim()}>
              {busy ? "Starting…" : autonomous ? "Start autonomous run" : "Start supervised run"}
            </button>
          </div>
        </div>
      </ModalShell>}
    </>
  );
}
