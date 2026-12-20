"use client";

import type { Session } from "../lib/api";
import { RecentRuns } from "./RecentRuns";

// Share previews and decision labels across overview, agent and history views.
// History also groups by day and includes run IDs for operator lookups.
export function RunTable({ sessions, automations, agents }: {
  sessions: Session[];
  automations: ReadonlyMap<string, string>;
  agents?: ReadonlyMap<string, string>;
}) {
  return <RecentRuns sessions={sessions} history={{ agents, automations }} />;
}
