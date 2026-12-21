// @here.build/arrival-sugarcoat — the sugarcoat-expression lens over scheme source.
//
// A leaf relative to the interpreter: Scheme s-expr parse and the Rust/Wasm
// Sugarcoat reader/renderer/aligner live in `@here.build/arrival-syntax`.
// Consumed by the studio editor toggle, codemirror, the chain-view compiler, and
// provenance region-label rendering — none of which need (or pull) the eval engine.

// The curated lens surface (schemeToSugarcoat/sugarcoatToScheme/readSugarcoat/parseSexprs/printScheme/
// alignSugarcoatScheme/paramHints + their types).
export * from "./sugarcoat.js";

// Additional shared types, AST equality, polyglot normalization, default options,
// pair-accessor decomposition, and reader utilities.
export {
  accessorStepLetters,
  decodeAccessor,
  DEFAULT_OPTS,
  encodeAccessor,
  nodeEq,
  normalizePolyglot,
  R7RS_ACCESSOR_DEPTH,
  splitFormsWithBase,
  SugarcoatSyntaxError,
  topFormSpans,
  type PairStep,
  type ReadOpts,
} from "./helpers.js";

export { readSugarcoatExpr } from "./wasm-bridge.js";
