// sigma.ts — Layer Σ: bound-symbol masking.
//
// Layer S (scanner.ts) reports the STRUCTURAL parse state at the end of an accepted prefix. Σ
// refines the `atom` class into the SET OF BOUND IDENTIFIERS legal at the cursor — the contract's
// "validSymbols, position-filtered" (the external sift sampler contract's OracleState.validSymbols).
//
// Σ = boundSymbols() ∪ scope-locals, position-filtered:
//   - operator position ⇒ CALLABLES only (a non-callable head is a guaranteed apply-error);
//   - argument position ⇒ any bound symbol;
//   - top / quote ⇒ no constraint (null) — a top-level datum or quoted data may be any symbol.
//
// Two symbol sources, unioned:
//   1. boundSymbols() — the live discovery env, an OracleEnv over the real AmbientRuntime
//      (enumerates __env__ up the parent chain). Grant boundary: Σ enforces the sandbox's
//      binding set for free.
//   2. scope-locals — LEXICAL binders the prefix itself introduces: let/let*/letrec/letrec*
//      bindings, lambda parameters, define'd names. Pure function of the accepted prefix
//      (scope stack threaded alongside depth/position tracking); a binder is in scope for
//      its body region and absent outside it.
//
// GRACEFUL DEGRADATION: no env ⇒ boundSymbols() is empty and callable-vs-not is undecidable, so Σ
// returns null (Layer-S behaviour preserved — "Σ not modelled, do not constrain symbols"). Σ is
// live only when given an env. This null-degradation is the Σ voice of the one conservative-
// narrowing law (NEVER DROP A LEGAL SYMBOL) — docs/static-plane.md §CONSERVATIVE NARROWING.
//
// DESIGN INVARIANT (inherited from S): the scope stack is a pure function of the prefix — no
// lookahead, no backtracking.

import { lexScheme, TokenKind } from "@here.build/arrival-syntax";
import type { CursorPosition, FormKind, OracleEnv } from "./contract.js";

/** The internal env surface Σ consumes: {@link OracleEnv} plus a callable predicate (operator-position
 *  filtering needs to know which bound names are applicable). A callable need not have a known
 *  signature (that's T) — `isCallable` is the cheap structural "could this be a form head" check. */
export interface OracleEnvΣ extends OracleEnv {
  /** True iff the bound value of `id` is applicable (a function / macro / syntax). Drives the
   *  operator-position filter. Unknown names (not bound) ⇒ false. */
  isCallable(id: string): boolean;
}

/** Heads that bind a lambda-list (their first operand is a parameter list, in scope for the body). */
const LAMBDA_HEADS = new Set(["lambda", "named-lambda"]);
/** Reader-macro prefixes that quote the following datum (its symbols are data, not real binders). */
const QUOTE_PREFIXES = new Set(["'", "`"]);

/**
 * The role of a scope frame — drives WHICH atoms inside it bind, and how deep `locals` is visible.
 *   - "lambda-list"      a lambda's parameter list `(a b)`: EVERY atom is a parameter.
 *   - "define-sig"       a curried define's signature `(f a b)`: EVERY atom binds (f and its params).
 *   - "let-binding-list" the `((x 1) (y 2))` list of a let-family form: its CHILDREN are pairs.
 *   - "let-pair"         one `(x 1)` pair: the FIRST atom is the bound name.
 *   - "let-form"         a `let`/`let*`/`letrec`/`letrec*` application head frame.
 *   - "lambda-form"      a `lambda`/`named-lambda` application head frame.
 *   - "define-form"      a `define` application head frame.
 *   - "plain"            an ordinary application (no binding role).
 */
type FrameKind =
  | "lambda-list"
  | "define-sig"
  | "let-binding-list"
  | "let-bracket-bindings"
  | "let-pair"
  | "let-form"
  | "lambda-form"
  | "define-form"
  | "plain";

/** One lexical-scope frame on the Σ stack — one per open delimiter, so a `)` pops exactly one. */
interface ScopeFrame {
  /** Names this form brings into scope (parameters / let-bound names / define names). */
  locals: string[];
  /** This frame's binding role. */
  kind: FrameKind;
  /** The form's head symbol once known (elems ≥ 1), else null. */
  head: string | null;
  /** Completed-element count (0 ⇒ next atom is the head). */
  elems: number;
  /** True after reading the loop symbol of `(let loop ...)`. */
  namedLet: boolean;
  /** True when opened inside `'...'` or `` `...` `` or `(quote ...)`. */
  quoted: boolean;
}

