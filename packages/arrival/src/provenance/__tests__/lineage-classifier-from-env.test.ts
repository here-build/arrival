/**
 * `classifierFromEnv` reads `.provenanceMeta` (`SymbolProvenanceMeta` — resolved from
 * Contract schemas and `effectful` at bake time, `common/symbols/_bake.ts`) off each
 * bound callable. These cases bind plain marker values directly (`.provenanceMeta` stamped,
 * no real rosetta wrapper needed — `classify()` never calls the bound value, it only
 * reads the metadata off it), proving the classifier follows the DECLARATION alone.
 */
import { describe, it, expect } from "vitest";
import { PURE_PIPE_META, type SymbolProvenanceMeta } from "../../common/symbols/_bake.js";
import type { EnvWithInternals, ResolvingAmbient } from "../../env/AmbientRuntime.js";
import { parse } from "../../eval/generator-exec.js";
import { inferenceEnv } from "../../env/inference-env.js";
import { classify, fullCone, type LineageNode } from "../../provenance/lineage.js";
import { classifierFromEnv } from "../../provenance/lineage-classifier-from-env.js";
import { ANativeProcedure } from "../../values/primitives/ANativeProcedure.js";
import { theVoid } from "../../values/primitives/AVoid.js";

let seq = 0;
const env = () => inferenceEnv.child(`cfe-${seq++}`);

const SOURCE_META: SymbolProvenanceMeta = {
  effectful: true,
  outputOrigin: "all-source",
  sink: false,
  callables: [],
  parallelizing: false,
  outOfTime: false,
};

const SINK_META: SymbolProvenanceMeta = {
  effectful: true,
  outputOrigin: "void",
  sink: true,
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

/** A marker value carrying ONLY `provenanceMeta` — classify() never invokes the bound
 *  value, so a stamped ANativeProcedure is enough to exercise the declaration read. */
const declared = (meta: SymbolProvenanceMeta): ANativeProcedure =>
  new ANativeProcedure({
    name: "declared",
    arity: { min: 0, max: null },
    contract: undefined,
    impl: () => theVoid,
    provenanceMeta: meta,
  });

const node = async (src: string, e: ReturnType<typeof env>): Promise<LineageNode> =>
  classify((await parse(src))[0], classifierFromEnv(e));

describe("classifierFromEnv — reads `.provenanceMeta` off the bound value", () => {
  it("a pure pipe propagates; a source mints, regardless of NAME", async () => {
    const e = env() as EnvWithInternals<ResolvingAmbient>;
    // Names picked to defeat any residual name-based guess — a "pure"-sounding name
    // declared source, and a name with no semantic hint declared pure pipe.
    e.bind("dedent", declared(PURE_PIPE_META));
    e.bind("infer-x", declared(SOURCE_META));

    const dedented = await node("(dedent s)", e);
    expect(dedented.kind).toBe("pipe"); // pure pipe propagates → pass-through
    expect(fullCone(dedented, { s: [100] })).toEqual([100]); // mints nothing

    const inferred = await node("(infer-x p)", e);
    expect(inferred.kind).toBe("source"); // source mints a fresh leaf
    expect(fullCone(inferred, { "infer-x": [42] })).toEqual([42]);
  });

  it("provenanceMeta is visible through env inheritance (chain-walk is env.get's, not the classifier's)", async () => {
    const parent = env() as EnvWithInternals<ResolvingAmbient>;
    parent.bind("dedent", declared(PURE_PIPE_META));
    const child = parent.child("cfe-child");
    // classified on the CHILD, but `dedent` is bound on the PARENT → still a pipe.
    const n = await node("(dedent s)", child);
    expect(n.kind).toBe("pipe");
  });

  it("parallelizing fan: map/filter classify to a fan (map length-preserving, filter not)", async () => {
    const e = env() as EnvWithInternals<ResolvingAmbient>;
    e.bind("infer-x", declared(SOURCE_META));
    e.bind("map", declared(FAN_META));
    e.bind("filter", declared(FAN_META));

    const mapped = await node("(map infer-x xs)", e);
    expect(mapped.kind).toBe("fan");
    if (mapped.kind !== "fan") return;
    expect(mapped.introduces).toBe(true); // the per-element transform is a source
    expect(mapped.lengthPreserving).toBe(true);

    const filtered = await node("(filter pred xs)", e);
    expect(filtered.kind).toBe("fan");
    if (filtered.kind !== "fan") return;
    expect(filtered.lengthPreserving).toBe(false);
  });

  it("an UNDECLARED name (no `.provenanceMeta` at all — an unbound name or a plain Scheme lambda) classifies as a pure application, never a source or opaque", async () => {
    const e = env() as EnvWithInternals<ResolvingAmbient>;
    const n = await node("(* val1 (+ 1 val2))", e); // "*"/"+" carry no declared meta in this bare test env
    expect(n.kind).toBe("merge");
    expect(fullCone(n, { val1: [100], val2: [200] })).toEqual([100, 200]);
  });

  it("sink and effectful-void metadata reach `sink`; mixed outputOrigin reaches `source`", async () => {
    const e = env() as EnvWithInternals<ResolvingAmbient>;
    e.bind("log!", declared(SINK_META));
    e.bind("effect-void!", declared({ ...SINK_META, sink: false }));
    e.bind("partial-gen", declared({ ...SOURCE_META, outputOrigin: "mixed" }));

    const sunk = await node("(log! v)", e);
    expect(sunk.kind).toBe("sink");

    const voidEff = await node("(effect-void! v)", e);
    expect(voidEff.kind).toBe("sink");

    const mixed = await node("(partial-gen v)", e);
    expect(mixed.kind).toBe("source");
    expect(fullCone(mixed, { "partial-gen": [7] })).toEqual([7]);
  });
});
