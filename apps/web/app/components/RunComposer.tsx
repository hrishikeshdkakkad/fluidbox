"use client";

import { useEffect, useMemo, useRef, useState } from "react";
import Link from "next/link";
import {
  Agent,
  apiGetCached,
  apiGet,
  ApiError,
  apiPost,
  errorDetail,
  BundleRef,
  Connection,
  ConnectionRequirement,
  connectionMatchesConnector,
  isToolConnection,
  NetworkRequest,
  ownerBadge,
  PolicySummary,
  Revision,
  TriggerSubscription,
} from "../lib/api";
import {
  MODE_LABEL,
  OFFLINE_REQUEST,
  agentSelectionChanged,
  requestForWire,
  runNetworkOverride,
} from "../lib/network";
import { NetworkRequestEditor } from "./NetworkRequestEditor";
import { AddServerWizard } from "../app/capabilities/AddServerWizard";
import { EffortPicker, ModelPicker } from "./RuntimePicker";
import { defaultModelFor, defaultPolicyFor, modelsFor, useModelCatalog } from "../lib/harnesses";
import {
  clearComposerUrl,
  composerHref,
  readComposerUrl,
  writeComposerUrl,
} from "../lib/composer-url";
import { TemplateChips } from "./AutomationContract";
import { ApiPreview, ComposerSection, SpecRow, type MintedAutomation } from "./RunComposerPanels";
import { useComposerIdentity } from "../lib/useComposerIdentity";
import { AppPicker } from "./AppPicker";
import { HarnessPicker } from "./HarnessPicker";
import { preferredAgent, rememberAgent } from "../lib/agent-selection";
import { DEFAULT_CRON, describeSchedule, localTimezone, parseCron, ScheduleBuilder } from "./ScheduleBuilder";
import {
  draftToInput,
  emptyDraft,
  specToDraft,
  WorkspaceDraft,
  WorkspacePicker,
} from "./WorkspacePicker";
import { ModalShell } from "./bits";
import { AgentMark } from "./AgentMark";
import { TaskBox } from "./TaskBox";
import type { AuthMe, Session } from "../lib/api";
import { agentRevisionInput } from "../lib/agent-revision-input";
import { useSessionDraft } from "../lib/useSessionDraft";
import { composerDraftKey, readSessionDraft, storeSessionDraft, workspaceDrafts } from "../lib/session-draft";
import {
  hasAgentDraft, hasComposerDraft, seedRunComposer,
  type AgentChoice, type RunMode, type RunComposerDraft, type TriggerKind, type PendingAgentSwitch,
} from "../lib/run-composer-draft";

export { ShowAutomationSecrets } from "./RunComposerPanels";
export type { MintedAutomation } from "./RunComposerPanels";
export type { RunMode } from "../lib/run-composer-draft";

function workspaceSummary(workspace: WorkspaceDraft): string {
  if (workspace.mode === "scratch") return "Scratch sandbox";
  if (workspace.mode === "local") return workspace.path.trim() || "Local path not set";
  if (workspace.mode === "git") {
    const repository = workspace.repository || workspace.cloneUrl.trim() || "Repository not set";
    return workspace.ref.trim() ? `${repository}@${workspace.ref.trim()}` : repository;
  }
  return "Agent default";
}

interface RunComposerProps {
  /** Inline workspace launches share validation and submission with the full editor. */
  inline?: { recent: Session[]; created: Agent | null; firstRun: boolean };
  fromRun?: { agent: string; task: string };
  initialMode?: RunMode;
  agentOnly?: boolean;
  onClose: () => void;
  onRunCreated: (id: string) => void;
  onAutomationCreated: (minted: MintedAutomation) => void;
  onAgentCreated?: (agent: Agent) => void;
}

export function RunComposer(props: RunComposerProps) {
  const { identity, checking, error, surfaceId } = useComposerIdentity();
  if (!identity && !error) return <p role="status">Checking your browser session…</p>;
  return <>
    {error && <p role="alert" className="err">Could not verify this browser session. Reload to try again.</p>}
    {identity && (
      <div data-composer-surface={surfaceId} hidden={checking || error} style={checking || error ? undefined : { display: "contents" }}>
        <AuthenticatedComposer key={`${identity.scope}:${identity.epoch}`} {...props} {...identity} surfaceId={surfaceId} />
      </div>
    )}
  </>;
}

function AuthenticatedComposer({
  scope,
  epoch,
  ...props
}: RunComposerProps & { me: AuthMe; scope: string | null; epoch: number; surfaceId: string }) {
  const { inline, fromRun, agentOnly, initialMode = fromRun ? "automation" : "once" } = props;
  const createdId = inline?.created?.id;
  const drafts = scope && inline ? workspaceDrafts(scope, createdId) : null;
  const viewKey = drafts?.viewKey;
  const [workspaceView, setWorkspaceView] = useState(() =>
    !createdId && !!viewKey && readSessionDraft(viewKey) === true);
  useEffect(() => {
    if (viewKey && createdId) storeSessionDraft(viewKey, false, epoch);
  }, [createdId, epoch, viewKey]);
  const showHandoff = !workspaceView && (!!createdId || drafts?.handoffDraft != null);
  const draftKey = !scope || fromRun ? null
    : drafts ? (showHandoff ? drafts.handoffKey : drafts.workspaceKey)
    : composerDraftKey(scope, agentOnly ? "new-agent" : `run-composer:${initialMode}`);
  const switchDraft = (toWorkspace: boolean) => {
    if (viewKey) storeSessionDraft(viewKey, toWorkspace, epoch);
    setWorkspaceView(toWorkspace);
  };
  const otherDraft = showHandoff ? drafts?.workspaceDraft : drafts?.handoffDraft;
  return <ComposerForm key={draftKey ?? (showHandoff ? "first-task" : "form")} {...props} initialMode={initialMode}
    saved={draftKey ? readSessionDraft(draftKey) : null} draftKey={draftKey} epoch={epoch}
    activeHandoffKey={drafts?.activeKey ?? null} handoffId={showHandoff ? drafts?.handoffId ?? null : null}
    otherDraft={otherDraft == null ? undefined : {
      label: workspaceView ? "Resume first task" : "Resume previous workspace draft",
      onClick: () => switchDraft(!workspaceView),
    }}
    inline={inline && { ...inline, created: showHandoff ? inline.created : null }} />;
}

