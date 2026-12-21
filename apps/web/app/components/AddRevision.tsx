"use client";

import { useEffect, useState } from "react";
import Link from "next/link";
import {
  apiGetCached,
  apiPost,
  BundleRef,
  ConnectionRequirement,
  errorDetail,
  NetworkGrantMode,
  NetworkRequest,
  PolicyContent,
  PolicySummary,
  Revision,
} from "../lib/api";
import { BundlePicker } from "./BundlePicker";
import { RequirementsEditor } from "./RequirementsEditor";
import { HarnessPicker } from "./HarnessPicker";
import { EffortPicker } from "./RuntimePicker";
import { useModelCatalog, modelsFor, defaultModelFor } from "../lib/harnesses";
import { ModalShell } from "./bits";
import { WorkspacePicker, WorkspaceDraft, specToDraft } from "./WorkspacePicker";
import { NetworkRequestEditor } from "./NetworkRequestEditor";
import { MODE_LABEL, networkOf, requestForWire } from "../lib/network";
import { agentRevisionInput } from "../lib/agent-revision-input";

// Appending a revision IS how an agent is edited — the definition is
// append-only, so a running session keeps the spec it started with. Lifted
// out of app/agents/page.tsx when the list stopped expanding rows: editing an
// agent now happens on that agent's own page, which is also the only place
// that shows what the current revision actually declares.
export function AddRevision({
  agentId,
  current,
  onClose,
  onAdded,
}: {
  agentId: string;
  current?: Revision;
  onClose: () => void;
  onAdded: () => void;
}) {
  const { harnesses, loading: harnessesLoading, error: harnessesError, reload: reloadHarnesses } = useModelCatalog();
  const [harness, setHarness] = useState(current?.harness || "claude-agent-sdk");
  const [model, setModel] = useState(current?.model || "claude-haiku-4-5");
  const searchOnly = harnesses.find(h => h.id === harness)?.search_only === true;
  const [systemPrompt, setSystemPrompt] = useState(current?.system_prompt || "");
  const [workspace, setWorkspace] = useState<WorkspaceDraft>(specToDraft(current?.default_workspace));
  const [pins, setPins] = useState<BundleRef[]>(current?.capability_bundles ?? []);
  const [requirements, setRequirements] = useState<ConnectionRequirement[]>(
    current?.connection_requirements ?? []
  );
  const [network, setNetwork] = useState<NetworkRequest>(
    current?.network ?? { mode: "offline", targets: [], duration_secs: null }
  );
  const [policyCatalog, setPolicyCatalog] = useState<
    { status: "loading" | "error" } | { status: "ready"; policies: PolicySummary[] }
  >({ status: "loading" });
  const [policyAttempt, setPolicyAttempt] = useState(0);
  const [policyName, setPolicyName] = useState<string | null>(null);
  const policies = policyCatalog.status === "ready" ? policyCatalog.policies : [];
  const currentPolicyName = policies.find((p) => p.id === current?.policy_id)?.name ?? null;
  const selectedPolicyMissing = policyName !== null && !policies.some((p) => p.name === policyName);
  const effectivePolicyName = selectedPolicyMissing ? null : policyName ?? currentPolicyName;
  useEffect(() => {
    let active = true;
    apiGetCached<{ policies: PolicySummary[] }>("/policies", { maxAgeMs: 30_000, force: policyAttempt > 0 })
      .then((r) => active && setPolicyCatalog({ status: "ready", policies: r.policies }))
      .catch(() => active && setPolicyCatalog({ status: "error" }));
    return () => {
      active = false;
    };
  }, [policyAttempt]);

  const retryPolicies = () => {
    setPolicyCatalog({ status: "loading" });
    setPolicyAttempt((attempt) => attempt + 1);
  };
  const policyMessage = policyCatalog.status === "error" ? "Could not load policies."
    : policyCatalog.status === "loading" ? null
    : selectedPolicyMissing ? "The selected policy is no longer available."
    : policies.length === 0 ? "No policies are available."
    : current?.policy_id && !currentPolicyName ? "The attached policy is missing from the policy list."
    : null;
  // The governing ceiling shown beside the declaration. /policies summaries
  // carry no content, so the selected policy's detail is fetched for its
  // network.max_mode; a failed read renders "unknown", never a false floor.
  const [policyCeiling, setPolicyCeiling] = useState<{
    name: string;
    mode: NetworkGrantMode | null;
  } | null>(null);
  const ceiling = policyCeiling?.name === effectivePolicyName ? policyCeiling.mode : null;
  useEffect(() => {
    if (!effectivePolicyName) return;
    let live = true;
    apiGetCached<{ content: PolicyContent }>(`/policies/${encodeURIComponent(effectivePolicyName)}`, {
      maxAgeMs: 30_000,
    })
      .then((d) => live && setPolicyCeiling({
        name: effectivePolicyName, mode: networkOf(d.content).max_mode,
      }))
      .catch(() => live && setPolicyCeiling({ name: effectivePolicyName, mode: null }));
    return () => {
      live = false;
    };
  }, [effectivePolicyName]);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const [reasoningEffort, setReasoningEffort] = useState(current?.reasoning_effort ?? "");
  const selected = modelsFor(harnesses, harness).find(m => m.id === model);
  const unavailable = !selected || (!!reasoningEffort && !selected.effort_levels?.includes(reasoningEffort));
  const dirty =
    reasoningEffort !== (current?.reasoning_effort ?? "") ||
    harness !== (current?.harness || "claude-agent-sdk") ||
    model !== (current?.model || "claude-haiku-4-5") ||
    systemPrompt !== (current?.system_prompt || "") ||
    (policyName !== null && policyName !== currentPolicyName) ||
    JSON.stringify(workspace) !== JSON.stringify(specToDraft(current?.default_workspace)) ||
    JSON.stringify(pins) !== JSON.stringify(current?.capability_bundles ?? []) ||
    JSON.stringify(requirements) !== JSON.stringify(current?.connection_requirements ?? []) ||
    // Compare what would actually be SENT: targets typed under `approved` are
    // kept in state across a mode toggle, and a declaration that sends none is
    // not an edit just because they are still held.
    JSON.stringify(requestForWire(network)) !==
      JSON.stringify(current?.network ?? { mode: "offline", targets: [], duration_secs: null });

  const submit = async () => {
    if (selectedPolicyMissing) return;
    setErr("");
    setBusy(true);
    try {
      await apiPost(`/agents/${agentId}/revisions`, agentRevisionInput({
        baseRev: current?.rev ?? 0,
        harness,
        model, reasoningEffort,
        systemPrompt: searchOnly ? "" : systemPrompt,
        baseSystemPrompt: current?.system_prompt ?? "",
        policy: policyName !== null && policyName !== currentPolicyName ? policyName : undefined,
        workspace,
        pins,
        requirements,
        network: current ? network : undefined,
      }));
      onAdded();
    } catch (e) {
      setErr(errorDetail(e));
      setBusy(false);
    }
  };

  return (
    <ModalShell
      title={`Append revision ${current ? current.rev + 1 : 1}`}
      sub="Revisions are immutable. Running sessions keep their frozen spec; new runs use this one."
      onClose={onClose}
      dirty={dirty}
    >
      <div className="field">
        <span className="lab">Harness</span>
        {harnessesLoading ? (
          <span className="helper">Loading runtime catalog…</span>
        ) : harnessesError ? (
          <div className="catalog-state error-state">
            <span>{harnessesError}</span>
            <button className="btn sm" type="button" onClick={reloadHarnesses}>Retry</button>
          </div>
        ) : (
          <HarnessPicker
            harnesses={harnesses}
            value={harness}
            onChange={(h) => {
              setHarness(h);
              setReasoningEffort("");
              setModel(defaultModelFor(harnesses, h)); // never carry a cross-harness model
            }}
          />
        )}
      </div>
      <label className="field">
        <span className="lab">Model</span>
        <select className="inp" value={model} onChange={(e) => { setModel(e.target.value); setReasoningEffort(""); }}>
          {!selected && <option disabled value={model}>{model} (unavailable)</option>}
          {modelsFor(harnesses, harness).map((m) => (
            <option key={m.id} value={m.id}>
              {m.display_name}
            </option>
          ))}
        </select>
      </label>
      <EffortPicker harnesses={harnesses} harness={harness} model={model} value={reasoningEffort} onChange={setReasoningEffort} disabled={busy} />
      {searchOnly ? <p className="note">This revision sends the task to Perplexity and clears system instructions. Use a scratch workspace without tools and a policy that permits WebSearch, such as web-search.</p> : <label className="field">
        <span className="lab">System prompt (optional)</span>
        <textarea
          className="inp"
          style={{ minHeight: 70 }}
          value={systemPrompt}
          onChange={(e) => setSystemPrompt(e.target.value)}
        />
      </label>}
      <div className="field">
        <label className="field">
          <span className="lab">Policy</span>
          <select
            className="inp"
            value={policyName ?? currentPolicyName ?? ""}
            onChange={(e) => setPolicyName(e.target.value && e.target.value !== currentPolicyName ? e.target.value : null)}
            disabled={policies.length === 0}
          >
            {!currentPolicyName && (
              <option value="">{policyCatalog.status === "loading" ? "Loading policies…" : "Keep attached policy"}</option>
            )}
            {selectedPolicyMissing && <option value={policyName ?? ""} disabled>{policyName} (unavailable)</option>}
            {policies.map((p) => (
              <option key={p.id} value={p.name}>
                {p.name} · v{p.version}
                {p.id === current?.policy_id ? " (current)" : ""}
              </option>
            ))}
          </select>
        </label>
        {policyMessage && (
          <div className="catalog-state">
            <span role="status">{policyMessage}</span>
            <button className="btn sm" type="button" onClick={retryPolicies}>Retry policies</button>
          </div>
        )}
        {selectedPolicyMissing && (
          <button className="btn sm" type="button" onClick={() => setPolicyName(null)}>Keep attached policy</button>
        )}
        <span className="helper">
          Governs every run of this revision. <Link href="/app/governance">Author policies in Governance.</Link>
        </span>
      </div>
      <WorkspacePicker draft={workspace} onChange={setWorkspace} />
      <BundlePicker pins={pins} onChange={setPins} />
      <RequirementsEditor value={requirements} onChange={setRequirements} />
      <div className="sectitle">Network access</div>
      <p className="helper">
        Governing policy ceiling:{" "}
        <strong>{ceiling ? MODE_LABEL[ceiling] : "unknown"}</strong>
        {ceiling ? null : " — could not read the policy; a run will still enforce it."}
      </p>
      <NetworkRequestEditor value={network} onChange={setNetwork} />
      {err && <div role="alert" className="err">{err}</div>}
      <div className="spread" style={{ marginTop: 14 }}>
        <span className="helper">Inherits image · budgets.</span>
        <button className="btn primary" onClick={submit} disabled={busy || unavailable || harnessesLoading || !!harnessesError || selectedPolicyMissing}>
          {busy ? "Appending…" : "Append revision"}
        </button>
      </div>
    </ModalShell>
  );
}
