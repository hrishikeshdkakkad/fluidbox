# Agents & revisions

An agent is a stable name with an append-only history. Every property that
shapes behavior lives on a **revision**; a run always uses the *latest*
revision at creation and freezes it into the RunSpec. Nothing here is ever
edited in place — that is what keeps last month's audit trail meaningful.

## What lives on a revision

| Field | Meaning |
| --- | --- |
| `harness` | One of `claude-agent-sdk`, `codex`, `fx`, `pi` or `perplexity-search-sdk`. Each has its own runner image. |
| `model` | The model the server calls. Provider keys stay outside the sandbox. |
| `reasoning_effort` | Optional level from the selected model’s `effort_levels`. Omit it to use the runtime default. |
| `system_prompt` | Who the agent **is**. The per-run **task** is deliberately not here. |
| `policy` | The governance rules by name. Each run freezes a full snapshot of the policy's latest version. |
| `budgets` | Ceilings for cost, tokens, wall-clock, tool calls. May only tighten the policy's ceilings; a run may tighten further. |
| `capability_bundles` | Sandbox tool bundles, pinned exactly (`name@version`). Naming a bundle without a version pins the newest *as of that moment* — nothing floats afterwards. |
| `connection_requirements` | Brokered tools the agent needs: per slot, a connector, the required tool names, and whether the binding resolves to the invoking user's or the organization's connection. Requirements name *what*, never *whose credential*. |
| `default_workspace` | Where runs check out from when the run doesn't say otherwise. |

## Choosing a runtime

`GET /v1/harnesses` lists each runtime, available models and the deployment default for each. The dashboard uses this same catalog. Each model lists `effort_levels` and `default_effort`. An empty list hides the setting. A null default delegates to the provider or SDK.

On an existing agent, omit `reasoning_effort` to keep its value for the same runtime and model. An empty string restores the default. Changing the runtime or model resets the level unless you specify one. The server validates every choice again before launch. Previously launched runs retain their original settings.

In shared mode the server queries `/v1/models` and caches the result for five minutes. It filters the returned IDs to compatible models with usage estimates. Anthropic supplies effort flags. OpenAI levels depend on the model and runner. Direct mode requires the matching provider key. To use both, set `ANTHROPIC_API_KEY` and `OPENAI_API_KEY` on the server and use either direct provider origin for `LLM_UPSTREAM_URL`. Tenant mode uses the configured LiteLLM allowlist without issuing credentials during discovery. If a lookup fails, the server keeps the last list it received. With no earlier list it uses the configured catalog and reports `model_source: fallback`.

fx and Pi support Anthropic, OpenAI and Fireworks. Choose the model under the desired runtime in the dashboard, or send a request like `{"name":"reviewer","harness":"pi","model":"claude-sonnet-4-6","reasoning_effort":"medium"}` to `POST /v1/agents`. Use `"harness":"fx"` for fx. A Claude model uses Anthropic Messages. Omit effort on models such as Haiku 4.5. For OpenAI models, `none` uses Chat Completions and higher levels require Responses support.

#### Open models on Fireworks

Set `FIREWORKS_API_KEY` to offer open models in fx and Pi:

| Model | ID |
| --- | --- |
| GLM 5.3 Flash | `accounts/fireworks/models/glm-5p3-flash` |
| DeepSeek V4.1 Flash | `accounts/fireworks/models/deepseek-v4p1-flash` |
| Kimi K3.1 Pro | `accounts/fireworks/models/kimi-k3p1-pro` |

Set the key on the server in direct mode, or on the LiteLLM gateway otherwise. A gateway offers these models only when it has a route for them, as the bundled configuration does. With tenant keys, also add the IDs to `FLUIDBOX_LLM_TENANT_MODELS`. The key adds models beside Anthropic or OpenAI and cannot be the only one.

Only DeepSeek has an effort setting: `none` (the default), `low`, `high` or `max`. The other two reason at Fireworks' default. Costs use the [standard serverless prices](https://docs.fireworks.ai/serverless/pricing), including cached input. Fireworks caches prompts automatically. FluidBox keeps each organization's cache separate.

Both runtimes prefer their configured default when available. With only Anthropic configured, each falls back to the first available Claude model. The Claude Agent SDK remains Anthropic-only and Codex remains OpenAI-only.

### fx

Build with `just fx-build`. Configure a direct provider or LiteLLM as described above. Register `{"name":"fx-fixer","harness":"fx"}` at `POST /v1/agents`. The default model is `gpt-5.4-mini`. Set `FLUIDBOX_DEFAULT_FX_MODEL` or `FLUIDBOX_FX_SANDBOX_IMAGE` on the server to override the defaults.

