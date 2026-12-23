"use client";

import Link from "next/link";
import { usePathname } from "next/navigation";
import { useCallback, useEffect, useRef, useState } from "react";
import { apiGet, apiGetCached, AuthMe, errorDetail, logout } from "../lib/api";
import { trapDialogTab } from "../lib/dialog-focus";
import { broadcastComposerLogout, clearDepartingComposerDrafts } from "../lib/session-draft";
import { NAV, sectionFor, type SectionId } from "../lib/nav";
import { useSmartPolling } from "../lib/useSmartPolling";
import { ThemeToggle } from "./ThemeToggle";

import {
  Activity, BookOpen, Boxes, PanelLeft, CalendarClock, ChevronRight, ClipboardCheck,
  FolderKanban, House, Menu, PanelsTopLeft, Plug, Plus, Search, Settings2,
  ShieldCheck, Wrench, X, type LucideIcon,
} from "lucide-react";
import { ConsoleSearch } from "./ConsoleSearch";

const icons: Record<SectionId, LucideIcon> = {
  overview: House, activity: Activity, automations: CalendarClock,
  approvals: ClipboardCheck, resources: FolderKanban, agents: Boxes,
  capabilities: Wrench, integrations: Plug, recipes: PanelsTopLeft,
  governance: ShieldCheck, settings: Settings2,
};

export interface WorkosSessionBadge {
  label: string;
  email: string;
}

