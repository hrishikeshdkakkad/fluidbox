"use client";

import Link from "next/link";
import { type Approval } from "../lib/api";
import { ApprovalActions, type ApprovalDecision } from "./ApprovalActions";
import { short } from "./bits";
import { toolLabel } from "../lib/run-display";

export function ApprovalCard({ approval, busy, onDecide, showRun = false }: {
  approval: Approval; busy: boolean; onDecide: (decision: ApprovalDecision) => void; showRun?: boolean;
}) {
  const { tool, summary, scope_key: scope } = approval;
  return (
    <article className="decision-card panel">
      <div className="decision-heading">
        <h3>{toolLabel(tool)}</h3>
        {approval.risk && <span className="badge warn">{approval.risk}</span>}
        {showRun && <Link href={`/app/sessions/${approval.session_id}`} className="link">Open run {short(approval.session_id)} →</Link>}
      </div>
      {summary && summary !== tool && <p><code>{summary}</code></p>}
      {toolLabel(tool) !== tool && <p><code>{tool}</code></p>}
      <p>{tool === "network.grant"
        ? "Network access expires when this run ends."
        : <>Allow once covers this call. Matching calls use the same approval scope{scope && <> <code>{scope}</code></>} until this run ends.</>}</p>
      <p>Expires <time dateTime={approval.expires_at}>{new Date(approval.expires_at).toLocaleString()}</time></p>
      <ApprovalActions tool={tool} busy={busy} onDecide={onDecide} />
    </article>
  );
}
