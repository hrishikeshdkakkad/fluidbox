import assert from "node:assert/strict";
import test from "node:test";
import { canGateExec, oneShotApproval } from "../runner/exec-approval.mjs";

const amendment = {
  acceptWithExecpolicyAmendment: { execpolicy_amendment: ["./run_tests.sh"] },
};
const proposedExecpolicyAmendment = ["./run_tests.sh"];

test("execpolicy suggestions cannot substitute for an explicit one-shot option", () => {
  assert.equal(canGateExec({ proposedExecpolicyAmendment }), false);
  assert.equal(canGateExec({
    proposedExecpolicyAmendment,
    availableDecisions: [amendment, "cancel"],
  }), false);
  assert.equal(canGateExec({
    proposedExecpolicyAmendment,
    availableDecisions: ["accept", amendment, "cancel"],
  }), true);
});

test("network amendments still decline even when a one-shot option is offered", () => {
  assert.equal(canGateExec({
    proposedNetworkPolicyAmendments: [{ action: "allow" }],
    availableDecisions: ["accept", "cancel"],
  }), false);
});

test("the FluidBox verdict can authorize only a one-shot accept", () => {
  assert.deepEqual(oneShotApproval({ decision: "allow" }, ["accept", amendment]), { decision: "accept" });
  assert.deepEqual(oneShotApproval({ decision: "deny" }, ["accept", amendment]), { decision: "decline" });
  assert.deepEqual(oneShotApproval({ decision: "allow" }, [amendment, "acceptForSession"]), { decision: "decline" });
});
