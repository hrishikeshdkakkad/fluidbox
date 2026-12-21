import { test, expect, type Page } from "@playwright/test";

const API = process.env.API_URL ?? "https://api.platform.fluidzero.ai";
const ORG = process.env.ORG_SLUG ?? "fluidzero";
const EMAIL = process.env.TEST_EMAIL ?? "";
const PASSWORD = process.env.TEST_PASSWORD ?? "";
const HAS_CREDS = Boolean(EMAIL && PASSWORD);

// ─── Public surface ────────────────────────────────────────────────────────

test.describe("public site", () => {
  test("marketing page renders", async ({ page }) => {
    const res = await page.goto("/");
    expect(res?.status(), "the marketing page must answer 200").toBe(200);
    // A real render, not a framework error page. Next.js serves its error
    // boundary with a 200, so status alone proves nothing.
    await expect(page.locator("body")).not.toContainText("Application error");
    await expect(page).toHaveTitle(/.+/);
  });

  test("served over HTTPS with HSTS", async ({ page }) => {
    const res = await page.goto("/");
    expect(page.url()).toMatch(/^https:/);
    const hsts = res?.headers()["strict-transport-security"];
    expect(hsts, "HSTS must be set on an origin that issues session cookies").toBeTruthy();
  });

  test("the demo link leads to a playable surface with a recoverable failure", async ({ page }) => {
    // Never fetch hosted media in this test. Exercise the browser's real
    // media error event, including a second attempt through the retry button.
    let attempts = 0;
    await page.route("**/*.mp4*", route => {
      attempts++;
      return route.abort("failed");
    });
    await page.goto("/product");
    await page.getByRole("link", { name: /Try the demo/i }).click();
    await expect(page).toHaveURL(/\/#try-it$/);
    const film = page.locator("#try-it");
    await expect(film).toBeInViewport();
    await film.getByRole("button", { name: /Play the product film/ }).click();
    await expect(film.getByRole("alert")).toContainText("could not play");
    const first = attempts;
    expect(first).toBeGreaterThan(0);
    await film.getByRole("button", { name: /Retry the product film/ }).click();
    await expect.poll(() => attempts).toBeGreaterThan(first);
    await expect(film.getByRole("alert")).toBeVisible();
  });

  test("docs search contains keyboard focus and announces an empty result", async ({ page }) => {
    await page.goto("/docs");
    const opener = page.getByRole("button", { name: /Search docs/ });
    await opener.click();
    const dialog = page.getByRole("dialog", { name: "Search documentation" });
    const input = dialog.getByRole("combobox");
    await expect(input).toBeFocused();
    await page.keyboard.press("Shift+Tab");
    await expect(dialog.getByRole("button", { name: "Close", exact: true })).toBeFocused();
    await page.keyboard.press("Tab");
    await expect(input).toBeFocused();
    await input.fill("qauniqueunmatchedphrase");
    const status = dialog.getByRole("status");
    await expect(status).toHaveText(/No matches for/);
    await expect(dialog.locator('[role="listbox"] [role="status"]')).toHaveCount(0);
    await input.fill("getting started");
    await expect(dialog.getByRole("option").first()).toBeVisible();
    await expect(status).toBeEmpty();
    await page.keyboard.press("Escape");
    await expect(opener).toBeFocused();
  });

  test("the recipe guide is published and narrow guides fit their viewport", async ({ page }) => {
    const recipes = await page.goto("/docs/recipes");
    expect(recipes?.status()).toBe(200);
    await expect(page.getByRole("heading", { level: 1 })).toContainText(/recipe/i);
    await page.setViewportSize({ width: 320, height: 720 });
    await page.goto("/docs/getting-started");
    await page.evaluate(() => document.fonts.ready.then(() => undefined));
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(320);
  });

  test("docs are reachable", async ({ page }) => {
    const res = await page.goto("/docs");
    expect(res?.status()).toBeLessThan(400);
  });
});

// ─── Negative auth, in a real browser ──────────────────────────────────────

test.describe("negative authentication", () => {
  test("/app is not reachable without a session", async ({ page }) => {
    await page.goto("/app");
    // Either we land on the login page or we are still challenged for one.
    // What must NOT happen is the dashboard shell rendering.
    await page.waitForLoadState("networkidle");
    const url = page.url();
    const onLogin = /\/login|\/sign-in|auth0\.com|\/callback/.test(url);
    expect(onLogin, `expected a login redirect, got ${url}`).toBeTruthy();
  });

  test("the API refuses an anonymous caller", async ({ request }) => {
    const res = await request.get(`${API}/v1/sessions`, { failOnStatusCode: false });
    expect([401, 403]).toContain(res.status());
  });

  test("the API refuses a forged bearer token", async ({ request }) => {
    const res = await request.get(`${API}/v1/sessions`, {
      headers: { Authorization: "Bearer fbx_pat_not-a-real-token" },
      failOnStatusCode: false,
    });
    expect([401, 403]).toContain(res.status());
  });

  test("health is public and does not leak configuration", async ({ request }) => {
    const res = await request.get(`${API}/v1/health`, { failOnStatusCode: false });
    expect(res.status()).toBe(200);
    const body = (await res.text()).toLowerCase();
    for (const leak of ["postgres://", "password", "secret", "bearer", "sk-"]) {
      expect(body, `health must not contain ${leak}`).not.toContain(leak);
    }
  });
});

// ─── The rewrite that makes __Host- cookies possible ───────────────────────

test.describe("dashboard origin proxies the control plane", () => {
  test("/v1/health answers on the DASHBOARD origin", async ({ page }) => {
    // This is the load-bearing property of the whole topology: the OIDC
    // callback must land on the same origin as the dashboard, because __Host-
    // cookies are host-locked and the control plane refuses cookie-
    // authenticated writes whose Origin is not an exact match. Driven through
    // a real browser deliberately - it is also what proves Vercel's Attack
    // Challenge Mode does not block the path.
    const res = await page.goto("/v1/health");
    expect(res?.status(), "the /v1 rewrite must reach the control plane").toBe(200);
    await expect(page.locator("body")).toContainText(/ok|healthy|status/i);
  });
});

// ─── Authenticated journey ─────────────────────────────────────────────────

async function signIn(page: Page) {
  await page.goto(`/login?org=${ORG}`);
  await page.waitForLoadState("networkidle");

  const slug = page.locator('input[name="org"], input[name="slug"], #org, #slug').first();
  if (await slug.isVisible().catch(() => false)) {
    await slug.fill(ORG);
    await page.locator('button[type="submit"], input[type="submit"]').first().click();
  }
  await page.waitForURL(/auth0\.com|\/authorize/, { timeout: 30_000 });

  await page.locator('input[name="username"], input[name="email"], input[type="email"]').first().fill(EMAIL);
  await page.locator('input[name="password"], input[type="password"]').first().fill(PASSWORD);
  await page.locator('button[type="submit"]').first().click();

  // Consent screen, first login only.
  const accept = page.locator('button[value="accept"], #allow');
  if (await accept.isVisible({ timeout: 5_000 }).catch(() => false)) await accept.click();

  await page.waitForURL(/\/app/, { timeout: 45_000 });
}

test.describe("authenticated journey", () => {
  test.skip(!HAS_CREDS, "TEST_EMAIL / TEST_PASSWORD not set");

  test("Auth0 login lands on the dashboard", async ({ page }) => {
    await signIn(page);
    expect(page.url()).toContain("/app");
    await expect(page.locator("body")).not.toContainText("Application error");
  });

  test("the session cookie carries the attributes the model depends on", async ({ page, context }) => {
    await signIn(page);
    const cookies = await context.cookies();
    const session = cookies.find((c) => c.name.startsWith("__Host-fbx_web"));
    expect(session, "a __Host-fbx_web session cookie must be set").toBeTruthy();
    // __Host- is DEFINED as Secure + Path=/ + no Domain. A conforming browser
    // silently DISCARDS one that breaks the rule, so getting these wrong looks
    // like "login did nothing" rather than like a cookie error.
    expect(session!.secure, "__Host- requires Secure").toBe(true);
    expect(session!.path, "__Host- requires Path=/").toBe("/");
    expect(session!.httpOnly, "a session cookie must be HttpOnly").toBe(true);
    expect(session!.domain.replace(/^\./, "")).toBe(new URL(page.url()).hostname);
  });

  test("an authenticated API call succeeds through the proxy", async ({ page }) => {
    await signIn(page);
    // Report the BODY on failure. A bare status tells you the call failed but
    // not whether it was the cookie, the CSRF header, or authorization - and
    // those have completely different fixes.
    const res = await page.evaluate(async () => {
      // /api/fluidbox/sessions, NOT /api/fluidbox/v1/sessions. The proxy
      // route prepends /v1 itself (`${API}/v1/${path.join("/")}`), so
      // including it here produces /v1/v1/sessions and a bare 404 with an
      // empty body - which looks like an auth problem and is not one.
      const r = await fetch("/api/fluidbox/sessions", {
        credentials: "include",
        headers: { "x-fluidbox-csrf": "1" },
      });
      return { status: r.status, body: (await r.text()).slice(0, 200) };
    });
    expect(res.status, `proxied API call returned ${res.status}: ${res.body}`).toBeLessThan(400);
  });

  test("logout clears the session and re-protects /app", async ({ page, context }) => {
    await signIn(page);

    // POST, not a navigation. /v1/auth/logout is a POST route guarded by the
    // CSRF header - a GET gets 405 and the session survives, which reads as
    // "logout is broken" when the request was simply the wrong shape.
    const status = await page.evaluate(async () => {
      // Exactly what the dashboard does (app/lib/api.ts): POST through the
      // proxy with the CSRF header.
      const r = await fetch("/api/fluidbox/auth/logout", {
        method: "POST",
        credentials: "include",
        headers: { "x-fluidbox-csrf": "1" },
      });
      return r.status;
    });
    expect(status, "POST /v1/auth/logout must be accepted").toBeLessThan(400);

    // POLL for the cookie's removal rather than reading once. Chromium applies
    // a Set-Cookie from a fetch() asynchronously, so a single immediate read
    // races it - which is exactly how this test flaked (failed, passed on
    // retry). A flaky gate is worse than a missing one: it either blocks good
    // deploys or teaches people to re-run until green.
    //
    // Require the cookie to be GONE, not merely empty: the navigation gate uses
    // cookies.has(), which is TRUE for a present-but-empty cookie, so an
    // "is it blank" assertion would pass a session that still gates as
    // signed-in.
    await expect
      .poll(
        async () => (await context.cookies()).some((c) => c.name === "__Host-fbx_web"),
        { timeout: 15_000, message: "the session cookie must be removed by logout" }
      )
      .toBe(false);

    // Assert the SERVER's decision, not the browser's final URL.
    //
    // Navigating and reading page.url() was flaky for reasons that have nothing
    // to do with the gate: Chromium can satisfy a goto to the URL it is already
    // on from cache, and the app's client-side router rewrites /app?_=N back to
    // /app - so the observed URL says little about what the server decided. The
    // security property is "does the server redirect an unauthenticated /app to
    // login", and a manual-redirect fetch answers exactly that, deterministically.
    const gate = await page.evaluate(async () => {
      const r = await fetch(`/app?_=${Date.now()}`, {
        credentials: "include",
        redirect: "manual",
        headers: { "cache-control": "no-cache" },
      });
      // A `manual` redirect surfaces as an opaqueredirect response, whose status
      // is 0 by design - the browser refuses to expose cross-origin redirect
      // details. `type` is what distinguishes it from a real 200.
      return { type: r.type, status: r.status };
    });
    expect(
      gate.type === "opaqueredirect" || (gate.status >= 300 && gate.status < 400),
      `/app must be REDIRECTED for a logged-out session, got type=${gate.type} status=${gate.status}`
    ).toBeTruthy();
  });
});
