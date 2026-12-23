"use client";

import { Suspense, useCallback, useEffect, useState } from "react";
import Link from "next/link";
import { useRouter, useSearchParams } from "next/navigation";
import { ArrowRight, CalendarClock, ClipboardCheck, Layers, Plus, Settings2 } from "lucide-react";
import { type Agent, apiGet, apiGetCached, type Approval, type Schedule, type Session, type TriggerSubscription } from "../lib/api";
import { RecentRuns } from "../components/RecentRuns";
import { AgentMark, WorkspaceDrawing } from "../components/AgentMark";
import { describeSchedule, parseCron } from "../components/ScheduleBuilder";
import { AddServerWizard } from "./capabilities/AddServerWizard";
import {
  MintedAutomation,
  RunComposer,
  RunMode,
  ShowAutomationSecrets,
} from "../components/RunComposer";
import { LoadingRows } from "../components/bits";
import { useSmartPolling } from "../lib/useSmartPolling";

type Triggers = { subscriptions: TriggerSubscription[]; schedules?: Schedule[] };

export default function Overview() {
  const [sessions, setSessions] = useState<Session[]>([]);
  const [approvals, setApprovals] = useState<Approval[]>([]);
  const [composerMode, setComposerMode] = useState<RunMode | null>(null);
  const [agentComposer, setAgentComposer] = useState(false);
  const [showCapabilityWizard, setShowCapabilityWizard] = useState(false);
  const [minted, setMinted] = useState<MintedAutomation | null>(null);
  const [agents, setAgents] = useState<Agent[] | null>(null);
  const [triggers, setTriggers] = useState<Triggers | null>(null);
  const [hasRuns, setHasRuns] = useState(false);
  const [hasApprovals, setHasApprovals] = useState(false);
  const [errors, setErrors] = useState<string[]>([]);
  const router = useRouter();
  const [section, setSection] = useState("Recent runs");
  const [draft, setDraft] = useState(0);
  const [created, setCreated] = useState<Agent | null>(null);

  const load = useCallback(async () => {
    const [runs, decisions, catalog, automations] = await Promise.allSettled([
      apiGet<{ sessions: Session[] }>("/sessions?limit=50"),
      apiGet<{ approvals: Approval[] }>("/approvals"),
      apiGetCached<{ agents: Agent[] }>("/agents", { maxAgeMs: 15000 }),
      apiGetCached<Triggers>("/triggers", { maxAgeMs: 15000 }),
    ]);
    const failed: string[] = [];
    if (runs.status === "fulfilled") {
      setSessions(runs.value.sessions);
      setHasRuns(true);
    } else failed.push("runs");
    if (decisions.status === "fulfilled") {
      setApprovals(decisions.value.approvals);
      setHasApprovals(true);
    } else failed.push("approvals");
    if (catalog.status === "fulfilled") setAgents(catalog.value.agents);
    else failed.push("agents");
    if (automations.status === "fulfilled") setTriggers(automations.value);
    else failed.push("automations");
    setErrors(failed);
  }, []);
  useSmartPolling(load, 4000);

  const enabled = triggers?.subscriptions.filter(t => t.enabled);
  const upcoming = (triggers?.schedules ?? [])
    .filter(s => s.next_fire_at && enabled?.some(t => t.id === s.subscription_id))
    .sort((a, b) => Date.parse(a.next_fire_at!) - Date.parse(b.next_fire_at!));
  const views = [
    { label: "Recent runs", href: "/app/activity" },
    { label: "Upcoming", count: triggers && upcoming.length, href: "/app/automations" },
    { label: "Approvals", count: hasApprovals ? approvals.length : null, href: "/app/approvals" },
  ];

  return (
    <>
      <Suspense fallback={null}>
        <QueryActions
          setComposerMode={setComposerMode}
          setAgentComposer={setAgentComposer}
          setShowCapabilityWizard={setShowCapabilityWizard}
        />
      </Suspense>
      <section className="work-home">
        <header className="dashboard-header">
          <div>
            <h1>Agent workspace</h1>
            {hasRuns && !sessions.length && !!agents?.length && !created && (
              <p className="first-run-hint">Use the selected agent or create your own. Try a task once, then schedule it from the result.</p>
            )}
          </div>
          <div className="page-actions">
            <button className="btn sm" type="button" onClick={() => setComposerMode("automation")}>
              <CalendarClock size={15} />New automation
            </button>
            <button className="btn sm" type="button" onClick={() => setAgentComposer(true)}>
              <Plus size={16} />New agent
            </button>
          </div>
        </header>
        {errors.length > 0 && <div role="status" className="note">Couldn’t refresh {errors.join(", ")}. Values may be out of date. <button className="btn ghost" onClick={load}>Retry</button></div>}
        {agents?.length || created ? (
          <RunComposer key={draft} inline={{ recent: sessions, created, firstRun: hasRuns && !sessions.length }}
            onClose={() => { setCreated(null); setDraft(n => n + 1); }}
            onRunCreated={id => router.push("/app/sessions/" + id)}
            onAutomationCreated={result => { setCreated(null); setDraft(n => n + 1); setMinted(result); }}
          />
        ) : agents ? (
          <div className="work-welcome">
            <WorkspaceDrawing />
            <h2>Create your first agent</h2>
            <p>Give it instructions, select a model and decide which tools it can use.</p>
            <div className="page-actions">
              <button className="btn primary" onClick={() => setAgentComposer(true)}>Create agent</button>
              <Link className="btn" href="/app/recipes">Browse recipes</Link>
            </div>
          </div>
        ) : !errors.includes("agents") && <LoadingRows />}

        {approvals.length > 0 && section !== "Approvals" && <Link className="review-strip" href="/app/approvals">
          <ClipboardCheck size={17} /> <strong>{approvals.length} pending {approvals.length === 1 ? "decision" : "decisions"}</strong>
          <span>Review requests →</span>
        </Link>}

        <div className="work-tabs" role="group" aria-label="Workspace activity">
          {views.map(view => <button type="button" key={view.label} aria-pressed={section === view.label} onClick={() => setSection(view.label)}>
            {view.label}{view.count != null && <span>{view.count}</span>}
          </button>)}
          <Link href={views.find(v => v.label === section)!.href} aria-label={"View all " + section.toLowerCase()}>View all <ArrowRight size={14} /></Link>
        </div>
        {section === "Recent runs" && (!hasRuns
          ? errors.includes("runs") ? <p className="feed-empty">Run history unavailable.</p> : <LoadingRows />
          : !sessions.length ? <p className="feed-empty">Open a run here to see its progress, approvals and final output.</p>
          : <RecentRuns sessions={sessions.slice(0, 5)} agents={agents ?? []} triggers={triggers?.subscriptions} />)}
        {section === "Upcoming" && <>
          {upcoming.map(s => (
            <Link key={s.id} className="agenda-entry" href={"/app/automations/" + s.subscription_id}>
              <CalendarClock size={18} />
              <span><strong>{enabled?.find(t => t.id === s.subscription_id)?.name}</strong>
                <small>{describeSchedule(parseCron(s.cron), s.timezone)}</small></span>
              <time dateTime={s.next_fire_at!}>{new Date(s.next_fire_at!).toLocaleString(undefined, { month: "short", day: "numeric", hour: "numeric", minute: "2-digit", timeZoneName: "short" })}</time>
              <ArrowRight size={15} />
            </Link>
          ))}
          {!upcoming.length && <p className="feed-empty">{triggers ? "No upcoming runs scheduled." : errors.includes("automations") ? "Schedule unavailable." : "Checking schedules…"}</p>}
        </>}
        {section === "Approvals" && <>
          {approvals.map(item => (
            <Link key={item.id} className="agenda-entry" href={"/app/sessions/" + item.session_id}>
              <ClipboardCheck size={18} /><span><strong>{item.tool}</strong><small>{item.summary}</small></span>
              <time dateTime={item.expires_at}>Expires {new Date(item.expires_at).toLocaleString()}</time><ArrowRight size={15} />
            </Link>
          ))}
          {!approvals.length && <p className="feed-empty">{hasApprovals ? "No pending approvals." : errors.includes("approvals") ? "Approvals unavailable." : "Checking approvals…"}</p>}
        </>}

        {!!agents?.length && <section className="home-agents">
          <header><h2>Your agents</h2><Link href="/app/agents">Manage <ArrowRight size={14} /></Link></header>
          <div className="agent-tiles">
            {agents.slice(0, 3).map(agent => (
              <Link className="agent-tile" key={agent.id} href={"/app/agents/" + agent.id}>
                <AgentMark name={agent.name} size={34} />
                <span><strong>{agent.name}</strong><small>{agent.description || "View settings and versions"}</small></span>
                <Settings2 size={16} />
              </Link>
            ))}
            {agents.length < 3 && <Link className="agent-tile add-agent" href="/app/recipes">
              <Layers size={17} />Browse recipes
            </Link>}
          </div>
        </section>}
      </section>

      {composerMode && (
        <RunComposer
          initialMode={composerMode}
          onClose={() => setComposerMode(null)}
          onRunCreated={id => {
            setComposerMode(null);
            router.push("/app/sessions/" + id);
          }}
          onAutomationCreated={(automation) => {
            setComposerMode(null);
            setMinted(automation);
          }}
        />
      )}

      {agentComposer && (
        <RunComposer
          agentOnly
          onClose={() => setAgentComposer(false)}
          onRunCreated={() => {}}
          onAutomationCreated={() => {}}
          onAgentCreated={agent => {
            setAgentComposer(false);
            setAgents(current => [...(current ?? []).filter(a => a.id !== agent.id), agent]);
            setCreated(agent);
            setDraft(n => n + 1);
            setSection("Recent runs");
          }}
        />
      )}

      {showCapabilityWizard && (
        <AddServerWizard onClose={() => setShowCapabilityWizard(false)} />
      )}

      {minted && (
        <ShowAutomationSecrets
          minted={minted}
          onClose={() => {
            setMinted(null);
            router.push("/app/automations/" + minted.subscription.id);
          }}
        />
      )}
    </>
  );
}

