// Pure Scheme↔sugarcoat syntax lens — the readable "sugarcoat" view over canonical
// `.scm` source and the fold back to Scheme. This subpath carries ONLY the
// reader + renderer: `sugarcoat-render` imports `@here.build/arrival-syntax` for
// `parseSexprs`, `sugarcoat-read` imports only `sugarcoat-render`, so neither pulls
// a line of the eval engine.
//
// Import from here when you want the lens WITHOUT the runtime — e.g. an editor
// UI that renders/edits the sugarcoat view. The barrel `.` export drags the whole
// inference substrate; this one is the few-KB syntax pair on its own.
export { type SugarcoatOpts } from "./sugarcoat-render.js";
// Scheme-parse primitives for source-to-source consumers (e.g. arrival-chain-view
// projecting scheme → JS/Python). Pure analysis — stays inside the runtime-free lens.
export { parseSexprs, type Node } from "./sugarcoat-render.js";
// Rust/Wasm-backed lens entry points (reusing @here.build/arrival-syntax's shared Wasm instance).
// Importing wasm-bridge also loads sugarcoat-read (registering the TS fallback reader hook).
export {
  alignSugarcoatScheme,
  printScheme,
  printSchemeForms,
  readSugarcoat,
  schemeToSugarcoat,
  sugarcoatToScheme,
  surfaceNeedsSugarReader,
} from "./wasm-bridge.js";
// Sugarcoat↔Scheme span alignment types.
export { type SugarcoatAlignment, type SugarcoatSpanPair } from "./sugarcoat-align.js";
// Parameter inlay hints — pure analysis over the Scheme parse (imports only
// `sugarcoat-render`, so it stays inside this runtime-free lens closure).
export { paramHints, paramHintsSugarcoat, type ParamHint } from "./param-hints.js";