[libfx](https://fx.sh/docs/lib) runs the coding loop. It can read and write workspace files, run shell commands and call attached MCP tools. Each operation passes through the policy gate. Chat Completions requests use the session facade for model checks, reservations and metering.

### Pi

Build with `just pi-build` and configure either provider as for fx. Create an agent at `POST /v1/agents` with `{"name":"pi-fixer","harness":"pi"}`. Pi defaults to `gpt-5.4-mini`. Set `FLUIDBOX_DEFAULT_PI_MODEL` or `FLUIDBOX_PI_SANDBOX_IMAGE` on the server to change the defaults.

The [Pi coding agent SDK](https://docs.pi.dev/latest/sdk) runs a fresh in-memory session for each task. FluidBox supplies the system instructions, gated Read, Write and Bash tools, and attached MCP tools. Project Pi settings, extensions and prompt templates are disabled. Model calls go through the FluidBox facade, which enforces the selected model and records usage.

### Perplexity Search SDK

Build with `just perplexity-build`. Set `PERPLEXITY_API_KEY` on the server and restart it. For Helm, set `secretKeys.perplexityApiKey` to the key name in `existingSecret`. The runner image override is `FLUIDBOX_PERPLEXITY_SANDBOX_IMAGE`. If the tenant model allowlist is in use, include `perplexity-search` to enable this runtime.

Register `{"name":"source-finder","harness":"perplexity-search-sdk"}` and start a run with `{"agent":"source-finder","task":"latest stable Rust release"}` at `POST /v1/sessions`. **The entire task is sent to Perplexity.** Keep secrets and private instructions out of the query. The [Python Search SDK](https://docs.perplexity.ai/docs/search-sdk/overview) returns up to five ranked titles, URLs and snippets in the report. The model field identifies the search operation. There is no generated answer or token usage.

Use a scratch workspace with offline networking, no connected tools and no system prompt. New search agents default to the `web-search` policy, which allows one `WebSearch` and denies other tools. Existing revisions retain their policy on a switch. The general `default` policy denies web search. For an existing organization missing the seed, import `policies/web-search.yaml` or choose an equivalent policy. FluidBox estimates $0.005 per successful query using [standard Search API pricing](https://docs.perplexity.ai/docs/getting-started/pricing). This estimate may differ from SDK billing.

## Create an agent

```bash
curl -sX POST "$FLUIDBOX_URL/v1/agents" \
  -H "Authorization: Bearer $FLUIDBOX_ADMIN_TOKEN" \
  -H 'content-type: application/json' \
  -d '{
        "name": "fixer",
        "harness": "claude-agent-sdk",
        "model": "claude-haiku-4-5",
        "system_prompt": "You fix failing tests. Change as little as possible.",
        "policy": "default",
        "budgets": { "max_cost_usd": 2.5, "max_wall_clock_secs": 1800 }
      }'
```

This creates the agent *and its first revision*. The response's
`agent.id` and the name are interchangeable in URLs.

## Change an agent — append a revision

`POST /v1/agents/{id}/revisions` is the only way to change behavior.
**Omitted fields inherit from the latest revision**; an explicit empty array
clears a list (that is how you drop every capability pin, and how a bundle
upgrade lands — re-resolving `"name"` pins the newest version as of now).

```bash
# Swap the model; everything else carries over.
curl -sX POST "$FLUIDBOX_URL/v1/agents/fixer/revisions" \
  -H "Authorization: Bearer $FLUIDBOX_ADMIN_TOKEN" \
  -H 'content-type: application/json' \
  -d '{ "model": "claude-sonnet-5" }'
```

In-flight runs are unaffected — they are governed by the snapshot they froze
at creation. The next run picks up the new revision.

## Inspect

```bash
curl -s "$FLUIDBOX_URL/v1/agents" -H "Authorization: Bearer $FLUIDBOX_ADMIN_TOKEN"
curl -s "$FLUIDBOX_URL/v1/agents/fixer" -H "Authorization: Bearer $FLUIDBOX_ADMIN_TOKEN"
```

The detail response carries the agent plus its full revision history —
useful for answering "what configuration did revision 3 actually have?"
without archaeology.

## Declaring brokered tools

A revision that needs a credentialed tool (say, a hosted MCP server)
declares a requirement rather than embedding anything secret:

```json
{
  "connection_requirements": [
    {
      "slot": "issue-tracker",
      "connector": { "url": "https://mcp.example.com/mcp", "slug": "example" },
      "required_tools": ["create_issue", "search"],
      "binding_mode": "organization"
    }
  ]
}
```

At run creation each requirement resolves to a concrete **binding** against
a live connection — fail-closed: every `required_tools` entry must exist in
the connection's photographed tool snapshot, or the run is refused before
any model spend. `binding_mode: "invoking_user"` resolves to the invoking
user's personal connection instead of the organization's.

## Practical notes

- **Name things for the audit trail.** `fixer`, `reviewer`, `triager` read
  well in a ledger; `test-agent-2` does not.
- **The task is not a prompt-engineering surface for identity.** If you find
  yourself re-sending the same instructions in every task, they belong on
  the revision's system prompt.
- Agent names travel in URLs; keep them to the safe set (letters, digits,
  `.`,`_`,`-`).

## Next

- [Runs & the timeline](./runs.md) — starting and observing work
- [Capabilities](./capabilities.md) — sandbox bundles and brokered connections
- [Policies](./policies.md) — authoring the rules a revision names
