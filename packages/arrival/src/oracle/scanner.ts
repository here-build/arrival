// scanner.ts — Layers S + Σ: thin Wasm client over `arrival_engine_wasm::scanOraclePrefix`.
// Structural prefix scanning and lexical scope extraction live in
// `crates/arrival-semantic-model/src/static_plane.rs`.

import type {
  CursorPosition,
  FormKind,
  OracleEnvΣ,
  OracleScanner,
  OracleSession,
  OracleState,
  TokenClass,
  TypeTag,
} from "./contract.js";
import { getArrivalWasmSync } from "../wasm-host/engine-loader.js";

/** The raw structural scan result — every field a pure function of the prefix. Exported
 *  alongside `scan` (consumed via `/lsp-internals`). */
export interface ScanResult {
  depth: number;
  inString: boolean;
  inComment: boolean;
  midToken: boolean;
  position: CursorPosition;
  formKind: FormKind;
  strict: boolean;
  closeable: boolean;
  closeSuffix: string;
  overClosed: boolean;
}

interface WasmScanResult extends ScanResult {
  readonly scopeLocals?: readonly string[];
}

function scanWasm(src: string): WasmScanResult {
  const wasm = getArrivalWasmSync();
  if (wasm === null) {
    throw new Error(
      "arrival engine Wasm module is not initialized; call await initArrivalWasm() or initArrivalWasmSync(bytes) before scan().",
    );
  }
  return wasm.scanOraclePrefix(src, null) as WasmScanResult;
}

/**
 * Scan a partial program and report the parse state at its end via `arrival_engine_wasm`.
 * Truncation is the normal case: an unterminated string reports `inString:true`, an unterminated
 * block or EOF line comment reports `inComment:true` — never a throw.
 */
export function scan(src: string): ScanResult {
  const r = scanWasm(src);
  return {
    depth: r.depth,
    inString: r.inString,
    inComment: r.inComment,
    midToken: r.midToken,
    position: r.position,
    formKind: r.formKind,
    strict: r.strict,
    closeable: r.closeable,
    closeSuffix: r.closeSuffix,
    overClosed: r.overClosed,
  };
}

/** The structural next-token classes valid after this state — the model-free Layer-S mask. */
function validNextClasses(s: ScanResult): Set<TokenClass> {
  if (s.inString || s.inComment) return new Set<TokenClass>(["atom"]); // inside text: keep typing it
  const out = new Set<TokenClass>(["open", "atom", "string"]);
  if (s.depth > 0) out.add("close");
  if (s.closeable) out.add("end"); // EOS gate
  return out;
}

/** Position-filtered Σ bound-symbol set from Rust's `scopeLocals` + discovery `env`. */
function computeValidSymbols(
  s: WasmScanResult,
  env: OracleEnvΣ | null,
): ReadonlySet<string> | null {
  if (!env) return null;
  if (s.formKind === "quote") return null;
  if (s.position === "top") return null;

  const bound = env.boundSymbols();
  const out = new Set<string>();
  if (s.position === "operator") {
    for (const id of bound) if (env.isCallable(id)) out.add(id);
  } else {
    for (const id of bound) out.add(id);
  }
  if (s.scopeLocals !== undefined) {
    for (const id of s.scopeLocals) out.add(id);
  }
  return out;
}

/**
 * Build the immutable OracleState verdict from a structural scan.
 *
 * Layer Σ (bound-symbol masking) is LIVE iff an `env` is injected: `validSymbols()` then returns
 * `boundSymbols() ∪ scope-locals`, position-filtered (operator ⇒ callables, argument ⇒ any). With no
 * env it degrades to null — the Layer-S contract ("Σ not modelled, do not constrain symbols").
 * T (expectedType/produces) stays null/true (graceful; type layer not modelled here).
 */
function makeState(s: WasmScanResult, env: OracleEnvΣ | null): OracleState {
  const classes = validNextClasses(s);
  return {
    depth: s.depth,
    inString: s.inString,
    inComment: s.inComment,
    midToken: s.midToken,
    position: s.position,
    formKind: s.formKind,
    strict: s.strict,
    closeable: s.closeable,
    closeSuffix: s.closeSuffix,
    overClosed: s.overClosed,
    validSymbols: (): ReadonlySet<string> | null => computeValidSymbols(s, env),
    // T — not modelled (graceful per the contract).
    expectedType: (): TypeTag | null => null,
    produces: (_id: string, _type: TypeTag): boolean => true,
    validClasses: (): Set<TokenClass> => new Set(classes),
  };
}

class StructuralSession implements OracleSession {
  private prefix: string;
  private readonly env: OracleEnvΣ | null;

  constructor(prefix = "", env: OracleEnvΣ | null = null) {
    this.prefix = prefix;
    this.env = env;
  }

  advance(text: string): void {
    this.prefix += text;
  }

  clone(): OracleSession {
    return new StructuralSession(this.prefix, this.env);
  }

  get state(): OracleState {
    return makeState(scanWasm(this.prefix), this.env);
  }

  get lastClosed(): null {
    return null;
  }

  get failed(): boolean {
    return false;
  }
}

export const structuralScanner: OracleScanner = {
  analyze(prefix: string): OracleState {
    return makeState(scanWasm(prefix), null);
  },
  feasible(prefix: string): boolean {
    return !scanWasm(prefix).overClosed;
  },
  session(prefix?: string): OracleSession {
    return new StructuralSession(prefix ?? "");
  },
};

export function makeSigmaScanner(env: OracleEnvΣ): OracleScanner {
  return {
    analyze(prefix: string): OracleState {
      return makeState(scanWasm(prefix), env);
    },
    feasible(prefix: string): boolean {
      return !scanWasm(prefix).overClosed;
    },
    session(prefix?: string): OracleSession {
      return new StructuralSession(prefix ?? "", env);
    },
  };
}
