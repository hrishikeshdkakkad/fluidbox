"use client";

import { useCallback, useEffect, useState } from "react";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { StateError } from "./state";
import {
  Agent,
  apiGet,
  apiGetCached,
  apiPost,
  errorDetail,
  ResultDelivery,
  Schedule,
  Session,
  TriggerInvocation,
  TriggerDetail,
  TriggerSubscription,
} from "../lib/api";
import { CalendarClock, Plus, Search } from "lucide-react";
import { describeSchedule, parseCron } from "./ScheduleBuilder";
import { RecentRuns } from "./RecentRuns";
import { LoadingRows, PageHead, short } from "./bits";
import { useSmartPolling } from "../lib/useSmartPolling";

export function AutomationPanel({
  onNew,
  refreshKey = 0,
  onCountChange,
}: {
  onNew: () => void;
  refreshKey?: number;
  onCountChange?: (count: number) => void;
}) {
  const [query, setQuery] = useState("");
  const [subscriptions, setSubscriptions] = useState<TriggerSubscription[]>([]);
  const [schedules, setSchedules] = useState<Record<string, Schedule>>({});
  const [agents, setAgents] = useState<Agent[]>([]);
  const [err, setErr] = useState("");
  const [loadErr, setLoadErr] = useState("");
  const [loading, setLoading] = useState(true);

  const load = useCallback(async () => {
    try {
      const [triggerResponse, agentResponse] = await Promise.all([
        apiGet<{ subscriptions: TriggerSubscription[]; schedules?: Schedule[] }>("/triggers"),
        apiGetCached<{ agents: Agent[] }>("/agents", { maxAgeMs: 15_000 }),
      ]);
      setSubscriptions(triggerResponse.subscriptions);
      setSchedules(
        Object.fromEntries(
          (triggerResponse.schedules || []).map((schedule) => [schedule.subscription_id, schedule])
        )
      );
      setAgents(agentResponse.agents);
      onCountChange?.(triggerResponse.subscriptions.length);
      setLoadErr("");
    } catch (error) {
      setLoadErr(`Automations could not be loaded. ${String(error)}`);
    } finally {
      setLoading(false);
    }
  }, [onCountChange]);

  useEffect(() => {
    const first = window.setTimeout(() => void load(), 0);
    return () => clearTimeout(first);
  }, [load, refreshKey]);

  const agentName = (id: string) => agents.find((agent) => agent.id === id)?.name || short(id);

  const setEnabled = async (subscription: TriggerSubscription, enabled: boolean) => {
    setErr("");
    try {
      await apiPost(`/triggers/${subscription.id}/${enabled ? "enable" : "disable"}`, {});
      await load();
    } catch (error) {
      setErr(String(error));
    }
  };

  // Token rotation lives on the automation's own page (behind a confirm), not
  // in this list: a credential-destroying control does not belong at the same
  // weight as "Activity" on a row you scan past.

  const filtered = subscriptions.filter(s =>
    [s.name, s.trigger_kind, agentName(s.agent_id)].some(field => field.toLowerCase().includes(query.trim().toLowerCase()))
  );

  return (
    <section className="automation-panel" id="automations-heading">
      <PageHead title="Automations" sub="Schedule recurring work or start runs from API calls and repository events."
        right={<button className="btn primary" type="button" onClick={onNew}><Plus size={16} />New automation</button>} />
      {subscriptions.length > 0 && (
        <div className="workspace-toolbar">
          <label className="workspace-search"><Search size={16} aria-hidden />
            <input type="search" aria-label="Search automations" placeholder="Search by name, agent or trigger"
              value={query} onChange={e => setQuery(e.target.value)} />
          </label>
          <span>{subscriptions.filter(s => s.enabled).length} enabled · {subscriptions.length} total</span>
        </div>
      )}
      {err && <div className="err automation-error">{err}</div>}
      {loadErr && <div className="note automation-error">{loadErr}</div>}

      <div className="run-list automation-list">
        {loading ? (
          <LoadingRows />
        ) : loadErr && subscriptions.length === 0 ? (
          <div className="automation-empty">
            <div>
              <h3>Automations are unavailable.</h3>
              <p>Check your connection and try again.</p>
            </div>
            <button
              className="btn"
              type="button"
              onClick={() => {
                setLoading(true);
                void load();
              }}
            >
              Retry now
            </button>
          </div>
        ) : subscriptions.length === 0 ? (
          <div className="automation-empty">
            <div>
              <h3>No automated runs yet.</h3>
              <p>Add a schedule, API endpoint, or repository event to an existing run configuration.</p>
            </div>
            <button className="btn" type="button" onClick={onNew}>
              Configure one
            </button>
          </div>
        ) : (
          <div className="automation-rows">
            {!filtered.length && <div className="panel empty">No matching automations. <button className="btn ghost" onClick={() => setQuery("")}>Clear search</button></div>}
            {filtered.map((subscription) => (
              <AutomationRow
                key={subscription.id}
                subscription={subscription}
                schedule={schedules[subscription.id]}
                agentName={agentName(subscription.agent_id)}
                onToggle={setEnabled}
              />
            ))}
          </div>
        )}
      </div>

    </section>
  );
}

