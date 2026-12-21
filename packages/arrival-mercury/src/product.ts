import { SchemeSemanticModel } from "./model.js";
import type { CompileOutput, CompileRegister, TypeFactsMap } from "./types.js";

/** Options accepted by {@link compileSource}. */
export interface CompileSourceOptions {
  /** Compilation register controlling Law F / Law T strictness. Defaults to `"run"`. */
  readonly register?: CompileRegister;
  /** Optional static `CapabilityManifest` JSON. Defaults to `baseRosterManifest()`. */
  readonly manifest?: unknown;
  /** Optional external `TypeFacts` side table keyed by numeric `NodeId`. */
  readonly typeFacts?: TypeFactsMap;
}

/** Return value of {@link compileSource}, pairing emitted code with its live semantic model. */
export interface CompileSourceResult extends CompileOutput {
  /** Semantic model used for compilation. Call `model.dispose()` when finished. */
  readonly model: SchemeSemanticModel;
}

/**
 * Compile a single Scheme source buffer in one lookahead-only pass via Mercury.
 *
 * Returns `{ code, witnessMap, imports, runtimeRefs, doors, model }`.
 */
export function compileSource(source: string, opts: CompileSourceOptions = {}): CompileSourceResult {
  const model = new SchemeSemanticModel(source, opts.manifest);
  try {
    const out = model.compileTs(opts.register ?? "run", opts.typeFacts);
    return {
      code: out.code,
      witnessMap: out.witnessMap,
      imports: out.imports,
      runtimeRefs: out.runtimeRefs,
      doors: out.doors,
      model,
    };
  } catch (error) {
    model.dispose();
    throw error;
  }
}
