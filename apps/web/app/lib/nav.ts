// The dashboard's route model — ONE source of truth for "where am I".
//
// The masthead's you-are-here state and the breadcrumb trail both derive from
// this table, so they cannot disagree. Before this existed, Sidebar.tsx carried
// hand-maintained `pathname.startsWith(...)` checks and nothing else knew the
// hierarchy at all — which is why deep pages had no way back: there was no
// parent to return to, only browser history, and history is simply wrong for
// anyone who arrived from a deep link or a shared URL.
//
// Pure functions over a path string. No React, no I/O, so it is testable in
// this repo's node-only vitest setup (see nav.test.ts).

// Group destinations by what the user is trying to do. The same names feed
// navigation, breadcrumbs and the keyboard switcher.
export const NAV = [
  { id: "overview", label: "Overview", href: "/app", group: "Workspace" },
  { id: "agents", label: "Agents", href: "/app/agents", group: "Workspace" },
  { id: "activity", label: "Runs", href: "/app/activity", group: "Workspace" },
  { id: "automations", label: "Automations", href: "/app/automations", group: "Workspace" },
  { id: "approvals", label: "Approvals", href: "/app/approvals", group: "Workspace" },
  { id: "resources", label: "Resources", href: "/app/resources", group: "Configuration" },
  { id: "capabilities", label: "Tools & MCP", href: "/app/capabilities", group: "Configuration" },
  { id: "integrations", label: "Integrations", href: "/app/integrations", group: "Configuration" },
  { id: "recipes", label: "Recipes", href: "/app/recipes", group: "Configuration" },
  { id: "governance", label: "Governance", href: "/app/governance", group: "Manage" },
  { id: "settings", label: "Settings", href: "/app/settings", group: "Manage" },
] as const;

export type NavItem = (typeof NAV)[number];
export type SectionId = NavItem["id"];

export interface Crumb {
  readonly label: string;
  /** Absent on the LAST crumb: you are already there, so it is not a link. */
  readonly href?: string;
}

/**
 * A route and its ancestry. `prefix` matches the route itself and anything
 * beneath it, so the list is ordered most-specific-first and the first match
 * wins.
 */
interface RouteNode {
  readonly prefix: string;
  readonly section: SectionId;
  /** Ancestors, outermost first. Empty means a section index page. */
  readonly trail: readonly Crumb[];
  /** The page's own label, when the route is not dynamic. */
  readonly label?: string;
}

const RUNS: Crumb = { label: "Runs", href: "/app/activity" };
const RESOURCES: Crumb = { label: "Resources", href: "/app/resources" };
const AGENTS: Crumb = { label: "Agents", href: "/app/agents" };

const ROUTES: readonly RouteNode[] = [
  { prefix: "/app/sessions", section: "activity", trail: [RUNS] },
  { prefix: "/app/agents/new", section: "agents", trail: [AGENTS], label: "New agent" },
  ...NAV.filter(item => item.id !== "overview").map(({ href, label, id }) => ({
    prefix: href,
    label,
    section: id,
    trail: [
      ...(["capabilities", "integrations"].includes(id) ? [RESOURCES] : []),
      { href, label },
    ],
  })),
];

function matches(pathname: string, prefix: string): boolean {
  return pathname === prefix || pathname.startsWith(`${prefix}/`);
}

function nodeFor(pathname: string): RouteNode | null {
  return ROUTES.find((route) => matches(pathname, route.prefix)) ?? null;
}

/** Which nav section owns this route. `null` off the dashboard, so a public
 *  page lights nothing. */
export function sectionFor(pathname: string): SectionId | null {
  if (pathname === "/app") return "overview";
  if (!pathname.startsWith("/app/")) return null;
  return nodeFor(pathname)?.section ?? null;
}

/**
 * The breadcrumb trail. Empty for top-level pages (they ARE the top level);
 * otherwise the owning section first and the current page last, unlinked.
 *
 * `leaf` names a dynamic segment — a run id is not a label a person can read,
 * so the page passes the short form it already shows in its heading.
 */
export function crumbsFor(pathname: string, { leaf }: { leaf?: string } = {}): Crumb[] {
  if (pathname === "/app") return [];
  const node = nodeFor(pathname);
  if (!node) return [];

  // A section index page is the top of its own trail.
  if (pathname === node.prefix && node.trail.every((crumb) => crumb.href === pathname)) return [];

  const own =
    pathname === node.prefix
      ? node.label
      : (leaf ?? pathname.slice(node.prefix.length + 1).split("/").pop());

  // Never link a crumb to the page you are already on.
  const trail = node.trail.filter((crumb) => crumb.href !== pathname);
  if (!own) return [...trail];
  return [...trail, { label: own }];
}
