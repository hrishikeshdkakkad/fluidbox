"use client";

import { useEffect, useState } from "react";
import { apiGet, type EventRow, type Session } from "./api";
import { deniedActions } from "./run-display";

// The list API doesn't project tool decisions. Bound the additional reads to
// five short previews, once per set of finished runs. Only show positive
// evidence of a denial. No evidence here is never proof of task success.
export function useRecentDecisions(sessions: Session[]) {
  const ids = sessions.slice(0, 5).filter(s => s.status === "completed").map(s => s.id).join(",");
  const [flags, setFlags] = useState<Map<string, ReturnType<typeof deniedActions>>>(new Map());
  useEffect(() => {
    if (!ids) return;
    let live = true;
    Promise.all(ids.split(",").map(async id => {
      try {
        const { events } = await apiGet<{ events: EventRow[] }>(`/sessions/${id}/events?limit=100`);
        return [id, deniedActions(events)] as const;
      } catch { return null; }
    })).then(items => {
      if (live) setFlags(new Map(items.filter(item => item !== null)));
    });
    return () => { live = false; };
  }, [ids]);
  return flags;
}
