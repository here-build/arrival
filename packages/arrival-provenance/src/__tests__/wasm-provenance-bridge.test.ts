/**
 * End-to-end parity test verifying `collapseMDL` delegates to the Rust/Wasm
 * `collapseMdlWasm` bridge and that the sibling `@here.build/arrival/wasm-host`
 * provenance helpers preserve expected contracts.
 */
import { describe, expect, it } from "vitest";
import {
  collapseMdlWasm,
  stripBranchTrackSegmentsWasm,
  type WasmCandidateBox,
} from "@here.build/arrival/wasm-host";

import { collapseMDL } from "../analysis/mdl-collapse.js";
import type { CandidateBox } from "../analysis/trace-to-forest.js";

describe("wasm provenance bridge parity", () => {
  it("collapseMDL matches collapseMdlWasm bit-for-bit across nested forests, ports, shapes, and force overrides", () => {
    const forest: CandidateBox[] = [
      {
        id: "z-outer",
        type: "loop",
        n: 8,
        localBits: 12,
        boundaryPorts: 2,
        distinctShapes: 1,
        children: [
          {
            id: "b-inner",
            type: "unfold",
            n: 3,
            localBits: 24,
            boundaryPorts: 1,
            distinctShapes: 2,
            children: [
              { id: "leaf-1", type: "leaf", n: 2, localBits: 6, force: "collapsed", children: [] },
              { id: "leaf-2", type: "leaf", n: 4, localBits: 10, force: "expanded", children: [] },
            ],
          },
          { id: "a-dnf", type: "dnf", n: 2, localBits: 5, children: [] },
        ],
      },
      { id: "a-root", type: "fold", n: 5, localBits: 9, boundaryPorts: 0, distinctShapes: 1, children: [] },
    ];

    const toWasm = (b: CandidateBox): WasmCandidateBox => ({
      id: b.id,
      boxType: b.type,
      n: b.n,
      localBits: b.localBits,
      ...(b.boundaryPorts === undefined ? {} : { boundaryPorts: b.boundaryPorts }),
      ...(b.distinctShapes === undefined ? {} : { distinctShapes: b.distinctShapes }),
      ...(b.force === undefined ? {} : { force: b.force }),
      ...(b.children.length === 0 ? {} : { children: b.children.map(toWasm) }),
    });

    for (const lambda of [0.25, 1, 4, 16]) {
      const tsResult = collapseMDL(forest, { lambda });
      const wasmResult = collapseMdlWasm(forest.map(toWasm), lambda);

      expect(tsResult.totalBits).toBe(wasmResult.totalBits);
      expect(tsResult.rawBits).toBe(wasmResult.rawBits);
      expect(Object.fromEntries(tsResult.decisions)).toEqual(wasmResult.decisions);
      expect([...tsResult.decisions.keys()]).toEqual(["a-dnf", "a-root", "b-inner", "leaf-1", "leaf-2", "z-outer"]);
    }
  });

  it("handles empty forests and order-independent inputs cleanly", () => {
    const empty = collapseMDL([]);
    expect(empty.decisions.size).toBe(0);
    expect(empty.totalBits).toBe(0);
    expect(empty.rawBits).toBe(0);

    const a: CandidateBox = { id: "alpha", type: "unfold", n: 6, localBits: 10, children: [] };
    const b: CandidateBox = { id: "beta", type: "loop", n: 12, localBits: 8, children: [] };
    const r1 = collapseMDL([a, b]);
    const r2 = collapseMDL([b, a]);
    expect(r1.totalBits).toBe(r2.totalBits);
    expect(r1.rawBits).toBe(r2.rawBits);
    expect([...r1.decisions.entries()]).toEqual([...r2.decisions.entries()]);
  });

  it("strips P18 parallel-branch track segments identically via Wasm", () => {
    expect(stripBranchTrackSegmentsWasm([0, 2, -1, 1, 3])).toEqual([0, 3]);
    expect(stripBranchTrackSegmentsWasm([0, 1, 2])).toEqual([0, 1, 2]);
    expect(stripBranchTrackSegmentsWasm([])).toEqual([]);
  });
});
