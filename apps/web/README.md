# fluidbox dashboard

The Next.js UI for the fluidbox control plane. **Presentation-only by hard constraint** — every decision (policy, approvals, budgets, run lifecycle) lives in the Rust API; this app renders state and forwards intents.

## How it talks to the control plane

The browser never holds credentials. All API traffic goes through the server-side proxy at [`app/api/fluidbox/[...path]/route.ts`](./app/api/fluidbox/%5B...path%5D/route.ts), which forwards to the Rust server and injects the admin token from the environment:

| Variable (in `apps/web/.env.local`) | Purpose |
|---|---|
| `FLUIDBOX_API_URL` | where the control plane listens (default `http://127.0.0.1:8787`) |
| `FLUIDBOX_ADMIN_TOKEN` | bearer token for `/v1`, injected server-side — must match the repo-root `.env` |

`FLUIDBOX_SITE_SIGN_IN=off` is a **build-time** switch for publishing the website
with no control plane behind it: it removes "Log In" from the public pages and
makes `/login` say that sign-in is not open. `vercel.json` sets it for the hosted
site. Remove it there when a hosted control plane exists again.

`.env.local` is gitignored and **written for you by `just setup`** (run from the repo root), which keeps the token in sync with `.env`. If the dashboard suddenly 401s on everything, the token has drifted — re-run `just setup`, or `just doctor` to confirm.

## Developing

Use **pnpm**, never npm (npm's ERESOLVE errors here are a red herring).

```bash
pnpm install       # just setup does this too
pnpm dev           # dashboard only — the control plane must already be running
just dev           # (from the repo root) gateway + server + dashboard together
```

Open <http://localhost:3000>. The origin serves three surfaces: the public
marketing site at `/` (`/product`, `/open-source`, `/security`, `/changelog`,
`/pricing`), the public developer docs at `/docs`, and the application under
`/app` — Overview `/app` (start, schedule and review work), Agents
`/app/agents`, Runs `/app/activity`, Automations `/app/automations`, Approvals
`/app/approvals`, Resources `/app/resources` with Tools & MCP
`/app/capabilities` and Integrations `/app/integrations`, Recipes
`/app/recipes`, Governance `/app/governance` and Settings `/app/settings`; run
detail lives at `/app/sessions/{id}`. `app/lib/nav.ts` is the source of this list. Pre-split URLs (`/agents`,
`/developer/…`, …) redirect permanently.

## Gotchas

- **Never run `pnpm build` while `pnpm dev` is serving** — it corrupts the dev `.next` cache (stale CSS). Typecheck with `npx tsc --noEmit` instead, or restart dev after building.
- Pages that read `useSearchParams` (the tabbed pages) must stay wrapped in `<Suspense>` or the static build fails.
- This Next.js version has breaking changes vs. its predecessors — check `node_modules/next/dist/docs/` before assuming an API.
- Capabilities (tools an agent calls in-run, permission-gated) and Integrations (platforms agents work *on*: repo cloning, webhooks, publishing) are **different concepts** even when the same service appears in both — don't merge the pages.
