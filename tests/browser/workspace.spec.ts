import { expect, test } from "@playwright/test";

test("a task can run, be found in history, and become a schedule", async ({ page, baseURL }) => {
  test.skip(!baseURL || !["localhost", "127.0.0.1"].includes(new URL(baseURL).hostname), "Requires a disposable local admin dashboard");
  const name = "workspace-browser-" + Date.now();
  const task = "Summarize the release notes for " + name;
  const schedule = name + "-schedule";

  await page.goto("/app");
  await expect(page.getByRole("heading", { name: "Agent workspace" })).toBeVisible();
  await page.getByRole("button", { name: "New agent", exact: true }).click();
  const create = page.getByRole("dialog");
  await create.getByRole("textbox", { name: "Name", exact: true }).fill(name);
  const model = create.getByRole("combobox", { name: "Model", exact: true });
  const option = model.locator("option:enabled").first();
  await expect(option).toBeAttached();
  await model.selectOption(await option.getAttribute("value") as string);
  const registered = page.waitForResponse(response => response.request().method() === "POST" && response.url().endsWith("/agents"));
  await create.getByRole("button", { name: "Create agent", exact: true }).click();
  const registration = await registered;
  expect(registration.ok()).toBeTruthy();
  const { agent, revision } = await registration.json();
  await expect(create).toBeHidden();

  await page.getByRole("textbox", { name: "Task", exact: true }).fill(task);
  await expect(page.getByRole("combobox", { name: "Saved agent" })).toHaveValue(name);
  const started = page.waitForResponse(response => response.request().method() === "POST" && response.url().endsWith("/sessions"));
  await page.getByRole("button", { name: "Start run", exact: true }).click();
  const run = await started;
  expect(run.ok()).toBeTruthy();
  expect(run.request().postDataJSON()).toMatchObject({ agent: agent.id, expected_rev: revision.rev, task });
  const { session } = await run.json();
  await expect(page).toHaveURL(new RegExp("/app/sessions/" + session.id + "$"));

  await page.getByRole("button", { name: "Search workspace", exact: true }).click();
  const search = page.getByRole("combobox", { name: "Search workspace", exact: true });
  await expect(search).toBeFocused();
  await search.fill("Runs");
  await search.press("Enter");
  await expect(page).toHaveURL(/\/app\/activity$/);
  await page.getByRole("searchbox", { name: "Search runs" }).fill(name);
  await expect(page.getByRole("link", { name: task })).toBeVisible();

  await page.goto("/app");
  await page.getByRole("textbox", { name: "Task", exact: true }).fill(task);
  await page.getByRole("button", { name: "Schedule this task" }).click();
  const scheduler = page.getByRole("dialog", { name: "Schedule a task" });
  await scheduler.getByRole("textbox", { name: "Schedule name" }).fill(schedule);
  await expect(scheduler.getByRole("textbox", { name: "Task", exact: true })).toHaveValue(task);
  const scheduled = page.waitForResponse(response => response.request().method() === "POST" && response.url().endsWith("/triggers"));
  await scheduler.getByRole("button", { name: "Enable schedule" }).click();
  const saved = await scheduled;
  expect(saved.ok()).toBeTruthy();
  expect(saved.request().postDataJSON()).toMatchObject({ agent: name, name: schedule, task_template: task });
  await page.goto("/app/automations");
  await expect(page.getByRole("link", { name: schedule, exact: true })).toBeVisible();
});

test("mobile navigation opens and closes with keyboard focus", async ({ page, baseURL }) => {
  test.skip(!baseURL || !["localhost", "127.0.0.1"].includes(new URL(baseURL).hostname), "Requires a local dashboard");
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto("/app");
  const open = page.getByRole("button", { name: "Open navigation" });
  const drawer = page.getByRole("dialog", { name: "Navigation" });
  await open.click();
  await expect(drawer.getByRole("button", { name: "Close navigation" })).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(drawer).toBeHidden();
  await expect(open).toBeFocused();
  await open.click();
  await drawer.getByRole("link", { name: "Approvals", exact: true }).click();
  await expect(page.getByRole("heading", { name: "Approvals", exact: true })).toBeVisible();
  await expect(page.getByRole("heading", { name: "No pending approvals" })).toBeVisible();
  await expect(drawer).toBeHidden();
});
