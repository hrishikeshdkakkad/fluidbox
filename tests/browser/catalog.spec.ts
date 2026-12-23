import { expect, test } from "@playwright/test";

test("agent draft survives a failed catalog request, an empty response and a successful retry", async ({ page, baseURL }) => {
  test.skip(!baseURL || !["localhost", "127.0.0.1"].includes(new URL(baseURL).hostname), "Requires a local admin dashboard");
  let mode: "error" | "empty" | "live" = "error";
  await page.route("**/api/fluidbox/harnesses", route => {
    if (mode === "error") return route.fulfill({ status: 503, json: { error: "Test outage" } });
    if (mode === "empty") return route.fulfill({ json: { harnesses: [] } });
    return route.continue();
  });
  await page.goto("/app");
  await page.getByRole("button", { name: "New agent", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "New agent" });
  const name = dialog.getByRole("textbox", { name: "Name", exact: true });
  const retry = dialog.getByRole("button", { name: "Retry", exact: true });
  const create = dialog.getByRole("button", { name: "Create agent" });
  await name.fill("catalog-recovery");
  await expect(dialog.getByRole("alert")).toContainText("Runtime catalog unavailable");
  await expect(create).toBeDisabled();
  mode = "empty";
  await retry.click();
  await expect(dialog.getByRole("alert")).toContainText("No runtimes");
  await expect(dialog).not.toContainText("Loading");
  await expect(create).toBeDisabled();
  await expect(name).toHaveValue("catalog-recovery");
  mode = "live";
  await retry.click();
  const model = dialog.getByRole("combobox", { name: "Model" });
  const choice = model.locator("option:enabled").first();
  await expect(choice).toBeAttached();
  await model.selectOption(await choice.getAttribute("value") as string);
  await expect(dialog.getByRole("alert")).toHaveCount(0);
  await expect(name).toHaveValue("catalog-recovery");
  await expect(create).toBeEnabled();
});

test("reasoning choices come from the runtime and reset on a model change", async ({ page, baseURL }) => {
  test.skip(!baseURL || !["localhost", "127.0.0.1"].includes(new URL(baseURL).hostname), "Requires a local admin dashboard");
  const runtime = (id: string, levels: string[]) => ({
    id, display_name: id, hint: "", available: true, default_model: "shared",
    models: [
      { id: "shared", display_name: "Shared", hint: "", effort_levels: levels },
      { id: "plain", display_name: "Plain", hint: "", effort_levels: [] },
    ],
  });
  await page.route("**/api/fluidbox/harnesses", route => route.fulfill({ json: {
    harnesses: [runtime("codex", ["low", "high"]), runtime("pi", ["none", "medium"])],
  } }));
  await page.goto("/app");
  await page.getByRole("button", { name: "New agent", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: /^(New|Create) agent$/ });
  const model = dialog.getByRole("combobox", { name: "Model", exact: true });
  const effort = dialog.getByRole("combobox", { name: "Reasoning effort" });
  await expect(model.locator("option:checked")).toHaveText("Shared · codex");
  await expect(effort.locator("option")).toHaveText(["Runtime default", "Low", "High"]);
  await effort.selectOption("high");
  await model.selectOption({ label: "Shared · pi" });
  await expect(effort).toHaveValue("");
  await expect(effort.locator("option")).toHaveText(["Runtime default", "None", "Medium"]);
  await effort.selectOption("medium");
  await dialog.getByRole("button", { name: "Configure tools and access" }).click();
  await expect(effort).toHaveValue("medium");
  await dialog.getByRole("button", { name: /Plain plain/ }).click();
  await expect(effort).toHaveCount(0);
});
