import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { buildCron, describeSchedule, parseCron, ScheduleBuilder } from "./ScheduleBuilder";

describe("imported cron", () => {
  it("describes custom numeric weekdays using the server's calendar", () => {
    const imported = { ...parseCron("0 9 * * 1"), frequency: "custom" as const, raw: "0 9 * * 1" };
    expect(describeSchedule(imported, "UTC")).toBe("Every Sunday at 09:00, UTC");
    expect(buildCron(imported)).toBe(imported.raw);
  });

  it("explains combined day rules and preserves the imported expression", () => {
    const cron = "0 9 15 * MON";
    const markup = renderToStaticMarkup(createElement(ScheduleBuilder, {
      cron,
      timezone: "UTC",
      onCron: () => {},
      onTimezone: () => {},
    }));
    expect(markup).toContain(`value="${cron}"`);
    expect(markup).toContain("Use weekday names such as MON when importing cron");
    expect(markup).toContain("both must match");
  });
});
