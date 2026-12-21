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