/**
 * Fire this automation right now: POST /triggers/{id}/run-now creates a run
 * exactly as the subscription's own trigger would (template rendered with
 * fire_time = now, same concurrency policy), then navigates to the live run.
 * Event automations have no honest "now" (their task needs an event payload)
 * and disabled ones must be enabled first — no button in either case.
 */
export function RunNowButton({
  subscription,
  onFailure,
}: {
  subscription: TriggerSubscription;
  onFailure: (message: string) => void;
}) {
  const router = useRouter();
  const [state, setState] = useState<"idle" | "busy" | "failed">("idle");

  if (subscription.trigger_kind === "event" || !subscription.enabled) return null;

  const runNow = async () => {
    if (state === "busy") return;
    setState("busy");
    onFailure("");
    try {
      const response = await apiPost<{ session_id?: string }>(
        `/triggers/${subscription.id}/run-now`,
        {}
      );
      if (response.session_id) {
        router.push(`/app/sessions/${response.session_id}`);
      } else {
        onFailure("The control plane did not return a run ID.");
        setState("failed");
      }
    } catch (error) {
      onFailure(errorDetail(error));
      setState("failed");
    }
  };

  return (
    <button
      className="btn primary sm run-now"
      type="button"
      onClick={() => void runNow()}
      disabled={state === "busy"}
      aria-describedby={state === "failed" ? `run-now-error-${subscription.id}` : undefined}
      title="Start a run from this configuration right now"
    >
      {state === "busy" ? "Starting…" : state === "failed" ? "Retry" : "Run now"}
    </button>
  );
}

function KindIcon({ kind }: { kind: string }) {
  const label = kind === "schedule" ? "Schedule" : kind === "event" ? "Event" : "API";
  return (
    <span className="automation-kind">{kind === "schedule" && <CalendarClock size={17} aria-hidden />}{label}</span>
  );
}

export function triggerLabel(subscription: TriggerSubscription, schedule?: Schedule) {
  if (schedule?.cron) {
    const parsed = parseCron(schedule.cron);
    return parsed.frequency === "custom"
      ? `${schedule.cron} · ${schedule.timezone}`
      : describeSchedule(parsed, schedule.timezone);
  }
  if (subscription.trigger_kind === "schedule") return "Schedule unavailable";
  if (subscription.trigger_kind === "event") {
    const events = (subscription.event_filter?.events || [])
      .map((event) => event.replace("pull_request.", ""))
      .join(", ");
    return events || "repository event";
  }
  return "scoped API endpoint";
}