export interface ScopeState {
  inScope: ReadonlySet<string>;
}

function isSigmaOpener(kind: TokenKind): boolean {
  return (
    kind === TokenKind.LParen ||
    kind === TokenKind.LBracket ||
    kind === TokenKind.LBrace ||
    kind === TokenKind.VectorOpen ||
    kind === TokenKind.BytevectorOpen
  );
}

function isSigmaCloser(kind: TokenKind): boolean {
  return kind === TokenKind.RParen || kind === TokenKind.RBracket || kind === TokenKind.RBrace;
}

function isSigmaPrefix(kind: TokenKind): boolean {
  return (
    kind === TokenKind.Quote ||
    kind === TokenKind.Quasiquote ||
    kind === TokenKind.Unquote ||
    kind === TokenKind.UnquoteSplicing ||
    kind === TokenKind.DatumLabelDef
  );
}

/**
 * Walk the accepted prefix via `@here.build/arrival-syntax` and compute the names lexically bound at
 * its end. Supports standard `(let ((x 1)) ...)`, BG2a `(let [alpha 1 beta 2] ...)`, named-let
 * `(let loop ((x 1)) ...)` / `(let loop [x 1] ...)`, and `(lambda [x y] ...)`.
 */
function scanScope(src: string): ScopeState {
  const stack: ScopeFrame[] = [];
  const closedDefines: { depth: number; name: string }[] = [];
  let pendingSkips = 0;
  let skipDepth = 0;
  let pendingQuote = false;

  const addLocal = (frame: ScopeFrame, name: string) => {
    if (name && !QUOTE_PREFIXES.has(name) && !frame.locals.includes(name)) frame.locals.push(name);
  };

  const owningForm = (): ScopeFrame | undefined => {
    for (let i = stack.length - 1; i >= 0; i--) {
      const k = stack[i]!.kind;
      if (k === "let-form" || k === "lambda-form" || k === "define-form") return stack[i];
    }
    return undefined;
  };

  const bindAtom = (frame: ScopeFrame, atom: string) => {
    switch (frame.kind) {
      case "lambda-list":
      case "define-sig": {
        const form = owningForm();
        if (form) addLocal(form, atom);
        break;
      }
      case "let-pair": {
        if (frame.elems === 0) {
          const form = owningForm();
          if (form) addLocal(form, atom);
        }
        break;
      }
      case "let-bracket-bindings": {
        if (frame.elems % 2 === 0) {
          const form = owningForm();
          if (form) addLocal(form, atom);
        }
        break;
      }
      case "let-form": {
        if (frame.elems === 1 && frame.head === "let") {
          frame.namedLet = true;
          addLocal(frame, atom);
        }
        break;
      }
      case "define-form":
        if (frame.elems === 1) {
          addLocal(frame, atom);
          closedDefines.push({ depth: stack.length, name: atom });
        }
        break;
      default:
        break;
    }
  };

  const childRole = (parent: ScopeFrame | undefined, openKind: TokenKind): FrameKind => {
    const isBound = (name: string): boolean =>
      stack.some((f) => f.locals.includes(name)) || closedDefines.some((d) => d.name === name);
    if (!parent || parent.quoted || (parent.head === "quote" && !isBound("quote"))) return "plain";
    if (
      parent.kind === "lambda-form" &&
      parent.elems === 1 &&
      (openKind === TokenKind.LParen || openKind === TokenKind.LBracket)
    ) {
      return "lambda-list";
    }
    if (
      parent.kind === "define-form" &&
      parent.elems === 1 &&
      (openKind === TokenKind.LParen || openKind === TokenKind.LBracket)
    ) {
      return "define-sig";
    }
    const letBindingPos = parent.namedLet ? 2 : 1;
    if (parent.kind === "let-form" && parent.elems === letBindingPos) {
      if (openKind === TokenKind.LBracket) return "let-bracket-bindings";
      if (openKind === TokenKind.LParen) return "let-binding-list";
    }
    if (parent.kind === "let-binding-list" && (openKind === TokenKind.LParen || openKind === TokenKind.LBracket)) {
      return "let-pair";
    }
    return "plain";
  };

  const { tokens } = lexScheme(src, { attachTrivia: false, tolerant: true });
  for (const tok of tokens) {
    if (tok.kind === TokenKind.Directive) continue;

    if (tok.kind === TokenKind.DatumComment) {
      pendingSkips++;
      continue;
    }

    if (skipDepth > 0) {
      if (isSigmaOpener(tok.kind)) skipDepth++;
      else if (isSigmaCloser(tok.kind)) skipDepth--;
      continue;
    }

    if (pendingSkips > 0) {
      if (isSigmaPrefix(tok.kind)) continue;
      if (isSigmaOpener(tok.kind)) {
        pendingSkips--;
        skipDepth = 1;
        continue;
      }
      if (!isSigmaCloser(tok.kind)) {
        if (tok.span[1] < src.length) pendingSkips--;
        continue;
      }
      pendingSkips = 0;
    }

    if (tok.kind === TokenKind.Quote || tok.kind === TokenKind.Quasiquote) {
      pendingQuote = true;
      continue;
    }
    if (isSigmaPrefix(tok.kind)) continue;

    if (isSigmaOpener(tok.kind)) {
      const parent = stack.at(-1);
      const quoteBound = stack.some((f) => f.locals.includes("quote")) || closedDefines.some((d) => d.name === "quote");
      const quoted = pendingQuote || (parent ? parent.quoted || (parent.head === "quote" && !quoteBound) : false);
      pendingQuote = false;
      const kind = quoted ? "plain" : childRole(parent, tok.kind);
      stack.push({ locals: [], kind, head: null, elems: 0, namedLet: false, quoted });
      continue;
    }

    if (isSigmaCloser(tok.kind)) {
      pendingQuote = false;
      stack.pop();
      const parent = stack.at(-1);
      if (parent) parent.elems++;
      continue;
    }

    const wasQuoted = pendingQuote;
    pendingQuote = false;
    if (tok.span[1] === src.length) continue;

    const top = stack.at(-1);
    if (!top) continue;
    if (top.quoted || wasQuoted) {
      top.elems++;
      continue;
    }

    if (tok.kind === TokenKind.Symbol) {
      const isAppFrame =
        top.kind === "plain" || top.kind === "let-form" || top.kind === "lambda-form" || top.kind === "define-form";
      if (top.elems === 0 && isAppFrame) {
        top.head = tok.raw;
        const shadowed = stack.some((f) => f.locals.includes(tok.raw)) || closedDefines.some((d) => d.name === tok.raw);
        if (!shadowed) {
          if (LAMBDA_HEADS.has(tok.raw)) top.kind = "lambda-form";
          else if (tok.raw === "let" || tok.raw === "let*" || tok.raw === "letrec" || tok.raw === "letrec*") {
            top.kind = "let-form";
          } else if (tok.raw === "define") top.kind = "define-form";
        }
      } else {
        bindAtom(top, tok.raw);
      }
    }
    top.elems++;
  }

  const inScope = new Set<string>();
  for (const frame of stack) for (const n of frame.locals) inScope.add(n);
  for (const { depth, name } of closedDefines) {
    if (depth <= stack.length + 1) inScope.add(name);
  }
  return { inScope };
}

