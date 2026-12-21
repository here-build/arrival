// scanner.ts — Layer S: thin Wasm client over `arrival_engine_wasm::scanOraclePrefix`.
// The structural prefix scanner lives in `crates/arrival-semantic-model/src/static_plane.rs`.

import type {
  CursorPosition,
  FormKind,
  OracleScanner,
  OracleSession,
  OracleState,
  TokenClass,
  TypeTag,
} from "./contract.js";
import { computeValidSymbols, type OracleEnvΣ } from "./sigma.js";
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

/**
 * Scan a partial program and report the parse state at its end via `arrival_engine_wasm`.
 * Truncation is the normal case: an unterminated string reports `inString:true`, an unterminated
 * block or EOF line comment reports `inComment:true` — never a throw.
 */
export function scan(src: string): ScanResult {
  const wasm = getArrivalWasmSync();
  if (wasm === null) {
    throw new Error(
      "arrival engine Wasm module is not initialized; call await initArrivalWasm() or initArrivalWasmSync(bytes) before scan().",
    );
  }
  const r = wasm.scanOraclePrefix(src, null) as ScanResult;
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

/**
 * Build the immutable OracleState verdict from a structural scan.
 *
 * Layer Σ (bound-symbol masking) is LIVE iff an `env` is injected: `validSymbols()` then returns
 * `boundSymbols() ∪ scope-locals`, position-filtered (operator ⇒ callables, argument ⇒ any). With no
 * env it degrades to null — the Layer-S contract ("Σ not modelled, do not constrain symbols").
 * T (expectedType/produces) stays null/true (graceful; type layer not modelled here).
 *
 * `prefix` is the accepted source the scan came from — Σ re-derives its lexical scope from it (a pure
 * function of the prefix, like every other field).
 */
function makeState(s: ScanResult, prefix: string, env: OracleEnvΣ | null): OracleState {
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
    validSymbols: (): ReadonlySet<string> | null => computeValidSymbols(prefix, s.position, s.formKind, env),
    // T — not modelled (graceful per the contract).
    expectedType: (): TypeTag | null => null,
    produces: (_id: string, _type: TypeTag): boolean => true,
    validClasses: (): Set<TokenClass> => new Set(classes),
  };
}

/**
 * A resumable Layer-S session over a growing prefix. `advance` appends accepted text; `state` is
 * the verdict at the current cursor; `clone` branches for per-candidate masking with NO shared
 * mutable state. Layer S is structural-only: `lastClosed` is always null and `failed` always false
 * (no eager evaluation — that is the incremental evaluator, not Layer S).
 */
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
    return makeState(scan(this.prefix), this.prefix, this.env);
  }

  get lastClosed(): null {
    return null;
  }

  get failed(): boolean {
    return false;
  }
}

/**
 * The stateless Layer-S scanner. `analyze` reports the verdict at the end of a whole prefix;
 * `feasible` answers the single query a constrained decoder needs per candidate: "is this partial
 * source the prefix of SOME valid program?" Structurally that is: well-nested (no over-close) and
 * not impossible to complete. `session` opens a resumable session seeded with an optional prefix.
 */
export const structuralScanner: OracleScanner = {
  analyze(prefix: string): OracleState {
    return makeState(scan(prefix), prefix, null);
  },
  feasible(prefix: string): boolean {
    const s = scan(prefix);
    return !s.overClosed;
  },
  session(prefix?: string): OracleSession {
    return new StructuralSession(prefix ?? "");
  },
};

/**
 * Build a Σ-LIVE scanner backed by a discovery `env`. Identical to {@link structuralScanner} for
 * every structural field (S is unchanged), but `validSymbols()` returns the position-filtered
 * bound set instead of null. Sessions opened from it carry the env into clones, so the per-candidate
 * masking path stays Σ-live. `feasible` is unchanged — structural feasibility is env-independent.
 */
export function makeSigmaScanner(env: OracleEnvΣ): OracleScanner {
  return {
    analyze(prefix: string): OracleState {
      return makeState(scan(prefix), prefix, env);
    },
    feasible(prefix: string): boolean {
      return !scan(prefix).overClosed;
    },
    session(prefix?: string): OracleSession {
      return new StructuralSession(prefix ?? "", env);
    },
  };
}
