// scanner.ts — Layer S: the structural validity oracle.
// The oracle S reader in the static plane: docs/static-plane.md §4.2 ORACLE S/Σ.
//
// Implementation of the constraint-kernel oracle's STATIC/STRUCTURAL half.
// Reports the parse state at the end of an ACCEPTED
// PREFIX — paren depth, string/comment, operator-vs-argument position, form kind, whether the
// program is COMPLETE-ABLE here — and the structural next-token classes. Every method is a PURE
// FUNCTION OF THE PREFIX: no lookahead, no backtracking, aligning the constraint with
// autoregressive generation (the model emits token t from 1..t-1 and never revises).
//
// Why a single-pass scanner, not the Lexer FSM:
// The oracle is DEFINED ON TRUNCATED INPUT — EOF is its normal case — but the real Lexer
// (src/reader/Lexer.ts) THROWS `Unterminated` on exactly the truncated prefixes the oracle must
// report gracefully:
//
//   "(foo \"abc"   → Lexer throws; oracle must report { inString: true }
//   "#| open"      → Lexer throws; oracle must report { inComment: true }
//
// A bare paren inside an unterminated string is data, not structure — the oracle must KNOW that,
// and the Lexer can't tell us because it crashes before yielding the state. So Layer S implements
// single-pass prefix semantics verified against an independent minimal S-only reference reader in
// `src/__tests__/oracle-contract.spec.ts`. Shared, non-crashing machinery from arrival is
// `specials.names()` — the reader-macro set ('  ` ,@ , #( …) — which the scanner consults to
// classify quote/quasiquote prefixes.
//
// This scanner AGREES with that independent S-only reference reader on every shared structural field
// for every prefix (docs/static-plane.md §AGREEMENT GATES; contract boundary is `oracle/contract.ts`).
// The contract adds `formKind`/`strict` (strict-vs-lazy axis) and the Σ/T hooks
// (`validSymbols`/`expectedType`/`produces`) — for Layer S those degrade gracefully: Σ/T return
// null/true; formKind/strict derive structurally from the enclosing form's head where cheaply
// knowable, defaulting to application/top.

import { lexScheme, TokenFlags, TokenKind } from "@here.build/arrival-syntax";
import * as specials from "../reader/specials.js";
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

/** Reader-macro prefixes whose following datum is QUOTED (data, not code → lazy, Σ/T off). A subset
 *  of arrival's reader-macro set; the assertion below pins that coupling so a future change to the
 *  Lexer's reader macros surfaces here rather than drifting silently. */
const QUOTE_PREFIXES = new Set(["'", "`"]);
for (const p of QUOTE_PREFIXES) {
  if (!specials.names().includes(p)) {
    throw new Error(`oracle/scanner: quote prefix ${p} is not an arrival reader macro`);
  }
}

/** Special-form heads whose later operands are LAZY arms (run only on a runtime condition). */
const LAZY_HEADS = new Set(["if", "and", "or", "when", "unless", "cond", "case"]);
/** Special-form heads that introduce a lambda-list as their first operand. */
const LAMBDA_HEADS = new Set(["lambda", "define", "named-lambda"]);
/** Special-form heads whose contents are pure data (Σ/T disabled, `.` legal). */
const QUOTE_HEADS = new Set(["quote"]);

/** Per-open-form frame carried down the scan stack. */
interface Frame {
  /** How many COMPLETE elements have been seen in this form (0 ⇒ next atom is the operator). */
  elems: number;
  /** The opening delimiter (`(`, `[`, `{`, `#(`, `#u8(`). */
  open: string;
  /** Matching closing delimiter (`)`, `]`, `}`). */
  close: string;
  /** The operator symbol of this form once known (elems ≥ 1 started with an atom), else null. */
  head: string | null;
  /** True iff this form was opened immediately after a quote/quasiquote reader macro. */
  quoted: boolean;
  /** Local binder names introduced by this frame for shadowing checks. */
  locals: string[];
  /** Structural binder role inside `scan` for lightweight shadowing tracking. */
  role: "lambda-list" | "let-bindings" | "let-bracket-bindings" | "let-pair" | "plain";
  /** True after reading the loop symbol of `(let loop ...)`. */
  namedLet: boolean;
}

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

function openerInfo(kind: TokenKind): { open: string; close: string } | null {
  switch (kind) {
    case TokenKind.LParen:
      return { open: "(", close: ")" };
    case TokenKind.LBracket:
      return { open: "[", close: "]" };
    case TokenKind.LBrace:
      return { open: "{", close: "}" };
    case TokenKind.VectorOpen:
      return { open: "#(", close: ")" };
    case TokenKind.BytevectorOpen:
      return { open: "#u8(", close: ")" };
    default:
      return null;
  }
}

