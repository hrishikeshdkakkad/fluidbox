"use client";

import { useCallback, useEffect, useState } from "react";
import Link from "next/link";
import { useRouter } from "next/navigation";
import {
  Agent,
  apiGetCached,
  apiPost,
  CapabilityBundle,
  Connection,
  GithubAppRegistration,
  isGitConnection,
  isToolConnection,
} from "../lib/api";
import { Bot, Plug, Wrench } from "lucide-react";
import { LoadingRows } from "./bits";

interface ResourceSnapshot {
  agents: Agent[];
  bundles: CapabilityBundle[];
  connections: Connection[];
  registrations: GithubAppRegistration[];
}

const EMPTY: ResourceSnapshot = {
  agents: [],
  bundles: [],
  connections: [],
  registrations: [],
};

export function ResourceOverview({
  refreshKey = 0,
  onCreateAgent,
  onAddCapability,
}: {
  refreshKey?: number;
  onCreateAgent: () => void;
  onAddCapability: () => void;
}) {
  const [snapshot, setSnapshot] = useState<ResourceSnapshot>(EMPTY);
  const [loading, setLoading] = useState(true);
  const [err, setErr] = useState("");
  const [loadErr, setLoadErr] = useState("");
  const [known, setKnown] = useState<boolean[]>([]);
  const [hasSnapshot, setHasSnapshot] = useState(false);

  const load = useCallback(async () => {
    const results = await Promise.allSettled([
      apiGetCached<{ agents: Agent[] }>("/agents", { maxAgeMs: 15_000 }),
      apiGetCached<{ bundles: CapabilityBundle[] }>("/capabilities", { maxAgeMs: 30_000 }),
      apiGetCached<{ connections: Connection[] }>("/connections", { maxAgeMs: 10_000 }),
      apiGetCached<{ registrations: GithubAppRegistration[] }>("/github/app", { maxAgeMs: 10_000 }),
    ]);
    const fulfilled = results.filter((result) => result.status === "fulfilled").length;
    setKnown(previous => results.map((result, i) => result.status === "fulfilled" || !!previous[i]));
    setSnapshot((current) => ({
      agents: results[0].status === "fulfilled" ? results[0].value.agents : current.agents,
      bundles: results[1].status === "fulfilled" ? results[1].value.bundles : current.bundles,
      connections:
        results[2].status === "fulfilled" ? results[2].value.connections : current.connections,
      registrations:
        results[3].status === "fulfilled"
          ? results[3].value.registrations
          : current.registrations,
    }));
    if (fulfilled > 0) setHasSnapshot(true);
    setLoadErr(
      fulfilled === 0
        ? "Resource status is unavailable because the control plane could not be reached."
        : fulfilled < results.length
          ? "Some resource status could not be refreshed; showing the last available values."
          : ""
    );
    setLoading(false);
  }, []);

  useEffect(() => {
    const first = window.setTimeout(() => void load(), 0);
    window.addEventListener("focus", load);
    return () => {
      clearTimeout(first);
      window.removeEventListener("focus", load);
    };
  }, [load, refreshKey]);

  const openGithubSetup = () => {
    const tab = window.open("", "_blank");
    setErr("");
    apiPost<{ go_url: string }>("/github/app/manifest/start", { organization: null })
      .then((response) => {
        if (tab) tab.location.href = response.go_url;
        else window.location.href = response.go_url;
      })
      .catch((error) => {
        tab?.close();
        setErr(String(error));
      });
  };

  const activeConnections = snapshot.connections.filter(
    (connection) => connection.status === "active" && isGitConnection(connection)
  );
  const activeToolConnections = snapshot.connections.filter(
    (connection) => connection.status === "active" && isToolConnection(connection)
  );
  const activeRegistrations = snapshot.registrations.filter(
    (registration) => registration.status === "active"
  );
  const latestBundles = snapshot.bundles.filter(
    (bundle, index, bundles) => bundles.findIndex((candidate) => candidate.name === bundle.name) === index
  );
  const missingWebhook = activeRegistrations.some(registration => !registration.has_webhook_secret);
  const unavailable = !loading && !hasSnapshot;

  return (
    <section className="configuration-section" id="configuration" aria-label="Resource inventory">
      {err && <div className="err configuration-error">{err}</div>}
      {loadErr && <div className="note configuration-error">{loadErr}</div>}

      {loading ? (
        <div className="configuration-loading"><LoadingRows rows={3} /></div>
      ) : unavailable ? (
        <div className="panel launch-empty">
          <div>
            <h3>Resources could not be loaded.</h3>
            <p>No setup assumptions were made from a failed response.</p>
          </div>
          <div className="empty-actions">
            <button className="btn" type="button" onClick={() => void load()}>
              Retry now
            </button>
          </div>
        </div>
      ) : (
        <div className="resource-grid">
          <ResourceCard
            tone="agent"
            href="/app/agents"
            title="Agents"
            count={known[0] ? snapshot.agents.length : null}
            description={
              "Choose the model, instructions and tools an agent uses across runs."
            }
            items={snapshot.agents.map((agent) => agent.name)}
            action={<button className="btn sm" type="button" onClick={onCreateAgent}>New agent</button>}
            secondary={snapshot.agents.length > 0 ? <Link className="resource-secondary" href="/app/agents">View agents</Link> : undefined}
          />

          <ResourceCard
            tone="integration"
            href="/app/integrations"
            title="Integrations"
            count={known[2] ? activeConnections.length : null}
            description={
              missingWebhook ? "A GitHub App is missing its webhook secret. Review event setup in Integrations."
                : "Manage GitHub repository access, pull request events and publishing."
            }
            items={activeConnections.map((connection) => connection.display_name)}
            action={
              known[2] && known[3] && activeConnections.length === 0 && activeRegistrations.length === 0
                ? <button className="btn sm" type="button" onClick={openGithubSetup}>Connect GitHub</button>
                : <Link className="btn sm" href="/app/integrations">View integrations</Link>
            }
            secondary={
              activeRegistrations.length > 0 && activeConnections.length === 0
                ? <Link className="resource-secondary" href="/app/integrations">Add repositories</Link>
                : undefined
            }
          />

          <ResourceCard
            tone="capability"
            href="/app/capabilities"
            title="Tools & MCP"
            // Post-Phase-C the brokered tool surface lives on CONNECTIONS;
            // bundles are only the in-image sandbox servers. Counting bundles
            // alone showed "0" while Linear and Notion sat connected.
            count={known[1] && known[2] ? activeToolConnections.length + latestBundles.length : null}
            description={
              "Connect external tools or manage the bundles available inside the sandbox."
            }
            items={[
              ...activeToolConnections.map((connection) => connection.display_name),
              ...latestBundles.map((bundle) => `${bundle.name}@${bundle.version}`),
            ]}
            action={<button className="btn sm" type="button" onClick={onAddCapability}>Add server</button>}
            secondary={<Link className="resource-secondary" href="/app/capabilities">View tools</Link>}
          />
        </div>
      )}
    </section>
  );
}

