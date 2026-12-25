import type {
  CompileOutput,
  CompileRegister,
  OraclePrefixResult,
  TypeFactsMap,
  ValidationDiagnostic,
  ViewStats,
  VirtualTsOutput,
  WireframeProgram,
} from "./types.js";
import { requireMercuryWasm, type WasmSemanticModelHandle } from "./wasm.js";

/**
 * Incremental red-green semantic model wrapping `arrival_mercury_wasm`'s `WasmSemanticModel`.
 *
 * Call `dispose()` (or use `using model = new SchemeSemanticModel(...)`) when finished to
 * release Wasm linear memory.
 */
export class SchemeSemanticModel {
  private handle: WasmSemanticModelHandle | null;

  constructor(source: string, manifest?: unknown) {
    const wasm = requireMercuryWasm();
    this.handle = new wasm.WasmSemanticModel(source, manifest ?? null);
  }

  private requireHandle(): WasmSemanticModelHandle {
    if (this.handle === null) {
      throw new Error("SchemeSemanticModel has been disposed");
    }
    return this.handle;
  }

  /** Incrementally update the program source using red-green per-form content hashes. */
  setSource(source: string): void {
    this.requireHandle().set_source(source);
  }

  /** Return `{ hits, misses, earlyCutoffs, revision }` cache telemetry. */
  viewStats(): ViewStats {
    return this.requireHandle().view_stats() as ViewStats;
  }

  /** Run eslint-style cascade-fused static validation over the current program. */
  validateProgram(): ValidationDiagnostic[] {
    return this.requireHandle().validate_program() as ValidationDiagnostic[];
  }

  /** Run the Layer S / Σ oracle prefix scan against this model's active manifest. */
  scanOraclePrefix(prefix: string): OraclePrefixResult {
    return this.requireHandle().scan_oracle_prefix(prefix) as OraclePrefixResult;
  }

  /** Build the prospective whole-program wireframe graph. */
  wireframeProgram(): WireframeProgram {
    return this.requireHandle().wireframe_program() as WireframeProgram;
  }

  /**
   * Compile the semantic model to TypeScript/JS using Mercury (`register`: `"run"` | `"read"`),
   * with optional external `TypeFacts` map keyed by numeric `NodeId`.
   */
  compileTs(register: CompileRegister = "run", typeFacts?: TypeFactsMap): CompileOutput {
    return this.requireHandle().compile_ts(register, typeFacts ?? null) as CompileOutput;
  }

  /** Emit virtual TypeScript for LSP/`tsc` type checking (Law V, no async/await). */
  emitVirtualTs(): VirtualTsOutput {
    return this.requireHandle().emit_virtual_ts() as VirtualTsOutput;
  }

  /** Release the underlying Wasm `WasmSemanticModel` handle. Idempotent. */
  dispose(): void {
    if (this.handle === null) return;
    const handle = this.handle;
    this.handle = null;
    handle.free();
  }

  [Symbol.dispose](): void {
    this.dispose();
  }
}
