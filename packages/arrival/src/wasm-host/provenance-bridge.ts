import { getArrivalWasmSync, type EngineWasmApi } from "./engine-loader.js";

export type WasmFlowNodeKind = "region" | "leaf";
export type WasmFlowBoxType = "unfold" | "loop" | "dnf" | "fold" | "leaf";
export type WasmFlowEdgeKind = "forward" | "loopback";
export type WasmFlowNodeStatus = "static" | "executed" | "raised" | "degraded";
export type WasmCollapseDecision = "collapsed" | "expanded";

export interface WasmSlice {
  readonly forms: string[];
  readonly source: string;
  readonly keptDefines: string[];
}

export interface WasmCandidateBox {
  readonly id: string;
  readonly boxType: WasmFlowBoxType;
  readonly n: number;
  readonly localBits: number;
  readonly boundaryPorts?: number;
  readonly distinctShapes?: number;
  readonly force?: WasmCollapseDecision;
  readonly children?: readonly WasmCandidateBox[];
}

export interface WasmCollapseResult {
  readonly decisions: Record<string, WasmCollapseDecision>;
  readonly totalBits: number;
  readonly rawBits: number;
}

export interface WasmFlowGraphNode {
  readonly id: string;
  readonly kind: WasmFlowNodeKind;
  readonly boxType: WasmFlowBoxType;
  readonly parentId?: string;
  readonly label: string;
  readonly count: number;
  readonly layer?: number;
  readonly collapsedByDefault: boolean;
  readonly forced: boolean;
  readonly status: WasmFlowNodeStatus;
  readonly op?: string;
  readonly mintCount: number;
}

export interface WasmFlowGraphEdge {
  readonly from: string;
  readonly to: string;
  readonly kind: WasmFlowEdgeKind;
  readonly fields?: string[];
}

export interface WasmFlowGraph {
  readonly nodes: WasmFlowGraphNode[];
  readonly edges: WasmFlowGraphEdge[];
  readonly totalBits: number;
  readonly rawBits: number;
  readonly warnings?: string[];
}

export type WasmGroundingVerdict =
  | {
      readonly status: "grounded";
      readonly leaf_count: number;
      readonly mint_ids: number[];
      readonly ops: string[];
      readonly disclaimer: string;
    }
  | {
      readonly status: "ungrounded";
      readonly ungrounded_paths: string[];
      readonly leaf_count: number;
      readonly disclaimer: string;
    }
  | {
      readonly status: "degraded";
      readonly tier: string;
      readonly reason: string;
      readonly disclaimer: string;
    };

const EMPTY_SIGMA_JSON = '{"version":1,"regions":{}}';

function requireWasm(): EngineWasmApi {
  const api = getArrivalWasmSync();
  if (!api) {
    throw new Error(
      "Arrival engine Wasm is not initialized. Call `await initArrivalWasm()` or `initArrivalWasmSync(...)` before calling provenance Wasm helpers.",
    );
  }
  return api;
}

/** Build a minimal closed runnable Scheme slice for `outputExpr` (or the last non-define form). */
export function buildSliceWasm(source: string, outputExpr?: string): WasmSlice {
  return requireWasm().buildSlice(source, outputExpr) as WasmSlice;
}

/** Fuse a static prospective wireframe over `source` with a retrospective `SigmaStore` JSON snapshot. */
export function wireframeToFlowGraphWasm(
  source: string,
  manifest?: unknown,
  sigmaJson: string = EMPTY_SIGMA_JSON,
): WasmFlowGraph {
  return requireWasm().wireframeToFlowGraph(source, manifest ?? null, sigmaJson) as WasmFlowGraph;
}

/** Compute optimal top-down SLP/MDL collapse decisions over a laminar candidate box forest. */
export function collapseMdlWasm(forest: readonly WasmCandidateBox[], lambda: number): WasmCollapseResult {
  return requireWasm().collapseMdl(forest, lambda) as WasmCollapseResult;
}

/** Strip `[forkOrd, -1, branchIdx]` parallel-branch segments from an ordinal path. */
export function stripBranchTrackSegmentsWasm(path: string): string;
export function stripBranchTrackSegmentsWasm(path: readonly number[]): number[];
export function stripBranchTrackSegmentsWasm(path: string | readonly number[]): string | number[] {
  const wasm = requireWasm();
  if (typeof path === "string") {
    return wasm.stripBranchTrackSegments(path);
  }
  return JSON.parse(wasm.stripBranchTrackSegments(JSON.stringify(path))) as number[];
}

/** Check every leaf of `value` against recorded mints in `sigmaJson` for `regionId`. */
export function groundingVerdictFromSigmaWasm(
  sigmaJson: string,
  regionId: string,
  value: unknown,
  provIds: readonly number[],
): WasmGroundingVerdict {
  return requireWasm().groundingVerdictFromSigma(
    sigmaJson,
    regionId,
    value,
    new Uint32Array(provIds),
  ) as WasmGroundingVerdict;
}