function ResourceCard({
  tone,
  href,
  title,
  count,
  description,
  items,
  action,
  secondary,
}: {
  tone: "integration" | "capability" | "agent";
  /** The manage surface the WHOLE card opens; inner buttons/links win. */
  href: string;
  title: string;
  count: number | null;
  description: string;
  items: string[];
  action: React.ReactNode;
  secondary?: React.ReactNode;
}) {
  const router = useRouter();
  const Icon = tone === "agent" ? Bot : tone === "integration" ? Plug : Wrench;
  return (
    <article
      className={`resource-card resource-${tone}`}
      onClick={(event) => {
        if ((event.target as HTMLElement).closest("button, a")) return;
        router.push(href);
      }}
    >
      <div className="resource-card-content">
        <div className="resource-card-top">
          <h3><Link href={href}><Icon size={18} aria-hidden />{title}</Link></h3>
          <span className="resource-count">{count ?? "—"}</span>
        </div>
        <p>{description}</p>
        {items.length > 0 && (
          <div className="resource-items">
            {items.slice(0, 3).map((item, index) => <span key={`${item}-${index}`}>{item}</span>)}
            {items.length > 3 && <span>+{items.length - 3} more</span>}
          </div>
        )}
      </div>
      <div className="resource-actions">
        {action}
        {secondary}
      </div>
    </article>
  );
}