function QueryActions({
  setComposerMode,
  setAgentComposer,
  setShowCapabilityWizard,
}: {
  setComposerMode: React.Dispatch<React.SetStateAction<RunMode | null>>;
  setAgentComposer: React.Dispatch<React.SetStateAction<boolean>>;
  setShowCapabilityWizard: React.Dispatch<React.SetStateAction<boolean>>;
}) {
  const params = useSearchParams();
  const query = params.toString();
  const router = useRouter();

  useEffect(() => {
    if (params.get("view") === "automations") {
      router.replace("/app/automations");
      return;
    }

    // `compose=` is the composer's own URL state (lib/composer-url.ts), so a
    // shared link reopens it with the same selections; `action=` remains the
    // one-shot entry point other pages link to.
    const compose = params.get("compose");
    if (compose === "run") {
      setComposerMode(params.get("mode") === "automation" ? "automation" : "once");
    }
    if (compose === "agent") setAgentComposer(true);

    const action = params.get("action");
    if (action === "new-agent") setAgentComposer(true);
    if (action === "add-capability") setShowCapabilityWizard(true);
    if (action === "new-run") setComposerMode("once");

    if (action) {
      const consumed = new URLSearchParams(query);
      consumed.delete("action");
      // Consuming the ?action= param must leave the browser on /app, not on
      // the marketing home — "/" is the public site since the 2026-07-30 split.
      window.history.replaceState({}, "", consumed.size > 0 ? `/app?${consumed}` : "/app");
    }
  }, [params, query, router, setAgentComposer, setComposerMode, setShowCapabilityWizard]);

  return null;
}