function ComposerForm({
  inline,
  fromRun,
  initialMode,
  agentOnly = false,
  onClose,
  onRunCreated,
  onAutomationCreated,
  onAgentCreated,
  me,
  surfaceId,
  saved,
  draftKey,
  epoch,
  activeHandoffKey,
  handoffId,
  otherDraft,
}: RunComposerProps & {
  me: AuthMe;
  surfaceId: string;
  saved: unknown;
  draftKey: string | null;
  epoch: number;
  activeHandoffKey: string | null;
  handoffId: string | null;
  otherDraft?: { label: string; onClick: () => void };
  initialMode: RunMode;
}) {
  const { harnesses, network: deploymentNetwork, loading: harnessesLoading, error: harnessesError, reload: reloadHarnesses } = useModelCatalog();
  const formRef = useRef<HTMLDivElement>(null);

  const ownsUrl = !inline && !fromRun;
  const created = inline?.created;
  const [{ initial, pendingSwitch }] = useState(() => seedRunComposer({
    mode: initialMode, agentOnly, agent: created?.name ?? fromRun?.agent, task: fromRun?.task,
  }, saved, ownsUrl ? readComposerUrl(new URLSearchParams(window.location.search)) : {}));

  const [editing, setEditing] = useState(false);
  const [choosingDefault, setChoosingDefault] = useState(() => !saved && !(ownsUrl && /[?&](harness|model)=/.test(window.location.search)));
  const [advanced, setAdvanced] = useState(false);
  const [loadedAgent, setLoadedAgent] = useState("");
  const [baseRev, setBaseRev] = useState(initial.baseRev);
  const [baseSystemPrompt, setBaseSystemPrompt] = useState(initial.baseSystemPrompt ?? "");
  const [mode, setMode] = useState<RunMode>(initial.mode);
  const [task, setTask] = useState(initial.task);
  const [autonomyRequested, setAutonomous] = useState(initial.autonomous);
  const [autonomyForbidden, setAutonomyForbidden] = useState(false);
  const autonomous = autonomyRequested && !autonomyForbidden;

  const [agents, setAgents] = useState<Agent[]>([]);
  const [agentsLoading, setAgentsLoading] = useState(true);
  const [agentChoice, setAgentChoice] = useState<AgentChoice>(initial.agentChoice);
  const [selectedAgentName, setSelectedAgentName] = useState(initial.selectedAgentName);
  const [revisionLoading, setRevisionLoading] = useState(false);
  const [revisionTouched, setRevisionTouched] = useState(initial.revisionTouched);
  // A run may only NARROW what the agent declared, so the sole choice this
  // control offers is inherit-or-offline. `declaredNetwork` is the selected
  // agent's latest-revision declaration, captured from the same fetch that
  // shreds the revision into the fields above (see the revision effect).
  const [offlineOnly, setOfflineOnly] = useState(initial.offlineOnly ?? false);
  const [declaredNetwork, setDeclaredNetwork] = useState<NetworkRequest | null>(null);
  /** Which agent `declaredNetwork` (and the narrowing chosen against it)
   *  belongs to. A ref, not state: it decides what the load effect below may
   *  reset without being a reason to re-run it. */
  const loadedDeclarationFor = useRef<string | null>(initial.selectedAgentName || null);
  // The NEW agent's declaration. Distinct from `declaredNetwork` above, which
  // is what an EXISTING agent already declares: this one is authored here,
  // because agent creation had no way to declare egress and a created agent
  // therefore started offline with nothing on screen saying so.
  const [agentNetwork, setAgentNetwork] = useState<NetworkRequest>(initial.agentNetwork ?? OFFLINE_REQUEST);

  const [newAgentName, setNewAgentName] = useState(initial.newAgentName);
  const [description, setDescription] = useState(initial.description);
  const [harness, setHarness] = useState(initial.harness);
  const [model, setModel] = useState(initial.model);
  const [reasoningEffort, setReasoningEffort] = useState(initial.reasoningEffort ?? "");
  const searchOnly = harnesses.find(h => h.id === harness)?.search_only === true;
  const [systemPrompt, setSystemPrompt] = useState(initial.systemPrompt);
  // Spec A (design §4.8): the policy select replaces the old hardcoded
  // "default", and the governing policy's autonomy_summary gates the autonomy
  // toggle instead of letting the server 400 at submit.
  const [policyName, setPolicyName] = useState(initial.policyName ?? "default");
  // Adopt the deployment's default once, when the catalog first arrives, and
  // only while the runtime fields are untouched. Adjusting during render
  // avoids painting a model this deployment may not serve.
  const firstRuntime = choosingDefault ? harnesses.find(h => h.available) : undefined;
  if (firstRuntime) {
    setChoosingDefault(false);
    if (agentChoice === "new" && !revisionTouched && !reasoningEffort && model === initial.model && harness === initial.harness) {
      setHarness(firstRuntime.id);
      setModel(defaultModelFor(harnesses, firstRuntime.id));
      if (policyName === "default") setPolicyName(defaultPolicyFor(harnesses, firstRuntime.id));
    }
  }
  const [agentPolicyId, setAgentPolicyId] = useState<string | null>(null);
  // Guardrail presets can switch an EXISTING agent's rules; the switch rides
  // the same appended revision as any other change (AddRevision.policy).
  const [policyOverride, setPolicyOverride] = useState<string | null>(initial.policyOverride ?? null);
  const [policies, setPolicies] = useState<PolicySummary[]>([]);
  const [policiesError, setPoliciesError] = useState("");
  const [workspace, setWorkspace] = useState<WorkspaceDraft>(initial.workspace);
  const [pins, setPins] = useState<BundleRef[]>(initial.pins);
  // Phase C: the selected revision's declared brokered connection requirements,
  // and the invoking user's explicit per-slot binding overrides (slot →
  // connection id; "" = resolve automatically). Bindings ride POST /sessions.
  const [requirements, setRequirements] = useState<ConnectionRequirement[]>(initial.requirements);
  const [bindings, setBindings] = useState<Record<string, string>>(initial.bindings);
  const [bindableConnections, setBindableConnections] = useState<Connection[]>([]);
  const [bindingConnectionsError, setBindingConnectionsError] = useState("");
  const [capabilityRefresh, setCapabilityRefresh] = useState(0);
  const [connectionRefresh, setConnectionRefresh] = useState(0);
  const [addingMcp, setAddingMcp] = useState(false);
  const [addingMcpDirty, setAddingMcpDirty] = useState(false);
  // Launching an EXISTING agent shows a one-line "uses its saved setup"
  // summary instead of the full workspace/apps editors; this opts back into
  // the editors. Defining a new agent always shows them.
  const [customizeSetup, setCustomizeSetup] = useState(false);
  // Guardrails: show the raw rules/approvals axes under the presets.
  const [customGuardrails, setCustomGuardrails] = useState(false);
  const [pendingAgentSwitch, setPendingAgentSwitch] = useState<PendingAgentSwitch | null>(pendingSwitch);

  const [kind, setKind] = useState<TriggerKind>(initial.kind);
  const [automationName, setAutomationName] = useState(initial.automationName);
  const [allowTask, setAllowTask] = useState(initial.allowTask);
  const [allowWorkspace, setAllowWorkspace] = useState(initial.allowWorkspace);
  const [callbackUrl, setCallbackUrl] = useState(initial.callbackUrl);
  const [concurrency, setConcurrency] = useState(initial.concurrency);
  const [cron, setCron] = useState(initial.cron);
  const [timezone, setTimezone] = useState(initial.timezone);
  const [missedPolicy, setMissedPolicy] = useState(initial.missedPolicy);
  const [connections, setConnections] = useState<Connection[]>([]);
  const [eventConnectionsError, setEventConnectionsError] = useState("");
  const [connection, setConnection] = useState(initial.connection);
  const [repositories, setRepositories] = useState(initial.repositories);
  const [evOpened, setEvOpened] = useState(initial.evOpened);
  const [evReopened, setEvReopened] = useState(initial.evReopened);
  const [evSync, setEvSync] = useState(initial.evSync);
  const [pubComment, setPubComment] = useState(initial.pubComment);
  const [pubCheck, setPubCheck] = useState(initial.pubCheck);
  const [capabilityKeepList, setCapabilityKeepList] = useState(initial.capabilityKeepList);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");

  const draft = useMemo<RunComposerDraft>(
    () => ({
      version: 1,
      mode,
      task,
      autonomous,
      agentChoice,
      selectedAgentName,
      revisionTouched,
      baseRev,
      baseSystemPrompt,
      newAgentName,
      description,
      harness,
      model, reasoningEffort,
      systemPrompt,
      policyName,
      policyOverride,
      workspace,
      pins,
      requirements,
      bindings,
      kind,
      automationName,
      allowTask,
      allowWorkspace,
      callbackUrl,
      concurrency,
      cron,
      timezone,
      missedPolicy,
      connection,
      repositories,
      evOpened,
      evReopened,
      evSync,
      pubComment,
      pubCheck,
      capabilityKeepList,
      offlineOnly,
      agentNetwork,
    }),
    [
      mode, task, autonomous, agentChoice, selectedAgentName, revisionTouched, baseRev, baseSystemPrompt, newAgentName,
      description, harness, model, reasoningEffort, systemPrompt, policyName, policyOverride, workspace, pins, requirements, bindings, kind,
      automationName, allowTask, allowWorkspace, callbackUrl, concurrency, cron, timezone,
      missedPolicy, connection, repositories, evOpened, evReopened, evSync, pubComment, pubCheck,
      capabilityKeepList, offlineOnly, agentNetwork,
    ]
  );
  const hasAgentDefinitionDraft = hasAgentDraft(draft);
  const hasDraft = hasComposerDraft(draft, initialMode);
  const clearDraft = useSessionDraft(
    draftKey, hasDraft || (handoffId && saved !== null) ? draft : null, epoch, activeHandoffKey, handoffId,
  );
  const mountedPath = useRef(window.location.pathname);

  useEffect(() => {
    if (!ownsUrl || typeof window === "undefined") return;
    const search = writeComposerUrl(
      {
        compose: agentOnly ? "agent" : "run",
        mode: agentOnly ? undefined : mode,
        agentChoice,
        agent: agentChoice === "existing" ? selectedAgentName : undefined,
        harness,
        model,
        policy: policyName,
        approvals: autonomous ? "auto" : "wait",
        workspace: workspace.mode,
        // Only meaningful once the run is saved behind a trigger.
        trigger: !agentOnly && mode === "automation" ? kind : undefined,
      },
      new URLSearchParams(window.location.search)
    );
    window.history.replaceState({}, "", composerHref(window.location.pathname, search));
  }, [
    agentOnly,
    ownsUrl,
    mode,
    agentChoice,
    selectedAgentName,
    harness,
    model,
    policyName,
    autonomous,
    workspace.mode,
    kind,
  ]);

  // Next also routes native history writes. A cleanup during unmount can
  // race router.push and send a successful launch straight back to Overview.
  const clearAddress = () => {
    if (!ownsUrl || window.location.pathname !== mountedPath.current) return;
    const search = clearComposerUrl(new URLSearchParams(window.location.search));
    window.history.replaceState({}, "", composerHref(window.location.pathname, search));
  };
  const finish = () => {
    clearDraft();
    clearAddress();
  };

  // Policy summaries feed the attachment select AND the autonomy gate; the
  // server computed autonomy_summary — the browser only renders it.
  useEffect(() => {
    let active = true;
    apiGetCached<{ policies: PolicySummary[] }>("/policies", { maxAgeMs: 30_000 })
      .then((response) => {
        if (!active) return;
        setPolicies(response.policies);
        setPoliciesError("");
      })
      .catch((reason) => active && setPoliciesError(`Policies could not be loaded. ${String(reason)}`));
    return () => {
      active = false;
    };
  }, []);

  useEffect(() => {
    let active = true;
    apiGetCached<{ agents: Agent[] }>("/agents", { maxAgeMs: 15_000 })
      .then((response) => {
        if (!active) return;
        setAgents(response.agents);
        if (response.agents.length === 0) {
          setAgentChoice("new");
        } else {
          const fallback = preferredAgent(response.agents);
          setSelectedAgentName((current) => current || fallback.name);
        }
      })
      .catch((reason) => active && setErr(`Agents could not be loaded. ${String(reason)}`))
      .finally(() => active && setAgentsLoading(false));
    return () => {
      active = false;
    };
  }, []);

  useEffect(() => {
    if (agentChoice !== "existing" || !selectedAgentName || revisionTouched) return;
    const selected = agents.find((candidate) => candidate.name === selectedAgentName);
    if (!selected) return;
    // Reset before the load: a pending/failed load must never show the previous
    // agent's declaration, and a per-run narrowing must never carry to a
    // different agent. The fetch below reinstates the real declaration.
    //
    // Only when the selection ACTUALLY MOVED, though. This effect also re-runs
    // when the agent list arrives and when a draft is restored, and resetting
    // then silently discarded the operator's "offline only" choice — the run
    // launched with the agent's full declared egress and nothing said so.
    if (agentSelectionChanged(loadedDeclarationFor.current, selectedAgentName)) {
      setDeclaredNetwork(null);
      setOfflineOnly(false);
    }
    loadedDeclarationFor.current = selectedAgentName;
    let active = true;
    const start = window.setTimeout(() => {
      setRevisionLoading(true);
      setErr("");
      apiGetCached<{ revisions: Revision[] }>(`/agents/${selected.id}`, { maxAgeMs: 30_000 })
        .then((response) => {
          if (!active) return;
          const latest = response.revisions[0] ?? null;
          if (latest) {
            setLoadedAgent(selected.name);
            setBaseRev(latest.rev);
            setBaseSystemPrompt(latest.system_prompt ?? "");
            setHarness(latest.harness);
            setModel(latest.model);
            setReasoningEffort(latest.reasoning_effort ?? "");
            setSystemPrompt(latest.system_prompt || "");
            setWorkspace(specToDraft(latest.default_workspace));
            setPins(latest.capability_bundles ?? []);
            setRequirements(latest.connection_requirements ?? []);
            setAgentPolicyId(latest.policy_id);
            setDeclaredNetwork(latest.network ?? null);
          }
          setRevisionTouched(false);
        })
        .catch((reason) => active && setErr(`The agent revision could not be loaded. ${String(reason)}`))
        .finally(() => active && setRevisionLoading(false));
    }, 0);
    return () => {
      active = false;
      window.clearTimeout(start);
    };
  }, [agentChoice, agents, revisionTouched, selectedAgentName]);

  useEffect(() => {
    if (mode !== "automation" || kind !== "event" || connections.length > 0) return;
    apiGetCached<{ connections: Connection[] }>("/connections", {
      maxAgeMs: 10_000,
      force: connectionRefresh > 0,
    })
      .then((response) => {
        const activeApps = response.connections.filter(
          (candidate) => candidate.provider === "github_app" && candidate.status === "active"
        );
        setEventConnectionsError("");
        setConnections(activeApps);
        setConnection((current) => current || activeApps[0]?.id || "");
      })
      .catch((reason) =>
        setEventConnectionsError(`GitHub App connections could not be loaded. ${String(reason)}`)
      );
  }, [connectionRefresh, connections.length, kind, mode]);

  // The invoking-user-visible connections used to offer per-slot binding options
  // for a "once" run whose agent declares brokered requirements. The list is
  // already viewer-filtered server-side; the server re-verifies every binding.
  useEffect(() => {
    if (mode !== "once" || requirements.length === 0 || bindableConnections.length > 0) return;
    apiGetCached<{ connections: Connection[] }>("/connections", {
      maxAgeMs: 10_000,
      force: connectionRefresh > 0,
    })
      .then((response) => {
        setBindingConnectionsError("");
        setBindableConnections(response.connections);
      })
      .catch((reason) =>
        setBindingConnectionsError(`Specific connection choices could not be loaded. ${String(reason)}`)
      );
  }, [bindableConnections.length, connectionRefresh, mode, requirements.length]);

  const touchRevision = () => {
    if (agentChoice === "existing") setRevisionTouched(true);
  };

  const commitExistingAgent = (name: string) => {
    setAgentChoice("existing");
    setSelectedAgentName(name);
    setLoadedAgent("");
    setBindings({});
    setBaseRev(undefined);
    setBaseSystemPrompt("");
    setRevisionTouched(false);
    setPolicyOverride(null); // presets re-derive from the newly selected agent
    setPendingAgentSwitch(null);
  };

  const commitNewAgent = () => {
    const defaultHarness = harnesses.find((candidate) => candidate.available)?.id || "claude-agent-sdk";
    setAgentChoice("new");
    setHarness(defaultHarness);
    setReasoningEffort("");
    setModel(defaultModelFor(harnesses, defaultHarness) || "claude-haiku-4-5");
    setSystemPrompt("");
    setPolicyName(defaultPolicyFor(harnesses, defaultHarness));
    setPolicyOverride(null);
    setWorkspace(emptyDraft("scratch"));
    setPins([]);
    setRequirements([]); // a new agent declares its requirements in the editor
    setBindings({});
    // A new agent has no declaration; the server creates it offline. Clear any
    // narrowing carried from a previously selected agent.
    setDeclaredNetwork(null);
    setOfflineOnly(false);
    setRevisionTouched(false);
    setPendingAgentSwitch(null);
  };

  // The policy governing THIS run: the new agent's selection, or the existing
  // agent's latest revision's attachment. Everything rendered from it —
  // autonomy permitted, the fallback line — was resolved by the server.
  const governingPolicy = useMemo(
    () =>
      agentChoice === "new"
        ? policies.find((candidate) => candidate.name === policyName) ?? null
        : policyOverride !== null
          ? policies.find((candidate) => candidate.name === policyOverride) ?? null
          : policies.find((candidate) => candidate.id === agentPolicyId) ?? null,
    [agentChoice, agentPolicyId, policies, policyName, policyOverride]
  );
  // Three states, and the asymmetry is deliberate. RESOLVED + permitted →
  // offer the toggle. RESOLVED + not permitted (including a version-less
  // policy, whose `autonomy_summary` is null) → forbid: `?.permitted` is
  // `undefined` there, so the `!` closes it. UNRESOLVED (`governingPolicy`
  // null — the list is still loading, or the agent's policy is not in it) →
  // OFFER it: the server is the enforcer and answers 400, whereas disabling a
  // legitimate choice because a list has not arrived is a real cost for no
  // security gain. This gate exists to explain a refusal early, not to be one.
  const policyForbidsAutonomy = governingPolicy !== null && !governingPolicy.autonomy_summary?.permitted;
  if (policyForbidsAutonomy !== autonomyForbidden) {
    // Reset the requested mode when entering a policy that requires supervision.
    setAutonomyForbidden(policyForbidsAutonomy);
    if (policyForbidsAutonomy) setAutonomous(false);
  }

  // ── Guardrail presets ──────────────────────────────────────────────────
  // Rules (policy, on the revision) and approvals (autonomous, on the run)
  // are orthogonal axes with two dead-ish cells. The presets name the three
  // coherent bundles; Custom keeps the raw axes for anyone who wants them.
  // "Unrestricted" is resolved by NAME from the loaded summaries — if a
  // deployment has no such policy, Unrestricted disables rather than inventing
  // one.
  const UNRESTRICTED_RULES = "unrestricted";
  const unrestrictedPolicy =
    policies.find((candidate) => candidate.name === UNRESTRICTED_RULES) ?? null;
  const governedFallback =
    policies.find((candidate) => candidate.name === "default") ??
    policies.find((candidate) => candidate.name !== UNRESTRICTED_RULES) ??
    null;
  const rulesAreUnrestricted = governingPolicy?.name === UNRESTRICTED_RULES;
  const basePolicyName =
    policies.find((candidate) => candidate.id === agentPolicyId)?.name ?? null;
  // Which preset the current (rules, approvals) state corresponds to; null =
  // Custom (e.g. unrestricted rules + supervised — the vacuous cell).
  const activePreset: "autopilot" | "ask" | "free" | null = rulesAreUnrestricted
    ? autonomous
      ? "free"
      : null
    : autonomous
      ? "autopilot"
      : "ask";
  // The rules a governed preset would run under (used for gating + honesty in
  // the card copy): the current rules, unless they are unrestricted, in which
  // case the preset switches to the governed fallback.
  const governedTarget = rulesAreUnrestricted ? governedFallback : governingPolicy;
  const applyRules = (name: string) => {
    if (agentChoice === "new") {
      setPolicyName(name);
      return;
    }
    if (name === basePolicyName) {
      setPolicyOverride(null);
      return;
    }
    if ((governingPolicy?.name ?? null) !== name) {
      setPolicyOverride(name);
      touchRevision();
    }
  };
  const applyPreset = (preset: "autopilot" | "ask" | "free") => {
    if (preset === "free") {
      if (!unrestrictedPolicy) return;
      applyRules(UNRESTRICTED_RULES);
      setAutonomous(true);
      return;
    }
    if (rulesAreUnrestricted && governedFallback) applyRules(governedFallback.name);
    setAutonomous(preset === "autopilot");
  };
  // Does picking this preset rewrite an existing agent's rules? Said on the
  // card BEFORE the click — a run-level choice must not silently edit the
  // agent. Returns the rules name it would switch to, or null for no change.
  const presetChangesRules = (preset: "autopilot" | "ask" | "free"): string | null => {
    if (agentChoice !== "existing") return null;
    const target =
      preset === "free"
        ? UNRESTRICTED_RULES
        : rulesAreUnrestricted
          ? (governedFallback?.name ?? null)
          : (governingPolicy?.name ?? basePolicyName);
    return target && target !== basePolicyName ? target : null;
  };

  const requestExistingAgent = (name: string) => {
    if (agentChoice === "existing" && selectedAgentName === name) return;
    if (
      (agentChoice === "existing" && revisionTouched) ||
      (agentChoice === "new" && hasAgentDefinitionDraft)
    ) {
      setPendingAgentSwitch({ choice: "existing", name });
      return;
    }
    commitExistingAgent(name);
  };

  const requestNewAgent = () => {
    if (agentChoice === "new") return;
    if (revisionTouched) {
      setPendingAgentSwitch({ choice: "new" });
      return;
    }
    commitNewAgent();
  };

  const confirmAgentSwitch = () => {
    if (!pendingAgentSwitch) return;
    if (pendingAgentSwitch.choice === "new") commitNewAgent();
    else commitExistingAgent(pendingAgentSwitch.name);
  };

  const grantWarning = agentChoice === "existing" && declaredNetwork &&
    declaredNetwork.mode !== "offline" && deploymentNetwork?.supports_egress_grants === false &&
    !(mode === "once" && offlineOnly);

  // One always-live gate instead of five per-step gates. The form is a single
  // surface now, so the primary action states what is still missing rather than
  // discovering it a step at a time. Order mirrors the form top-to-bottom so the
  // message always points at the nearest unfinished field.
  const blockingIssue = useMemo<string>(() => {
    if (!agentOnly) {
      if (mode === "automation" && !automationName.trim()) return "Give this automation a unique name.";
      if (mode === "automation" && kind === "schedule" && !cron.trim()) {
        return "Complete the schedule above.";
      }
      if (mode === "automation" && kind === "event" && eventConnectionsError) {
        return "Reload GitHub App connections before continuing.";
      }
      if (mode === "automation" && kind === "event" && !connection) {
        return "Choose an active GitHub App connection.";
      }
      if (mode === "once" && !task.trim()) return "Describe what this run should accomplish.";
      // Mirrors the server's dead-config rule (triggers.rs): an automation
      // with no task template and no caller override could never produce a
      // task. Catch it here so the button explains instead of a raw 400.
      if (mode === "automation" && kind === "api" && !task.trim() && !allowTask) {
        return "Describe the task, or allow the caller to provide one (under advanced controls).";
      }
      if (mode === "automation" && (kind === "schedule" || kind === "event") && !task.trim()) {
        return "Describe the task for each run.";
      }
    }
    if (pendingAgentSwitch) return "Confirm which agent to use.";
    if (agentsLoading || revisionLoading) return "Loading the agent configuration…";
    if (agentChoice === "existing" && !selectedAgentName) return "Choose an agent or create one here.";
    if (agentChoice === "existing" && !revisionTouched && loadedAgent !== selectedAgentName) {
      return "Choose an available agent with a saved version.";
    }
    if (agentChoice === "new" && !newAgentName.trim()) return "Give the new agent a name.";
    if (agentChoice === "existing" && revisionTouched && baseRev === undefined) return "Reload the saved agent version before editing.";
    if (agentChoice === "new" && agents.some(a => a.name === newAgentName.trim())) return "That agent name is already in use. Choose another name.";
    if (harnessesError) return "Reload the runtime catalog before continuing.";
    if (harnessesLoading) return "Loading the runtime and model catalog…";
    // A harness seeded by a URL or a draft may be one this deployment cannot
    // serve (an Anthropic-only gateway has no codex; the catalog says
    // `available: false` and the picker shows it disabled). Its model list is
    // empty, so without this the gate would read "Loading…" forever. Name the
    // problem; the person picks another runtime.
    const runtime = harnesses.find((h) => h.id === harness);
    const selected = runtime?.models.find(candidate => candidate.id === model);
    if (selected && reasoningEffort && !selected.effort_levels?.includes(reasoningEffort)) return "Choose an available reasoning effort.";
    if (!selected) {
      return "Choose an available model.";
    }
    if (runtime && !runtime.available) {
      return `The ${runtime.display_name} runtime is not available on this deployment.`;
    }
    if (!model) return "Choose an available model.";
    if (searchOnly && (pins.length || requirements.length || workspace.mode === "git" || workspace.mode === "local" || agentNetwork.mode !== "offline")) {
      return "Web search needs a scratch workspace, offline sandbox and no attached tools.";
    }
    if (workspace.mode === "local" && !workspace.path.trim()) return "Enter the local workspace path.";
    if (workspace.mode === "git" && !(workspace.repository || workspace.cloneUrl.trim())) {
      return "Choose a repository or provide its public clone URL.";
    }
    return "";
  }, [
    agentOnly, mode, automationName, kind, cron, connection, eventConnectionsError, task, allowTask, agents, agentsLoading, revisionLoading,
    pendingAgentSwitch, agentChoice, selectedAgentName, loadedAgent, revisionTouched, baseRev, newAgentName, harnessesError, harnessesLoading, harnesses, harness,
    model, reasoningEffort, workspace, searchOnly, pins, requirements, agentNetwork.mode,
  ]);

  const submit = async () => {
    if (busy || blockingIssue) return;
    setErr("");
    setBusy(true);
    let createdAgent: Agent | null = null;
    let savedRevision: number | null = null;
    try {
      let runAgentName = selectedAgentName;
      let expected = baseRev;
      if (agentChoice === "new") {
        const response = await apiPost<{ agent: Agent; revision: Revision }>("/agents", {
          name: newAgentName.trim(),
          description: description.trim() || null,
          harness,
          model,
          reasoning_effort: reasoningEffort || undefined,
          system_prompt: searchOnly ? null : systemPrompt.trim() || null,
          policy: policyName,
          default_workspace: draftToInput(workspace),
          capability_bundles: pins.map((pin) => `${pin.name}@${pin.version}`),
          // Send the draft brokered requirements (incl. any appended by the
          // embedded add-server flow); the server revalidates each. Omitted when
          // empty so plain agents are unaffected.
          ...(requirements.length > 0 ? { connection_requirements: requirements } : {}),
          // WYSIWYG, like the fields above: an omitted `network` means offline
          // server-side, so sending it explicitly is what makes the control on
          // screen the thing that actually takes effect.
          network: requestForWire(agentNetwork),
        });
        expected = response.revision.rev;
        createdAgent = response.agent;
        rememberAgent(response.agent.id);
        runAgentName = response.agent.name;
      } else if (revisionTouched) {
        const selected = agents.find((candidate) => candidate.name === selectedAgentName);
        if (!selected || baseRev === undefined) throw new Error("Reload the saved agent version before editing.");
        const { revision } = await apiPost<{ revision: Revision }>(
          `/agents/${selected.id}/revisions`, agentRevisionInput({
            baseRev, harness, model, reasoningEffort, systemPrompt: searchOnly ? "" : systemPrompt, baseSystemPrompt, workspace, pins, requirements,
            policy: policyOverride ?? undefined,
          }),
        );
        expected = savedRevision = revision.rev;
        setBaseRev(revision.rev);
        setBaseSystemPrompt(revision.system_prompt ?? "");
        setPolicyOverride(null);
        setRevisionTouched(false);
      }

      if (agentOnly) {
        finish();
        if (createdAgent) onAgentCreated?.(createdAgent);
        return;
      }

      if (mode === "once") {
        // Explicit per-slot bindings (design "Explicit binding"): send only the
        // slots a connection was picked for; omitted slots auto-resolve. The
        // server re-verifies each (tenant, usable, connector match, snapshot)
        // and returns actionable 4xx messages we surface verbatim.
        const explicit = Object.fromEntries(
          Object.entries(bindings).filter(([slot, connId]) =>
            connId && requirements.some((req) => req.slot === slot && !req.organization_connection_id)
          )
        );
        // Narrow-only: the sole network override this UI can send is offline.
        const narrowing = runNetworkOverride(offlineOnly);
        const body: Record<string, unknown> = {
          agent: createdAgent?.id ?? agents.find(a => a.name === runAgentName)?.id ?? runAgentName,
          expected_rev: expected,
          task: task.trim(),
          autonomous,
          ...(narrowing ? { network: narrowing } : {}),
        };
        if (Object.keys(explicit).length > 0) body.bindings = explicit;
        const response = await apiPost<{ session: Pick<Session, "id" | "agent_id"> }>("/sessions", body);
        rememberAgent(response.session.agent_id);
        finish();
        onRunCreated(response.session.id);
        return;
      }

      const body: Record<string, unknown> = {
        agent: runAgentName,
        name: automationName.trim(),
        allow_task_override: allowTask,
        allow_workspace_override: allowWorkspace,
        autonomous,
      };
      if (task.trim()) body.task_template = task.trim();
      if (callbackUrl.trim()) body.callback_url = callbackUrl.trim();
      if (concurrency !== "allow") body.concurrency_policy = concurrency;
      if (capabilityKeepList.trim()) {
        body.capabilities = capabilityKeepList.split(",").map((value) => value.trim()).filter(Boolean);
      }
      if (kind === "schedule") {
        body.schedule = {
          cron: cron.trim(),
          timezone: timezone.trim() || "UTC",
          missed_run_policy: missedPolicy,
        };
      }
      if (kind === "event") {
        body.connection = connection;
        const selectedRepositories = repositories.split(",").map((repository) => repository.trim()).filter(Boolean);
        if (selectedRepositories.length > 0) body.repositories = selectedRepositories;
        body.events = [
          ...(evOpened ? ["pull_request.opened"] : []),
          ...(evReopened ? ["pull_request.reopened"] : []),
          ...(evSync ? ["pull_request.synchronize"] : []),
        ];
        body.publish = [
          ...(pubComment ? ["pr_comment"] : []),
          ...(pubCheck ? ["check"] : []),
        ];
      }

      const response = await apiPost<{
        subscription: TriggerSubscription;
        token: string;
        callback_secret: string | null;
        ingress_path: string | null;
        base_url: string | null;
        invoke_url: string | null;
        poll_url_template: string | null;
        ingress_url: string | null;
      }>("/triggers", body);
      finish();
      rememberAgent(response.subscription.agent_id);
      onAutomationCreated(response);
    } catch (reason) {
      if (createdAgent) {
        setAgents((current) => [...current, createdAgent as Agent]);
        setSelectedAgentName(createdAgent.name);
        setAgentChoice("existing");
      }
      if (agentChoice === "new" && !createdAgent && reason instanceof ApiError && reason.status === 409) {
        apiGet<{ agent: Agent }>(`/agents/${encodeURIComponent(newAgentName.trim())}`)
          .then(({ agent }) => setAgents((current) => [...current.filter((item) => item.id !== agent.id), agent]))
          .catch(() => {});
      }
      const detail = errorDetail(reason);
      setErr(savedRevision === null ? detail : `Saved agent version ${savedRevision}. ${detail}`);
      setBusy(false);
    }
  };

  const conflictingAgent = agentChoice === "new"
    ? agents.find((agent) => agent.name === newAgentName.trim())
    : undefined;
  const openExisting = conflictingAgent && (
    <Link href={`/app/agents/${conflictingAgent.id}`} className="link">Open existing agent to edit</Link>
  );
  const templateHint =
    kind === "schedule"
      ? "Saved with the automation. {{fire_time}} is filled in at each firing; any other {{name}} is refused at save (a schedule has no caller to supply it)."
      : kind === "event"
        ? "Saved with the automation. Pull-request values ({{repository}}, {{pr_number}}, {{pr_title}}, {{pr_url}}, {{pr_author}}, …) are filled from the event; any other {{name}} is refused at save."
        : "Saved with the automation. Every {{name}} you add becomes a required context value the API caller sends on invoke.";

  const agentDisplayName = agentChoice === "new" ? newAgentName.trim() || "New agent" : selectedAgentName;
  const finalAction = agentOnly ? "Create agent" : mode === "once" ? "Start run" : "Save automation";
  // Quick launch reuses the same draft, server validation and submit path as
  // the full editor. Never hide a change that will create a new revision.
  const quick = !agentOnly && mode === "once" && agentChoice === "existing" &&
    !revisionTouched && !advanced && !harnessesError && !pendingAgentSwitch;

  const kindLabel = kind === "api" ? "API call" : kind === "schedule" ? "Schedule" : "Pull request";
  const bindingLabel = (slot: string): string => {
    const id = bindings[slot];
    if (!id) return "chosen automatically";
    return bindableConnections.find((candidate) => candidate.id === id)?.display_name ?? "selected connection";
  };

  const openEditor = (schedule = false) => {
    if (schedule) {
      setMode("automation");
      setKind("schedule");
    }
    setEditing(true);
    setAdvanced(!schedule);
  };

  // A restored custom setup always opens in the full editor. Nothing about
  // permissions, tools, or workspace should be hidden on a creation screen.
  if (agentOnly && !advanced && workspace.mode === "scratch" && !pins.length &&
      !requirements.length && agentNetwork.mode === "offline" && policyName === defaultPolicyFor(harnesses, harness) && !description) {
    return (
      <ModalShell title="New agent" sub={searchOnly ? "Each task is sent to Perplexity as a web query." : "Instructions apply to every run. You’ll give the agent its first task after you save."} onClose={() => { if (!busy) { clearAddress(); onClose(); } }} maxWidth="min(540px, 96vw)" composerSurface={surfaceId}>
        <div className="simple-agent">
          <label className="field">
            <span className="lab">Name</span>
            <span className="agent-name-input">
              <AgentMark name={newAgentName.trim() || "agent"} size={26} />
              <input className="inp" data-initial-focus placeholder="release-reviewer" value={newAgentName}
                disabled={busy} onChange={e => setNewAgentName(e.target.value)} />
            </span>
          </label>
          {!searchOnly && <label className="field">
            <span className="lab">Instructions <span className="optional-label">Optional</span></span>
            <textarea className="inp" rows={4} disabled={busy} value={systemPrompt}
              placeholder="What should this agent do on every run?"
              onChange={e => setSystemPrompt(e.target.value)} />
          </label>}
          <ModelPicker harnesses={harnesses} harness={harness} model={model} busy={busy} harnessesLoading={harnessesLoading}
            onChange={(id, next) => {
              setHarness(id);
              setPolicyName(defaultPolicyFor(harnesses, id));
              setModel(next);
              setReasoningEffort("");
            }} />
          <EffortPicker harnesses={harnesses} harness={harness} model={model} value={reasoningEffort} onChange={setReasoningEffort} disabled={busy} />
          {harnessesError && <div role="alert" className="err">{harnessesError} <button className="btn sm" onClick={reloadHarnesses}>Retry</button></div>}
          <p>{searchOnly ? "The web-search policy permits one query. Results include up to five sources and snippets." : "Each run starts in a fresh sandbox with no network access or connected tools. The default policy applies."}</p>
          {err && <p role="alert" className="err">{err}</p>}
          {newAgentName.trim() && blockingIssue && <p role="status">{blockingIssue}</p>}
          {openExisting}
          <div className="quick-footer">
            <button type="button" className="btn sm ghost" disabled={busy} onClick={() => setAdvanced(true)}>Configure tools and access</button>
            <button type="button" className="btn primary" onClick={submit} disabled={busy || !!blockingIssue}>
              {busy ? "Creating…" : "Create agent"}
            </button>
          </div>
        </div>
      </ModalShell>
    );
  }

  const changeDraft = otherDraft && <button type="button" className="btn sm ghost" disabled={busy}
    onClick={otherDraft.onClick}>{otherDraft.label}</button>;
  const quickForm = <>
    {changeDraft}
    <TaskBox
      agents={agents} agent={selectedAgentName} task={task} autonomous={autonomous}
      autonomyForbidden={autonomyForbidden} busy={busy} blocker={blockingIssue} error={err}
      recent={inline?.recent} firstRun={inline?.firstRun} created={created}
      onTask={setTask} onAgent={requestExistingAgent}
      onAutonomy={setAutonomous} onAdvanced={() => openEditor()} onSchedule={() => openEditor(true)} onSubmit={submit}
      details={loadedAgent && loadedAgent === selectedAgentName && (
        <div className="quick-spec">
          <strong>{model}{reasoningEffort && ` · ${reasoningEffort}`} · {workspaceSummary(workspace)}</strong>
          <span>{offlineOnly ? "Offline override" : declaredNetwork ? MODE_LABEL[declaredNetwork.mode] : "No network grant"}
            {" · "}{governingPolicy?.name ?? "Agent policy"}</span>
          <span>{autonomous ? "Policy handles approvals." : "You’ll be asked when policy requires approval."}</span>
          {requirements.map(req => <span key={req.slot}>{req.slot} · {bindingLabel(req.slot)}</span>)}
          {pins.length > 0 && <span>Tools · {pins.map(pin => pin.name).join(", ")}</span>}
        </div>
      )}
      notice={<>
        {rulesAreUnrestricted && <p className="task-message">This agent has unrestricted permissions.</p>}
        {grantWarning && <div className="note" role="status">
          This deployment can’t enforce the agent’s network grant.
          <button className="btn sm" type="button" disabled={busy} onClick={() => setOfflineOnly(true)}>Use offline override</button>
        </div>}
        {offlineOnly && <button type="button" className="btn sm ghost" disabled={busy} onClick={() => setOfflineOnly(false)}>Offline only · Restore agent network settings</button>}
        {harnessesError && <div className="note" role="alert">{harnessesError} <button className="btn sm" type="button" onClick={reloadHarnesses}>Retry</button></div>}
      </>}
    />
  </>;

  const closeEditor = () => {
    if (busy) return;
    if (inline) {
      setEditing(false);
      setAdvanced(false);
      setMode("once");
    } else {
      clearAddress();
      onClose();
    }
  };
  // The short form only represents default scheduling options. If a saved
  // draft has delivery destinations or overrides, show the full controls.
  const simpleSchedule = mode === "automation" && kind === "schedule" && agentChoice === "existing" &&
    !agentOnly && !revisionTouched && !pendingAgentSwitch && !harnessesError &&
    !allowTask && !allowWorkspace && !callbackUrl && !capabilityKeepList &&
    concurrency === "allow" && missedPolicy === "skip";
  if (simpleSchedule && !advanced) {
    return (
      <ModalShell title="Schedule a task" composerSurface={surfaceId}
        sub={fromRun ? "Task copied from this run. Each scheduled run uses the agent’s latest version, default workspace and saved access." : undefined}
        onClose={closeEditor} maxWidth="min(684px, 96vw)"
        dirty={!!fromRun && !busy && (!!automationName.trim() || task !== fromRun.task || cron !== DEFAULT_CRON ||
          timezone !== localTimezone() || selectedAgentName !== fromRun.agent || autonomous)}>
        <div className="simple-agent schedule-form">
          <label className="field">
            <span className="lab">Schedule name</span>
            <input className="inp" data-initial-focus placeholder="weekly-review" disabled={busy} value={automationName} onChange={e => setAutomationName(e.target.value)} />
          </label>
          <label className="field">
            <span className="lab">Task</span>
            <textarea className="inp" placeholder="What should the agent do each time?" rows={3}
              disabled={busy} value={task} onChange={e => setTask(e.target.value)} />
          </label>
          <div className="schedule-agent">
            <label className="field"><span className="lab">Agent</span>
              <select className="inp" value={selectedAgentName} disabled={busy || agentsLoading}
                onChange={e => requestExistingAgent(e.target.value)}>
                {agents.map(a => <option key={a.id} value={a.name}>{a.name}</option>)}
              </select>
            </label>
            <label className="field"><span className="lab">Approvals</span>
              <select className="inp" value={autonomous ? "auto" : "wait"} disabled={busy}
                onChange={e => setAutonomous(e.target.value === "auto")}>
                <option value="wait">Supervised</option>
                <option value="auto" disabled={autonomyForbidden}>Autonomous</option>
              </select>
            </label>
          </div>
          <ScheduleBuilder cron={cron} timezone={timezone} onCron={setCron} onTimezone={setTimezone} />
          <p>{autonomous ? "The policy decides approvals automatically." : "Watch Approvals for requests that need you."}
            {" "}Runs can overlap. Missed runs are skipped.</p>
          {rulesAreUnrestricted && <p>This agent has unrestricted permissions.</p>}
          {offlineOnly && <p>Offline overrides only apply to manual runs. This schedule uses the agent’s saved network settings.</p>}
          {grantWarning && <p role="alert" className="err">This deployment can’t enforce the agent’s network grant.</p>}
          {err && <p role="alert" className="err">{err}</p>}
          {blockingIssue && <p role="status">{blockingIssue}</p>}
          <div className="quick-footer">
            <button type="button" className="btn sm ghost" disabled={busy} onClick={() => setAdvanced(true)}>API, events &amp; settings</button>
            <button type="button" className="btn primary" disabled={busy || !!blockingIssue} onClick={submit}>
              {busy ? "Saving…" : "Enable schedule"}
            </button>
          </div>
        </div>
      </ModalShell>
    );
  }

  // Never let a simple Run button silently save a revision or a trigger.
  if (inline && !editing) {
    if (mode !== "once" || revisionTouched || agentChoice === "new" || pendingAgentSwitch) {
      return <div className="resume-task">
        <strong>{mode === "automation" ? "Unfinished automation" : "Unsaved agent settings"}</strong>
        {changeDraft}
        <button className="btn sm" type="button" onClick={() => { clearDraft(); onClose(); }}>Discard draft</button>
        <button className="btn primary sm" type="button" onClick={() => openEditor()}>Continue editing</button>
      </div>;
    }
    return quickForm;
  }

  return (
    <ModalShell
      composerSurface={surfaceId}
      title={agentOnly ? "Create agent" : mode === "automation" ? "New automation" : "New run"}
      sub={
        agentOnly
          ? "Give your agent a name, something to work on, and the apps it can use."
          : quick ? undefined : "Review the settings before you save. Running tasks keep their current configuration."
      }
      onClose={closeEditor}
      maxWidth={quick ? "min(680px, 96vw)" : "min(1120px, 96vw)"}
      dirty={addingMcp && addingMcpDirty}
    >
      {addingMcp ? (
        <AddServerWizard
          embedded
          me={me}
          onDirtyChange={setAddingMcpDirty}
          onClose={() => {
            setAddingMcpDirty(false);
            setAddingMcp(false);
          }}
          onCompleted={(result) => {
            setCapabilityRefresh((current) => current + 1);
            if (!result) return;
            const bundle = result.bundle;
            if (bundle && !pins.some((pin) => pin.name === bundle.name)) {
              setPins((current) => [...current, { id: "", name: bundle.name, version: bundle.version }]);
              touchRevision();
            }
            if (result.connection && result.snapshot) {
              const conn = result.connection;
              const endpoint = conn.metadata?.endpoint_url ?? conn.metadata?.base_url ?? "";
              const base = (result.slug ?? "server").replace(/[^a-z0-9-]/gi, "-").toLowerCase() || "server";
              const bindingMode = conn.owner_type === "user" ? "invoking_user" : "organization";
              let slot = base;
              let n = 2;
              while (requirements.some((r) => r.slot === slot)) slot = `${base}-${n++}`;
              setRequirements((current) => [
                ...current,
                {
                  slot,
                  connector: { url: endpoint, slug: result.slug ?? null },
                  required_tools: result.snapshot!.tools.map((t) => t.name),
                  binding_mode: bindingMode,
                },
              ]);
              setBindings((current) => ({ ...current, [slot]: conn.id }));
              touchRevision();
            }
          }}
        />
      ) : quick ? (
        <div className="quick-run">
          {quickForm}
          <div className="quick-links">
            <button type="button" onClick={() => openEditor()}>Advanced settings</button>
            <button type="button" onClick={requestNewAgent}>Create agent</button>
          </div>
        </div>
      ) : (
      <div className="rc-grid">
        <div className="rc-form" ref={formRef}>
        {advanced && simpleSchedule && (
          <button type="button" className="btn ghost" onClick={() => setAdvanced(false)}>Back to schedule</button>
        )}
        {advanced && mode === "once" && agentChoice === "existing" && !revisionTouched && (
          <button type="button" className="btn ghost" onClick={() => setAdvanced(false)}>Back to quick launch</button>
        )}

        {!agentOnly && (
          <ComposerSection
            index={1}
            title="How it starts"
            hint="Launch once now, or save the same governed run behind a trigger."
          >
            <div className="run-mode-selector" aria-label="Run frequency">
              <button
                type="button"
                className={`run-mode-option ${mode === "once" ? "selected" : ""}`}
                aria-pressed={mode === "once"}
                onClick={() => setMode("once")}
              >
                <span><strong>Run once</strong><small>Start a fresh sandbox now</small></span>
              </button>
              <button
                type="button"
                className={`run-mode-option ${mode === "automation" ? "selected" : ""}`}
                aria-pressed={mode === "automation"}
                onClick={() => setMode("automation")}
              >
                <span><strong>Automation</strong><small>Start from an API, schedule, or event</small></span>
              </button>
            </div>
            {mode === "automation" && (
              <>
                <div className="automation-setup">
                  <label className="field">
                    <span className="lab">Automation name</span>
                    <input className="inp mono" value={automationName} onChange={(event) => setAutomationName(event.target.value)} placeholder="weekday-incident-triage" />
                  </label>
                  <div className="field">
                    <span className="lab">Start this run from</span>
                    <div className="seg trigger-kind-selector">
                      <button type="button" className={kind === "api" ? "on" : ""} onClick={() => setKind("api")}>API call</button>
                      <button type="button" className={kind === "schedule" ? "on" : ""} onClick={() => setKind("schedule")}>Schedule</button>
                      <button type="button" className={kind === "event" ? "on" : ""} onClick={() => setKind("event")}>Pull request</button>
                    </div>
                  </div>
                </div>

                {/* The chosen trigger configures itself right here. Previously these
                    fields lived two screens away in a "Controls" step, so picking
                    "Schedule" told you nothing about what a schedule needs. */}
                <div className="rc-trigger-detail" key={kind}>
                  {kind === "api" && (
                    <p className="rc-trigger-note">
                      Saving mints a scoped trigger token. Only that token can invoke this
                      automation — it can never reach the rest of the API.
                    </p>
                  )}

                  {kind === "schedule" && (
                    <>
                      <ScheduleBuilder
                        cron={cron}
                        timezone={timezone}
                        onCron={setCron}
                        onTimezone={setTimezone}
                      />
                      <label className="field">
                        <span className="lab">If a scheduled time was missed</span>
                        <select className="inp" value={missedPolicy} onChange={(event) => setMissedPolicy(event.target.value)}>
                          <option value="skip">Record the gap and resume the cadence</option>
                          <option value="catch_up">Start exactly one make-up run</option>
                        </select>
                      </label>
                    </>
                  )}

                  {kind === "event" && (
                    <div className="event-config">
                      {eventConnectionsError && (
                        <div className="catalog-state error-state" role="alert">
                          <div>
                            <strong>GitHub App connections are unavailable.</strong>
                            <span>{eventConnectionsError}</span>
                          </div>
                          <button
                            className="btn"
                            type="button"
                            onClick={() => setConnectionRefresh((current) => current + 1)}
                          >
                            Retry
                          </button>
                        </div>
                      )}
                      <label className="field">
                        <span className="lab">GitHub App connection</span>
                        <select className="inp" value={connection} onChange={(event) => setConnection(event.target.value)}>
                          {connections.length === 0 && (
                            <option value="">
                              {eventConnectionsError
                                ? "Connections unavailable"
                                : "No active GitHub App connections"}
                            </option>
                          )}
                          {connections.map((candidate) => <option key={candidate.id} value={candidate.id}>{candidate.display_name}</option>)}
                        </select>
                      </label>
                      <label className="field">
                        <span className="lab">Repositories <span className="optional-label">optional</span></span>
                        <input className="inp mono" value={repositories} onChange={(event) => setRepositories(event.target.value)} placeholder="acme/site, acme/api" />
                        <span className="field-hint">Leave empty to use every repository visible to the connection.</span>
                      </label>
                      <div className="event-options">
                        <div>
                          <span className="lab">Events</span>
                          <label className="check"><input type="checkbox" checked={evOpened} onChange={(event) => setEvOpened(event.target.checked)} />Pull request opened</label>
                          <label className="check"><input type="checkbox" checked={evReopened} onChange={(event) => setEvReopened(event.target.checked)} />Pull request reopened</label>
                          <label className="check"><input type="checkbox" checked={evSync} onChange={(event) => setEvSync(event.target.checked)} />Every new commit <span className="faint">(cost amplifier)</span></label>
                        </div>
                        <div>
                          <span className="lab">Publish result</span>
                          <label className="check"><input type="checkbox" checked={pubComment} onChange={(event) => setPubComment(event.target.checked)} />Update one PR comment</label>
                          <label className="check"><input type="checkbox" checked={pubCheck} onChange={(event) => setPubCheck(event.target.checked)} />Create a check run</label>
                        </div>
                      </div>
                    </div>
                  )}
                </div>
              </>
            )}

            <label className="field">
              <span className="lab">
                {mode === "once"
                  ? "What should the agent accomplish?"
                  : kind === "api"
                    ? "Task template — rendered for every API invocation"
                    : kind === "schedule"
                      ? "Task template — rendered at every scheduled firing"
                      : "Task template — rendered for every matching PR event"}
                {mode === "automation" && kind === "api" && allowTask && (
                  <span className="optional-label"> optional — callers may send their own task</span>
                )}
              </span>
              <textarea
                className="inp run-task-input"
                value={task}
                onChange={(event) => setTask(event.target.value)}
                placeholder={
                  mode === "once"
                    ? "Review the latest changes, identify regressions, and prepare a safe patch…"
                    : kind === "schedule"
                      ? "Sweep the queue as of {{fire_time}} and file a summary…"
                      : kind === "event"
                        ? "Review {{repository}} PR #{{pr_number}}: {{pr_title}}…"
                        : "Investigate {{ticket}} and report the root cause…"
                }
              />
              {mode === "automation" && <TemplateChips kind={kind} template={task} />}
              {mode === "automation" && <span className="field-hint">{templateHint}</span>}
            </label>
          </ComposerSection>
        )}

        <ComposerSection
          index={agentOnly ? 1 : 2}
          title={agentOnly ? "Define the new agent" : agents.length === 0 && !agentsLoading ? "Create the first agent" : "Agent"}
          hint={
            agentOnly
              ? "The agent owns the reusable runtime, model, and identity. Each run supplies its own task."
              : "The agent owns the reusable runtime, model, and identity. The task above stays per-run."
          }
        >
          <>
            {!agentOnly && (
              <div className="choice-cards" aria-label="Agent source">
                <button
                  type="button"
                  className={agentChoice === "existing" ? "selected" : ""}
                  disabled={agents.length === 0}
                  onClick={() =>
                    requestExistingAgent(selectedAgentName || agents[0]?.name || "")
                  }
                >
                  <strong>Use an existing agent</strong>
                  <span>{agents.length > 0 ? `${agents.length} available` : "None created yet"}</span>
                </button>
                <button type="button" className={agentChoice === "new" ? "selected" : ""} onClick={requestNewAgent}>
                  <strong>Create a new agent</strong>
                  <span>Define it without leaving this run</span>
                </button>
              </div>
            )}

            {pendingAgentSwitch && (
              <div className="context-switch-confirm" role="alert">
                <span>
                  <strong>Switch to {pendingAgentSwitch.choice === "existing" ? pendingAgentSwitch.name : "a new agent"}?</strong>
                  <small>
                    Unsaved agent configuration will be replaced. The run task and trigger draft stay saved.
                  </small>
                </span>
                <span className="discard-actions">
                  <button
                    className="btn sm ghost"
                    type="button"
                    onClick={() => setPendingAgentSwitch(null)}
                  >
                    Keep current
                  </button>
                  <button className="btn sm danger" type="button" onClick={confirmAgentSwitch}>
                    Switch
                  </button>
                </span>
              </div>
            )}

            {agentChoice === "existing" ? (
              <div className="field">
                <span className="lab">Agent</span>
                <div className="opt-grid">
                  {agents.map((candidate) => (
                    <button
                      key={candidate.id}
                      type="button"
                      className={`opt ${selectedAgentName === candidate.name ? "on" : ""}`}
                      onClick={() => requestExistingAgent(candidate.name)}
                    >
                      <span className="t">
                        {candidate.name}
                        {selectedAgentName === candidate.name && (
                          <span className="selected-label">Selected</span>
                        )}
                      </span>
                    </button>
                  ))}
                </div>
                <span className="field-hint">Editing this agent saves a new version for future runs. Active runs keep their current version.</span>
              </div>
            ) : (
              <div className="agent-creator-grid">
                <label className="field">
                  <span className="lab">Name</span>
                  <input
                    className="inp mono"
                    value={newAgentName}
                    onChange={(event) => setNewAgentName(event.target.value)}
                    placeholder="release-reviewer"
                  />
                </label>
                <label className="field">
                  <span className="lab">Description <span className="optional-label">optional</span></span>
                  <input className="inp" value={description} onChange={(event) => setDescription(event.target.value)} placeholder="Reviews changes and prepares a concise release report" />
                </label>
              </div>
            )}

            <details
              className="advanced-config"
              open={agentChoice === "new" || revisionTouched || !!harnessesError ||
                harnesses.some((item) => item.id === harness && !item.available)}
            >
              <summary>
                {agentChoice === "new" ? "Runtime and instructions" : "Edit saved agent settings"}
                {agentChoice === "existing" && !revisionLoading && model && ` · ${model}`}
              </summary>
              <div className="advanced-config-body">
                {harnessesLoading || revisionLoading ? (
                  <div className="catalog-state"><strong>Loading runtime catalog…</strong><span>Fetching supported harnesses and models from the control plane.</span></div>
                ) : harnessesError ? (
                  <div className="catalog-state error-state">
                    <div><strong>Runtime catalog did not load.</strong><span>{harnessesError}</span></div>
                    <button className="btn" type="button" onClick={reloadHarnesses}>Retry</button>
                  </div>
                ) : (
                  <>
                    <div className="agent-creator-section">
                      <span className="lab">Runtime</span>
                      <HarnessPicker
                        harnesses={harnesses}
                        value={harness}
                        onChange={(nextHarness) => {
                          setHarness(nextHarness);
                          if (agentChoice === "new" && policyName === defaultPolicyFor(harnesses, harness)) {
                            setPolicyName(defaultPolicyFor(harnesses, nextHarness));
                          }
                          setModel(defaultModelFor(harnesses, nextHarness));
                          setReasoningEffort("");
                          touchRevision();
                        }}
                      />
                    </div>
                    <div className="agent-creator-section">
                      <span className="lab">Model</span>
                      <div className="opt-grid compact-options">
                        {modelsFor(harnesses, harness).map((candidate) => (
                          <button
                            key={candidate.id}
                            type="button"
                            className={`opt ${model === candidate.id ? "on" : ""}`}
                            onClick={() => {
                              if (model !== candidate.id) setReasoningEffort("");
                              setModel(candidate.id);
                              touchRevision();
                            }}
                          >
                            <span className="t">{candidate.display_name}{model === candidate.id && <span className="selected-label">Selected</span>}</span>
                            <span className="id">{candidate.id}</span>
                            <span className="d">{candidate.hint}</span>
                          </button>
                        ))}
                      </div>
                    </div>
                    <EffortPicker harnesses={harnesses} harness={harness} model={model} value={reasoningEffort}
                      onChange={level => { setReasoningEffort(level); touchRevision(); }} disabled={busy} />
                  </>
                )}
                {searchOnly ? <p className="note">The task goes to Perplexity as a search query. This revision has no system instructions. Choose the web-search policy or another policy that permits WebSearch.</p> : <label className="field">
                  <span className="lab">System instructions <span className="optional-label">optional</span></span>
                  <textarea
                    className="inp mono agent-instructions"
                    value={systemPrompt}
                    onChange={(event) => {
                      setSystemPrompt(event.target.value);
                      touchRevision();
                    }}
                    placeholder="You are a careful reviewer. Prefer minimal changes and explain consequential decisions."
                  />
                </label>}
              </div>
            </details>
            {agentChoice === "new" && (
              <label className="field">
                <span className="lab">Rules</span>
                {policiesError ? (
                  <span className="err">{policiesError}</span>
                ) : (
                  <select
                    className="inp"
                    value={policyName}
                    onChange={(event) => setPolicyName(event.target.value)}
                  >
                    {policies.map((candidate) => (
                      <option key={candidate.id} value={candidate.name}>
                        {candidate.name} · v{candidate.version}
                      </option>
                    ))}
                    {!policies.some((candidate) => candidate.name === policyName) && (
                      <option value={policyName}>{policyName}</option>
                    )}
                  </select>
                )}
                <span className="field-hint">
                  What this agent may do on its own, and what must ask first.{" "}
                  <Link href="/app/governance">Manage the rules in Governance.</Link>
                </span>
              </label>
            )}
          </>
        </ComposerSection>

        <ComposerSection
          index={agentOnly ? 2 : 3}
          title="Workspace and tools"
          hint="Pick what the agent can see and which apps it may use. Adding a tool does not mean it runs freely — every action is still checked against your policy."
        >
          <>
            {!agentOnly && agentChoice === "existing" && !revisionTouched && !customizeSetup ? (
              // The common case — run an existing agent as it is. One glance,
              // zero decisions; everything stays one click away.
              <div className="rc-quick-setup">
                <div className="rc-quick-setup-copy">
                  <strong>{workspaceSummary(workspace)}</strong>
                  <span>
                    {pins.length + requirements.length === 0
                      ? "no apps attached"
                      : `${pins.length + requirements.length} app${
                          pins.length + requirements.length === 1 ? "" : "s"
                        } attached`}
                    {" · "}
                    {selectedAgentName || "this agent"}&apos;s saved setup
                  </span>
                </div>
                <button
                  className="btn ghost sm"
                  type="button"
                  onClick={() => setCustomizeSetup(true)}
                >
                  Customize
                </button>
              </div>
            ) : (
              <>
            {agentChoice === "existing" && (
              <div className="revision-note">
                <strong>Revision-safe change</strong>
                <span>Changing anything here saves a new version of {selectedAgentName} before this run starts.</span>
              </div>
            )}
            <WorkspacePicker
              draft={workspace}
              onChange={(nextWorkspace) => {
                setWorkspace(nextWorkspace);
                touchRevision();
              }}
            />
            {/*
              ONE grid for both tool classes (§8.3): sandbox bundle pins and
              brokered connection requirements. AppPicker routes each card to
              the right object internally — the split is the system's anatomy,
              not the user's. Full-control editors live on the agent page.
            */}
            <AppPicker
              pins={pins}
              requirements={requirements}
              refreshKey={capabilityRefresh}
              onAddServer={() => setAddingMcp(true)}
              onPinsChange={(nextPins) => {
                setPins(nextPins);
                touchRevision();
              }}
              onRequirementsChange={(nextRequirements) => {
                setRequirements(nextRequirements);
                touchRevision();
              }}
            />
            {mode === "once" && requirements.length > 0 && (
              <div className="field">
                <span className="lab">Which account each app uses</span>
                <span className="field-hint">
                  This agent uses apps that need an account. Leave one on “Choose automatically” and
                  we pick the right account when it runs, or choose a specific one.
                </span>
                {bindingConnectionsError && (
                  <div className="catalog-state error-state" role="status">
                    <div>
                      <strong>Specific binding choices are unavailable.</strong>
                      <span>
                        Automatic server-side resolution still works. {bindingConnectionsError}
                      </span>
                    </div>
                    <button
                      className="btn"
                      type="button"
                      onClick={() => setConnectionRefresh((current) => current + 1)}
                    >
                      Retry choices
                    </button>
                  </div>
                )}
                <div className="opt-list">
                  {requirements.map((req) => {
                    const pinned = req.organization_connection_id;
                    const matches = bindableConnections.filter(
                      (c) =>
                        c.status === "active" &&
                        isToolConnection(c) &&
                        (!pinned || c.id === pinned) &&
                        connectionMatchesConnector(c, req.connector.url)
                    );
                    return (
                      <div key={req.slot} className="rc-binding-row">
                        <div className="chips" style={{ alignItems: "center" }}>
                          <span className="chip mono">{req.slot}</span>
                          <span className="faint" style={{ fontSize: 11.5 }}>
                            {req.connector.slug ? `${req.connector.slug} · ` : ""}
                            {req.connector.url}
                          </span>
                          <span className="badge">
                            {req.binding_mode === "organization" ? "organization" : "invoking user"}
                          </span>
                        </div>
                        <div className="faint" style={{ fontSize: 11 }}>
                          requires: {req.required_tools.join(", ")}
                        </div>
                        <select
                          className="inp"
                          disabled={!!pinned}
                          value={pinned ?? bindings[req.slot] ?? ""}
                          onChange={(event) =>
                            setBindings((current) => ({ ...current, [req.slot]: event.target.value }))
                          }
                        >
                          {pinned ? (
                            <option value={pinned}>{matches[0]?.display_name ?? "Configured organization connection"}</option>
                          ) : (
                            <option value="">Choose automatically</option>
                          )}
                          {matches.map((c) => {
                            if (pinned) return null;
                            const badge = ownerBadge(c, me?.user_id);
                            const suffix = badge ? ` (${badge.label}${badge.yours ? " · yours" : ""})` : "";
                            return (
                              <option key={c.id} value={c.id}>
                                {c.display_name}
                                {suffix}
                              </option>
                            );
                          })}
                        </select>
                        {matches.length === 0 && (
                          <span className="faint" style={{ fontSize: 11 }}>
                            {pinned ? "The configured connection is unavailable." : "No matching connection in your account list."}
                          </span>
                        )}
                      </div>
                    );
                  })}
                </div>
              </div>
            )}
              </>
            )}
          </>
        </ComposerSection>

        {!agentOnly && (
          <ComposerSection
            index={4}
            title="Policy"
            hint="How much freedom this run gets. Every action is logged either way."
          >
            <>
              {/*
                Three outcome-named presets over the two raw axes (rules ×
                approvals). Each card states its mechanics in the footer and
                says UP FRONT when picking it would update the agent's rules —
                a run-level click must never silently edit the agent. The raw
                axes stay available below ("choose separately"), and a state
                no preset matches auto-reveals them as Custom.
              */}
              <div className="opt-grid">
                {(() => {
                  const fallbackWord =
                    governedTarget?.autonomy_summary?.default_fallback === "allow"
                      ? "allowed automatically"
                      : "declined automatically";
                  const autopilotBlocked =
                    (governedTarget !== null && !governedTarget.autonomy_summary?.permitted) ||
                    (rulesAreUnrestricted && !governedFallback);
                  const askBlocked = rulesAreUnrestricted && !governedFallback;
                  const freeBlocked = !unrestrictedPolicy;
                  const ruleNote = (preset: "autopilot" | "ask" | "free") => {
                    const target = presetChangesRules(preset);
                    return target ? (
                      <>
                        {" "}
                        Updates {selectedAgentName || "the agent"}&apos;s rules to “{target}”.
                      </>
                    ) : null;
                  };
                  // A preset that edits the agent must say so where it is
                  // chosen, not only in the sentence underneath.
                  // Neutral on purpose: it labels what an option would do. The
                  // amber banner below carries the alarm for what is actually
                  // selected, and three shouting cards would just be noise.
                  const ruleBadge = (preset: "autopilot" | "ask" | "free") =>
                    presetChangesRules(preset) ? (
                      <span className="badge preset-rule-badge">changes agent rules</span>
                    ) : null;
                  return (
                    <>
                      <button
                        type="button"
                        className={`opt ${activePreset === "autopilot" ? "on" : ""} ${autopilotBlocked ? "off" : ""}`}
                        onClick={() => !autopilotBlocked && applyPreset("autopilot")}
                        disabled={autopilotBlocked}
                        aria-pressed={activePreset === "autopilot"}
                      >
                        <span className="t">
                          Autopilot, reviewed
                          {activePreset === "autopilot" && (
                            <span className="selected-label">Selected</span>
                          )}
                        </span>
                        {ruleBadge("autopilot")}
                        <div className="d">
                          {governedTarget !== null && !governedTarget.autonomy_summary?.permitted
                            ? `The ${governedTarget.name} policy requires human approval.`
                            : (
                              <>
                                Runs start to finish in an isolated copy. Anything the rules flag
                                is {fallbackWord}. You review the result.
                                {ruleNote("autopilot")}
                              </>
                            )}
                        </div>
                        <div className="id">
                          {governedTarget?.name ?? "current"} rules · runs on its own
                        </div>
                      </button>
                      <button
                        type="button"
                        className={`opt ${activePreset === "ask" ? "on" : ""} ${askBlocked ? "off" : ""}`}
                        onClick={() => !askBlocked && applyPreset("ask")}
                        disabled={askBlocked}
                        aria-pressed={activePreset === "ask"}
                      >
                        <span className="t">
                          Ask me as it works
                          {activePreset === "ask" && <span className="selected-label">Selected</span>}
                        </span>
                        {ruleBadge("ask")}
                        <div className="d">
                          Pauses when the policy requires a decision. Review requests in Approvals.
                          {ruleNote("ask")}
                        </div>
                        <div className="id">
                          {governedTarget?.name ?? "current"} rules · waits for you
                        </div>
                      </button>
                      <button
                        type="button"
                        className={`opt ${activePreset === "free" ? "on" : ""} ${freeBlocked ? "off" : ""}`}
                        onClick={() => !freeBlocked && applyPreset("free")}
                        disabled={freeBlocked}
                        aria-pressed={activePreset === "free"}
                      >
                        <span className="t">
                          Unrestricted
                          {activePreset === "free" && <span className="selected-label">Selected</span>}
                        </span>
                        {ruleBadge("free")}
                        <div className="d">
                          {freeBlocked
                            ? "This workspace has no unrestricted policy."
                            : (
                              <>
                                Uses the unrestricted policy without asking for approval. Sandbox and budget limits still apply.
                                {ruleNote("free")}
                              </>
                            )}
                        </div>
                        <div className="id">unrestricted rules · runs on its own</div>
                      </button>
                    </>
                  );
                })()}
              </div>
              {/* Starting a run can also APPEND a revision to the agent,
                  changing its rules for every future run. That is a large
                  consequence for a launch-time click, and it used to be a
                  clause inside a card's body copy. */}
              {agentChoice === "existing" && revisionTouched && policyOverride && (
                <div className="note" role="status">
                  This also updates <b>{selectedAgentName || "the agent"}</b>&apos;s rules to{" "}
                  <b>{policyOverride}</b> — a new revision, which applies to future runs of this
                  agent. This run is unaffected either way.
                </div>
              )}

              {/* The raw axes live behind one disclosure so three presets are
                  the whole decision by default. A selection no preset matches
                  is Custom, and must stay open — those controls are the only
                  explanation of what is currently selected. */}
              <details className="advanced-config" open={activePreset === null || customGuardrails}>
                <summary
                  onClick={(event) => {
                    event.preventDefault();
                    if (activePreset === null) return;
                    setCustomGuardrails((current) => !current);
                  }}
                >
                  Advanced: rules and approvals
                </summary>
                {activePreset === null && (
                  <span className="helper" style={{ margin: 0 }}>
                    These settings don&apos;t match a preset — shown in full below.
                  </span>
                )}
              {/*
                One explicit either/or instead of a flip-toggle whose label
                changed under the cursor. The rules (policy) are NAMED here so
                the relationship is visible, and the autonomous card says
                CONCRETELY what happens to ask-first actions — read from the
                server-computed autonomy_summary, never derived in the browser.
              */}
              {governingPolicy && (
                <span className="helper" style={{ margin: 0 }}>
                  This {mode === "once" ? "run" : "automation"} follows the{" "}
                  <Link href={`/governance/${governingPolicy.name}`} className="link">
                    {governingPolicy.name}
                  </Link>{" "}
                  rules{agentChoice === "new" ? " — chosen in the agent definition above" : ""}.
                </span>
              )}
              <div className="opt-grid">
                <button
                  type="button"
                  className={`opt ${!autonomous ? "on" : ""}`}
                  onClick={() => setAutonomous(false)}
                  aria-pressed={!autonomous}
                >
                  <span className="t">
                    Wait for me
                    {!autonomous && <span className="selected-label">Selected</span>}
                  </span>
                  <div className="d">
                    When a tool requires approval, decide in Approvals or on the run page.
                  </div>
                </button>
                <button
                  type="button"
                  className={`opt ${autonomous ? "on" : ""} ${autonomyForbidden ? "off" : ""}`}
                  onClick={() => !autonomyForbidden && setAutonomous(true)}
                  aria-pressed={autonomous}
                  disabled={autonomyForbidden}
                >
                  <span className="t">
                    Run on its own
                    {autonomous && <span className="selected-label">Selected</span>}
                  </span>
                  <div className="d">
                    {autonomyForbidden
                      ? `The ${governingPolicy?.name ?? "current"} rules don't allow this — a person must be available to approve.`
                      : `Never pauses. Anything that would ask first is automatically ${
                          governingPolicy?.autonomy_summary?.default_fallback === "allow"
                            ? "allowed"
                            : "declined"
                        }${
                          (governingPolicy?.autonomy_summary?.allow_overrides ?? 0) +
                            (governingPolicy?.autonomy_summary?.deny_overrides ?? 0) >
                          0
                            ? " (the rules make a few per-tool exceptions)"
                            : ""
                        }, and every action is logged.`}
                  </div>
                </button>
              </div>
              </details>
              {mode === "automation" && !autonomous && (
                <span className="field-hint">
                  Automations can fire while you&apos;re away — requests appear in Approvals and are
                  declined if the time limit passes.
                </span>
              )}

              {mode === "automation" && (
                <details className="advanced-config">
                  <summary>Advanced automation controls</summary>
                  <div className="advanced-config-body">
                    <label className="check"><input type="checkbox" checked={allowTask} onChange={(event) => setAllowTask(event.target.checked)} />Allow the caller to override the task</label>
                    <label className="check"><input type="checkbox" checked={allowWorkspace} onChange={(event) => setAllowWorkspace(event.target.checked)} />Allow a narrower workspace override within this automation&apos;s authority</label>
                    <label className="field">
                      <span className="lab">When another run is already active</span>
                      <select className="inp" value={concurrency} onChange={(event) => setConcurrency(event.target.value)}>
                        <option value="allow">Allow runs to overlap</option>
                        <option value="skip_if_running">Skip and record the invocation</option>
                        <option value="replace">Cancel the active run and start the new one</option>
                      </select>
                    </label>
                    <label className="field">
                      <span className="lab">Limit tools for this run <span className="optional-label">optional</span></span>
                      <input className="inp mono" value={capabilityKeepList} onChange={(event) => setCapabilityKeepList(event.target.value)} placeholder="Leave empty to keep all of them" />
                      <span className="field-hint">Comma-separated names. This can only take tools away, never add them.</span>
                    </label>
                    <label className="field">
                      <span className="lab">Signed callback URL <span className="optional-label">optional</span></span>
                      <input className="inp" value={callbackUrl} onChange={(event) => setCallbackUrl(event.target.value)} placeholder="https://your-service.example/fluidbox/callback" />
                    </label>
                  </div>
                </details>
              )}
            </>
          </ComposerSection>
        )}

        {/* ONE network section, because a given run has only one question to
            answer. Creating an agent (either path) DECLARES; running an
            existing one may only NARROW what that agent already declared.
            Gating the declaration editor on `agentOnly` meant the inline
            new-agent path created the agent offline and then told the operator
            to "add a declaration on the agent" — which that flow cannot do. */}
        {(agentChoice === "new" || (!agentOnly && mode === "once")) && (
          <ComposerSection
            index={agentOnly ? 3 : 5}
            title="Network access"
            hint={
              agentChoice === "new"
                ? "Where sandboxes running this agent may reach."
                : "Where this run may reach."
            }
          >
            {agentChoice === "new" ? (
              <>
                <p className="helper" style={{ marginBottom: 6 }}>
                  This is the agent&rsquo;s <strong>declaration</strong>. The governing policy caps
                  it, and a single run may narrow it further — never widen it. Left at Offline, the
                  agent has no egress at all.
                </p>
                <NetworkRequestEditor value={agentNetwork} onChange={setAgentNetwork} />
              </>
            ) : !declaredNetwork || declaredNetwork.mode === "offline" ? (
              <p className="helper">
                The agent requests no sandbox network grant. Connected tools are governed separately.
              </p>
            ) : (
              <>
                <label className="field">
                  <input
                    type="radio"
                    name="run-network-access"
                    checked={!offlineOnly}
                    onChange={() => setOfflineOnly(false)}
                  />
                  <span>Inherit from agent · {MODE_LABEL[declaredNetwork.mode]}</span>
                </label>
                <label className="field">
                  <input
                    type="radio"
                    name="run-network-access"
                    checked={offlineOnly}
                    onChange={() => setOfflineOnly(true)}
                  />
                  <span>Offline only (this run)</span>
                </label>
                <p className="helper">
                  A run may narrow what the agent declared, never widen it.
                </p>
              </>
            )}
          </ComposerSection>
        )}
        </div>

        <aside className="rc-spec" aria-label="Configuration summary">
          <div className="rc-spec-inner">
            <div className="rc-spec-head">
              <span className="section-kicker">{agentOnly ? "Summary" : "Locked in at launch"}</span>
              <p>{agentOnly ? "This is version 1. Editing it later creates a new version." : "Settled before the agent starts. A running agent keeps exactly these settings."}</p>
            </div>

            {!agentOnly && (
              <SpecRow
                label="Trigger"
                value={mode === "once" ? "Run once" : kindLabel}
                sub={
                  mode === "once"
                    ? "a fresh sandbox, started now"
                    : kind === "schedule"
                      ? `${cron.trim() ? describeSchedule(parseCron(cron), timezone) : "not set yet"} · missed → ${missedPolicy === "skip" ? "skip" : "catch up"}`
                      : kind === "event"
                        ? `${connections.find((c) => c.id === connection)?.display_name ?? "no connection"} · ${repositories.trim() || "all repositories"}`
                        : "invoked with a scoped trigger token"
                }
                pending={mode === "automation" && !automationName.trim()}
              />
            )}
            {!agentOnly && mode === "automation" && (
              <SpecRow label="Name" value={automationName.trim() || "unnamed"} pending={!automationName.trim()} />
            )}
            {!agentOnly && (
              <SpecRow
                label="Task"
                value={task.trim() || (mode === "once" ? "not described yet" : "supplied per invocation")}
                pending={mode === "once" && !task.trim()}
                clamp
              />
            )}

            <SpecRow
              label="Agent"
              value={agentDisplayName || "not chosen"}
              sub={`${harness} · ${model}`}
              pending={!agentDisplayName}
            />
            <SpecRow
              label="Workspace"
              value={workspaceSummary(workspace)}
              sub={`${pins.length + requirements.length} tool${pins.length + requirements.length === 1 ? "" : "s"} added`}
            />
            <SpecRow
              label="Rules"
              value={governingPolicy ? `${governingPolicy.name} · v${governingPolicy.version}` : agentChoice === "new" ? policyName : "resolving…"}
              sub={
                policyOverride !== null
                  ? `will update ${selectedAgentName || "the agent"}'s rules`
                  : autonomyForbidden
                    ? "someone must be available to approve"
                    : `${governingPolicy?.agents_using ?? 0} agent${(governingPolicy?.agents_using ?? 0) === 1 ? "" : "s"} follow${(governingPolicy?.agents_using ?? 0) === 1 ? "s" : ""} these rules`
              }
            />

            {requirements.length > 0 && (
              <div className="rc-row">
                <span className="rc-row-label">Connections</span>
                {requirements.map((req) => (
                  <span key={req.slot} className="rc-row-binding">
                    <span className="mono">{req.slot}</span>
                    <span className="faint"> → {mode === "once" ? bindingLabel(req.slot) : req.binding_mode === "organization" ? "organization" : "invoking user"}</span>
                  </span>
                ))}
              </div>
            )}

            {!agentOnly && (
              <SpecRow
                label="Policy"
                value={
                  activePreset === "free"
                    ? "Unrestricted"
                    : activePreset === "autopilot"
                      ? "Autopilot, reviewed"
                      : activePreset === "ask"
                        ? "Ask me as it works"
                        : "Custom"
                }
                sub={
                  autonomous
                    ? `ask-first actions auto-${
                        governingPolicy?.autonomy_summary?.default_fallback === "allow"
                          ? "allowed"
                          : "declined"
                      }`
                    : "ask-first actions pause for you"
                }
              />
            )}

            {!agentOnly && mode === "automation" && kind === "api" && !blockingIssue && (
              <ApiPreview task={task} allowTask={allowTask} />
            )}

            {agentChoice === "existing" && revisionTouched && (
              <p className="rc-note">
                One new revision will be appended to {selectedAgentName}. Active runs keep the
                revision they started with.
              </p>
            )}

            {grantWarning && <p className="rc-note">This deployment can’t enforce the agent’s network grant. Review network settings before starting a run.</p>}
            {err && <div role="alert" className="err rc-error">{err}</div>}

            <button
              className="btn primary rc-submit"
              type="button"
              onClick={submit}
              disabled={busy || !!blockingIssue}
            >
              {busy ? "Saving…" : agentChoice === "existing" && revisionTouched
                ? mode === "once" ? "Save new agent version and run" : "Save new agent version and automation"
                : finalAction}
            </button>
            {draftKey && hasDraft && !busy && (
              <p className="rc-draft-note">Draft saved in this tab. Closing this panel will not lose it.</p>
            )}
            {blockingIssue && !busy && <p className="rc-blocker">{blockingIssue}</p>}
            {openExisting}
          </div>
        </aside>
      </div>
      )}
    </ModalShell>
  );
}
