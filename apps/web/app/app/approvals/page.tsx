"use client";

import { useState } from "react";
import Link from "next/link";
import { ClipboardCheck } from "lucide-react";
import { ApprovalCard } from "../../components/ApprovalCard";
import { LoadingRows, PageHead } from "../../components/bits";
import { apiGet, apiPost, type Approval, errorDetail } from "../../lib/api";
import { useSmartPolling } from "../../lib/useSmartPolling";

export default function Approvals() {
  const [items, setItems] = useState<Approval[] | null>(null);
  const [offline, setOffline] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  async function load() {
    try {
      const { approvals } = await apiGet<{ approvals: Approval[] }>("/approvals");
      setItems([...approvals].sort((a, b) => Date.parse(a.expires_at) - Date.parse(b.expires_at)));
      setOffline(false);
    } catch { setOffline(true); }
  }
  useSmartPolling(load, 4000);
  async function decide(id: string, decision: string) {
    setBusy(true);
    setError("");
    try {
      await apiPost("/approvals/" + id + "/decision", { decision });
      setItems(prev => prev?.filter(item => item.id !== id) ?? null);
      await load();
    } catch (e) { setError("Decision could not be saved. " + errorDetail(e)); }
    finally { setBusy(false); }
  }
  return (
    <>
      <PageHead title="Approvals" sub="Review paused runs in order of expiry. Each decision applies only to the listed run."
        right={<Link className="btn" href="/app/governance">View policies</Link>} />
      {error && <p role="alert" className="err">{error}</p>}
      {offline && <div className="note" role="status">Unable to refresh approvals. <button className="btn" onClick={load}>Retry</button></div>}
      {!items && !offline && <LoadingRows />}
      {!offline && items?.length === 0 && (
        <div className="console-empty panel">
          <ClipboardCheck size={30} aria-hidden /><h2>No pending approvals</h2>
          <p>When an agent needs your permission, its request will appear here.</p>
          <Link className="btn" href="/app/activity">View runs</Link>
        </div>
      )}
      {items?.map(item => <ApprovalCard key={item.id} approval={item} showRun busy={offline || busy}
        onDecide={decision => decide(item.id, decision)} />)}
    </>
  );
}
