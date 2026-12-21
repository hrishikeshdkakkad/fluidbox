import { describe, expect, it } from "vitest";
import { defaultModelFor, defaultPolicyFor, modelCatalogIssue } from "./harnesses";

const model = { id: "m", display_name: "Model", hint: "" };
const runtime = {
  id: "r", display_name: "Runtime", hint: "", available: true,
  models: [model], default_model: model.id,
};

describe("model selection after the catalog request settles", () => {
  it("uses the search policy only for a search runtime, even when it is the only choice", () => {
    const search = { ...runtime, id: "perplexity-search-sdk", search_only: true, default_model: "perplexity-search" };
    const fx = { ...runtime, id: "fx", default_model: "gpt-5.4-mini" };
    expect(defaultPolicyFor([search], search.id)).toBe("web-search");
    expect(defaultPolicyFor([search, fx], fx.id)).toBe("default");
    expect(defaultModelFor([search, fx], search.id)).toBe("perplexity-search");
    expect(defaultModelFor([search, fx], fx.id)).toBe("gpt-5.4-mini");
  });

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
