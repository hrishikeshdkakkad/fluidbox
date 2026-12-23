import type { ToolRule } from "./api";

type RuleCard = { key: number; rule: ToolRule };

export type RuleCards = {
  rules: ToolRule[];
  cards: RuleCard[];
  nextKey: number;
};

export function reconcileRuleCards(rules: ToolRule[], previous?: RuleCards): RuleCards {
  const reusable = new Map<ToolRule, RuleCard[]>();
  for (const card of previous?.cards ?? []) {
    const matches = reusable.get(card.rule) ?? [];
    matches.push(card);
    reusable.set(card.rule, matches);
  }
  let nextKey = previous?.nextKey ?? 0;
  const cards = rules.map((rule) => reusable.get(rule)?.shift() ?? { key: nextKey++, rule });
  return { rules, cards, nextKey };
}

export function replaceRuleCard(state: RuleCards, index: number, rule: ToolRule): RuleCards {
  const cards = state.cards.map((card, i) => i === index ? { ...card, rule } : card);
  return { ...state, cards, rules: cards.map((card) => card.rule) };
}
