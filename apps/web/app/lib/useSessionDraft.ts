"use client";

import { useCallback, useEffect, useRef } from "react";
import { storeSessionDraft } from "./session-draft";

/**
 * Debounce edits in the current tab and flush them on navigation. Clearing a
 * submitted or discarded form cancels both the timer and the departure flush.
 */
export function useSessionDraft<T>(
  key: string | null,
  value: T | null,
  epoch: number,
  activeHandoffKey: string | null,
  handoffId: string | null,
) {
  const pending = useRef<(() => void) | null>(null);
  useEffect(() => {
    if (key === null) return;
    const write = () => {
      storeSessionDraft(key, value, epoch);
      if (activeHandoffKey && handoffId && value !== null) {
        storeSessionDraft(activeHandoffKey, handoffId, epoch);
      }
      pending.current = null;
    };
    pending.current = write;
    const timer = window.setTimeout(() => {
      if (pending.current === write) write();
    }, 250);
    return () => window.clearTimeout(timer);
  }, [activeHandoffKey, epoch, handoffId, key, value]);

  useEffect(() => {
    const flush = () => pending.current?.();
    window.addEventListener("pagehide", flush);
    return () => {
      window.removeEventListener("pagehide", flush);
      flush();
    };
  }, []);

  return useCallback(() => {
    pending.current = null;
    if (key) storeSessionDraft(key, null, epoch);
    if (activeHandoffKey && handoffId) storeSessionDraft(activeHandoffKey, null, epoch);
  }, [activeHandoffKey, handoffId, epoch, key]);
}
