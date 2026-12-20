"use client";

import { useEffect, useId, useState } from "react";
import { invalidateApiCache, readBrowserIdentity, type AuthMe } from "./api";
import {
  clearDepartingComposerDrafts,
  composerDraftScope,
  composerLogoutEvent,
  composerLogoutSignal,
  draftGeneration,
  purgeComposerDrafts,
  syncComposerLogout,
} from "./session-draft";

export function useComposerIdentity() {
  const surfaceId = useId();
  const [identity, setIdentity] = useState<{ me: AuthMe; scope: string | null; epoch: number } | null>(null);
  const [checking, setChecking] = useState(true);
  const [error, setError] = useState(false);

  useEffect(() => {
    let active = true;
    let request = 0;
    let priorScope: string | null = null;
    try {
      purgeComposerDrafts(sessionStorage, "scoped");
    } catch {
      // The browser may deny access to session storage itself.
    }
    syncComposerLogout();

    const setSurfaceVisibility = (visible: boolean) => {
      // Portaled composer dialogs must be covered as well as the inline form.
      const surfaces = document.querySelectorAll<HTMLElement>(`[data-composer-surface="${CSS.escape(surfaceId)}"]`);
      for (const surface of surfaces) surface.style.visibility = visible ? "" : "hidden";
    };
    const refresh = async () => {
      const current = ++request;
      const epoch = draftGeneration();
      setSurfaceVisibility(false);
      setChecking(true);
      setError(false);
      try {
        const me = await readBrowserIdentity();
        if (!active || current !== request || epoch !== draftGeneration()) return;
        const scope = composerDraftScope(me, document.documentElement.dataset.webMode);
        if (priorScope && scope !== priorScope) {
          // This includes an account change that bypassed the dashboard's
          // logout button. Discard in-memory state and fence any pending save.
          invalidateApiCache();
          clearDepartingComposerDrafts();
          window.location.reload();
          return;
        }
        try {
          // A callback can replace the cookie across documents without running
          // the old dashboard's logout handler. Remove those departing drafts.
          purgeComposerDrafts(sessionStorage, scope ? { scope } : "none");
        } catch {
          // Storage may be unavailable.
        }
        priorScope = scope;
        setIdentity({ me, scope, epoch: draftGeneration() });
        setChecking(false);
        setSurfaceVisibility(true);
      } catch {
        if (!active || current !== request || epoch !== draftGeneration()) return;
        setError(true);
        setChecking(false);
      }
    };
    const forget = () => {
      request += 1;
      setSurfaceVisibility(false);
      setIdentity(null);
      setChecking(true);
    };
    const sync = (event: StorageEvent) => {
      if (event.key !== composerLogoutSignal) return;
      invalidateApiCache();
      syncComposerLogout();
      void refresh();
    };
    const onFocus = () => {
      syncComposerLogout();
      void refresh();
    };
    const hideOnPageDeparture = () => {
      // A back/forward cache entry can paint its previous document before
      // React updates. Hide the draft before the browser takes that snapshot.
      setSurfaceVisibility(false);
    };
    // Re-check the cookie when an already mounted tab or a bfcache entry is
    // shown again. The form stays mounted but hidden while this resolves.
    queueMicrotask(() => { if (active) void refresh(); });
    window.addEventListener(composerLogoutEvent, forget);
    window.addEventListener("storage", sync);
    window.addEventListener("focus", onFocus);
    window.addEventListener("pageshow", onFocus);
    window.addEventListener("pagehide", hideOnPageDeparture);
    return () => {
      active = false;
      window.removeEventListener(composerLogoutEvent, forget);
      window.removeEventListener("storage", sync);
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("pageshow", onFocus);
      window.removeEventListener("pagehide", hideOnPageDeparture);
    };
  }, [surfaceId]);

  return { identity, checking, error, surfaceId };
}
