import { describe, expect, it } from "vitest";
import type { ToolRule } from "./api";
import { reconcileRuleCards, replaceRuleCard } from "./policy-rule-cards";

const rule = (name: string): ToolRule => ({ match: [name], action: "approve" });

describe("policy rule card identity", () => {
  it("keeps a card with the same rule while moving it or prepending a matrix rule", () => {
    const first = rule("Read");
    const second = rule("Write");
    const start = reconcileRuleCards([first, second]);
    const reordered = reconcileRuleCards([second, first], start);
    expect(reordered.cards.map((card) => card.key)).toEqual([1, 0]);
    const prepended = reconcileRuleCards([rule("Bash"), second, first], reordered);
    expect(prepended.cards.map((card) => card.key)).toEqual([2, 1, 0]);
    const removed = reconcileRuleCards([first], prepended);
    expect(removed.cards.map((card) => card.key)).toEqual([0]);
  });

  it("preserves identity for a card edit and resets externally replaced cards", () => {
    const state = reconcileRuleCards([rule("Read")]);
    const edit = replaceRuleCard(state, 0, rule("Write"));
    expect(edit.cards[0].key).toBe(state.cards[0].key);
    const replaced = reconcileRuleCards([rule("Write")], edit);
    expect(replaced.cards[0].key).not.toBe(edit.cards[0].key);
  });
});