function isCloserKind(kind: TokenKind): boolean {
  return kind === TokenKind.RParen || kind === TokenKind.RBracket || kind === TokenKind.RBrace;
}

function isPrefixKind(kind: TokenKind): boolean {
  return (
    kind === TokenKind.Quote ||
    kind === TokenKind.Quasiquote ||
    kind === TokenKind.Unquote ||
    kind === TokenKind.UnquoteSplicing ||
    kind === TokenKind.DatumComment ||
    kind === TokenKind.DatumLabelDef
  );
}

/**
 * Scan a partial program and report the parse state at its end via `@here.build/arrival-syntax`.
 * Truncation is the normal case: an unterminated string reports `inString:true`, an unterminated
 * block or EOF line comment reports `inComment:true` — never a throw.
 */
export function scan(src: string): ScanResult {
  const wasm = getArrivalWasmSync();
  if (wasm !== null) {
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
  const stack: Frame[] = [];
  let depth = 0;
  let min = 0;
  let mismatched = false;
  let inString = false;
  let inComment = false;
  let inBarSymbol = false;
  let midToken = false;
  let curToken = "";
  let pendingQuote = false;
  let pendingPrefix = false;

  const { tokens } = lexScheme(src, { attachTrivia: true, tolerant: true });
  for (const tok of tokens) {
    const atEnd = tok.span[1] === src.length;
    if (tok.kind === TokenKind.Whitespace) {
      midToken = false;
      curToken = "";
      continue;
    }
    if (tok.kind === TokenKind.LineComment) {
      if (atEnd) inComment = true;
      midToken = false;
      curToken = "";
      continue;
    }
    if (tok.kind === TokenKind.BlockComment) {
      if ((tok.flags & TokenFlags.Unterminated) !== 0) inComment = true;
      midToken = false;
      curToken = "";
      continue;
    }
    if (tok.kind === TokenKind.String) {
      pendingQuote = false;
      pendingPrefix = false;
      if ((tok.flags & TokenFlags.Unterminated) === 0) {
        const top = stack.at(-1);
        if (top) top.elems++;
      } else {
        inString = true;
      }
      midToken = false;
      curToken = "";
      continue;
    }
    const opened = openerInfo(tok.kind);
    if (opened !== null) {
      const parent = stack.at(-1);
      const quoteShadowed = stack.some((f) => f.locals.includes("quote"));
      const quoted =
        pendingQuote ||
        (parent ? parent.quoted || (parent.head !== null && QUOTE_HEADS.has(parent.head) && !quoteShadowed) : false);
      let role: Frame["role"] = "plain";
      if (!quoted && parent && parent.head !== null && !stack.some((f) => f.locals.includes(parent.head!))) {
        if (parent.head === "lambda" && parent.elems === 1 && (opened.open === "(" || opened.open === "[")) {
          role = "lambda-list";
        } else if (
          (parent.head === "let" || parent.head === "let*" || parent.head === "letrec" || parent.head === "letrec*") &&
          parent.elems === (parent.namedLet ? 2 : 1)
        ) {
          role = opened.open === "[" ? "let-bracket-bindings" : opened.open === "(" ? "let-bindings" : "plain";
        } else if (parent.role === "let-bindings" && (opened.open === "(" || opened.open === "[")) {
          role = "let-pair";
        }
      }
      pendingQuote = false;
      pendingPrefix = false;
      depth++;
      stack.push({
        elems: 0,
        open: opened.open,
        close: opened.close,
        head: null,
        quoted,
        locals: [],
        role,
        namedLet: false,
      });
      midToken = false;
      curToken = "";
      continue;
    }
    if (isCloserKind(tok.kind)) {
      pendingQuote = false;
      pendingPrefix = false;
      const top = stack.at(-1);
      if (top !== undefined && top.close !== tok.raw) {
        mismatched = true;
      }
      depth--;
      if (depth < min) min = depth;
      stack.pop();
      const parent = stack.at(-1);
      if (parent) parent.elems++;
      midToken = false;
      curToken = "";
      continue;
    }
    if (isPrefixKind(tok.kind)) {
      pendingPrefix = true;
      if (tok.kind === TokenKind.Quote || tok.kind === TokenKind.Quasiquote) {
        pendingQuote = true;
      }
      const isShortQuoteAbbrev =
        tok.kind === TokenKind.Quote ||
        tok.kind === TokenKind.Quasiquote ||
        tok.kind === TokenKind.Unquote ||
        tok.kind === TokenKind.UnquoteSplicing;
      if (atEnd && isShortQuoteAbbrev) {
        midToken = true;
        curToken = tok.raw;
      } else {
        midToken = false;
        curToken = "";
      }
      continue;
    }
    if (tok.kind === TokenKind.Directive) {
      midToken = atEnd;
      curToken = atEnd ? tok.raw : "";
      continue;
    }

    if (
      tok.kind === TokenKind.Invalid &&
      (tok.flags & TokenFlags.Unterminated) !== 0 &&
      tok.errorMessage?.includes("bar-quoted")
    ) {
      inBarSymbol = true;
    }
    pendingQuote = false;
    pendingPrefix = false;
    if (atEnd) {
      midToken = true;
      curToken = tok.raw;
    } else {
      const top = stack.at(-1);
      if (top) {
        if (top.elems === 0 && tok.kind === TokenKind.Symbol) top.head = tok.raw;
        if (!top.quoted && tok.kind === TokenKind.Symbol) {
          if (top.role === "lambda-list") {
            const owner = stack.at(-2);
            if (owner && tok.raw !== ".") owner.locals.push(tok.raw);
          } else if (top.role === "let-pair" && top.elems === 0) {
            const owner = stack.at(-3);
            if (owner) owner.locals.push(tok.raw);
          } else if (top.role === "let-bracket-bindings" && top.elems % 2 === 0) {
            const owner = stack.at(-2);
            if (owner) owner.locals.push(tok.raw);
          } else if (top.head === "let" && top.elems === 1 && !stack.some((f) => f.locals.includes("let"))) {
            top.namedLet = true;
            top.locals.push(tok.raw);
          }
        }
        top.elems++;
      }
      midToken = false;
      curToken = "";
    }
  }

  const inText = inString || inComment || inBarSymbol;
  const top = stack.at(-1);
  let position: CursorPosition;
  if (depth === 0) position = "top";
  else position = top && top.elems === 0 ? "operator" : "argument";

  const { formKind, strict } = classifyForm(stack, position, curToken, pendingQuote);

  return {
    depth,
    inString,
    inComment,
    midToken,
    position,
    formKind,
    strict,
    closeable: depth === 0 && !inText && !pendingPrefix && !mismatched,
    closeSuffix:
      depth > 0
        ? stack
            .map((f) => f.close)
            .reverse()
            .join("")
        : "",
    overClosed: min < 0 || mismatched,
  };
}

/** Derive the enclosing form's kind + strictness from the open-form stack. `curToken` is the
 *  in-flight token at the cursor (used only to spot a lone quote prefix mid-type). */
function classifyForm(
  stack: Frame[],
  position: CursorPosition,
  curToken: string,
  pendingQuote: boolean,
): { formKind: FormKind; strict: boolean } {
  const top = stack.at(-1);
  if (!top) {
    if (pendingQuote || QUOTE_PREFIXES.has(curToken)) return { formKind: "quote", strict: false };
    // Top level: a form completed here is inevitable ⇒ strict.
    return { formKind: "top", strict: true };
  }

  const isShadowed = (name: string): boolean => stack.some((f) => f.locals.includes(name));

  // A quoted form (opened under ' or `, or whose head is unshadowed `quote`) is pure data: lazy, Σ/T off.
  if (top.quoted || (top.head !== null && QUOTE_HEADS.has(top.head) && !isShadowed(top.head))) {
    return { formKind: "quote", strict: false };
  }

  // Lambda-list: the first operand slot of unshadowed lambda/define/named-lambda is a parameter list.
  if (top.head !== null && LAMBDA_HEADS.has(top.head) && !isShadowed(top.head)) {
    // operand index 1 is the lambda-list; later operands are the (lazy) body.
    if (top.elems === 1 && position === "argument") return { formKind: "lambda-list", strict: false };
    if (top.elems >= 1) return { formKind: "lazy-arm", strict: false };
  }

  // Lazy arms: operands of unshadowed if/and/or/cond/case/when/unless run only on a runtime condition.
  if (top.head !== null && LAZY_HEADS.has(top.head) && !isShadowed(top.head) && position === "argument") {
    return { formKind: "lazy-arm", strict: false };
  }

  // A lone quote/quasiquote prefix being typed at the cursor quotes the next datum.
  if (pendingQuote || QUOTE_PREFIXES.has(curToken)) return { formKind: "quote", strict: false };

  // Default: an ordinary application in a strict position.
  return { formKind: "application", strict: true };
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
 *
 * The session re-scans the accumulated prefix from scratch on each `advance`. That keeps the
 * resumable path always agreeing with `analyze` over the same prefix (asserted by the agreement
 * corpus) and correct by construction; the scan is O(n) and the prefixes are scout-program sized.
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
    // Carry the env into the branch — Σ must stay live on cloned sessions (the per-candidate masking
    // path), and the env is read-only here so sharing the reference is safe.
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
    // Over-closing (a `)` before its `(`) is a real misnesting — not a prefix of any valid program.
    // Everything else (open forms, mid-string, mid-comment, mid-token) is completable.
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
