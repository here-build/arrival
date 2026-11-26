import { EnvCapability, exec, execState, jsToScheme, LexicalScope, parse } from "@here.build/arrival";
import { CONSTANT_CTX } from "@here.build/arrival/host-internals";
import { AString } from "@here.build/arrival/reflect-internals";
import { describe, expect, it, vi } from "vitest";

import { lastTopLevelForm } from "../../analysis.js";
import { buildUneval } from "../../analysis/uneval.js";
import { EvalTrace } from "../../index.js";
import { arrivalReflectCapability } from "../../reflect/capability.js";
import { circuitOf } from "../../reflect/handle-provenance.js";
import { ResultHandle } from "../../reflect/result-handle.js";
import { groundingVerdict, sourceStringLiterals, verdictLeafValues } from "../../verdict.js";

const evidenceCap = EnvCapability.define("audit/prov-evidence", {
  symbols: (sym, z) => ({
    "evidence-read": sym.rosetta`evidence-read: source`(
      { input: [z.string], output: [z.string] },
      (q: string) => `SRC:${q}`,
    ),
  }),
});

describe("Audit 10.1: arrivalReflectCapability :at forwarding & ResultHandle", () => {
  it("positive: circuitOf forwards path to circuitProvider", async () => {
    const spy = vi.fn((path?: readonly (string | number)[]) => `(circuit ${path?.join(".") ?? "root"})`);
    const handle = new ResultHandle({ ok: "yes" }, async () => ({ trace: new EvalTrace(), outputNode: null }), {
      circuitProvider: spy,
    });
    const out = await circuitOf(handle, undefined, ["ok"]);
    expect(spy).toHaveBeenCalledWith(["ok"]);
    expect(out).toContain("ok");
  });

  it("negative: (circuit h (list :ok)) via arrivalReflectCapability should pass field path [:ok] to circuitProvider", async () => {
    const spy = vi.fn((path?: readonly (string | number)[]) => (path ? `(field ${path.join("/")})` : "(root)"));
    const handle = new ResultHandle({ ok: "yes" }, async () => ({ trace: new EvalTrace(), outputNode: null }), {
      circuitProvider: spy,
    });
    const handleCap = EnvCapability.define("audit/handle-box", {
      symbols: (sym, z) => ({
        "audit/handle": sym.rosetta`audit/handle: box`({ input: [], output: [z.instance(ResultHandle)] }, () => handle),
      }),
    });
    const [sexpr] = await exec(`(circuit (audit/handle) (list "ok"))`, {
      capabilities: [arrivalReflectCapability, handleCap],
    });
    expect(spy).toHaveBeenCalledWith(["ok"]);
    expect(String(sexpr)).toContain("ok");
  });
});

describe("Audit 10.3: groundingVerdict regex scanner & AJSArray blind spot", () => {
  it("positive: evidence-read result passes grounding while unattested post-hoc string fails", async () => {
    const scope = LexicalScope.fresh("audit-verdict-pos");
    const trace = new EvalTrace();
    const src = `(evidence-read "k")`;
    const { values } = await execState(src, { scope, tap: trace, capabilities: [evidenceCap] });
    const vGrounded = groundingVerdict({ result: values.at(-1), trace, source: src });
    expect(vGrounded.checks.grounding).toBe("pass");
    expect(vGrounded.verdict).toBe("signable");
    const vFake = groundingVerdict({ result: new AString("fabricated"), trace, source: src });
    expect(vFake.verdict).toBe("unsigned");
  });

  it(String.raw`negative: sourceStringLiterals should unescape \n escape into actual newline`, () => {
    const lits = sourceStringLiterals(String.raw`"hello\nworld"`);
    expect(lits.has("hello\nworld")).toBe(true);
  });

  it("negative: a string appearing only inside a ; comment must NOT trigger typed-literal laundering refusal", async () => {
    const scope = LexicalScope.fresh("audit-verdict-comment");
    const trace = new EvalTrace();
    const src = `; "SRC:q"\n(evidence-read "q")`;
    const { values } = await execState(src, { scope, tap: trace, capabilities: [evidenceCap] });
    const v = groundingVerdict({ result: values.at(-1), trace, source: src });
    expect(v.verdict).toBe("signable");
  });

  it("negative: verdictLeafValues should descend into borrowed AJSArray elements", () => {
    const arr = jsToScheme(CONSTANT_CTX, ["a", "b"]);
    const leaves = verdictLeafValues(arr);
    expect(leaves).toHaveLength(2);
  });

  it(
    String.raw`negative: sourceStringLiterals detects hex-escaped "\x53;RC:q" and keeps parity after #\"`,
    async () => {
      const hexEscaped = sourceStringLiterals(String.raw`"\x53;RC:q"`);
      expect(hexEscaped.has("SRC:q")).toBe(true);

      const scope = LexicalScope.fresh("audit-verdict-char-quote");
      const trace = new EvalTrace();
      const src = String.raw`(begin #\" (evidence-read "q"))`;
      const { values } = await execState(src, { scope, tap: trace, capabilities: [evidenceCap] });
      const v = groundingVerdict({ result: values.at(-1), trace, source: src });
      expect(v.checks.grounding).toBe("pass");
      expect(v.verdict).toBe("signable");
    },
  );
});

describe("Audit 10.4: buildUneval scope & trace isolation", () => {
  it("positive: buildUneval builds a slice for an evaluated program", async () => {
    const scope = LexicalScope.fresh("audit-uneval-pos");
    const trace = new EvalTrace();
    const src = `(define x (evidence-read "k")) x`;
    const forms = await parse(src);
    const { values } = await execState(src, { scope, tap: trace, capabilities: [evidenceCap] });
    const u = buildUneval({ scope, result: values.at(-1), trace, source: src, forms });
    const res = await u.uneval("result");
    expect(res.value).toBe("SRC:k");
  });

  it("negative: buildUneval selector evaluation must NOT mutate caller's scope or trace", async () => {
    const scope = LexicalScope.fresh("audit-uneval-iso");
    const trace = new EvalTrace();
    const src = `(define x (evidence-read "k")) x`;
    const forms = await parse(src);
    const { values } = await execState(src, { scope, tap: trace, capabilities: [evidenceCap] });
    const beforeTraceLen = trace.invocationLog.length;
    const beforeForm = lastTopLevelForm(trace);
    const u = buildUneval({ scope, result: values.at(-1), trace, source: src, forms });
    await u.uneval(`(string-append result "!")`);
    expect(trace.invocationLog.length).toBe(beforeTraceLen);
    expect(lastTopLevelForm(trace)).toBe(beforeForm);
    // 'result' should remain unbound in caller's post-run scope.
    await expect(execState(`result`, { scope })).rejects.toThrow(/Unbound/i);
  });
});
