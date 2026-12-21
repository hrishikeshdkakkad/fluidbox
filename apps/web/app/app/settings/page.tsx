"use client";

import { useState } from "react";
import Link from "next/link";
import { Database, Monitor, RefreshCw, Server, ShieldCheck } from "lucide-react";
import { apiGet } from "../../lib/api";
import { useHarnesses } from "../../lib/harnesses";
import { useSmartPolling } from "../../lib/useSmartPolling";
import { LoadingRows, PageHead } from "../../components/bits";
import { ThemeToggle } from "../../components/ThemeToggle";

type Readiness = { db?: boolean; provider?: string; provider_ok?: boolean };

export default function Settings() {
  const [ready, setReady] = useState<Readiness | null>(null);
  const [checking, setChecking] = useState(true);
  const [checked, setChecked] = useState<Date | null>(null);
  const catalog = useHarnesses();
  async function refresh() {
    setChecking(true);
    try {
      setReady(await apiGet<Readiness>("/health/ready"));
    } catch {
      setReady(null);
    } finally {
      setChecked(new Date());
      setChecking(false);
    }
  }
  useSmartPolling(refresh, 30_000);

  return (
    <>
      <PageHead title="Settings" sub="Check service availability, review runtime options and choose your theme."
        right={<button type="button" className="btn" disabled={checking || catalog.loading}
          onClick={() => { void refresh(); catalog.reload(); }}>
          <RefreshCw size={15} />{checking || catalog.loading ? "Checking…" : "Refresh"}
        </button>} />
      <div className="settings-grid">
        <section className="panel">
          <header className="block-heading"><h2>Service health</h2>
            {checked && <small>Checked {checked.toLocaleTimeString()}</small>}</header>
          {!ready && checked && <p className="note" role="status">The health check didn’t return a result. Retrying automatically.</p>}
          <div className="setting-line"><Database size={17} />PostgreSQL<Health value={ready?.db} checking={checking} /></div>
          <div className="setting-line"><Server size={17} />Sandbox runtime{ready?.provider && " · " + ready.provider}
            <Health value={ready?.provider_ok} checking={checking} /></div>
          <div className="setting-line"><ShieldCheck size={17} />Network grants
            <span className="badge">{catalog.loading ? "Checking…" : !catalog.network ? "Unknown" :
              catalog.network.supports_egress_grants ? "Supported" : "Unsupported"}</span></div>
          {catalog.network?.supports_egress_grants === false && (
            <p className="setting-hint">This deployment can’t enforce sandbox network grants. Review agents that request public access or approved targets.</p>
          )}
        </section>
        <section className="panel">
          <header className="block-heading"><h2>Agent runtimes</h2><Link href="/app/agents">View agents →</Link></header>
          {catalog.loading ? <LoadingRows rows={2} /> : catalog.error ? <p className="note">Runtime information unavailable.</p> :
            catalog.harnesses.length === 0 ? <p className="setting-hint">No runtimes configured.</p> :
            catalog.harnesses.map(h => (
              <div className="setting-line" key={h.id}>
                <div>{h.display_name}<small>{h.default_model ? "Default model · " + h.default_model : "No default model"}</small>
                  {h.model_source === "fallback" && <small>Using configured models while discovery is unavailable.</small>}
                  {h.available && <small>{h.models.length} {h.models.length === 1 ? "model" : "models"} · {h.model_source === "provider" ? "Provider catalog" : "Configured catalog"}</small>}
                </div>
                <span className={h.available ? "badge ok" : "badge"}>{h.available ? "Available" : "Unavailable"}</span>
              </div>
            ))}
        </section>
        <section className="panel">
          <header className="block-heading"><h2>Appearance</h2></header>
          <div className="setting-line"><Monitor size={17} />
            <div>Theme<small>Saved in this browser</small></div>
            <ThemeToggle />
          </div>
        </section>
        <section className="panel">
          <header className="block-heading"><h2>Access and permissions</h2></header>
          <div className="setting-line">Agent policies<Link className="link" href="/app/governance">Governance →</Link></div>
          <div className="setting-line">Repository access<Link className="link" href="/app/integrations">Integrations →</Link></div>
          <div className="setting-line">Tool connections<Link className="link" href="/app/capabilities?tab=connections">Tools &amp; MCP →</Link></div>
        </section>
      </div>
    </>
  );
}

function Health({ value, checking }: { value?: boolean; checking: boolean }) {
  if (checking || typeof value !== "boolean") return <span className="badge">{checking ? "Checking…" : "Unknown"}</span>;
  return <span className={value ? "badge ok" : "badge err"}>{value ? "Connected" : "Unavailable"}</span>;
}
