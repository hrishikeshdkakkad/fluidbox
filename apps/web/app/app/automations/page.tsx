"use client";

import { useEffect, useState } from "react";
import { useRouter, useSearchParams } from "next/navigation";
import { AutomationPanel } from "../../components/AutomationPanel";
import { type MintedAutomation, RunComposer, ShowAutomationSecrets } from "../../components/RunComposer";

export default function Automations() {
  const router = useRouter();
  const params = useSearchParams();
  const compose = params.get("compose");
  const [open, setOpen] = useState(compose === "run");
  useEffect(() => {
    if (compose !== "run") return;
    const timer = window.setTimeout(() => setOpen(true), 0);
    return () => window.clearTimeout(timer);
  }, [compose]);
  const [minted, setMinted] = useState<MintedAutomation | null>(null);
  return (
    <>
      <AutomationPanel onNew={() => setOpen(true)} refreshKey={minted ? 1 : 0} />
      {open && <RunComposer
        initialMode={params.get("mode") === "once" ? "once" : "automation"}
        onClose={() => setOpen(false)}
        onRunCreated={id => router.push("/app/sessions/" + id)}
        onAutomationCreated={result => { setOpen(false); setMinted(result); }}
      />}
      {minted && <ShowAutomationSecrets minted={minted} onClose={() => {
        setMinted(null);
        router.push("/app/automations/" + minted.subscription.id);
      }} />}
    </>
  );
}
