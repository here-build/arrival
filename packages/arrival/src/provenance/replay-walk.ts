/**
 * provenance/replay-walk.ts — LAZY STEP-WALKS: thin memo-free generator facade
 * over the shared γ engine (`walkGraphIn` in `replay.ts`).
 *
 * SCOPE — deliberately NEVER imports `replay-memo.ts` (the egress/cone LRU),
 * so a walk always streams fresh and can stop early without computing downstream steps.
 */
import type { EnvCapability } from "../common/capability.js";
import { BASE_ROSTER } from "../env/base-roster.js";
import { toJS } from "../membrane/rosetta.js";
import type { SchemeValue } from "../values/types.js";
import { hermeticEnv, type IngressBindings } from "./hermetic-env.js";
import { FrozenMints, rootInstance, walkGraphIn, type ReplayedValue } from "./replay.js";
import type { WireframeGraph, WireframeProgram } from "./wireframe/types.js";

/** One γ step: a wire's application, its consumer coordinate, and boxed/peeled faces. */
export interface ReplayWalkStep {
  readonly node: number;
  readonly slot: string;
  readonly span: string;
  readonly boxed: SchemeValue;
  readonly value: unknown;
}

interface ReplayWalkOptions {
  readonly program: WireframeProgram;
  readonly graph?: WireframeGraph;
  readonly frozen: FrozenMints;
  readonly slots?: IngressBindings;
  readonly decisions?: ReadonlyMap<number, number>;
  readonly basePacks?: readonly EnvCapability[];
  readonly config?: object;
}

/**
 * Lazy step-walk over a `WireframeGraph`: yields one `ReplayWalkStep` per γ wire
 * application in demand order, then returns the same `ReplayedValue` as `replayGraphEgress`.
 */
export async function* walkGraphReplay(opts: ReplayWalkOptions): AsyncGenerator<ReplayWalkStep, ReplayedValue> {
  const { program, frozen, decisions, slots = {}, basePacks = [], config } = opts;
  const graph = opts.graph ?? program.main;
  frozen.declareProgram(program);
  const base = await hermeticEnv([...basePacks, ...BASE_ROSTER], program.prelude.source, {}, config);
  const boxed = yield* walkGraphIn(base, program, graph, frozen, slots, decisions, rootInstance(), true);
  return { boxed, value: toJS(boxed) };
}
