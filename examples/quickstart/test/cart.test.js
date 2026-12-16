const test = require("node:test");
const assert = require("node:assert/strict");
const { cartTotal, applyDiscount } = require("../src/cart.js");

test("an empty cart totals zero", () => {
  assert.equal(cartTotal([]), 0);
});

test("the total counts every unit of every item", () => {
  const items = [
    { name: "notebook", price: 450, quantity: 2 },
    { name: "pen", price: 120, quantity: 3 },
  ];
  assert.equal(cartTotal(items), 1260);
});

test("a 10% discount on 1260 is 1134", () => {
  assert.equal(applyDiscount(1260, 10), 1134);
});
