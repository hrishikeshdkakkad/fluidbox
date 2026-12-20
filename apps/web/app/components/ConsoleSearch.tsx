"use client";

import { useEffect, useRef, useState } from "react";
import { useRouter } from "next/navigation";
import { ArrowRight, Search, X } from "lucide-react";
import { type Agent, apiGet, type Session, type TriggerSubscription } from "../lib/api";
import { openModal, trapDialogTab } from "../lib/dialog-focus";
import { NAV } from "../lib/nav";
import { timeAgo } from "./bits";

type Destination = { label: string; href: string; context: string; keywords?: string };
const shortcuts: Destination[] = [
  { label: "New run", href: "/app?action=new-run", context: "Create" },
  { label: "New automation", href: "/app/automations?compose=run&mode=automation", context: "Create", keywords: "schedule trigger" },
  { label: "New agent", href: "/app?action=new-agent", context: "Create" },
  ...NAV.map(item => ({ ...item, context: item.group })),
  { label: "Documentation", href: "/docs", context: "Help" },
];

// The dialog only loads the signed-in viewer's recent items while open.
// Search terms never leave this component or get written to browser history.
export function ConsoleSearch({ onClose, opener }: { onClose: () => void; opener: HTMLElement | null }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [query, setQuery] = useState("");
  const [cursor, setCursor] = useState(0);
  const [items, setItems] = useState<Destination[]>([]);
  const [status, setStatus] = useState("Loading recent items…");
  const router = useRouter();
  useEffect(() => {
    const modal = dialog.current!;
    const closeModal = openModal(modal, opener);
    let cancelled = false;
    Promise.allSettled([
      apiGet<{ agents: Agent[] }>("/agents"),
      apiGet<{ subscriptions: TriggerSubscription[] }>("/triggers"),
      apiGet<{ sessions: Session[] }>("/sessions?limit=50"),
    ]).then(([agents, triggers, runs]) => {
      if (cancelled) return;
      const found: Destination[] = [];
      if (triggers.status === "fulfilled") {
        for (const t of triggers.value.subscriptions) found.push({
          label: t.name, context: "Automation", href: "/app/automations/" + t.id, keywords: t.trigger_kind,
        });
      }
      if (agents.status === "fulfilled") {
        for (const a of agents.value.agents) found.push({
          label: a.name, context: "Agent", href: "/app/agents/" + a.id,
        });
      }
      if (runs.status === "fulfilled") {
        for (const s of runs.value.sessions) found.push({
          label: s.task, context: "Run · " + timeAgo(s.created_at), href: "/app/sessions/" + s.id,
          keywords: s.id + " " + s.status,
        });
      }
      setItems(found);
      setStatus([agents, triggers, runs].some(r => r.status === "rejected") ? "Some results are unavailable." : "");
    });
    return () => { cancelled = true; closeModal(); };
  }, [opener]);

  const term = query.trim().toLowerCase();
  const results = [...shortcuts, ...items].filter(item =>
    [item.label, item.keywords, item.context].some(s => s?.toLowerCase().includes(term))
  );
  const go = (item: Destination) => {
    onClose();
    router.push(item.href);
  };

  return (
    <dialog className="console-search" ref={dialog} aria-label="Search workspace"
      onCancel={(event) => { event.preventDefault(); onClose(); }}
      onKeyDown={(event) => trapDialogTab(event, event.currentTarget)} onClick={e => { if (e.target === dialog.current) onClose(); }}>
      <div className="switch-input">
        <Search size={18} aria-hidden />
        <input type="search" data-initial-focus role="combobox" aria-label="Search workspace"
          aria-controls="switch-results" aria-expanded="true" aria-autocomplete="list"
          aria-activedescendant={results.length ? "choice-" + cursor : undefined}
          placeholder="Find pages, agents, automations or recent runs"
          value={query} onChange={e => {
            setQuery(e.target.value);
            setCursor(0);
            dialog.current?.querySelector('[role="listbox"]')?.scrollTo(0, 0);
          }}
          onKeyDown={e => {
            if (e.nativeEvent.isComposing || !results.length) return;
            if (e.key === "Enter") go(results[cursor]);
            if (e.key === "ArrowDown" || e.key === "ArrowUp") {
              e.preventDefault();
              const next = (cursor + (e.key === "ArrowDown" ? 1 : -1) + results.length) % results.length;
              setCursor(next);
              document.getElementById("choice-" + next)?.scrollIntoView({ block: "nearest" });
            }
          }} />
        <button aria-label="Close search" type="button" onClick={onClose}><X size={18} /></button>
      </div>
      <div role="listbox" aria-label="Destinations" id="switch-results">
        {results.map((item, i) => (
          <div role="option" key={item.href} aria-selected={i === cursor} id={"choice-" + i}
            onClick={() => go(item)}>
            <span>{item.label}</span><small>{item.context}</small><ArrowRight size={15} aria-hidden />
          </div>
        ))}
      </div>
      <div className="switch-foot" role="status">
        {status || (results.length ? "↑ ↓ Select   ·   Enter Open   ·   Esc Close" : "No matches. Try a different name or run ID.")}
      </div>
    </dialog>
  );
}
