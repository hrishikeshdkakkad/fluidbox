import { expect, test } from "@playwright/test";

test("a saved new-agent link redirects before rendering the dashboard", async ({
  page, baseURL,
}) => {
  test.skip(!baseURL || !["localhost", "127.0.0.1"].includes(new URL(baseURL).hostname),
    "Requires a local admin dashboard");

  const errors: Error[] = [];
  page.on("pageerror", error => errors.push(error));
  const response = await page.goto("/app/agents/new?action=stale");
  const redirect = await response?.request().redirectedFrom()?.response();
  expect(redirect?.status()).toBe(307);
  expect(new URL(redirect!.headers().location, baseURL).href)
    .toBe(new URL("/app?action=new-agent", baseURL).href);
  await expect(page.getByRole("dialog", { name: "New agent" })).toBeVisible();
  expect(errors).toEqual([]);
});