/**
 * Compute Σ — the position-filtered set of valid symbols at the cursor — or null when Σ is not
 * modelled (no env, or a quote/top context where symbols are unconstrained).
 *
 * @param prefix    the accepted source prefix (left context).
 * @param position  the Layer-S cursor position (top / operator / argument).
 * @param formKind  the Layer-S enclosing-form kind (quote disables Σ).
 * @param env       the injected discovery env, or null for graceful degradation.
 */
export function computeValidSymbols(
  prefix: string,
  position: CursorPosition,
  formKind: FormKind,
  env: OracleEnvΣ | null,
): ReadonlySet<string> | null {
  // No env ⇒ Σ not modelled (Layer-S degradation): cannot enumerate the binding set nor decide
  // callability, so do not constrain symbols.
  if (!env) return null;
  // Quoted data carries no symbol constraint (`.` and arbitrary symbols are legal there).
  if (formKind === "quote") return null;
  // Top-level: a free-standing datum's head is unconstrained by the bound set per the contract.
  if (position === "top") return null;

  const scope = scanScope(prefix).inScope;
  const bound = env.boundSymbols();

  const out = new Set<string>();
  if (position === "operator") {
    // Operator slot ⇒ callables only. Env-bound names filtered by isCallable; lexical locals included
    // unconditionally (a local CAN be a lambda — Σ must never drop a legal symbol).
    for (const id of bound) if (env.isCallable(id)) out.add(id);
    for (const id of scope) out.add(id);
  } else {
    for (const id of bound) out.add(id);
    for (const id of scope) out.add(id);
  }
  return out;
}
