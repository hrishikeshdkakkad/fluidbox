"use client";

import { use, useEffect, useRef, useState, useCallback } from "react";
import {
  apiGet,
  apiPost,
  streamUrl,
  isTerminal,
  Session,
  Approval,
  Artifact,
  ResultDelivery,
  Usage,
  EventRow,
  workspaceLabel,
} from "../../../lib/api";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { CalendarClock } from "lucide-react";
import { type MintedAutomation, RunComposer, ShowAutomationSecrets } from "../../../components/RunComposer";
import { ApprovalCard } from "../../../components/ApprovalCard";
import { RepeatRun } from "../../../components/RepeatRun";
import { RunReport } from "../../../components/RunReport";
import { actionableApprovals, deniedActions, originLabel, reportText, runFeedback, toolLabel } from "../../../lib/run-display";
import { Breadcrumb } from "../../../components/Breadcrumb";
import {
  Pill,
  AutoPill,
  DiffView,
  LoadingRows,
  short,
} from "../../../components/bits";
import { StateError } from "../../../components/state";
import { useSmartPolling } from "../../../lib/useSmartPolling";

export default function SessionDetail({ params }: { params: Promise<{ id: string }> }) {
  const { id } = use(params);
  const router = useRouter();
  const [scheduling, setScheduling] = useState(false);
  const [minted, setMinted] = useState<MintedAutomation | null>(null);
  const [session, setSession] = useState<Session | null>(null);
  const [selected, setSelected] = useState<"Result" | "Timeline" | "Details" | null>(null);
  const [fullTask, setFullTask] = useState(false);
  const [usage, setUsage] = useState<Usage | null>(null);
  const [events, setEvents] = useState<EventRow[]>([]);
  const [approvals, setApprovals] = useState<Approval[]>([]);
  const [artifacts, setArtifacts] = useState<Artifact[]>([]);
  const [deliveries, setDeliveries] = useState<ResultDelivery[]>([]);
  const [loading, setLoading] = useState(true);
  const [hasSnapshot, setHasSnapshot] = useState(false);
  const [loadError, setLoadError] = useState("");
  /** The rejection reason of the CORE /sessions/{id} read, kept as-is rather
   *  than flattened to a string: it is what tells a deleted run (404) apart
   *  from an outage, and offering "Retry now" for a 404 was the defect. */
  const [coreError, setCoreError] = useState<unknown>(null);
  const [actionError, setActionError] = useState("");
  const [actingOn, setActingOn] = useState<string | null>(null);
  const [streamReconnecting, setStreamReconnecting] = useState(false);
  const seenSeq = useRef<Set<number>>(new Set());

  const loadMeta = useCallback(async () => {
    const [core, approvalResult, artifactResult, deliveryResult] = await Promise.allSettled([
      apiGet<{ session: Session; usage: Usage }>(`/sessions/${id}`),
      apiGet<{ approvals: Approval[] }>(`/sessions/${id}/approvals`),
      apiGet<{ artifacts: Artifact[] }>(`/sessions/${id}/artifacts`),
      apiGet<{ deliveries: ResultDelivery[] }>(`/sessions/${id}/deliveries`),
    ]);
    const failed: string[] = [];

    if (core.status === "fulfilled") {
      setSession(core.value.session);
      setUsage(core.value.usage);
      setHasSnapshot(true);
      setCoreError(null);
    } else {
      failed.push("run");
      setCoreError(core.reason);
    }
    if (approvalResult.status === "fulfilled") {
      setApprovals(approvalResult.value.approvals);
    } else {
      failed.push("approvals");
    }
    if (artifactResult.status === "fulfilled") {
      setArtifacts(artifactResult.value.artifacts);
    } else {
      failed.push("artifacts");
    }
    if (deliveryResult.status === "fulfilled") {
      setDeliveries(deliveryResult.value.deliveries);
    } else {
      failed.push("deliveries");
    }

    setLoadError(
      failed.length > 0
        ? `Could not refresh ${failed.join(", ")}. Last successful values remain visible.`
        : ""
    );
    setLoading(false);
  }, [id]);

  // Live SSE timeline.
  useEffect(() => {
    const es = new EventSource(streamUrl(id));
    es.onopen = () => setStreamReconnecting(false);
    es.onmessage = (e) => {
      try {
        const ev: EventRow = JSON.parse(e.data);
        if (seenSeq.current.has(ev.seq)) return;
        seenSeq.current.add(ev.seq);
        setEvents((prev) => [...prev, ev]);
        // React to lifecycle-relevant events by refreshing meta.
        if (
          ["session.status_changed", "approval.requested", "approval.decided", "run.result", "model.response"].includes(
            ev.type,
          )
        ) {
          loadMeta();
        }
      } catch {
        /* skip */
      }
    };
    es.onerror = () => {
      setStreamReconnecting(true);
      // The browser auto-reconnects with Last-Event-ID.
    };
    return () => es.close();
  }, [id, loadMeta]);

  useSmartPolling(loadMeta, 4000);

  const decide = async (approvalId: string, decision: string) => {
    setActionError("");
    setActingOn(approvalId);
    try {
      await apiPost(`/approvals/${approvalId}/decision`, { decision });
      await loadMeta();
    } catch (error) {
      setActionError(`The decision could not be saved. ${String(error)}`);
    } finally {
      setActingOn(null);
    }
  };

  const cancel = async () => {
    setActionError("");
    setActingOn("cancel");
    try {
      await apiPost(`/sessions/${id}/cancel`, {});
      await loadMeta();
    } catch (error) {
      setActionError(`The run could not be cancelled. ${String(error)}`);
    } finally {
      setActingOn(null);
    }
  };

  const denied = deniedActions(events);
  const pending = actionableApprovals(session?.status, approvals);
  const diff = artifacts.find((a) => a.kind === "diff");
  const summary = artifacts.find((a) => a.kind === "summary");
  const terminal = session ? isTerminal(session.status) : false;
  // The session row already carries the summary, so the outcome can render
  // while the separate /artifacts read is still in flight; the artifact wins
  // once it lands because it is the fuller text.
  const resultText = reportText(summary?.content, session?.result_summary);
  const feedback = session && terminal ? runFeedback(session, events) : null;
  const agentName = session?.run_spec?.agent_name;
  const canSchedule = session?.status === "completed" && agentName &&
    !session.trigger?.subscription_id && (!session.trigger || session.trigger.kind === "manual");
  const tab = selected ?? (terminal ? "Result" : "Timeline");
  const showReport = resultText && resultText !== feedback?.reason;
  const outcome = (
    <>
      {feedback?.title && <div className="run-feedback panel pad" role="status">
        <h2>{feedback.title}</h2>
        {feedback.reason && <p>{feedback.reason}</p>}
        <p>{feedback.help}</p>
        <button className="btn sm" type="button" onClick={() => setSelected("Timeline")}>View timeline</button>
      </div>}
      {showReport && <RunReport text={resultText} id={id} title={feedback?.title ? "Partial output" : "Result"} />}
      {feedback?.message && feedback.message !== resultText && (
        <RunReport text={feedback.message} id={id} title="Last agent message" />
      )}
      {!terminal && !resultText && <p className="feed-empty">Results will appear here as the agent finishes. Follow progress in the timeline.</p>}
      {terminal && !resultText && !feedback?.title && !feedback?.message && !loadError && (
        <p className="feed-empty">The agent returned no text. Check the timeline and any file changes below.</p>
      )}
      {diff && (
        <>
          <div className="sectitle">changes</div>
          <DiffView content={diff.content} />
        </>
      )}
    </>
  );

  return (
    <>
      <div className="pagehead run-detail-head">
        <div style={{ minWidth: 0 }}>
          <Breadcrumb leaf={short(id)} />
          <h1
            className="title"
            title={session?.task || undefined}
            style={{
              fontSize: 20,
              display: "-webkit-box",
              WebkitLineClamp: fullTask || (session?.task.length ?? 0) <= 140 ? "unset" : 2,
              whiteSpace: "pre-wrap",
              WebkitBoxOrient: "vertical",
              overflow: "hidden",
            }}
          >
            {session?.task || "…"}
          </h1>
          {session && session.task.length > 140 && <button className="task-expand" aria-expanded={fullTask}
            onClick={() => setFullTask(value => !value)}>{fullTask ? "Show less" : "Show full task"}</button>}
          <div className="sub" style={{ display: "flex", flexWrap: "wrap", gap: 10, alignItems: "center", marginTop: 8 }}>
            {session && agentName && <Link className="link" href={"/app/agents/" + session.agent_id}>{agentName}</Link>}
            {session && <Pill status={session.status} hasDenials={denied.count > 0} />}
            {session && session.autonomy === "autonomous" && <AutoPill autonomy={session.autonomy} />}
            {session?.trigger?.subscription_id ? (
              <Link className="link" href={`/app/automations/${session.trigger.subscription_id}`}>
                {originLabel(session.trigger)} →
              </Link>
            ) : session && <span>{originLabel(session.trigger)}</span>}
            {session && <span>{new Date(session.created_at).toLocaleString()}</span>}
            {typeof usage?.cost_usd === "number" && <span>${usage.cost_usd.toFixed(4)}</span>}
          </div>
        </div>
        {session && terminal && <div className="page-actions run-actions">
          {canSchedule && <button className="btn sm" type="button" onClick={() => setScheduling(true)}>
            <CalendarClock size={15} /> Schedule task
          </button>}
          <RepeatRun session={session} />
        </div>}
        {session && !terminal && (
          <button
            className="btn danger"
            type="button"
            onClick={cancel}
            disabled={actingOn === "cancel"}
          >
            {actingOn === "cancel" ? "Cancelling…" : "Cancel run"}
          </button>
        )}
      </div>

      {scheduling && session && agentName && <RunComposer
        fromRun={{ agent: agentName, task: session.task }}
        onClose={() => setScheduling(false)}
        onRunCreated={next => router.push("/app/sessions/" + next)}
        onAutomationCreated={result => { setScheduling(false); setMinted(result); }}
      />}
      {minted && <ShowAutomationSecrets minted={minted} onClose={() => {
        setMinted(null);
        router.push("/app/automations/" + minted.subscription.id);
      }} />}

      {loadError && hasSnapshot && (
        <div className="err" role="alert">
          {loadError}{" "}
          <button
            className="btn sm"
            type="button"
            onClick={() => {
              setLoading(true);
              void loadMeta();
            }}
          >
            Retry now
          </button>
        </div>
      )}
      {actionError && <div className="err" role="alert">{actionError}</div>}

      {!hasSnapshot ? (
        <>
          {loading ? (
            <div className="panel">
              <LoadingRows />
            </div>
          ) : (
            // Reads the status: a deleted or mistyped run id renders
            // not-found (no Retry — retrying a 404 can never succeed), while a
            // 5xx or a dead control plane renders the outage card that does
            // offer one. This used to be a single hand-rolled outage card for
            // every failure.
            <StateError
              error={coreError}
              onRetry={() => {
                setLoading(true);
                void loadMeta();
              }}
            />
          )}
        </>
      ) : (
      <>
      {pending.map(a => <ApprovalCard key={a.id} approval={a} busy={actingOn === a.id}
        onDecide={decision => decide(a.id, decision)} />)}

      {!!denied.count && (
        <section className="decision-card panel access-summary">
          <h3>{denied.count} tool {denied.count === 1 ? "request was" : "requests were"} denied</h3>
          <p>{denied.tools.map(toolLabel).join(", ")}</p>
          {denied.needsHuman && <p>This run couldn’t pause for a required approval. A supervised run can ask you before continuing.</p>}
          <div className="acts">
            {terminal && session && denied.needsHuman && <RepeatRun session={session} supervised />}
            <button className="btn sm ghost" type="button" onClick={() => setSelected("Timeline")}>Review timeline ↓</button>
          </div>
        </section>
      )}
      <div className="work-tabs run-views" role="group" aria-label="Run view">
        {(["Result", "Timeline", "Details"] as const).map(label => (
          <button type="button" key={label} aria-pressed={tab === label} onClick={() => setSelected(label)}>
            {label}{label === "Timeline" && <span>{events.length}</span>}
          </button>
        ))}
      </div>
      {tab === "Result" && outcome}

      <div className="run-view">
        {/* Timeline */}
        {tab === "Timeline" && <div className="panel pad" id="run-timeline">
          <div className="sectitle" style={{ marginTop: 0 }}>
            Timeline
          </div>
          {events.length === 0 ? (
            <div className="empty" aria-live="polite">
              {streamReconnecting ? "Live timeline is reconnecting…" : "Waiting for events…"}
            </div>
          ) : (
            <div className="timeline">
              {events.map((ev) => (
                <TimelineItem key={ev.seq} ev={ev} />
              ))}
            </div>
          )}
        </div>}

        {/* Cost + meta */}
        {tab === "Details" && <div className="session-detail-side">
          <div className="panel pad">
            <div className="sectitle" style={{ marginTop: 0 }}>
              Cost and usage
            </div>
            <CostRow label="Cost" value={`$${(usage?.cost_usd || 0).toFixed(4)}`} />
            <CostRow label="Input tokens" value={(usage?.input_tokens || 0).toLocaleString()} />
            <CostRow label="Output tokens" value={(usage?.output_tokens || 0).toLocaleString()} />
            <CostRow label="Cache read" value={(usage?.cache_read_tokens || 0).toLocaleString()} />
            <CostRow label="Model calls" value={String(usage?.requests || 0)} />
          </div>

          {session && (
            <div className="panel pad">
              <div className="sectitle" style={{ marginTop: 0 }}>
                Run configuration
              </div>
              <div className="chips" style={{ flexDirection: "column", alignItems: "flex-start" }}>
                <Link className="link" href={"/app/agents/" + session.agent_id}>Open agent →</Link>
                {session.run_spec?.model && <span className="chip">model <b>{session.run_spec.model}</b></span>}
                {session.run_spec?.reasoning_effort && <span className="chip">reasoning effort <b>{session.run_spec.reasoning_effort}</b></span>}
                <span className="chip">
                  autonomy <b>{session.autonomy}</b>
                </span>
                <span className="chip">
                  workspace <b>{workspaceLabel(session.repo_source)}</b>
                </span>
                {session.base_commit && (
                  <span className="chip">
                    base <b>{session.base_commit.slice(0, 10)}</b>
                  </span>
                )}
              </div>
            </div>
          )}

          {(session?.run_spec?.capabilities?.length ?? 0) > 0 && (
            <div className="panel pad">
              <div className="sectitle" style={{ marginTop: 0 }}>
                Tools at launch
              </div>
              {session!.run_spec!.capabilities!.map((b) => (
                <div
                  key={b.id}
                  style={{ padding: "5px 0", borderBottom: "1px solid var(--border)" }}
                >
                  <div className="mono" style={{ fontSize: 12 }}>
                    {b.name}@{b.version}
                  </div>
                  <div className="mut mono" style={{ fontSize: 10.5, marginTop: 2 }}>
                    {b.servers
                      .map((s) => `${s.name} (${s.class}, ${s.tools.length} tools)`)
                      .join(" · ")}
                  </div>
                </div>
              ))}
            </div>
          )}

          {deliveries.length > 0 && (
            <div className="panel pad">
              <div className="sectitle" style={{ marginTop: 0 }}>
                Result deliveries
              </div>
              {deliveries.map((d) => (
                <div key={d.id} style={{ padding: "5px 0", borderBottom: "1px solid var(--border)" }}>
                  <div className="spread">
                    <span className="mono mut" style={{ fontSize: 11, overflow: "hidden", textOverflow: "ellipsis" }}>
                      {(d.destination.url || "?").slice(0, 26)}
                    </span>
                    <span
                      className={`badge ${
                        d.status === "delivered" ? "ok" : d.status === "failed" ? "err" : "warn"
                      }`}
                    >
                      {d.status} ×{d.attempts}
                    </span>
                  </div>
                  {d.last_error && d.status !== "delivered" && (
                    <div className="mut mono" style={{ fontSize: 10.5, marginTop: 2 }}>
                      {d.last_error.slice(0, 60)}
                    </div>
                  )}
                </div>
              ))}
            </div>
          )}
        </div>}
      </div>
      </>
      )}
    </>
  );
}

