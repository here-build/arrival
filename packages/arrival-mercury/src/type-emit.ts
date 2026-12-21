import { SchemeSemanticModel } from "./model.js";
import type { VirtualTsOutput } from "./types.js";
import { requireMercuryWasm } from "./wasm.js";

/**
 * Emit virtual TypeScript for LSP/`tsc` type checking (Law V: no async/await).
 */
export function emitTypes(source: string, manifest?: unknown): VirtualTsOutput {
  const model = new SchemeSemanticModel(source, manifest);
  try {
    return model.emitVirtualTs();
  } finally {
    model.dispose();
  }
}

/** Losslessly encode any Scheme identifier into a valid JS/TS identifier. */
export function encodeSchemeIdent(name: string): string {
  return requireMercuryWasm().encodeSchemeIdent(name);
}

/** Losslessly decode an encoded JS/TS identifier back into its Scheme identifier. */
export function decodeSchemeIdent(ident: string): string {
  return requireMercuryWasm().decodeSchemeIdent(ident);
}
