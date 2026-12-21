import type { BundleRef, ConnectionRequirement, NetworkRequest } from "./api";
import { requestForWire } from "./network";
import { draftToInput, type WorkspaceDraft } from "../components/WorkspacePicker";

export function agentRevisionInput({
  baseRev,
  harness,
  model,
  reasoningEffort,
  systemPrompt,
  baseSystemPrompt,
  policy,
  workspace,
  pins,
  requirements,
  network,
}: {
  baseRev: number;
  harness: string;
  model: string;
  reasoningEffort?: string;
  systemPrompt: string;
  baseSystemPrompt: string;
  policy?: string;
  workspace: WorkspaceDraft;
  pins: BundleRef[];
  requirements: ConnectionRequirement[];
  network?: NetworkRequest;
}) {
  return {
    base_rev: baseRev,
    harness,
    model,
    ...(reasoningEffort === undefined ? {} : { reasoning_effort: reasoningEffort }),
    // An empty string clears the instructions; an omitted value inherits them.
    ...(systemPrompt === baseSystemPrompt ? {} : { system_prompt: systemPrompt.trim() }),
    ...(policy === undefined ? {} : { policy }),
    default_workspace: draftToInput(workspace),
    capability_bundles: pins.map((pin) => `${pin.name}@${pin.version}`),
    connection_requirements: requirements,
    ...(network ? { network: requestForWire(network) } : {}),
  };
}
