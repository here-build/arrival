/**
 * A fan template's lambda formals include the dotted rest parameter (and a bare-symbol formal):
 * it SHADOWS an outer binding of the same name inside the per-element body, matching
 * wireframe/builder.ts's parameter collection.
 */
import { describe, expect, it } from "vitest";
import type { SymbolProvenanceMeta } from "../../common/symbols/_bake.js";
import { parse } from "../../eval/generator-exec.js";
import { classify, type Classifier } from "../lineage.js";

const SOURCE_META: SymbolProvenanceMeta = {
  effectful: true,
  outputOrigin: "all-source",
  sink: false,
  callables: [],
  parallelizing: false,
  outOfTime: false,
};

const FAN_META: SymbolProvenanceMeta = {
  effectful: false,
  outputOrigin: "all-pipe",
  sink: false,
  callables: [{ kind: "positional", position: 0, parallelizing: true, outOfTime: false, effectful: undefined }],
  parallelizing: true,
  outOfTime: false,
};

const C: Classifier = {
  metaOf: (op) => (op === "fetch" ? SOURCE_META : op === "map" ? FAN_META : undefined),
};

async function templateOf(src: string) {
  const [ast] = await parse(src);
  const n = classify(ast, C);
  if (n.kind !== "fan") throw new Error(`expected fan, got ${n.kind}`);
  return n.template;
}

describe("lineage fan template — rest parameters shadow outer bindings", () => {
  it("(a . rest): `rest` in the body is the element leaf, not the outer let-bound source", async () => {
    const t = await templateOf(`(let ((rest (fetch))) (map (lambda (a . rest) rest) xs))`);
    expect(t).toEqual({ kind: "leaf", slot: "rest" });
  });

  it("bare-symbol formal `(lambda rest rest)` likewise shadows", async () => {
    const t = await templateOf(`(let ((rest (fetch))) (map (lambda rest rest) xs))`);
    expect(t).toEqual({ kind: "leaf", slot: "rest" });
  });

  it("a non-shadowing outer binding still flows through", async () => {
    const t = await templateOf(`(let ((o (fetch))) (map (lambda (a . r) o) xs))`);
    expect(t?.kind).toBe("source");
  });
});