function AutomationRow({
  subscription,
  schedule,
  agentName,
  onToggle,
}: {
  subscription: TriggerSubscription;
  schedule?: Schedule;
  agentName: string;
  onToggle: (subscription: TriggerSubscription, enabled: boolean) => void;
}) {
  const router = useRouter();
  const [open, setOpen] = useState(false);
  const [runFailure, setRunFailure] = useState("");
  const details = [
    subscription.pinned_revision_id ? "pinned revision" : null,
    subscription.autonomy ?? "supervised",
    subscription.concurrency_policy !== "allow" ? subscription.concurrency_policy : null,
    subscription.capability_bundles?.length
      ? `${subscription.capability_bundles.length} capability filter${subscription.capability_bundles.length === 1 ? "" : "s"}`
      : null,
  ].filter(Boolean);

  return (
    <article className="automation-row">
      {/* The WHOLE row opens the automation; inner buttons/links keep their
          own jobs (the guard lets any nested interactive element win). */}
      <div
        className="automation-row-main"
        onClick={(event) => {
          if ((event.target as HTMLElement).closest("button, a")) return;
          router.push(`/app/automations/${subscription.id}`);
        }}
      >
        <KindIcon kind={subscription.trigger_kind} />
        <div className="automation-copy">
          <div className="automation-title-line">
            <Link className="link" href={`/app/automations/${subscription.id}`}>
              <strong>{subscription.name}</strong>
            </Link>
            <span className={`badge ${subscription.enabled ? "ok" : ""}`}>
              {subscription.enabled ? "enabled" : "disabled"}
            </span>
          </div>
          <div className="automation-meta">
            <span>Runs <b>{agentName}</b></span>
            <span>·</span>
            <span>{triggerLabel(subscription, schedule)}</span>
          </div>
          {details.length > 0 && <div className="automation-detail-line">{details.join(" · ")}</div>}
          {subscription.enabled && schedule?.next_fire_at && (
            <div className="automation-detail-line">
              Next run {new Date(schedule.next_fire_at).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" })} (local time)
            </div>
          )}
          {runFailure && (
            <div className="err" id={`run-now-error-${subscription.id}`} role="alert">
              Couldn’t start the run. {runFailure}
            </div>
          )}
        </div>
        {/* One primary action. The row previously carried five of equal
            weight — including "Rotate token", which destroys a live
            credential — beside a row that already opens on click and a title
            that is already a link. "Open →" was the third way to do the same
            thing; rotation moved to the detail page, behind a confirm. */}
        <div className="automation-actions">
          <RunNowButton subscription={subscription} onFailure={setRunFailure} />
          <button className="btn ghost sm" type="button" onClick={() => setOpen((current) => !current)}>
            {open ? "Hide activity" : "Activity"}
          </button>
          <button
            className="btn ghost sm"
            type="button"
            onClick={() => onToggle(subscription, !subscription.enabled)}
          >
            {subscription.enabled ? "Disable" : "Enable"}
          </button>
        </div>
      </div>
      {open && <AutomationActivity id={subscription.id} />}
    </article>
  );
}

export function AutomationActivity({ id, onRefresh }: { id: string; onRefresh?: (detail: TriggerDetail) => void }) {
  const [sessions, setSessions] = useState<Session[]>([]);
  const [deliveries, setDeliveries] = useState<ResultDelivery[]>([]);
  const [invocations, setInvocations] = useState<TriggerInvocation[]>([]);
  const [subscription, setSubscription] = useState<TriggerSubscription | null>(null);
  const [hasSnapshot, setHasSnapshot] = useState(false);
  const [pollError, setPollError] = useState<unknown>(null);

  const poll = useCallback(async () => {
    try {
      const response = await apiGet<TriggerDetail>(`/triggers/${id}`);
      onRefresh?.(response);
      setSubscription(response.subscription);
      setSessions(response.sessions);
      setDeliveries(response.deliveries);
      setInvocations(response.invocations || []);
      setHasSnapshot(true);
      setPollError(null);
    } catch (error) {
      // Keeping the last good snapshot is the right call for a POLL — a blip
      // should not blank a panel someone is watching. What was wrong is that
      // before the FIRST success there is no snapshot to keep, so the error
      // was swallowed and the columns fell through to their empty copy:
      // "No runs yet." reported an outage as an automation that had never run.
      setPollError(error);
    }
  }, [id, onRefresh]);
  useSmartPolling(poll, 4000);

  // A failed read is never rendered as empty.
  if (!hasSnapshot && pollError) {
    return <StateError error={pollError} onRetry={() => void poll()} />;
  }

  if (!hasSnapshot) return <LoadingRows rows={2} />;

  return (
    <div className="automation-activity">
      <div className="automation-recent">
        {!!pollError && <p className="note" role="status">Couldn’t refresh activity. Showing the last available runs.</p>}
        {sessions.length ? <RecentRuns sessions={sessions} triggers={subscription ? [subscription] : []} /> : <p className="feed-empty">No runs yet. Open a run here to see its output and timeline.</p>}
      </div>
      {!!invocations.length && <ActivityColumn title="Trigger history" empty="No invocations yet.">
        {invocations.map((invocation) => (
          <div key={invocation.id} className="activity-line">
            <span className="activity-task" title={invocation.idempotency_key}>
              {invocation.idempotency_key.startsWith("manual-") ? "Run now" :
                invocation.idempotency_key.startsWith("sched:") ? "Scheduled" : "Triggered"}
              {" · "}<time dateTime={invocation.created_at}>{new Date(invocation.created_at).toLocaleString()}</time>
            </span>
            {invocation.session_id ? (
              <Link className="link" href={`/app/sessions/${invocation.session_id}`}>
                Open run
              </Link>
            ) : (
              <span className="badge warn">
                {invocation.skip_reason ? "Skipped · " + invocation.skip_reason.replaceAll("_", " ") : "Pending"}
              </span>
            )}
          </div>
        ))}
      </ActivityColumn>}

      {!!deliveries.length && <ActivityColumn title="Result delivery" empty="No deliveries yet.">
        {deliveries.map((delivery) => (
          <div key={delivery.id} className="activity-line">
            <span className="activity-task mono">{(delivery.destination.url || "Internal result").slice(0, 32)}</span>
            <span className="faint">×{delivery.attempts}</span>
            <span className={`badge ${delivery.status === "delivered" ? "ok" : delivery.status === "failed" ? "err" : "warn"}`}>
              {delivery.status}
            </span>
          </div>
        ))}
      </ActivityColumn>}
    </div>
  );
}

function ActivityColumn({
  title,
  empty,
  children,
}: {
  title: string;
  empty: string;
  children: React.ReactNode[];
}) {
  return (
    <div>
      <div className="sectitle automation-activity-title">{title}</div>
      {children.length === 0 ? <div className="automation-activity-empty">{empty}</div> : children}
    </div>
  );
}
