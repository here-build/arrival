// Pure Scheme↔sugarcoat syntax lens — thin Rust/Wasm client over `@here.build/arrival-syntax`.
//
// Import from here when you want the lens WITHOUT the runtime — e.g. an editor
// UI that renders/edits the sugarcoat view.
export { parseSexprs, type ListOpen, type Node } from "@here.build/arrival-syntax";
export { type SugarcoatAlignment, type SugarcoatOpts, type SugarcoatSpanPair } from "./helpers.js";
export {
  alignSugarcoatScheme,
  printScheme,
  printSchemeForms,
  readSugarcoat,
  schemeToSugarcoat,
  sugarcoatToScheme,
  surfaceNeedsSugarReader,
} from "./wasm-bridge.js";
export { paramHints, paramHintsSugarcoat, type ParamHint } from "./param-hints.js";