function CostRow({ label, value }: { label: string; value: string }) {
  return (
    <div className="spread" style={{ padding: "5px 0", borderBottom: "1px solid var(--border)" }}>
      <span className="mut mono" style={{ fontSize: 11.5 }}>
        {label}
      </span>
      <span className="mono tnum" style={{ fontSize: 13 }}>
        {value}
      </span>
    </div>
  );
}

function TimelineItem({ ev }: { ev: EventRow }) {
  const d = ev.payload?.data || {};
  const s = (k: string) => (d[k] == null ? "" : String(d[k]));
  let cls = "";
  let tag = ev.type.split(".")[1] || ev.type;
  let body: React.ReactNode = ev.type;

  switch (ev.type) {
    case "session.created":
      body = (
        <>
          run created for agent <span className="em">{s("agent")}</span>
        </>
      );
      break;
    case "session.status_changed":
      cls = s("to") === "failed" || s("to") === "budget_exceeded" ? "danger" : s("to") === "completed" ? "good" : "accent";
      tag = "status";
      body = (
        <>
          → <span className="em">{s("to")}</span>
          {s("reason") ? ` · ${s("reason")}` : ""}
        </>
      );
      break;
    case "workspace.initialized":
      tag = "workspace";
      body = (
        <>
          workspace ready ({s("files")} files)
          {s("repo") ? (
            <span className="mut">
              {" "}
              · {s("repo")}
              {s("ref") ? ` @ ${s("ref")}` : ""}
            </span>
          ) : null}
        </>
      );
      break;
    case "agent.message":
      tag = s("role") === "system" ? "system" : "agent";
      body = <span style={{ color: s("role") === "system" ? "var(--ink-3)" : undefined }}>{s("text")}</span>;
      break;
    case "tool.requested":
      cls = "accent";
      tag = "tool";
      body = (
        <>
          <code>{s("tool")}</code> {s("summary")}
        </>
      );
      break;
    case "tool.decision": {
      const v = s("verdict");
      cls = v === "allow" ? "good" : "danger";
      tag = "decision";
      body = (
        <>
          {v === "allow" ? "Allowed" : "Denied"}{" "}
          <span className="mut">({s("source")})</span>
          {s("reason") && <span> · {s("reason")}</span>}
          {s("original_verdict") ? <span className="mut"> · was {s("original_verdict")}</span> : null}
        </>
      );
      break;
    }
    case "approval.requested":
      cls = "human";
      tag = "approval";
      body = (
        <>
          human approval requested for <code>{s("tool")}</code>
        </>
      );
      break;
    case "approval.decided":
      cls = "human";
      tag = "approval";
      body = (
        <>
          {s("decision")} by <span className="em">{s("decided_by")}</span>
        </>
      );
      break;
    case "model.response":
      tag = "model";
      body = (
        <span className="mut">
          {s("model")} · in {s("input_tokens")} out {s("output_tokens")} · ${Number(d.cost_usd || 0).toFixed(4)}
        </span>
      );
      break;
    case "budget.exceeded":
      cls = "danger";
      tag = "budget";
      body = (
        <>
          budget <span className="em">{s("budget")}</span> exceeded (limit {s("limit")})
        </>
      );
      break;
    case "run.result":
      cls = s("outcome") === "completed" ? "good" : "danger";
      tag = "result";
      body = <>run {s("outcome")}</>;
      break;
    case "run.error":
      cls = "danger";
      tag = "error";
      body = <span style={{ color: "var(--red)" }}>{s("message")}</span>;
      break;
    case "callback.delivered":
      cls = "good";
      tag = "callback";
      body = (
        <>
          result delivered to <span className="mono">{s("url")}</span>
          {Number(d.attempt || 1) > 1 ? ` (attempt ${s("attempt")})` : ""}
        </>
      );
      break;
    case "callback.failed":
      cls = "danger";
      tag = "callback";
      body = (
        <>
          callback to <span className="mono">{s("url")}</span> failed after {s("attempts")} attempts
        </>
      );
      break;
    // NOTE: the case key is the control plane's event type — do not rename it.
    // `tag` and the body below are display copy only.
    case "capability.frozen":
      tag = "mcp";
      body = (
        <>
          MCP servers frozen: <span className="em">{((d.bundles as string[]) || []).join(", ")}</span>
          <span className="mut"> · {s("tools")} tools photographed</span>
        </>
      );
      break;
    case "network.grant.frozen": {
      const targets = (d.targets as string[]) || [];
      const parked = d.awaiting_authorization === true;
      // Amber while a human is being waited on, accent once it is in force.
      cls = parked ? "human" : "accent";
      tag = "network";
      body = (
        <>
          network grant <span className="em">{s("mode")}</span>
          {targets.length > 0 ? (
            <span className="mut"> · {targets.join(", ")}</span>
          ) : null}
          {parked ? <span className="mut"> · awaiting authorization</span> : null}
        </>
      );
      break;
    }
    case "network.denied":
      cls = "danger";
      tag = "network";
      body = (
        <>
          denied <span className="em">{s("target")}:{s("port")}</span>
          <span className="mut"> · {s("protocol")}</span>
          {s("rule") ? <span className="mut"> · {s("rule")}</span> : null}
        </>
      );
      break;
    case "network.denied.rollup": {
      const tops = (d.top_targets as string[]) || [];
      cls = "danger";
      tag = "network";
      body = (
        <>
          and <span className="em">{s("suppressed")}</span> more denials across{" "}
          {s("distinct_targets")}
          {d.targets_truncated === true ? "+" : ""} targets
          {tops.length > 0 ? <span className="mut"> · {tops.join(", ")}</span> : null}
        </>
      );
      break;
    }
    case "network.observation.degraded":
      // Amber, not red, and deliberately NOT silent: an observation gap must
      // never read as "there were no denials".
      cls = "human";
      tag = "network";
      body = (
        <>
          network observation unavailable
          {s("reason") ? <span className="mut"> · {s("reason")}</span> : null}
        </>
      );
      break;
    case "network.grant.revoked":
      cls = "mut";
      tag = "network";
      body = (
        <>
          network grant revoked
          {s("reason") ? <span className="mut"> · {s("reason")}</span> : null}
        </>
      );
      break;
    case "tool.brokered": {
      const ok = d.ok === true;
      const outcome = s("outcome");
      // An ambiguous dispatch is neither a success nor a proven failure — the
      // side effect may or may not have landed upstream, and it is never
      // retried automatically. Amber keeps it visually distinct from a
      // definite failure so an operator can act on it.
      cls = outcome === "ambiguous" ? "human" : ok ? "good" : "danger";
      tag = "brokered";
      body = (
        <>
          <code>{s("tool")}</code> executed by the control plane{" "}
          <span className="mut">
            ({outcome || (ok ? "ok" : "failed")} · {s("latency_ms")}ms
            {s("error") ? ` · ${s("error")}` : ""})
          </span>
        </>
      );
      break;
    }
    case "run.quiesce_requested":
      tag = "cancel";
      body = (
        <span className="mut">
          quiesce requested — waiting {s("deadline_secs")}s for the runner to stop
        </span>
      );
      break;
    case "artifact.collected":
      tag = "artifact";
      body = (
        <>
          collected <span className="em">{s("name")}</span>{" "}
          <span className="mut">
            ({s("bytes")} bytes{d.truncated ? ", truncated" : ""})
          </span>
        </>
      );
      break;
    case "artifact.missing":
      cls = "danger";
      tag = "artifact";
      body = (
        <>
          {s("kind")} not collected <span className="mut">· {s("reason")}</span>
        </>
      );
      break;
  }

  return (
    <div className={`tl-item ${cls}`}>
      <span className="node" />
      <div className="tl-line">
        <span className="tl-tag">{tag}</span>
        <span className="tl-body">{body}</span>
      </div>
    </div>
  );
}
