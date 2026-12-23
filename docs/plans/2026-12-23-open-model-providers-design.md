# Open model providers: Inkling, Nemotron, Fireworks and the long tail

> **Status:** proposed, not implemented · **Date:** 2026-12-23 · **Verified against:** `main` @ `c9300b7`
> **Scope:** which models an agent may use, how the facade reaches them, and how their cost is enforced. The run model, gate, policy engine, approvals and runner contract do not change.

---

## 1. Summary

**Goal.** Support as many models as possible, starting with Inkling (Thinking Machines Lab), Nemotron (NVIDIA) and everything on Fireworks AI, without weakening budgets, audit or key custody.

**Finding.** The number of vendors is not the hard part. Nearly all of them speak one of three APIs that the facade already handles: Chat Completions, Responses and Anthropic Messages. What blocks new models today is that fluidbox identifies a model by the spelling of its name. Provider, wire format, price, effort levels and output limit are all inferred from prefixes like `claude-` and `gpt-5` in hardcoded lists.

**Proposal.** Make a provider a *data record* and a model a *catalog entry*, and freeze the resolved route into the RunSpec. Adding a vendor then means adding data and passing a conformance check, not writing an adapter.

**Reach.** 17 direct providers would offer about 180 distinct tool-capable, priced models. OpenRouter alone adds about 230 behind one key (§3.1).

**Order.** Pin the LiteLLM image first (§2). Then Phase 1 gets Inkling, Nemotron and the rest of Fireworks running on fx and Pi, with no database migration.

---

## 2. Prerequisite: pin the LiteLLM image

LiteLLM stays in the design (§4), so its image should be pinned by digest everywhere instead of following a floating tag, with a chart assertion that refuses floating tags. LiteLLM also consolidated its image variants in v1.111.0, so the chart guard that requires `litellm-database` in the image name needs updating. This is Phase 0 and does not depend on the rest.

---

## 3. What the research found

### 3.1 Reach

