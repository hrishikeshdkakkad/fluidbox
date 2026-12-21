import type { BundleRef, ConnectionRequirement, NetworkRequest } from "./api";
import { emptyDraft, type WorkspaceDraft } from "../components/WorkspacePicker";
import { DEFAULT_CRON, localTimezone } from "../components/ScheduleBuilder";

import type { ComposerUrl } from "./composer-url";
import { OFFLINE_REQUEST } from "./network";

export type RunMode = "once" | "automation";
export type TriggerKind = "api" | "schedule" | "event";
export type AgentChoice = "existing" | "new";
export type PendingAgentSwitch =
  | { choice: "existing"; name: string }
  | { choice: "new" };

export interface RunComposerDraft {
  version: 1;
  mode: RunMode;
  task: string;
  autonomous: boolean;
  agentChoice: AgentChoice;
  selectedAgentName: string;
  revisionTouched: boolean;
  baseRev?: number;
  baseSystemPrompt?: string;
  newAgentName: string;
  description: string;
  harness: string;
  model: string;
  reasoningEffort?: string;
  systemPrompt: string;
  /** New-agent policy attachment (spec A); absent in pre-attachment drafts. */
  policyName?: string;
  /** Guardrail-preset rules switch for an EXISTING agent (rides the appended
   *  revision as `policy`); null/absent = keep the agent's own rules. */
  policyOverride?: string | null;
  workspace: WorkspaceDraft;
  pins: BundleRef[];
  requirements: ConnectionRequirement[];
  bindings: Record<string, string>;
  kind: TriggerKind;
  automationName: string;
  allowTask: boolean;
  allowWorkspace: boolean;
  callbackUrl: string;
  concurrency: string;
  cron: string;
  timezone: string;
  missedPolicy: string;
  connection: string;
  repositories: string;
  evOpened: boolean;
  evReopened: boolean;
  evSync: boolean;
  pubComment: boolean;
  pubCheck: boolean;
  capabilityKeepList: string;
  /** The per-run "offline only" narrowing; optional so pre-narrowing drafts
   *  still validate (no `version` bump, no validator requirement). */
  offlineOnly?: boolean;
  /** The new agent's declared egress. Optional for the same reason as
   *  `offlineOnly`: drafts stored before this field must still validate. */
  agentNetwork?: NetworkRequest;
}

export function isRunComposerDraft(value: unknown): value is RunComposerDraft {
  if (!value || typeof value !== "object") return false;
  const draft = value as Partial<RunComposerDraft>;
  return (
    draft.version === 1 &&
    (draft.mode === "once" || draft.mode === "automation") &&
    (draft.agentChoice === "existing" || draft.agentChoice === "new") &&
    typeof draft.task === "string" &&
    !!draft.workspace &&
    typeof draft.workspace === "object" &&
    Array.isArray(draft.pins) &&
    Array.isArray(draft.requirements)
  );
}

// Loading an existing revision does not count as editing its definition.
export function hasAgentDraft(draft: RunComposerDraft): boolean {
  return draft.agentChoice === "new"
      ? draft.newAgentName.trim().length > 0 ||
        draft.description.trim().length > 0 ||
        draft.harness !== "claude-agent-sdk" ||
        draft.model !== "claude-haiku-4-5" || !!draft.reasoningEffort ||
        draft.systemPrompt.trim().length > 0 ||
        draft.workspace.mode !== "scratch" ||
        draft.pins.length > 0 ||
        draft.requirements.length > 0
      : draft.revisionTouched;
}

export function hasComposerDraft(draft: RunComposerDraft, initialMode: RunMode): boolean {
  return (
    draft.mode !== initialMode ||
    draft.task.trim().length > 0 ||
    draft.autonomous ||
    hasAgentDraft(draft) ||
    draft.automationName.trim().length > 0 ||
    draft.kind !== (initialMode === "automation" ? "schedule" : "api") ||
    draft.allowTask ||
    draft.allowWorkspace ||
    draft.callbackUrl.trim().length > 0 ||
    draft.concurrency !== "allow" ||
    draft.cron !== DEFAULT_CRON ||
    draft.missedPolicy !== "skip" ||
    draft.repositories.trim().length > 0 ||
    !draft.evOpened ||
    !draft.evReopened ||
    draft.evSync ||
    !draft.pubComment ||
    draft.pubCheck ||
    draft.offlineOnly ||
    (draft.agentNetwork?.mode ?? "offline") !== "offline" ||
    draft.capabilityKeepList.trim().length > 0
  );
}

/** Restore the matching form before rendering, then apply explicit URL selections. */
export function seedRunComposer(
  options: {
    mode: RunMode;
    agentOnly: boolean;
    agent?: string;
    task?: string;
  },
  saved: unknown,
  url: Partial<ComposerUrl>,
) {
  const defaults: RunComposerDraft = {
    version: 1,
    mode: options.mode,
    task: options.task ?? "",
    autonomous: false,
    agentChoice: options.agentOnly ? "new" : "existing",
    selectedAgentName: options.agent ?? "",
    revisionTouched: false,
    newAgentName: "",
    description: "",
    harness: "claude-agent-sdk",
    model: "claude-haiku-4-5",
    systemPrompt: "",
    policyName: "default",
    policyOverride: null,
    workspace: emptyDraft("scratch"),
    pins: [],
    requirements: [],
    bindings: {},
    kind: options.mode === "automation" ? "schedule" : "api",
    automationName: "",
    allowTask: false,
    allowWorkspace: false,
    callbackUrl: "",
    concurrency: "allow",
    cron: DEFAULT_CRON,
    timezone: localTimezone(),
    missedPolicy: "skip",
    connection: "",
    repositories: "",
    evOpened: true,
    evReopened: true,
    evSync: false,
    pubComment: true,
    pubCheck: false,
    capabilityKeepList: "",
    offlineOnly: false,
    agentNetwork: OFFLINE_REQUEST,
  };
  const candidate = isRunComposerDraft(saved) ? saved : null;
  const mismatchedAgent = candidate !== null && !options.agentOnly && !!url.agent &&
    (candidate.agentChoice !== "existing" || candidate.selectedAgentName !== url.agent);
  const initial = { ...defaults, ...(mismatchedAgent && !candidate?.revisionTouched ? null : candidate) };
  const pendingSwitch: PendingAgentSwitch | null = url.agent && mismatchedAgent && initial.revisionTouched
    ? { choice: "existing", name: url.agent }
    : null;
  if (url.mode) initial.mode = url.mode;
  if (pendingSwitch) return { initial, pendingSwitch };

  if (url.agentChoice && !options.agentOnly) initial.agentChoice = url.agentChoice;
  if (url.agent) initial.selectedAgentName = url.agent;
  if ((url.harness && url.harness !== initial.harness) || (url.model && url.model !== initial.model)) {
    initial.reasoningEffort = "";
  }
  if (url.harness) initial.harness = url.harness;
  if (url.model) initial.model = url.model;
  if (url.policy) initial.policyName = url.policy;
  if (url.approvals) initial.autonomous = url.approvals === "auto";
  if (url.trigger) initial.kind = url.trigger;
  if (url.workspace) initial.workspace = { ...initial.workspace, mode: url.workspace };
  return { initial, pendingSwitch };
}
