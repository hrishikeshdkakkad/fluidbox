import { expect, test } from "@playwright/test";

test("revision policy recovery preserves the draft and inherits the attached policy", async ({ page, baseURL }) => {
  test.skip(!baseURL || !["localhost", "127.0.0.1"].includes(new URL(baseURL).hostname), "Requires a disposable local admin dashboard");
  const origin = new URL(baseURL!).origin;
  await page.context().route("**/*", route => new URL(route.request().url()).origin === origin ? route.continue() : route.abort());

  const created = await page.request.post("/api/fluidbox/agents", {
    data: { name: "revision-policy-" + Date.now(), system_prompt: "Original instructions" },
  });
  expect(created.ok()).toBeTruthy();
  const { agent } = await created.json();
  const detailBefore = await page.request.get("/api/fluidbox/agents/" + agent.id);
  const original = (await detailBefore.json()).revisions[0];
  let mode: "error" | "empty" | "missing" | "removed" = "error";
  const requestedModes = new Set<typeof mode>();
  await page.route("**/api/fluidbox/policies", route => {
    requestedModes.add(mode);
    if (mode === "error") return route.fulfill({ status: 503, json: { error: "Synthetic outage" } });
    const policies = mode === "missing" ? [{ id: "alternate-policy-fixture", name: "qa-other-policy", version: 1 }] : [];
    return route.fulfill({ json: { policies } });
  });

  await page.goto("/app/agents/" + agent.id);
  await page.getByRole("button", { name: "Edit agent", exact: true }).click();
  const dialog = page.getByRole("dialog");
  const policy = dialog.getByRole("combobox", { name: "Policy", exact: true });
  const prompt = dialog.getByLabel("System prompt (optional)");
  const retry = dialog.getByRole("button", { name: "Retry policies" });
  const append = dialog.getByRole("button", { name: "Append revision", exact: true });
  await prompt.fill("Retain this draft through every retry");
  await expect(dialog.getByText("Could not load policies.")).toBeVisible();
  await expect(policy).toBeDisabled();
  await expect(append).toBeEnabled();

  mode = "empty";
  await retry.click();
  await expect(dialog.getByText("No policies are available.")).toBeVisible();
  await expect(prompt).toHaveValue("Retain this draft through every retry");

  mode = "missing";
  await retry.click();
  await expect(dialog.getByText("The attached policy is missing from the policy list.")).toBeVisible();
  await expect(policy).toHaveValue("");
  await expect(policy.locator("option:checked")).toHaveText("Keep attached policy");
  await policy.selectOption("qa-other-policy");

  mode = "removed";
  await retry.click();
  await expect(dialog.getByText("The selected policy is no longer available.")).toBeVisible();
  await expect(append).toBeDisabled();
  await dialog.getByRole("button", { name: "Keep attached policy", exact: true }).click();
  await expect(append).toBeEnabled();
  await expect(prompt).toHaveValue("Retain this draft through every retry");
  expect([...requestedModes]).toEqual(["error", "empty", "missing", "removed"]);

  const posted = page.waitForResponse(response => response.request().method() === "POST" && response.url().endsWith("/revisions"));
  await append.click();
  const response = await posted;
  expect(response.ok()).toBeTruthy();
  expect(response.request().postDataJSON()).not.toHaveProperty("policy");
  await expect(dialog).toBeHidden();
  const detailAfter = await page.request.get("/api/fluidbox/agents/" + agent.id);
  const saved = (await detailAfter.json()).revisions[0];
  expect(saved.rev).toBe(original.rev + 1);
  expect(saved.policy_id).toBe(original.policy_id);
  expect(saved.system_prompt).toBe("Retain this draft through every retry");
});
