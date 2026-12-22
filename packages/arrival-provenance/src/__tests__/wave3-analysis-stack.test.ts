import { describe, expect, it } from "vitest";
import { STRUCTURAL_FORMS } from "../analysis/forms.js";

describe("Wave 3.2 — unified form vocabularies and STRUCTURAL_FORMS", () => {
  it("includes letrec*, cond, case, when, unless, do, while, try, guard in STRUCTURAL_FORMS", () => {
    for (const form of ["letrec*", "cond", "case", "when", "unless", "do", "while", "try", "guard"]) {
      expect(STRUCTURAL_FORMS.has(form)).toBe(true);
    }
  });
});
