/**
 * Builds a `Classifier` for `classify()` from a live `AmbientRuntime` by reading
 * `.provenanceMeta` (`SymbolProvenanceMeta` derived from Contract at bake) off each
 * bound callable. No name list, purity probe, or duck-read.
 *
 * `env.get(op)` walks `__parent__`; parent metadata is visible without re-walking here.
 * Unbound / undeclared names (user lambdas, anything without `.provenanceMeta`) resolve
 * to `undefined` — classify default = pure pipe, same as a shadowing local.
 */
import { AmbientRuntime } from "../../../env/AmbientRuntime.js";
import type { SymbolProvenanceMeta } from "../../../common/symbols/_bake.js";
import type { Classifier } from "../../lineage.js";

export function classifierFromEnv(env: AmbientRuntime): Classifier {
  return {
    metaOf: (op) =>
      (env.get(op, { throwError: false }) as { provenanceMeta?: SymbolProvenanceMeta } | undefined)?.provenanceMeta,
  };
}
