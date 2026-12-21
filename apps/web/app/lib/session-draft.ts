import type { AuthMe } from "./api";

const prefix = "fluidbox:draft:";
const scopedPrefix = `${prefix}account:`;
export const composerLogoutEvent = "fluidbox:composer-logout";
export const composerLogoutSignal = "fluidbox:composer-logout-signal";
let generation = 0;

export function composerDraftScope(me: AuthMe, webMode: string | undefined): string | null {
  if (me.workos_draft_identity?.user_id) {
    const { organization_id, user_id } = me.workos_draft_identity;
    return JSON.stringify(["workos", organization_id, user_id]);
  }
  if (me.org?.slug && me.user_id) {
    return JSON.stringify([me.org.slug, me.user_id]);
  }
  // The admin dashboard has one operator identity for the deployment.
  return me.operator && webMode === "admin" ? JSON.stringify(["operator"]) : null;
}

export function composerDraftKey(scope: string, slot: string): string {
  return `${scopedPrefix}${encodeURIComponent(scope)}:${slot}`;
}

export function workspaceDrafts(scope: string, createdId?: string) {
  const workspaceKey = composerDraftKey(scope, "workspace");
  const activeKey = composerDraftKey(scope, "first-task-active");
  const viewKey = composerDraftKey(scope, "workspace-view");
  const storedId = readSessionDraft(activeKey);
  const handoffId = createdId ?? (typeof storedId === "string" ? storedId : null);
  const handoffKey = handoffId ? composerDraftKey(scope, `first-task:${handoffId}`) : null;
  return {
    workspaceKey, activeKey, viewKey, handoffId, handoffKey,
    workspaceDraft: readSessionDraft(workspaceKey),
    handoffDraft: handoffKey ? readSessionDraft(handoffKey) : null,
  };
}

export function purgeComposerDrafts(
  storage: Storage,
  preserve: "none" | "scoped" | { scope: string } = "none",
) {
  const keepPrefix = preserve === "scoped" ? scopedPrefix
    : preserve === "none" ? null : composerDraftKey(preserve.scope, "");
  try {
    for (let index = storage.length - 1; index >= 0; index--) {
      const key = storage.key(index);
      if (key?.startsWith(prefix) && (!keepPrefix || !key.startsWith(keepPrefix))) {
        storage.removeItem(key);
      }
    }
  } catch {
    // Storage may be unavailable.
  }
}

export function draftGeneration() {
  return generation;
}

export function clearDepartingComposerDrafts() {
  generation += 1;
  if (typeof window === "undefined") return;
  try {
    purgeComposerDrafts(window.sessionStorage);
  } catch {
    // Access to storage may be disabled.
  }
  window.dispatchEvent(new Event(composerLogoutEvent));
}

export function broadcastComposerLogout() {
  try {
    // A logout marker carries no account information or draft contents.
    localStorage.setItem(composerLogoutSignal, Date.now().toString());
  } catch {
    // Tabs will still revalidate the principal on focus and before restoring.
  }
}

export function syncComposerLogout() {
  try {
    const signal = localStorage.getItem(composerLogoutSignal);
    if (signal !== sessionStorage.getItem(composerLogoutSignal)) {
      clearDepartingComposerDrafts();
      if (signal === null) sessionStorage.removeItem(composerLogoutSignal);
      else sessionStorage.setItem(composerLogoutSignal, signal);
    }
  } catch {
    // Storage may be unavailable.
  }
}

export function readSessionDraft(key: string): unknown {
  try {
    const stored = sessionStorage.getItem(key);
    return stored === null ? null : JSON.parse(stored);
  } catch {
    return null;
  }
}

/** Reject delayed writes from forms that rendered before the logout/switch. */
export function storeSessionDraft(key: string, value: unknown, epoch: number) {
  if (epoch !== generation) return;
  try {
    if (value === null) sessionStorage.removeItem(key);
    else sessionStorage.setItem(key, JSON.stringify(value));
  } catch {
    // The form remains usable when storage is disabled or full.
  }
}
