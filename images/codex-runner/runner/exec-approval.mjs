// An execpolicy amendment is an optional alternative offered by the app
// server. A request can still go through FluidBox when Codex explicitly
// offers a one-shot accept. Never entertain network amendments.
export function canGateExec(params) {
  if (params.proposedNetworkPolicyAmendments != null) return false;
  if (params.proposedExecpolicyAmendment == null) return true;
  return Array.isArray(params.availableDecisions) && params.availableDecisions.includes("accept");
}

export function oneShotApproval(verdict, availableDecisions) {
  if (verdict?.decision !== "allow") return { decision: "decline" };
  if (Array.isArray(availableDecisions) && !availableDecisions.includes("accept")) {
    return { decision: "decline" };
  }
  return { decision: "accept" };
}
