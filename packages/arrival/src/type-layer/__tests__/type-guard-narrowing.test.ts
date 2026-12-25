// Dual type-guard harvest — control-flow narrowing pins.
// type: fields are inline dedent`…` on the packs; this suite re-states the critical
// dual shapes for checker inference (not importing shared constants).
import { schemeTrue } from "../../values/primitives/ABool.js";
import { describe, expect, it } from "vitest";
import type { Node } from "typescript/ast";
import { isTypeAliasDeclaration } from "typescript/ast/is";
import { DiagnosticCategory, TypeFormatFlags } from "typescript/sync";
import { compile } from "../compile-host.js";
import dedent from "dedent";
import { signatureOf } from "../schema-to-ts.js";
import * as symbol from "../../common/symbols/index.js";
import { contractOf } from "../../common/capability-internals.js";
import { harvestContracts } from "../../__tests__/_symbols-harvest.js";
import * as z from "../../common/scheme-zod/index.js";
import { loadRustCapability } from "../../env/rust-capability-loader.js";

const equality = loadRustCapability("scheme/equality");
const vectors = loadRustCapability("scheme/vectors");

const norm = (s: string) => s.replaceAll(/\s+/g, " ").trim();

const LIST_DUAL = dedent`
  {
    (x: unknown): x is List<unknown>;
    <T>(x: T): x is Extract<T, List<any>>;
  }
`;
const PAIR_DUAL = dedent`
  {
    (x: unknown): x is NonEmptyList<unknown>;
    <T>(x: T): x is Extract<T, NonEmptyList<any>>;
  }
`;
const VECTOR_DUAL = dedent`
  {
    (x: unknown): x is readonly unknown[];
    <T>(x: T): x is Extract<T, readonly any[]>;
  }
`;

const AMBIENT = `
declare const LIST_BRAND: unique symbol;
interface Cons<out T> { readonly [LIST_BRAND]: T; }
type List<T> = Cons<T> | null;
type NonEmptyList<T> = readonly [T, ...T[]];
type Tuple<A = unknown, B = unknown> = readonly [A, B];
`;

function narrowedType(opts: { guardSig: string; inputType: string }): string {
  const source = [
    AMBIENT,
    `declare const guard: ${opts.guardSig};`,
    `declare const x: ${opts.inputType};`,
    `if (guard(x)) { type __N = typeof x; }`,
  ].join("\n");

  const compiled = compile(source);
  if (compiled === null) throw new Error("virtual source missing");
  try {
    const { program: prog, checker, sourceFile: sf, fileName } = compiled;
    let result: string | undefined;
    const visit = (node: Node) => {
      if (isTypeAliasDeclaration(node) && node.name.text === "__N") {
        result = checker.typeToString(checker.getTypeFromTypeNode(node.type), node, TypeFormatFlags.NoTruncation);
      }
      node.forEachChild(visit);
    };
    visit(sf);

    const diags = [...prog.getSyntacticDiagnostics(fileName), ...prog.getSemanticDiagnostics(fileName)].filter(
      (d) => d.category === DiagnosticCategory.Error,
    );
    if (diags.length > 0) {
      const msgs = diags.map((d) => d.text).join("; ");
      throw new Error(`probe failed for input ${opts.inputType}: ${msgs}`);
    }
    if (result === undefined) throw new Error("did not find __N");
    return result;
  } finally {
    compiled.dispose();
  }
}

describe("harvested list?/pair?/vector? signatures are dual guards (inline dedent)", () => {
  const contractIn = (pack: { spec: { symbols?: unknown } }, name: string) => {
    const entry = harvestContracts(pack.spec.symbols)[name];
    if (!entry) throw new Error(`missing contract for ${name}`);
    return entry;
  };
  it("list?", () => {
    expect(norm(signatureOf(contractIn(equality, "list?")))).toBe(norm(LIST_DUAL));
  });
  it("pair?", () => {
    expect(norm(signatureOf(contractIn(equality, "pair?")))).toBe(norm(PAIR_DUAL));
  });
  it("vector?", () => {
    expect(norm(signatureOf(contractIn(vectors, "vector?")))).toBe(norm(VECTOR_DUAL));
  });
});

describe("dual guard control-flow narrowing (lens-critical)", () => {
  it("list?: unknown → List<unknown>", () => {
    const t = narrowedType({ guardSig: LIST_DUAL, inputType: "unknown" });
    expect(t).toMatch(/List<unknown>|Cons<unknown>\s*\|\s*null/);
  });

  it("list?: string | List<number> keeps List<number>", () => {
    const t = narrowedType({
      guardSig: LIST_DUAL,
      inputType: "string | List<number>",
    });
    expect(t).toMatch(/number/);
    expect(t).not.toMatch(/string/);
    expect(t).not.toBe("List<unknown>");
  });

  it("list?: List<string> | number keeps List<string>", () => {
    const t = narrowedType({
      guardSig: LIST_DUAL,
      inputType: "List<string> | number",
    });
    expect(t).toMatch(/string/);
    expect(t).not.toMatch(/number/);
  });

  it("vector?: string | readonly number[] keeps number[]", () => {
    const t = narrowedType({
      guardSig: VECTOR_DUAL,
      inputType: "string | readonly number[]",
    });
    expect(t).toMatch(/number/);
    expect(t).not.toMatch(/string/);
  });

  it("pair?: string | NonEmptyList<number> keeps NonEmptyList", () => {
    const t = narrowedType({
      guardSig: PAIR_DUAL,
      inputType: "string | NonEmptyList<number>",
    });
    expect(t).toMatch(/number/);
    expect(t).not.toMatch(/string/);
  });

  it("signatureOf passes dual type: through unchanged", () => {
    const def = symbol.native`list?: pin`(
      { input: [z.schemeValue], output: [z.boolean], type: LIST_DUAL },
      function () {
        return schemeTrue;
      },
    );
    expect(norm(signatureOf(contractOf(def)!))).toBe(norm(LIST_DUAL));
  });
});