export function Sidebar({
  mode = "admin",
  workosSession = null,
  signOut,
}: {
  mode?: "admin" | "sso";
  workosSession?: WorkosSessionBadge | null;
  signOut?: () => Promise<void>;
}) {
  const pathname = usePathname();
  const [pending, setPending] = useState(0);
  const [online, setOnline] = useState<boolean | null>(null);
  const [me, setMe] = useState<AuthMe | null>(null);
  const [collapsed, setCollapsed] = useState(false);
  const [mobileOpen, setMobileOpen] = useState(false);
  const [search, setSearch] = useState<{ opener: HTMLElement | null } | null>(null);
  const [logoutError, setLogoutError] = useState("");
  const [loggingOut, setLoggingOut] = useState(false);
  const toggle = useRef<HTMLButtonElement>(null);
  const searchTrigger = useRef<HTMLButtonElement>(null);
  const drawer = useRef<HTMLElement>(null);
  const restoreDrawerFocus = useRef(true);

  const closeMobileNav = useCallback((restore = true) => {
    restoreDrawerFocus.current = restore;
    setMobileOpen(false);
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k" &&
          !document.querySelector('[role="dialog"],dialog[open]')) {
        e.preventDefault();
        const active = document.activeElement;
        setSearch({ opener: active instanceof HTMLElement && active !== document.body
          ? active : searchTrigger.current });
      }
      if (e.key === "Escape" && mobileOpen) {
        e.preventDefault();
        closeMobileNav();
      }
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [closeMobileNav, mobileOpen]);

  useEffect(() => {
    const panel = drawer.current;
    if (!mobileOpen || !panel?.parentElement) return;
    const desktop = window.matchMedia("(min-width: 901px)");
    const close = () => {
      if (desktop.matches) closeMobileNav(false);
    };
    desktop.addEventListener("change", close);
    const siblings = Array.from(panel.parentElement.children).filter(
      (node): node is HTMLElement => node instanceof HTMLElement &&
        node !== panel && !node.matches(".sidenav-scrim") && !node.inert,
    );
    for (const sibling of siblings) sibling.inert = true;
    panel.querySelector("button")?.focus();
    const opener = toggle.current;
    return () => {
      for (const sibling of siblings) sibling.inert = false;
      desktop.removeEventListener("change", close);
      if (restoreDrawerFocus.current) opener?.focus({ preventScroll: true });
    };
  }, [closeMobileNav, mobileOpen]);

  useEffect(() => {
    if (mode !== "sso") return;
    let alive = true;
    apiGetCached<AuthMe>("/auth/me", { maxAgeMs: 60_000 })
      .then((m) => {
        if (alive) setMe(m);
      })
      .catch(() => {
        // 401 already routed the browser to /login (api.ts); other errors just
        // leave the session block unrendered.
      });
    return () => {
      alive = false;
    };
  }, [mode]);

  const poll = useCallback(async () => {
    try {
      const response = await apiGet<{ approvals: unknown[] }>("/approvals");
      setPending(response.approvals.length);
      setOnline(true);
    } catch {
      setOnline(false);
    }
  }, []);
  useSmartPolling(poll, 8000, true);

  const doLogout = async () => {
    if (loggingOut) return;
    setLoggingOut(true);
    setLogoutError("");
    try {
      await logout();
    } catch (error) {
      setLogoutError(errorDetail(error));
      setLoggingOut(false);
    }
  };
  const activeSection = sectionFor(pathname);
  const active = NAV.find(item => item.id === activeSection);
  const brand = <>
    <svg className="console-mark" width="28" height="28" viewBox="0 0 32 32" aria-hidden="true" fill="currentColor">
      <path d="M16 1 30 8 16 15 2 8Z" fill="var(--brand-face)" />
      <path d="M2 10.5 15 17v5.6L2 16.1Zm0 8.2 13 6.5V31L2 24.5Z" />
      <path d="M17 17 30 10.5v14L17 31Z" />
    </svg>
    <span>FluidBox</span>
  </>;
  return (
    <>
      <header className="console-bar">
        <button className="drawer-toggle" ref={toggle} type="button" aria-label="Open navigation"
          aria-expanded={mobileOpen} aria-controls="primary-navigation" onClick={() => setMobileOpen(true)}>
          <Menu size={20} />
        </button>
        <Link href="/app" className="console-mobile">{brand}</Link>
        <button type="button" className="rail-control" onClick={() => setCollapsed(value => !value)}
          aria-label={collapsed ? "Expand sidebar" : "Collapse sidebar"}
          aria-controls="primary-navigation" aria-expanded={!collapsed}>
          <PanelLeft size={17} />
        </button>
        <div className="console-context">
          <span>{me?.org?.display_name || me?.org?.slug || "Workspace"}</span>
          <ChevronRight size={14} aria-hidden />
          <strong>{active?.label || "Console"}</strong>
        </div>
        <button className="search-launch" ref={searchTrigger} type="button" aria-label="Search workspace"
          aria-keyshortcuts="Meta+k Control+k" onClick={(event) => setSearch({ opener: event.currentTarget })}>
          <Search size={16} aria-hidden /><span>Search…</span><kbd>⌘ K</kbd>
        </button>
        <Link className="console-help" href="/docs" aria-label="Documentation"><BookOpen size={17} />Docs</Link>
        <ThemeToggle />
      </header>
      <aside ref={drawer} className={`sidenav ${mobileOpen ? "open" : ""}${collapsed ? " collapsed" : ""}`}
        aria-label={mobileOpen ? "Navigation" : "Primary"}
        role={mobileOpen ? "dialog" : undefined} aria-modal={mobileOpen || undefined}
        onKeyDown={(event) => { if (mobileOpen) trapDialogTab(event, event.currentTarget); }}>
        <div className="console-brand">
          <Link href="/app" aria-label="FluidBox" onNavigate={() => closeMobileNav(false)}>{brand}</Link>
          <button className="drawer-toggle" type="button" aria-label="Close navigation"
            onClick={() => closeMobileNav()}><X size={20} /></button>
        </div>
        <Link className="btn sidenav-new" href="/app?action=new-run" title="New run" aria-label="New run" onNavigate={() => closeMobileNav(false)}>
          <Plus size={17} aria-hidden /><span>New run</span>
        </Link>
        <nav className="sidenav-nav" id="primary-navigation" aria-label="Primary navigation">
          {NAV.map((item, index) => {
            const Icon = icons[item.id];
            return (
              <div key={item.id}>
                {NAV[index - 1]?.group !== item.group && <div className="nav-group">{item.group}</div>}
                <Link className={activeSection === item.id ? "active" : ""}
                  aria-current={activeSection === item.id ? "page" : undefined}
                  href={item.href} title={item.label} aria-label={item.label} onNavigate={() => closeMobileNav(false)}>
                  <Icon size={17} aria-hidden /><span>{item.label}</span>
                  {item.id === "approvals" && pending > 0 && <span className="nav-count">{pending}</span>}
                </Link>
              </div>
            );
          })}
          <Link className="mobile-docs" href="/docs" onNavigate={() => closeMobileNav(false)}><BookOpen size={17} />Documentation</Link>
        </nav>
        <div className="sidenav-foot">
          <Link className="api-state" href="/app/settings" title="API status" onNavigate={() => closeMobileNav(false)}>
            <span className={online === null ? "" : online ? "connected" : "unavailable"} />
            <small>{online === null ? "Checking API…" : online ? "API connected" : "API unavailable"}</small>
            <ChevronRight size={14} aria-hidden />
          </Link>
          {workosSession && (
            <div className="sidenav-session" data-testid="workos-session-shell">
              <div className="sidenav-account" title={`${workosSession.label} · ${workosSession.email}`}>
                <span className="sidenav-avatar" aria-hidden="true">
                  {initials(workosSession.label || workosSession.email)}
                </span>
                <span className="sidenav-identity">
                  <strong>{workosSession.label}</strong>
                  <small>{workosSession.email}</small>
                </span>
              </div>
              {signOut && (
                <form action={signOut} onSubmit={() => {
                  clearDepartingComposerDrafts();
                  broadcastComposerLogout();
                }}>
                  <button className="btn sm ghost sidenav-logout" type="submit">
                    Sign out
                  </button>
                </form>
              )}
            </div>
          )}
          {mode === "sso" && me?.user && (
            <div className="sidenav-session" data-testid="session-shell">
              <div
                className="sidenav-account"
                title={`${me.user.name || me.org?.display_name || ""} · ${me.user.email}`}
              >
                <span className="sidenav-avatar" aria-hidden="true">
                  {initials(me.user.name ?? me.user.email ?? "")}
                </span>
                <span className="sidenav-identity">
                  <strong>{me.org?.display_name ?? me.org?.slug ?? ""}</strong>
                  <small>{me.user.email}</small>
                </span>
              </div>
              <button
                className="btn sm ghost sidenav-logout"
                type="button"
                disabled={loggingOut}
                onClick={() => void doLogout()}
              >
                {loggingOut ? "Logging out…" : "Log out"}
              </button>
              {logoutError && <small role="alert" className="err">{logoutError}</small>}
            </div>
          )}
        </div>
      </aside>

      {search && <ConsoleSearch opener={search.opener} onClose={() => setSearch(null)} />}
      {/* Mobile drawer scrim: click-away closes; it never exists on desktop
          where the rail is static. */}
      {mobileOpen && (
        <button
          className="sidenav-scrim"
          type="button"
          tabIndex={-1}
          aria-hidden="true"
          onClick={() => closeMobileNav()}
        />
      )}
    </>
  );
}

/** Up to two typographic initials for the account avatar ("Hrishikesh
 *  Kakkad" → HK, "ops@corp.io" → O). Text, not iconography. */
function initials(source: string): string {
  const words = source
    .split(/[\s@._-]+/)
    .filter(Boolean)
    .slice(0, 2);
  const letters = words.map((word) => word[0]?.toUpperCase() ?? "");
  return letters.join("") || "?";
}
