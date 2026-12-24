import { describe, expect, it } from "vitest";
import { signInOffered } from "./site-sign-in";

describe("signInOffered", () => {
  it("is on unless a deployment turns it off", () => {
    expect(signInOffered(undefined)).toBe(true);
    expect(signInOffered("")).toBe(true);
    expect(signInOffered("on")).toBe(true);
    expect(signInOffered("off")).toBe(false);
  });

  it("refuses a value it does not know", () => {
    expect(() => signInOffered("false")).toThrow(/FLUIDBOX_SITE_SIGN_IN/);
  });
});
