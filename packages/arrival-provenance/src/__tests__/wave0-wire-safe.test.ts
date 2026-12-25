import { describe, expect, it } from "vitest";
import { assertWireSafe, isWireSafe, WireUnsafeError } from "../reflect/wire-safe.js";

describe("Wave 0 (0.14.7) wire-safe regressions (BS-02)", () => {
  it("rejects non-finite numbers (NaN, Infinity, -Infinity)", () => {
    expect(isWireSafe(42)).toBe(true);
    expect(isWireSafe(-0)).toBe(true);
    expect(isWireSafe(Number.NaN)).toBe(false);
    expect(isWireSafe(Number.POSITIVE_INFINITY)).toBe(false);
    expect(isWireSafe(Number.NEGATIVE_INFINITY)).toBe(false);
    expect(isWireSafe({ a: Number.NaN })).toBe(false);
    expect(() => assertWireSafe([Number.POSITIVE_INFINITY])).toThrow(WireUnsafeError);
  });

  it("rejects accessor properties on objects and arrays without invoking the getter", () => {
    let called = false;
    const obj = {};
    Object.defineProperty(obj, "trap", {
      enumerable: true,
      get() {
        called = true;
        return 1;
      },
    });
    expect(isWireSafe(obj)).toBe(false);
    expect(called).toBe(false);

    const arr: unknown[] = [1];
    Object.defineProperty(arr, "0", {
      enumerable: true,
      get() {
        called = true;
        return 1;
      },
    });
    expect(isWireSafe(arr)).toBe(false);
    expect(called).toBe(false);
  });
});