Measured on the [models.dev](https://github.com/anomalyco/models.dev) dataset (MIT licensed), fetched 2026-12-23. "Usable" means it supports tools, has a price and is not deprecated.

| Source | Usable entries | Distinct models | Serves all three APIs |
|---|---|---|---|
| Fireworks | 73 | ~21 | 73 |
| OpenRouter | 311 | ~229 | 308 |
| 17 direct providers together | 453 | ~178 | varies |
| Whole dataset (339 providers) | 9,244 | not counted | varies |

291 of the 339 providers are listed as OpenAI-compatible with a published base URL. The dataset can lag: it shows Messages support for 4 Together models, while Together documents the API generally. Missing data means "untested", not "unsupported".

### 3.2 The models you named

| Model | Where | Price per 1M, in / out | Context |
|---|---|---|---|
| Inkling 2 Small | Fireworks, Together, OpenRouter | $0.30 / $1.00 (Fireworks) | 1M |
| Inkling 2 Mini | Fireworks, OpenRouter | $0.15 / $0.50 (Fireworks) | 1M |
| Nemotron 3 Ultra | Fireworks (preview), OpenRouter | $0.60 / $2.40 (Fireworks) | 262K |
| Nemotron 3.5 Lightning | Fireworks, OpenRouter | $0.05 / $0.20 (Fireworks) | 262K |

- **Use Inkling 2.** The original July release is being retired by its maker.
- **NVIDIA's own hosted API is for evaluation only.** Its [trial terms](https://assets.ngc.nvidia.com/products/api-catalog/legal/NVIDIA%20API%20Trial%20Terms%20of%20Service.pdf) exclude production use and let NVIDIA use submitted content to improve its models. Run Nemotron through Fireworks or OpenRouter, or on a self-hosted NIM.

### 3.3 Which runtime can use which model

| Runtime | API it needs | Open models |
|---|---|---|
| fx, Pi | Chat Completions | Almost every provider |
| Codex | Responses only; [chat support was removed](https://github.com/openai/codex/discussions/7782) | Fireworks, OpenRouter, Together, others |
| Claude Agent SDK | Anthropic Messages | Works technically, but Anthropic [does not support](https://code.claude.com/docs/en/llm-gateway) routing Claude Code to non-Claude models |

fx and Pi are therefore the main path for open models.

### 3.4 What breaks if we only add entries to the LiteLLM config

| # | Today | Consequence |
|---|---|---|
| 1 | `model_catalog.rs` offers only names in fixed lists | A gateway can advertise Inkling and it never appears. Creating the agent returns 422 |
| 2 | `price_for` returns nothing for unknown models, recorded as $0 (`usage.rs`) | **The cost budget never triggers.** Only the token budget (1M by default) still binds |
| 3 | Output is capped at 8,192 tokens in the facade and both runners | A long think ends the run as failed. All 73 Fireworks entries allow more |
| 4 | An effort level sends chat turns through Responses, which drops the model's reasoning (`facade/reasoning.rs`) | [Fireworks](https://docs.fireworks.ai/guides/reasoning) requires reasoning to be returned between tool calls. [DeepSeek](https://api-docs.deepseek.com/guides/thinking_mode/) answers 400 without it |
| 5 | The facade always adds `store: false` and `max_completion_tokens` to chat | The Pi SDK's own compatibility table marks NVIDIA, Together, DeepSeek, Moonshot and Z.ai as needing `max_tokens` and not supporting `store` |
| 6 | Log redaction knows `sk-ant-`, `sk-proj-` and plain `sk-` keys | Fireworks (`fw_`), NVIDIA (`nvapi-`) and OpenRouter (`sk-or-v1-`) keys would not be redacted |

Items 3 and 4 were tested by running the real fx and Pi runners against a mock thinking model. Both replay reasoning correctly on the plain chat path, so the loss is only in our translation. When the output limit was reached, both runs failed, and fx sent the request three times first.

Item 5 has to be solved in the facade. The SDKs detect provider quirks from the base URL, and behind the facade every provider has the same one.

---

## 4. Options considered

| Option | For | Against |
|---|---|---|
| A. LiteLLM for everything | Broadest adapter set, already deployed | Does not fix any row in §3.4 on its own. Adds a second translation layer, and a large dependency on the path of every call |
| B. OpenRouter for everything | One key, about 230 models, all three APIs | An extra company sees all code. The serving host can change between calls, which conflicts with a frozen run |
| **C. Provider registry in the control plane** | Fixes §3.4 once for everyone. Works for self-hosted models | We own the catalog data and a small table of quirks |

**Recommendation: C, with A and B as providers inside it.** OpenRouter becomes one record in the registry. LiteLLM stays as the transport for per-tenant keys, and for clouds that do not use a simple API key (Bedrock, Vertex, Azure).

This changes PLAN §2 invariant 4, which says LiteLLM owns credentials, routing and pricing. The facade already calls Anthropic and OpenAI directly, so the text should say that *the gateway layer* owns those things and LiteLLM is one implementation.

---

## 5. Design

### 5.1 Provider record

```toml
[fireworks]
name       = "Fireworks AI"
base_url   = "https://api.fireworks.ai/inference"
key_env    = "FIREWORKS_API_KEY"
apis       = ["chat", "responses", "messages"]

[nvidia]
name       = "NVIDIA (evaluation only)"
base_url   = "https://integrate.api.nvidia.com"
key_env    = "NVIDIA_API_KEY"
apis       = ["chat"]
max_tokens_field = "max_tokens"      # quirks, only where a provider differs
send_store       = false
```

- **Built-in providers ship with the server** and turn on when their key is set, exactly like `OPENAI_API_KEY` today. No key, no change in behavior.
- **Custom providers** come from a file named by `FLUIDBOX_MODEL_PROVIDERS_FILE`, using the same schema. This covers vLLM, Ollama, self-hosted NIM and company gateways. Only the operator can set it, so a base URL carries the same trust as `LLM_UPSTREAM_URL`.

### 5.2 Model entry

An id is `<provider>/<name>`, for example `fireworks/inkling-2-small`. Each entry holds the provider's own model id, supported APIs, context and output limits, effort levels, reasoning field, prices and verification status. Existing ids such as `claude-haiku-4-5` keep their current path untouched.

**Source.** The importer reads a pinned models.dev checkout and writes a snapshot into the repo, as `fluidbox-catalog-import` does for connectors. The server never fetches prices at run time: that data is community-edited and feeds a hard budget, so changes should arrive as a reviewed diff. The importer cross-checks LiteLLM's price map and takes the higher price on a mismatch. On Fireworks the two agreed on 70 of 73 entries and differed on two, by a factor of two on output.

Live `/v1/models` discovery still applies on top, to hide models a key cannot reach.

### 5.3 Frozen route

`RunSpec` gains one optional field, `model_route`: provider, provider model id, API, limits, effort and prices. An older RunSpec has no such field and uses today's path. A catalog update cannot change the price, limits or destination of a run already created. If the provider has since been removed, the call is refused.

The sandbox sees only the fluidbox id. The facade replaces it after the model pin check.

### 5.4 Facade

1. Choose the API from the frozen route instead of the model name.
2. Send effort as `reasoning_effort` on chat. Keep the Responses translation for OpenAI only, which is the one provider that needs it.
3. Apply provider quirks last. **The budget reservation must be computed before `max_completion_tokens` is renamed**, or it silently falls back to a 32,768-token guess.
4. Replace the fixed 8,192 cap with the model's limit, bounded by an operator maximum (proposed default 32,768).
5. For OpenRouter, add its routing object server-side: no data collection, no fallback host, all parameters required. Requests from the sandbox that contain this object are already refused.

`facade.rs` is at its size cap, so this goes in a new `facade/route.rs`.

### 5.5 Rules that fail closed

- **No price, no run.** A run with a cost budget is refused at creation if its model has no price. An operator can declare one, including an explicit 0 for self-hosted models.
- **Only verified models are offered by default.** Setting an OpenRouter key should not expose 311 models to every user. Operators opt in to more by pattern.
- **Trial endpoints are labelled.** NVIDIA's hosted API shows "evaluation only, content may be used for training".

### 5.6 Conformance check

`just model-check <model> [--runtime fx]` makes live calls and records a dated result:

1. A streamed tool call and its result
2. Two tool calls in one turn
3. Reasoning returned across a tool turn
4. Usage reported, including cached tokens
5. Output limit reached cleanly
6. Each advertised effort level accepted
7. The quickstart repair task, confirmed by the independent test

Recorded responses become offline fixtures, so CI covers each provider without keys.

---

## 6. Phases

| Phase | Delivers | Done when |
|---|---|---|
| **0. LiteLLM** | §2 | No floating LiteLLM tag remains, and a hosted run works on the pinned image |
| **1. Registry** | Fireworks, OpenRouter, NVIDIA (evaluation) and custom providers, on **fx and Pi**, in shared-key mode | Inkling 2 Small, Nemotron 3 Ultra and one self-hosted model each fix the quickstart repo, and the recorded cost matches a hand calculation from the provider's usage |
| **2. Hosted mode and Codex** | The same models through LiteLLM in tenant mode. Codex over Responses. Claude Agent SDK behind an experimental flag | Two tenants run Inkling with separate keys, and Codex completes the repair task on an open model |
| **3. Breadth** | The remaining direct providers, a searchable model picker, a scheduled import that opens a PR | Each new provider is a data-only change that passes the conformance check |
| **4. Bring your own key** | An organization adds its own provider key, sealed like existing credentials | One organization's key is never used for, or visible to, another |

**Phase 3 candidates:** Together, DeepInfra, Baseten, Groq, Cerebras, DeepSeek, Moonshot, Z.ai, MiniMax, xAI, Mistral, Google, Hugging Face, Nebius, Thinking Machines. Bedrock, Vertex and Azure go through LiteLLM.

### Phase 1 changes

| Area | Change |
|---|---|
| `fluidbox-core` | `model_route` on `RunSpec`, and cost math from the frozen price |
| `fluidbox-server/src/providers.rs` (new) | Registry, loader and built-in records |
| `model_catalog.rs`, `harness.rs` | Add registry models and match them to runtimes by API. The existing lists stay for bare ids |
| `facade/route.rs` (new) | §5.4 |
| `fluidbox-catalog-import` | Model importer and first snapshot |
| fx and Pi runners | Read context and output limits from two new optional variables. Defaults equal today's values, so older images still work |
| Redaction (Rust and JS) | The new key formats |
| Docs, OpenAPI, `.env.example` | Provider setup and the new model fields |

**No migration.** `model` is already free text. The only constraint is on effort levels, which excludes `minimal`, so that level is not offered.

---

## 7. Risks

| Risk | Handling |
|---|---|
| A price in the snapshot is wrong or stale | Reviewed diffs, cross-check, higher price wins, and a warning when OpenRouter's reported cost differs from ours |
| Models retire quickly | Discovery hides them. Agents get a clear 422 at launch, before any spend |
| Weak tool use on small models | The repair task decides whether a model is recommended |
| Code goes to more companies | Providers stay off until a key is set. OpenRouter runs with data collection denied |
| Price tiers for long context | The importer stores the highest tier that could apply |

## 8. Not verified

- **No live provider calls were made.** No Fireworks, NVIDIA or OpenRouter key was available. API support comes from provider docs and models.dev's recorded tests.
- Codex 0.144.1 on an open model is untested. It has no metadata for unknown models, so it needs an explicit context window.
- Fireworks returns 404 for `count_tokens`. How the pinned Claude Agent SDK handles that is unknown.

## 9. Decisions needed

1. **Direct registry, with LiteLLM kept for tenant mode?** Recommended: yes. It needs the PLAN invariant 4 wording change.
2. **OpenRouter in Phase 1?** Recommended: yes, with the strict routing in §5.4. It is the largest single gain in models, at the cost of one more company in the path.
3. **Claude Agent SDK on non-Claude models?** Recommended: experimental and off by default, because Anthropic does not support it.
