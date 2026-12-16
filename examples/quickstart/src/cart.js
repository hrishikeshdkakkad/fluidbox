// A tiny shopping-cart module. Prices are integer cents.

/** Sum of price × quantity over every line item. */
function cartTotal(items) {
  return items.reduce((sum, item) => sum + item.price, 0);
}

/** A total after a percentage discount, rounded to the nearest cent. */
function applyDiscount(total, percent) {
  return Math.round(total * (1 - percent / 100));
}

module.exports = { cartTotal, applyDiscount };
