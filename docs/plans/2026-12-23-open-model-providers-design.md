# Open models for self-hosted teams: Inkling, Nemotron and Fireworks

> **Status:** proposed, not implemented · **Date:** 2026-12-23 · **Verified against:** `main` @ `c9300b7`
> **Scope:** two model sources, a self-hosted endpoint and Fireworks AI, on the fx and Pi runtimes. An earlier version of this document planned about 20 providers. This one builds the smallest version worth trying with real teams, and adds more only when someone asks.

---

## 1. Summary

**Who it is for.** Teams that want unattended agents but cannot let their code leave their network. With a self-hosted model, the agent, the model and the audit trail all stay on their side.

**What we build.** Two model sources behind the existing facade:

1. **A self-hosted endpoint**: vLLM, Ollama, a self-hosted NVIDIA NIM or a company gateway.
2. **Fireworks AI**: Inkling and Nemotron without running GPUs, for teams that can use a hosted provider, and for our own testing.

**What we learn.** Whether teams keep using it. That decides what comes next (§5).

**Why it needs code at all.** fluidbox identifies a model by the spelling of its name. Provider, price, effort levels and output limit are inferred from prefixes like `claude-` and `gpt-5` in hardcoded lists, so a new model cannot be offered, priced or limited correctly.

---

## 2. Facts that shape the design

### 2.1 Models

| Model | Total parameters | Fireworks price per 1M, in / out | Context on Fireworks |
|---|---|---|---|
| Inkling 2 Small | 594B | $0.30 / $1.00 | 1M |
| Inkling 2 Mini | 26B | $0.15 / $0.50 | 1M |
| Nemotron 3 Ultra (preview) | 550B | $0.60 / $2.40 | 262K |
| Nemotron 3.5 Lightning | 30B | $0.05 / $0.20 | 262K |

