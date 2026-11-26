/**
 * Thin pass-through over `@here.build/arrival/provenance`'s tracing spine.
 *
 * `EvalTrace`, `Invocation`, `NodeRecord`, and `DEFAULT_TRACE_CAP` live in
 * `@here.build/arrival/src/provenance/trace.ts` (core). This file exists so
 * sibling analysis modules here (and consumers importing `./trace.js`) keep
 * importing them unchanged.
 */
export {
  EvalTrace,
  Invocation,
  type InvocationState,
  NodeRecord,
  DEFAULT_TRACE_CAP,
} from "@here.build/arrival/provenance";
