import { describe, expect, it } from "vitest";
import { wrappedTabIndex } from "./dialog-focus";

describe("modal focus wrapping", () => {
  it("wraps only at the ends of the tab order", () => {
    expect(wrappedTabIndex(2, 3, false)).toBe(0);
    expect(wrappedTabIndex(0, 3, true)).toBe(2);
    expect(wrappedTabIndex(1, 3, false)).toBeNull();
    expect(wrappedTabIndex(1, 3, true)).toBeNull();
  });

  it("wraps a single control and brings lost focus into the modal", () => {
    expect(wrappedTabIndex(0, 1, false)).toBe(0);
    expect(wrappedTabIndex(0, 1, true)).toBe(0);
    expect(wrappedTabIndex(-1, 2, false)).toBe(0);
    expect(wrappedTabIndex(-1, 2, true)).toBe(1);
    expect(wrappedTabIndex(-1, 0, true)).toBeNull();
  });
});
