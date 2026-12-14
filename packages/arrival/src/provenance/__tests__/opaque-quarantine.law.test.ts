/**
 * LAW (staged) — V3 opaque quarantine drift alarm (docs/PROVENANCE.md §2: "`opaque`
 * as a citizen — it is a quarantined escape hatch; corpus count is a shrink-only
 * drift alarm baselined AFTER W0"; Q1's scoping (docs/PROVENANCE.md §2 declaration
 * vocabulary): MACHINERY only, the baseline NUMBER is a post-Q6 artifact, never
 * pinned here).
 *
 * This file lands the MACHINERY Q1 owes: a counted walk over a `classify()` corpus,
 * exposed as a testable function (`countOpaqueNodes`, `provenance/lineage.ts`), plus this
 * staged `it.todo` alarm row. It intentionally does NOT pin a baseline number — W0
 * (span propagation through syntax-rules, Q6) changes what the classifier sees as
 * opaque (hygiene-expanded forms it currently cannot model), so any number pinned
 * before Q6 lands would be stale on arrival.
 *
 * PRE-LANDING NOTE for future Sonnets: this is a narrow slice of what
 * Q5 (docs/PROVENANCE.md §7 law table) will build (`src/__tests__/laws/provenance-roles.law.test.ts`,
 * housing the full V1/V2/V3/V4 role-vocabulary rows). Q5 has NOT landed — this file
 * covers only V3's counted-walk machinery, scoped to Q1. Q5 may fold this row into
 * its stub file directly rather than duplicating it; do not read this file's
 * existence as Q5 having landed.
 */
import { describe, expect, it } from "vitest";
import type { SymbolProvenanceMeta } from "../../common/symbols/_bake.js";
import { parse } from "../../eval/generator-exec.js";
import { classify, countOpaqueNodes, type Classifier, type LineageNode } from "../../provenance/lineage.js";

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

// Mirrors lineage-spike.test.ts's spike classifier — a minimal, deterministic
// Classifier sufficient to exercise the corpus below. Declared `opaque` role was
// retired with the schema-first provenance model; `ext-call` falls through to pure merge.
const C: Classifier = {
  metaOf: (op) =>
    ["infer", "fetch", "db-read"].includes(op) ? SOURCE_META : ["map", "filter"].includes(op) ? FAN_META : undefined,
};

/** A tiny corpus mixing zero-opaque and control-flow forms. */
const CORPUS: readonly string[] = [
  `(+ 1 2)`, // no opaque
  `(infer p)`, // a source mint, no opaque
  `(ext-call a b)`, // falls through to merge (declared opaque role removed)
  `(if (ext-call a) (+ 1 2) (ext-call b c))`, // mux over pure pipes/merges
  `(let loop ((a v1)) a)`, // named-let — binder{cycles:true}
];

async function countOpaqueOverCorpus(corpus: readonly string[]): Promise<number> {
  let total = 0;
  for (const src of corpus) {
    const [ast] = await parse(src);
    total += countOpaqueNodes(classify(ast, C));
  }
  return total;
}

describe("V3 opaque quarantine — counted-walk machinery (Q1)", () => {
  it("countOpaqueNodes walks a classified tree and counts nested opaque nodes recursively", () => {
    const nested: LineageNode = {
      kind: "mux",
      op: "if",
      selector: { kind: "opaque", op: "recur", children: [] },
      arms: [
        { kind: "literal" },
        {
          kind: "merge",
          op: "+",
          children: [{ kind: "opaque", op: "recur-a", children: [{ kind: "opaque", op: "recur-b", children: [] }] }],
        },
      ],
    };
    expect(countOpaqueNodes(nested)).toBe(3);
  });

  it("countOpaqueNodes walks a classified corpus without throwing and returns a non-negative integer", async () => {
    const total = await countOpaqueOverCorpus(CORPUS);
    expect(Number.isInteger(total)).toBe(true);
    expect(total).toBeGreaterThanOrEqual(0);
  });

  // @ledger: shrink-only drift alarm — retiring the declared `opaque` role shrinks the
  // classified corpus opaque count to 0 (well below the prior ceiling of 3).
  it("the corpus opaque count is a SHRINK-ONLY drift alarm, baselined post-Q6+Q3 (<= 3)", async () => {
    const total = await countOpaqueOverCorpus(CORPUS);
    expect(total).toBeLessThanOrEqual(3);
    expect(total).toBe(0);
  });
});
