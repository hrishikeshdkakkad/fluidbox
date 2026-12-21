import { describe, expect, it } from "vitest";
import { modelCatalogIssue } from "./harnesses";

const model = { id: "m", display_name: "Model", hint: "" };
const runtime = {
  id: "r", display_name: "Runtime", hint: "", available: true,
  models: [model], default_model: model.id,
};

describe("model selection after the catalog request settles", () => {
  it("explains an empty catalog and offers recovery", () => {
    expect(modelCatalogIssue([])).toMatch(/No runtimes.*retry/);
  });

  it("requires a model on an enabled runtime", () => {
    expect(modelCatalogIssue([
      { ...runtime, available: false },
      { ...runtime, id: "other", models: [], default_model: null },
    ])).toMatch(/No available models.*retry/);
  });

  it("clears the issue when any selectable model returns", () => {
    expect(modelCatalogIssue([{ ...runtime, id: "disabled", available: false }, runtime])).toBe("");
  });
});
