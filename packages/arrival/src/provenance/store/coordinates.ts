/**
 * store/coordinates.ts — Pure leaf types and per-emission callback registry shared
 * between `store/sigma.ts` and `eval/provenance-hooks.ts` so `store/` carries zero
 * compile-time or runtime dependency on `eval/`.
 */
import type { OrdinalPath, RecordId, RegionEpoch, TemplateHash } from "./ids.js";

/** One port's static address — everything an emission needs BESIDES which
 *  store/region to write to (the rest of `RunEmission`). */
export interface RecordCoordinate {
  readonly templateHash: TemplateHash;
  readonly ordinalPath: OrdinalPath;
  readonly regionEpoch: RegionEpoch;
}

/** A closure node's static address, derived by the recording host from the wireframe over the SAME
 *  parsed forms the run evaluates (`WireframeProgram.closureSites`, keyed by the lambda's BODY
 *  list — the pair a `lambda` literal and a `(define (f …) …)` shorthand share with their wireframe form): `templateHash` = content hash of the closure's private template (shared by every
 *  site of an identical lambda), `rootOrdinal` = the closure node's index in its enclosing graph. */
export interface ClosureSite {
  readonly templateHash: TemplateHash;
  readonly rootOrdinal: number;
}

const emissionHandledCallbacks = new WeakMap<object, (id: RecordId) => void>();

/** Register a per-emission callback invoked when a raised crossing is caught and handled cleanly. */
export function registerEmissionHandledCallback(emission: object, fn: (id: RecordId) => void): void {
  emissionHandledCallbacks.set(emission, fn);
}

/** Look up the handled-raise callback registered for `emission`, if any. */
export function getEmissionHandledCallback(emission: object): ((id: RecordId) => void) | undefined {
  return emissionHandledCallbacks.get(emission);
}
