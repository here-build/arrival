export { buildWireframe, scanOraclePrefix, validateProgram } from "./circuit.js";
export { SchemeSemanticModel } from "./model.js";
export { compileSource, type CompileSourceOptions, type CompileSourceResult } from "./product.js";
export { decodeSchemeIdent, emitTypes, encodeSchemeIdent } from "./type-emit.js";
export type {
  CallableTypeFacts,
  CompileOutput,
  CompileRegister,
  CursorPosition,
  DefineTemplate,
  DiagnosticCode,
  DiagnosticSeverity,
  DoorCategory,
  DoorMeta,
  LocalityViolation,
  OracleFormKind,
  OraclePrefixResult,
  PreludeClassification,
  SiteRef,
  Span,
  TypeFacts,
  TypeFactsMap,
  ValidationDiagnostic,
  ViewStats,
  VirtualTsOutput,
  WireframeGraph,
  WireframeProgram,
  WitnessEntry,
} from "./types.js";
export {
  baseRosterManifest,
  getMercuryWasmSync,
  initMercuryWasm,
  initMercuryWasmSync,
  isMercuryWasmReady,
  type MercuryWasmApi,
  type MercuryWasmInitInput,
  type MercuryWasmSyncInitInput,
  requireMercuryWasm,
  setMercuryWasm,
  type WasmSemanticModelCtor,
  type WasmSemanticModelHandle,
} from "./wasm.js";
