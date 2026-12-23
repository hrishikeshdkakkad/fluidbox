"use client";

import { Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Search } from "lucide-react";
import { useRouter, useSearchParams } from "next/navigation";
import { Agent, apiGet, apiGetCached, Session, TriggerSubscription } from "../../lib/api";
import { activityRequest, ActivityFilter, filterSessions, groupCounts } from "../../lib/activity";
import { ActivityPulse } from "../../components/ActivityPulse";
import { RunTable } from "../../components/RunTable";
import {
  MintedAutomation,
  RunComposer,
  RunMode,
  ShowAutomationSecrets,
} from "../../components/RunComposer";
import { LoadingRows, PageHead } from "../../components/bits";
import { clampPage, Pager, PageSize, PAGE_SIZES } from "../../components/Pager";
import { useSmartPolling } from "../../lib/useSmartPolling";

const FILTERS: { key: ActivityFilter; label: string }[] = [
  { key: "all", label: "all" },
  { key: "live", label: "live" },
  { key: "attention", label: "waiting" },
  { key: "failed", label: "failed" },
  { key: "completed", label: "completed" },
];

// The API searches the entire visible history before selecting this window.
const SESSIONS_WINDOW = 200;

export default function ActivityPage() {
  const router = useRouter();
  const [query, setQuery] = useState("");
  useEffect(() => {
    if (window.location.hash === "#automations-heading") router.replace("/app/automations");
  }, [router]);
  const [offset, setOffset] = useState(0);
  const [hasMore, setHasMore] = useState(false);
  const [applied, setApplied] = useState("");
  const currentRequest = useRef(0);
  const snapshot = useRef<{ key: string; version: string } | null>(null);
  const key = activityRequest(query, offset, SESSIONS_WINDOW);
  const [sessions, setSessions] = useState<Session[]>([]);
  const [automations, setAutomations] = useState<ReadonlyMap<string, string>>(new Map());
  const [agentNames, setAgentNames] = useState<ReadonlyMap<string, string>>(new Map());
  const [filter, setFilter] = useState<ActivityFilter>("all");
  const [page, setPage] = useState(1);
  const [pageSize, setPageSize] = useState<PageSize>(PAGE_SIZES[0]);
  const [composerMode, setComposerMode] = useState<RunMode | null>(null);
  const [minted, setMinted] = useState<MintedAutomation | null>(null);
  const [loading, setLoading] = useState(true);
  const [hasSnapshot, setHasSnapshot] = useState(false);
  const [offline, setOffline] = useState(false);

  const load = useCallback(async () => {
    const request = ++currentRequest.current;
    try {
      const version = snapshot.current?.key === key ? snapshot.current.version : undefined;
      const response = await apiGet<{
        sessions?: Session[]; has_more: boolean; version: string; unchanged?: boolean;
      }>(key + (version ? "&known_version=" + encodeURIComponent(version) : ""));
      if (request !== currentRequest.current) return;
      if (!response.unchanged && response.sessions) {
        setSessions(response.sessions);
        setHasMore(response.has_more);
        snapshot.current = {key, version: response.version};
      }
      setApplied(key);
      setHasSnapshot(true);
      setOffline(false);
    } catch {
      // Keep the last good snapshot, but never present a failed first read as
      // real zero activity.
      if (request === currentRequest.current) setOffline(true);
    } finally {
      if (request === currentRequest.current) setLoading(false);
    }
    try {
      const { subscriptions } = await apiGetCached<{subscriptions: TriggerSubscription[]}>("/triggers", { maxAgeMs: 15000 });
      setAutomations(new Map(subscriptions.map(item => [item.id, item.name])));
    } catch {
      // The invocation envelope remains usable without subscription visibility.
    }
    try {
      // Names are chrome, not truth: a failed read just leaves ids meta-less.
      const agentResponse = await apiGetCached<{ agents: Agent[] }>("/agents", {
        maxAgeMs: 15_000,
      });
      setAgentNames(new Map(agentResponse.agents.map((agent) => [agent.id, agent.name])));
    } catch {
      // Rows fall back to trigger/workspace/id — never block the timeline.
    }
  }, [key]);

  const invalidateRequest = useCallback(() => {
    currentRequest.current++;
  }, []);

  useEffect(() => {
    // Invalidate older requests immediately. Debounce typing, but load a
    // selected window on the next tick. The first read shares the poll.
    const timer = setTimeout(() => void load(), query.trim() ? 200 : 0);
    return () => {
      clearTimeout(timer);
      invalidateRequest();
    };
  }, [load, query, invalidateRequest]);
  useSmartPolling(load, 2500, hasSnapshot && key === applied && !offline);
  useSmartPolling(load, 5000, offline);

  // Overview's metrics link here with a filter already chosen; seeding the
  // chip from the URL is what makes that hand-off land where it promised.
  const applyQueryFilter = useCallback((next: ActivityFilter) => {
    setFilter(next);
    setPage(1);
  }, []);

  const counts = useMemo(() => groupCounts(sessions), [sessions]);
  const visible = useMemo(() => filterSessions(sessions, filter), [sessions, filter]);
  const searching = key !== applied;
  function selectWindow(next: number) {
    setOffset(next);
    setPage(1);
  }
  // The poll can shrink the list under the operator (runs age out of the
  // window, a filter empties): clamp instead of storing a page that no
  // longer exists, so the board never renders a blank page of nothing.
  const currentPage = clampPage(page, visible.length, pageSize);
  const pageSessions = useMemo(
    () => visible.slice((currentPage - 1) * pageSize, currentPage * pageSize),
    [visible, currentPage, pageSize]
  );
  const chipCount = (key: ActivityFilter): number =>
    key === "all" ? sessions.length : counts[key];

  return (
    <>
      <Suspense fallback={null}>
        <QueryState onFilter={applyQueryFilter} onCompose={setComposerMode} />
      </Suspense>
      <PageHead
        title="Runs"
        sub="Search all runs, review decisions and open results."
        right={
          <>
            <button className="btn primary" type="button" onClick={() => setComposerMode("once")}>
              New run
            </button>
          </>
        }
      />

      {offline && hasSnapshot && <p className="note" role="status">Showing the last available runs. Reconnecting…</p>}
      <div className="workspace-toolbar">
        <label className="workspace-search">
          <Search size={16} aria-hidden />
          <input type="search" aria-label="Search runs" placeholder="Search tasks, agents or run IDs"
            value={query} onChange={e => { setQuery(e.target.value); selectWindow(0); }} />
        </label>
        <span role="status">{searching ? (offline ? "Search unavailable" : "Loading runs…") :
          `${visible.length} of ${sessions.length} runs in this window`}</span>
      </div>
      {(offset > 0 || hasMore) && (
        <nav aria-label="Run history windows" className="workspace-toolbar">
          <button className="btn sm" type="button" disabled={!offset}
            onClick={() => selectWindow(Math.max(0, offset - SESSIONS_WINDOW))}>Newer runs</button>
          <span>Matches {sessions.length ? offset + 1 : 0}–{offset + sessions.length}</span>
          <button className="btn sm" type="button" disabled={searching || !hasMore}
            onClick={() => selectWindow(offset + SESSIONS_WINDOW)}>Older runs</button>
        </nav>
      )}
      <section className="operate-view activity-board" aria-labelledby="activity-runs-heading">
        <div className="section-heading board-head">
          <div>
            <h2 id="activity-runs-heading">Run history</h2>
          </div>
          {sessions.length > 0 && (
            <div className="run-filters" role="group" aria-label="Filter runs by status">
              {FILTERS.map(({ key, label }) => {
                const count = chipCount(key);
                if (key !== "all" && filter !== key && count === 0) return null;
                return (
                  <button
                    key={key}
                    type="button"
                    className={`run-filter ${key}${filter === key ? " on" : ""}`}
                    aria-pressed={filter === key}
                    onClick={() => {
                      setFilter(key);
                      setPage(1);
                    }}
                  >
                    {label}
                    <b>{count}</b>
                  </button>
                );
              })}
            </div>
          )}
        </div>
        {sessions.length > 0 && <details className="run-volume"><summary>Hourly activity · this window, last 24 hours</summary><ActivityPulse sessions={sessions} /></details>}
        <div className="run-list">
          {loading || (searching && !offline) ? (
            <LoadingRows />
          ) : offline && (!hasSnapshot || searching) ? (
            <div className="launch-empty">
              <div>
                <h3>Control plane unavailable.</h3>
                <p>Run history could not be loaded. Your browser will keep retrying in the background.</p>
              </div>
              <div className="empty-actions">
                <button className="btn" type="button" onClick={() => void load()}>
                  Retry now
                </button>
              </div>
            </div>
          ) : sessions.length === 0 && !query.trim() && !offset ? (
            <div className="launch-empty">
              <div>
                <h3>No runs yet.</h3>
                <p>Configure a run once, or save it as an automation.</p>
              </div>
              <div className="empty-actions">
                <button className="btn primary" type="button" onClick={() => setComposerMode("once")}>
                  Configure a run
                </button>
              </div>
            </div>
          ) : visible.length === 0 ? (
            <div className="launch-empty slim">
              <div>
                <h3>No matching runs</h3>
                <p>Runs matching this filter will appear here as the timeline moves.</p>
              </div>
              <div className="empty-actions">
                <button className="btn" type="button" onClick={() => { setFilter("all"); setQuery(""); selectWindow(0); }}>
                  Show all runs
                </button>
              </div>
            </div>
          ) : (
            <RunTable sessions={pageSessions} agents={agentNames} automations={automations} />
          )}
        </div>
        {!loading && !searching && visible.length > 0 && (
          <Pager
            page={currentPage}
            total={visible.length}
            pageSize={pageSize}
            onPage={setPage}
            onPageSize={(size) => {
              setPageSize(size);
              setPage(1);
            }}
          />
        )}
      </section>



      {composerMode && (
        <RunComposer
          initialMode={composerMode}
          onClose={() => setComposerMode(null)}
          onRunCreated={id => { setComposerMode(null); router.push("/app/sessions/" + id); }}
          onAutomationCreated={(automation) => {
            setComposerMode(null);
            setMinted(automation);
          }}
        />
      )}

      {minted && <ShowAutomationSecrets minted={minted} onClose={() => { setMinted(null); router.push("/app/automations/" + minted.subscription.id); }} />}
    </>
  );
}

/**
 * Seeds page state from the query: the triage filter (Overview's metric links)
 * and the run composer (`compose=`, so a shared configuration reopens here the
 * same way it does on Overview). Its own component behind Suspense because
 * `useSearchParams` opts the whole subtree out of static rendering otherwise.
 * An unrecognised filter is ignored rather than clearing the chips — a bad URL
 * should not hide runs.
 */
function QueryState({
  onFilter,
  onCompose,
}: {
  onFilter: (filter: ActivityFilter) => void;
  onCompose: (mode: RunMode) => void;
}) {
  const params = useSearchParams();
  const requested = params.get("filter");
  const compose = params.get("compose");
  const composeMode = params.get("mode");

  useEffect(() => {
    if (requested && FILTERS.some((entry) => entry.key === requested)) {
      onFilter(requested as ActivityFilter);
    }
  }, [requested, onFilter]);

  useEffect(() => {
    if (compose === "run") onCompose(composeMode === "automation" ? "automation" : "once");
  }, [compose, composeMode, onCompose]);

  return null;
}