- **Use Inkling 2.** The original July release is being retired by its maker.
- **Self-host the small ones first.** Inkling 2 Mini and Nemotron 3.5 Lightning have open weights and are about a twentieth of the size of the other two.
- **Small also means weaker.** NVIDIA [reports](https://huggingface.co/nvidia/NVIDIA-Nemotron-3.5-Lightning-30B-A3B-BF16) that Nemotron 3.5 Lightning solves about 25% of Terminal-Bench 2.1, including on Pi, against 56% for Nemotron 3 Ultra. No comparable score was found for Inkling 2 Mini. This is the biggest risk to the trial (§4).
- **NVIDIA's hosted API is not included.** Its [trial terms](https://assets.ngc.nvidia.com/products/api-catalog/legal/NVIDIA%20API%20Trial%20Terms%20of%20Service.pdf) exclude production use and let NVIDIA use submitted content to improve its models.

### 2.2 What is broken today for these models

| # | Today | Consequence |
|---|---|---|
| 1 | `model_catalog.rs` offers only names in fixed lists | A gateway can advertise Inkling and it never appears. Creating the agent returns 422 |
| 2 | `price_for` returns nothing for unknown models, recorded as $0 (`usage.rs`) | **The cost budget never triggers.** Only the token budget (1M by default) still binds |
| 3 | Output is capped at 8,192 tokens in the facade and both runners | A long think ends the run as failed |
| 4 | An effort level sends chat turns through Responses, which drops the model's reasoning (`facade/reasoning.rs`) | [Fireworks](https://docs.fireworks.ai/guides/reasoning) requires reasoning to be returned between tool calls |
| 5 | The facade always sends `store: false` and `max_completion_tokens` on chat | Some OpenAI-compatible servers expect `max_tokens` or do not support `store` |
| 6 | Log redaction does not know the Fireworks key format (`fw_`) | A leaked key would not be redacted |

Items 3 and 4 were tested by running the real fx and Pi runners against a mock thinking model. Both replay reasoning correctly on the plain chat path, so the loss is only in our translation. When the output limit was reached, both runs failed, and fx sent the request three times first.

---

## 3. Design

### 3.1 Providers are data

Fireworks and the four models above ship as built-in records. They turn on when `FIREWORKS_API_KEY` is set, as `OPENAI_API_KEY` does today. With no key, nothing changes.

Everything else comes from a file named by `FLUIDBOX_MODEL_PROVIDERS_FILE`:

```toml
[local]
name             = "Our vLLM"
base_url         = "http://vllm.internal:8000"
# key_env        = "VLLM_API_KEY"      # optional
max_tokens_field = "max_tokens"        # only if the server needs it
send_store       = false               # only if the server rejects it

[[local.models]]
id          = "nemotron-lightning"
upstream_id = "the name the server uses"
context     = 262144
max_output  = 32768
price       = { input = 0, output = 0 }   # required, even when it is zero
```

An agent then uses `local/nemotron-lightning` or `fireworks/inkling-2-small`. Existing ids such as `claude-haiku-4-5` keep their current path untouched. An operator can add any other Fireworks model the same way.

Only the operator can set this file, so a base URL carries the same trust as `LLM_UPSTREAM_URL`. With five or six models, prices are written by hand with a source and date. There is no importer.

### 3.2 The route is frozen into the run

`RunSpec` gains one optional field, `model_route`: provider, upstream model id, limits, effort and prices. Changing the file cannot change the price, limits or destination of a run already created. If the provider has been removed, the call is refused. An older RunSpec has no such field and uses today's path.

The sandbox sees only the fluidbox id. The facade replaces it after the model pin check.

### 3.3 Facade

1. Pick the destination from the frozen route instead of the model name.
2. Send effort as `reasoning_effort` on chat. Keep the Responses translation for OpenAI only.
3. Replace the fixed 8,192 cap with the model's limit.
4. Apply the two compatibility settings last. **Compute the budget reservation before `max_completion_tokens` is renamed**, or it silently falls back to a 32,768-token guess.

`facade.rs` is at its size cap, so this goes in a new `facade/route.rs`.

### 3.4 No price, no run

A run with a cost budget is refused at creation if its model has no price.

---

## 4. Work

| Step | Delivers | Done when |
|---|---|---|
| **0. LiteLLM image** | Pin the image by digest everywhere, refuse floating tags in the chart, and update the guard that requires `litellm-database` in the name | No floating tag remains, and a hosted run works on the pinned image |
| **1. Two sources** | §3 on fx and Pi | Inkling 2 Small and Nemotron 3 Ultra on Fireworks, and Inkling 2 Mini or Nemotron 3.5 Lightning on a self-hosted server, each fix the quickstart repo. Recorded cost matches a hand calculation |
| **2. Readiness check** | Ten real maintenance tasks run on the small self-hosted model | At least half succeed. If not, the trial uses a larger model or Fireworks |
| **3. Trial** | Five security-conscious teams run it on their own repositories | Two weeks after setup, we know how many still use it without being prompted |

Step 0 is independent of the others. Step 2 exists so that the trial tests fluidbox, not a weak model. "Half" is a proposed bar, not a measured one.

**Changes in step 1**

| Area | Change |
|---|---|
| `fluidbox-core` | `model_route` on `RunSpec`, and cost math from the frozen price |
| `fluidbox-server/src/providers.rs` (new) | File loader, validation and the built-in Fireworks record |
| `model_catalog.rs` | Offer these models on fx and Pi. The existing lists stay |
| `facade/route.rs` (new) | §3.3 |
| fx and Pi runners | Read context and output limits from two new optional variables. Defaults equal today's values, so older images still work |
| Redaction (Rust and JS) | The Fireworks key format |
| `just model-check <model>` (new) | Live check of a tool call, reasoning across a tool turn, usage, the output limit and the repair task |
| Docs, OpenAPI, `.env.example` | Setup guide for both sources |

**No database migration.** `model` is already free text. The effort constraint excludes `minimal`, so that level is not offered.

---

## 5. After the trial

| Teams still using it unprompted | Next step |
|---|---|
| Two or more | Build what they ask for, from the list below |
| One | Find out why that team differs before building more |
| None | Change the audience or the pitch before building more |

**Left out until someone asks**

| Item | Build it when |
|---|---|
| **Single sign-on with these models** | A trial team requires SSO. This is the likeliest request: with SSO on, fluidbox only allows per-tenant LiteLLM keys, so step 1 does not work there |
| Codex on open models | A team already uses Codex and wants to keep it. It needs the Responses API, and NVIDIA reports only 2.9% on Terminal-Bench for Nemotron 3.5 Lightning on Codex 0.144.6, close to our pinned 0.144.1 |
| OpenRouter | A team wants many hosted models. It adds one more company that sees the code |
| Other hosted providers | A team names one. Most need only a record in the file |
| Catalog importer, searchable model picker | Hand-maintaining prices or scrolling the list becomes a real chore |
| Each organization's own provider key | A hosted customer asks |
| Claude Agent SDK on other models | Anthropic supports it. It currently [does not](https://code.claude.com/docs/en/llm-gateway) |

---

## 6. Risks

| Risk | Handling |
|---|---|
| The self-hosted model is too weak for real work | The repair task gates each built-in model, and step 2 gates the trial |
| A hand-written price goes stale | Each price carries its source and date |
| A model is retired | The provider's error fails the run. The setup guide says to check for retirements |
| Self-hosted servers differ | Two compatibility settings now, more only when a real server needs one |

## 7. Not verified

- **No live calls were made**, to Fireworks or to a self-hosted server. No key or GPU was available.
- Prices and limits come from the [models.dev](https://github.com/anomalyco/models.dev) dataset, fetched 2026-12-23.

## 8. Decision needed

PLAN §2 invariant 4 says LiteLLM owns provider credentials, routing and pricing. The facade already calls Anthropic and OpenAI directly, and step 1 adds two more direct routes. The text should say that *the gateway layer* owns those things and LiteLLM is one implementation. Recommended: yes.
