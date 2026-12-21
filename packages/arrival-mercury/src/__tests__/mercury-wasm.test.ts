import { beforeAll, describe, expect, it } from "vitest";
import { buildWireframe, scanOraclePrefix, validateProgram } from "../circuit.js";
import { baseRosterManifest, initMercuryWasm, SchemeSemanticModel } from "../index.js";
import { compileSource } from "../product.js";
import { decodeSchemeIdent, emitTypes, encodeSchemeIdent } from "../type-emit.js";

function utf16Slice(text: string, span: readonly [number, number]): string {
  return text.slice(span[0], span[1]);
}

describe("@here.build/arrival-mercury (Wasm-backed)", () => {
  beforeAll(async () => {
    await initMercuryWasm();
  });

  it("tracks red-green cache hits across incremental setSource updates", () => {
    const src1 = `(define (a x) (+ x 1))\n(define (b y) (* y 2))\n(a 1)\n(b 2)`;
    const model = new SchemeSemanticModel(src1);
    try {
      const initialDiags = model.validateProgram();
      expect(Array.isArray(initialDiags)).toBe(true);

      const s1 = model.viewStats();
      expect(s1.revision).toBeGreaterThanOrEqual(0);

      // Re-run validation on unchanged source -> cache hits increase.
      model.validateProgram();
      const s2 = model.viewStats();
      expect(s2.hits).toBeGreaterThan(s1.hits);

      // Modify only `b` while leaving `a` untouched -> revision advances and `a` stays green.
      const src2 = `(define (a x) (+ x 1))\n(define (b y) (* y 3))\n(a 1)\n(b 2)`;
      model.setSource(src2);
      model.validateProgram();
      const s3 = model.viewStats();
      expect(s3.revision).toBeGreaterThan(s2.revision);
      expect(s3.hits).toBeGreaterThan(s2.hits);
    } finally {
      model.dispose();
    }
  });

  it("enforces run vs read registers, Law F (car with TypeFacts), Law T, and named-let TCO", () => {
    const src = `(car xs) (if x 1 2)`;

    const runUnproven = compileSource(src, { register: "run" });
    try {
      expect(runUnproven.code).toContain('import { car } from "./runtime.js";');
      expect(runUnproven.code).toContain("car(xs);");
      expect(runUnproven.code).toContain("x !== false ? 1 : 2;");
      expect(runUnproven.runtimeRefs).toEqual(["car"]);
      expect(runUnproven.doors).toEqual([]);
      expect(runUnproven.model).toBeInstanceOf(SchemeSemanticModel);

      // Recover NodeIds directly from the public witnessMap.
      const xsEntry = runUnproven.witnessMap.find((w) => utf16Slice(src, w.sourceSpan) === "xs");
      const xEntry = runUnproven.witnessMap.find((w) => utf16Slice(src, w.sourceSpan) === "x");
      expect(xsEntry).toBeDefined();
      expect(xEntry).toBeDefined();

      const runProven = compileSource(src, {
        register: "run",
        typeFacts: {
          [xsEntry!.nodeId]: { nonEmptyList: true },
          [xEntry!.nodeId]: { boolean: true },
        },
      });
      try {
        expect(runProven.code).not.toContain("import");
        expect(runProven.code).toContain("xs[0];");
        expect(runProven.code).toContain("x ? 1 : 2;");
        expect(runProven.runtimeRefs).toEqual([]);
      } finally {
        runProven.model.dispose();
      }
    } finally {
      runUnproven.model.dispose();
    }

    const readOut = compileSource(src, { register: "read" });
    try {
      expect(readOut.code).toContain("xs[0];");
      expect(readOut.code).toContain("x ? 1 : 2;");
      expect(readOut.runtimeRefs).toEqual([]);
      expect(readOut.imports).toEqual([]);
    } finally {
      readOut.model.dispose();
    }

    const tco = compileSource(
      `
      (define (sum-to n)
        (let loop ((i 0) (acc 0))
          (if (> i n)
              acc
              (loop (+ i 1) (+ acc i)))))
      (sum-to 10)
      `,
      { register: "run" },
    );
    try {
      expect(tco.code).toContain("while (true)");
      expect(tco.code).toContain("[i, acc] = [i + 1, acc + i];");
      expect(tco.code).toContain("continue;");
      expect(tco.code).toContain("return acc;");
    } finally {
      tco.model.dispose();
    }
  });

  it("emits virtual TypeScript (Law V) and losslessly round-trips Scheme identifiers", () => {
    const vt = emitTypes(`
      (define (f xs)
        (if (and (pair? xs) (not (null? xs)))
            (car xs)
            (if xs 1 0)))
    `);
    expect(vt.code).toContain("function f(xs: unknown)");
    expect(vt.code).toContain("pair$qmark$(xs) && !(null$qmark$(xs))");
    expect(vt.code).toContain("__scmTruth(xs)");
    expect(vt.code).not.toContain("async");
    expect(vt.code).not.toContain("await");
    expect(vt.spanMap.length).toBeGreaterThan(0);

    const samples = [
      "",
      "car",
      "string->number",
      "null?",
      "list-ref",
      "chat/completion",
      "import",
      "class",
      "$x",
      "+",
      "123abc",
      "λ-fn",
      "a:b.c%d&e^f~g@h!i*j=k<l>m",
    ];
    for (const sample of samples) {
      const encoded = encodeSchemeIdent(sample);
      expect(decodeSchemeIdent(encoded)).toBe(sample);
    }
  });

  it("builds wireframes, validates programs, and scans oracle prefixes via ./circuit", () => {
    const manifest = baseRosterManifest();
    expect(manifest).toBeDefined();

    const wf = buildWireframe(`(define (double x) (* x 2))\n(double 21)`, manifest);
    expect(wf.prelude.preludeNames).toContain("double");
    expect(wf.main.nodes.length).toBeGreaterThan(0);

    const diags = validateProgram(`(nonexistent-fn-xyz 1 2)`, manifest);
    expect(diags.some((d) => d.code === "unbound-symbol")).toBe(true);

    const oracle = scanOraclePrefix("(let ((x 1)) (+ x ", manifest);
    expect(oracle.depth).toBeGreaterThanOrEqual(2);
    expect(oracle.scopeLocals).toContain("x");
    expect(oracle.closeSuffix.length).toBeGreaterThan(0);
  });
});
