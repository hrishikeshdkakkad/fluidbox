import type { Agent } from "./api";

const key = "fluidbox:last-agent";

// Remember only the id, never a previous task, binding or approval mode.
// Validate it against this workspace before using it as the fallback.
export function rememberAgent(id: string) {
  try { sessionStorage.setItem(key, id); } catch { /* Storage may be disabled. */ }
}

export function preferredAgent(agents: Agent[]) {
  let id: string | null = null;
  try { id = sessionStorage.getItem(key); } catch { /* Pick the first available agent. */ }
  return agents.find(a => a.id === id) ?? agents[0];
}
