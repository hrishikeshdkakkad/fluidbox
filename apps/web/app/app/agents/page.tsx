"use client";

import { Suspense, useEffect, useState, useCallback } from "react";
import Link from "next/link";
import { useRouter, useSearchParams } from "next/navigation";
import { ArrowUpRight, CalendarClock, Play, Plus, Search as SearchIcon } from "lucide-react";
import { AgentMark } from "../../components/AgentMark";
import { agentLaunchHref } from "../../lib/composer-url";
import { apiGetCached, Agent, Revision } from "../../lib/api";
import { LoadingRows, PageHead } from "../../components/bits";
import { requestOf, summarizeRequest } from "../../lib/network";

export default function AgentsPage() {
  return (
    <Suspense fallback={null}>
      <Agents />
    </Suspense>
  );
}

function Agents() {
  const router = useRouter();
  const params = useSearchParams();
  // The YAML policies tab retired with DB-native policies (§17 #11):
  // Governance is the authoring surface. Old bookmarks land there.
  const legacyPoliciesTab = params.get("tab") === "policies";
  useEffect(() => {
    if (legacyPoliciesTab) router.replace("/app/governance");
  }, [legacyPoliciesTab, router]);

  const [agents, setAgents] = useState<Agent[]>([]);
  const [revs, setRevs] = useState<Record<string, Revision[]>>({});
  const [q, setQ] = useState("");
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState("");

  const load = useCallback(async () => {
    try {
      const r = await apiGetCached<{ agents: Agent[] }>("/agents", { maxAgeMs: 15_000 });
      setAgents(r.agents);
      setLoadError("");
    } catch (error) {
      setLoadError(`Agents could not be loaded. ${String(error)}`);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    const first = window.setTimeout(() => void load(), 0);
    return () => clearTimeout(first);
  }, [load]);

  // Warm the revisions for every agent so the cards can show what the
  // agent DECLARES. `GET /agents` carries only id/name/description, so without
  // this the declaration is invisible until you expand — which is how an agent
  // silently sat offline. O(agents) cached GETs on mount; a failure is
  // deliberately silent because the row renders nothing rather than guessing.
  useEffect(() => {
    let live = true;
    for (const { id } of agents) {
      apiGetCached<{ revisions: Revision[] }>(`/agents/${id}`, { maxAgeMs: 30_000 })
        .then(({ revisions }) => {
          if (live) setRevs((prev) => ({ ...prev, [id]: revisions }));
        })
        .catch(() => {}); // Rows can still render without a revision.
    }
    return () => {
      live = false;
    };
  }, [agents]);

  return (
    <>
      <PageHead
        title="Agents"
        sub="Run an agent, schedule a task or open its configuration."
        right={
          <Link className="btn primary" href="/app?action=new-agent">
            <Plus size={16} />New agent
          </Link>
        }
      />

      {agentsList()}
    </>
  );

  function agentsList() {
    const shown = q.trim()
      ? agents.filter((a) =>
          `${a.name} ${a.description || ""}`.toLowerCase().includes(q.trim().toLowerCase())
        )
      : agents;
    return (
      <>
        {loadError && <div className="err" style={{ marginBottom: 10 }}>{loadError}</div>}
        {agents.length > 0 && (
          <div className="workspace-toolbar">
            <label className="workspace-search">
              <SearchIcon size={16} aria-hidden />
              <input type="search" aria-label="Search agents" placeholder="Search by name or description"
                value={q} onChange={e => setQ(e.target.value)} />
            </label>
            <span>{q ? shown.length + " of " : ""}{agents.length} {agents.length === 1 ? "agent" : "agents"}</span>
          </div>
        )}
        <div className={shown.length ? "" : "panel"}>
          {loading ? (
            <LoadingRows />
          ) : loadError && agents.length === 0 ? (
            <div className="launch-empty">
              <div>
                <h3>Agents are unavailable.</h3>
                <p>Check your connection and try again.</p>
              </div>
              <div className="empty-actions">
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
            </div>
          ) : agents.length === 0 ? (
            <div className="empty">
              <div>No agents yet.</div>
              <div className="act">
                <Link className="btn" href="/app?action=new-agent">
                  Create your first agent
                </Link>
              </div>
            </div>
          ) : shown.length === 0 ? (
            <div className="empty">No agents match “{q}”.</div>
          ) : (
            <div className="agent-directory">
              {shown.map(a => {
                const current = revs[a.id]?.[0];
                const tools = (current?.capability_bundles?.length ?? 0) + (current?.connection_requirements?.length ?? 0);
                return (
                  <article className="agent-profile" key={a.id}>
                    <Link className="agent-profile-link" href={"/app/agents/" + a.id}>
                      <AgentMark name={a.name} size={38} />
                      <strong>{a.name}</strong>
                      {current && <span className="version-tag">v{current.rev}</span>}
                      <ArrowUpRight size={16} />
                    </Link>
                    {a.description && <p>{a.description}</p>}
                    {current ? <dl>
                      <dt>Model</dt><dd>{current.model}</dd>
                      <dt>Network</dt><dd>{summarizeRequest(requestOf(current.network))}</dd>
                      <dt>Tools</dt><dd>{tools ? tools + (tools === 1 ? " bundle or connection" : " bundles or connections") : "None"}</dd>
                    </dl> : <p>{revs[a.id] ? "No saved version" : "Open the agent for configuration details."}</p>}
                    <div className="agent-options">
                      <Link className="btn sm" href={agentLaunchHref(a.name, true)}><CalendarClock size={15} />Schedule</Link>
                      <Link className="btn sm primary" href={agentLaunchHref(a.name)}><Play size={13} />Run agent</Link>
                    </div>
                  </article>
                );
              })}
            </div>
          )}
        </div>
      </>
    );
  }
}
