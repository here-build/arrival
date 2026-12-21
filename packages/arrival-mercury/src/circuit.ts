import { SchemeSemanticModel } from "./model.js";
import type { OraclePrefixResult, ValidationDiagnostic, WireframeProgram } from "./types.js";

/** Build the prospective whole-program wireframe graph for `source`. */
export function buildWireframe(source: string, manifest?: unknown): WireframeProgram {
  const model = new SchemeSemanticModel(source, manifest);
  try {
    return model.wireframeProgram();
  } finally {
    model.dispose();
  }
}

/** Run eslint-style cascade-fused static validation over `source`. */
export function validateProgram(source: string, manifest?: unknown): ValidationDiagnostic[] {
  const model = new SchemeSemanticModel(source, manifest);
  try {
    return model.validateProgram();
  } finally {
    model.dispose();
  }
}

/** Scan a (possibly truncated) Scheme prefix against Layer S / Σ. */
export function scanOraclePrefix(prefix: string, manifest?: unknown): OraclePrefixResult {
  const model = new SchemeSemanticModel("", manifest);
  try {
    return model.scanOraclePrefix(prefix);
  } finally {
    model.dispose();
  }
}
