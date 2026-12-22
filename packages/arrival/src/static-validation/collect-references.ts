// collect-references — validator's SITE-COLLECTING, scope-correct reference walk.
// One `ReferenceOccurrence` per lexically-FREE symbol occurrence, in program order, each
// carrying the span of its innermost enclosing located Pair — raw material for a
// `ReferenceNode` graph.
//
// WHY NOT `provenance/wireframe/free-vars.ts` directly: that walker answers the
// wire-locality LAW — a *set* of names, no spans, deliberately conservative in the
// OVER-approximating direction (an unmodeled head walks as a plain application, so a
// missed binder yields an extra "free" name — harmless for locality, poison for an
// error-tier diagnostic). This walker shares free-vars' binder arms 1:1 (same local-copy
// convention prelude.ts/slice.ts/free-vars.ts each document) and extends them with what
// an error-tier soundness contract demands and a set-shaped FV cannot carry:
//
//   • SITES — every occurrence is (name × span), not a deduplicated name;
//   • MACRO FIREWALL — a call head resolving to a macro walks its interior by ternary
//     `macroAttribute`: "expression" ⇒ ordinary expression space; "opaque"/"binder" ⇒
//     interior contributes NOTHING — under-report, never lie. Binder-macro formals are
//     NOT expression space; walking them as such would be a false positive;
//   • `try` scope-correctness — `(try body (catch (var) handler…) (finally …))` binds
//     the catch variable for its handlers; `catch`/`finally` are structural literals;
//   • `define-macro`/`define-syntax` interiors SKIPPED — a macro body's free variables
//     name the EXPANSION env, outside this pass;
//   • INTERNAL-DEFINE letrec* scoping — every body SEQUENCE pre-collects its
//     define/define-macro/define-syntax names before walking any form, so
//     `(define (a) (b)) (define (b) 1)` sibling references bind both ways. Pre-pass
//     collects defines ANYWHERE in the sequence (not only R7RS §5.3.2's leading run) —
//     over-binding relative to the spec, which UNDER-reports: safe for the error tier.
//
// Non-variables excluded (mirrors free-vars): keyword symbols (`:foo`), gensyms,
// quoted/vector datum. LIMIT (shared with free-vars): reader collection literals
// (`[…]`/`{…}`) evaluate elements in code position but walk as datum here — under-
// report, never a false positive.

import { APair } from "../values/primitives/APair.js";
import { ASymbol } from "../values/primitives/ASymbol.js";
import { AVector } from "../values/primitives/AVector.js";
import { ADict } from "../values/primitives/ADict.js";
import { isUnquoteForm } from "../reader/dict-grammar.js";
import type { SourceLocation } from "../errors.js";
import type { SchemeValue } from "../values/types.js";

/** The macro-firewall ternary walk attribute (mirrors `DefineSyntaxSymbolDef["macroAttribute"]`). */
export type MacroWalkAttribute = "opaque" | "expression" | "binder";

/** One lexically-free symbol occurrence — the raw material of a `ReferenceNode`.
 *  `span` is the innermost enclosing located Pair's location (symbols themselves carry
 *  no `__location__`; only Pairs do — reader/Parser.ts) — `undefined` only for a form
 *  with no located enclosing Pair (a bare top-level symbol, or synthetic input). */
export interface ReferenceOccurrence {
  readonly name: string;
  readonly span: SourceLocation | undefined;
}

export interface CollectReferencesOptions {
  /** Names bound OUTSIDE the walked form that must not report — the program's own
   *  top-level VALUE definition names (the macro-aware first sweep's `define`
   *  arm; its macro names travel through `macroPolicyOf` instead, so their call-site
   *  interiors keep the firewall). */
  readonly initialBound?: ReadonlySet<string>;
  /** The macro-firewall ternary policy for a call head that is not lexically shadowed:
   *  `"expression"` walks arguments normally, `"opaque"`/`"binder"` firewall the
   *  interior, `undefined` means "not a macro" (ordinary application walk). */
  readonly macroPolicyOf?: (name: string) => MacroWalkAttribute | undefined;
  /** Top-level keyword aliases `(define fn lambda)` mapping alias -> kernel form name. */
  readonly keywordAliases?: ReadonlyMap<string, string>;
}

const DEFINE_HEADS: ReadonlySet<string> = new Set([
  "define",
  "define/overridable",
  "define-syntax",
  "define-syntax-rule",
]);

/** Interned symbol's string name; null for a gensym (never a lexical variable). */
function nameOf(s: ASymbol): string | null {
  return typeof s.__name__ === "string" ? s.__name__ : null;
}

/** Keyword-shaped names (`:foo`) are self-typed accessors, not env lookups. */
const isKeywordName = (name: string): boolean => name.length > 1 && name.startsWith(":");

/** Elements of a (possibly improper) pair chain; the dotted tail appended last. */
function chainOf(n: unknown): unknown[] {
  const out: unknown[] = [];
  let cur: unknown = n;
  while (cur instanceof APair) {
    out.push(cur.car);
    cur = cur.cdr;
  }
  if (cur instanceof ASymbol) out.push(cur);
  return out;
}

/** One binding of a binder form: its name (null for a gensym) and the forms after it —
 *  `[init]` for let-family, `[init, step…]` for `do`. */
interface BindingEntry {
  readonly name: string | null;
  readonly rest: unknown[];
}

/** The binding list of a let-family / `do` form, read the way the evaluator's
 *  `normalizeBindings` reads it (evaluator.ts): a bracket whole-list `[a 1 b 2]` (let-family
 *  only — `do` refuses it, a runtime door) pairs elements up; a paren list holds `(name init…)`
 *  pairs or bracket `[name init…]` entries. `#(…)` and malformed entries yield nothing here —
 *  the evaluator doors them. ONE reader for every binder arm. */
function readBindings(bindings: unknown, allowWholeList: boolean): BindingEntry[] {
  const out: BindingEntry[] = [];
  const entry = (name: unknown, rest: unknown[]): void => {
    if (name instanceof ASymbol) out.push({ name: nameOf(name), rest });
  };
  if (bindings instanceof AVector) {
    if (!bindings.evalElements || !allowWholeList) return out;
    const els = bindings.__vector__;
    for (let i = 0; i + 1 < els.length; i += 2) entry(els[i], [els[i + 1]]);
    return out;
  }
  for (const b of chainOf(bindings)) {
    if (b instanceof AVector && b.evalElements) entry(b.__vector__[0], b.__vector__.slice(1));
    else if (b instanceof APair) entry(b.car, chainOf(b.cdr));
  }
  return out;
}

/** Formal-parameter names of a lambda formals datum (proper/improper/bare-rest/bracket). */
function formalNames(formals: unknown): string[] {
  const out: string[] = [];
  if (formals instanceof ASymbol) {
    const n = nameOf(formals);
    if (n !== null) out.push(n);
    return out;
  }
  if (formals instanceof AVector && formals.evalElements) {
    for (const el of formals.__vector__) {
      if (el instanceof ASymbol) {
        const n = nameOf(el);
        if (n !== null) out.push(n);
      }
    }
    return out;
  }
  let cur: unknown = formals;
  while (cur instanceof APair) {
    if (cur.car instanceof ASymbol) {
      const n = nameOf(cur.car);
      if (n !== null) out.push(n);
    }
    cur = cur.cdr;
  }
  if (cur instanceof ASymbol) {
    const n = nameOf(cur);
    if (n !== null) out.push(n); // dotted rest formal
  }
  return out;
}

/** The name a top-level-shaped `define`/`define/overridable`/`define-syntax`/`define-syntax-rule` form binds. Null for anything else. */
export function definitionOf(form: unknown): { readonly name: string; readonly head: string } | null {
  if (!(form instanceof APair) || !(form.car instanceof ASymbol)) return null;
  const head = nameOf(form.car);
  if (head === null || !DEFINE_HEADS.has(head)) return null;
  if (!(form.cdr instanceof APair)) return null;
  const target = form.cdr.car;
  if (target instanceof APair && target.car instanceof ASymbol) {
    const n = nameOf(target.car);
    return n === null ? null : { name: n, head };
  }
  if (target instanceof AVector && target.evalElements && target.__vector__[0] instanceof ASymbol) {
    const n = nameOf(target.__vector__[0]);
    return n === null ? null : { name: n, head };
  }
  if (target instanceof ASymbol) {
    const n = nameOf(target);
    return n === null ? null : { name: n, head };
  }
  return null;
}

/**
 * Every lexically-free symbol occurrence of `form`, in first-encounter (program)
 * order, each with the innermost enclosing located Pair's span. Bound occurrences
 * against the LEXICAL scope only — resolution against the program vocabulary is the
 * graph builder's job (a free occurrence of a chain-bound name IS emitted here; it
 * resolves to a BindingNode/DoorNode there).
 */
export function collectReferences(form: SchemeValue, opts: CollectReferencesOptions = {}): ReferenceOccurrence[] {
  const out: ReferenceOccurrence[] = [];
  const seen = new Set<unknown>(); // cyclic-datum guard (mirrors free-vars)
  const initial = opts.initialBound ?? new Set<string>();
  const keywordAliases = opts.keywordAliases ?? new Map<string, string>();
  const macroPolicyOf = opts.macroPolicyOf ?? ((): undefined => undefined);

  const emit = (name: string, span: SourceLocation | undefined): void => {
    out.push({ name, span });
  };

  /** Walk a BODY SEQUENCE with the internal-define letrec* pre-pass: the
   *  sequence's own definition names bind for EVERY form in it, both directions. */
  const walkForms = (
    forms: readonly unknown[],
    bound: ReadonlySet<string>,
    localMacros: ReadonlySet<string>,
    span: SourceLocation | undefined,
  ): void => {
    const names: string[] = [];
    const mNames: string[] = [];
    const collect = (fs: readonly unknown[]): void => {
      for (const f of fs) {
        const def = definitionOf(f);
        if (def !== null && !bound.has(def.head)) {
          if (def.head === "define" || def.head === "define/overridable") names.push(def.name);
          else mNames.push(def.name);
        } else if (f instanceof APair && f.car instanceof ASymbol && nameOf(f.car) === "begin" && !bound.has("begin")) {
          // `(begin (define …))` splices into the enclosing body (R7RS §5.3.2).
          collect(chainOf(f.cdr));
        }
      }
    };
    collect(forms);
    const inner = names.length === 0 ? bound : new Set([...bound, ...names]);
    const innerMacros = mNames.length === 0 ? localMacros : new Set([...localMacros, ...mNames]);
    for (const f of forms) walk(f, inner, innerMacros, span);
  };
  const walkBody = (
    body: unknown,
    bound: ReadonlySet<string>,
    localMacros: ReadonlySet<string>,
    span: SourceLocation | undefined,
  ): void => {
    walkForms(chainOf(body), bound, localMacros, span);
  };
  /** A cond/case clause body: unshadowed leading `=>` is structural, not a variable. */
  const walkClauseBodyItems = (
    items: readonly unknown[],
    bound: ReadonlySet<string>,
    localMacros: ReadonlySet<string>,
    span: SourceLocation | undefined,
  ): void => {
    const filtered =
      items.length === 2 && !bound.has("=>") && items[0] instanceof ASymbol && nameOf(items[0]) === "=>"
        ? [items[1]]
        : items;
    walkForms(filtered, bound, localMacros, span);
  };

  const walk = (
    n: unknown,
    bound: ReadonlySet<string>,
    localMacros: ReadonlySet<string>,
    span: SourceLocation | undefined,
  ): void => {
    if (n instanceof ASymbol) {
      const name = nameOf(n);
      if (name === null || isKeywordName(name)) return;
      if (!bound.has(name) && !localMacros.has(name) && !initial.has(name)) emit(name, span);
      return;
    }
    if (n instanceof AVector && n.evalElements) {
      if (seen.has(n)) return;
      seen.add(n);
      const loc = n.location ?? span;
      for (const el of n.__vector__) walk(el, bound, localMacros, loc);
      return;
    }
    if (ADict.isDictLiteral(n)) {
      if (seen.has(n)) return;
      seen.add(n);
      const loc = n.location ?? span;
      const forms = n.literalForms;
      for (let i = 0; i + 1 < forms.length; i += 2) {
        const k = forms[i]!;
        if (isUnquoteForm(k) && k instanceof APair) {
          walk(k.cdr instanceof APair ? k.cdr.car : k.cdr, bound, localMacros, loc);
        }
        walk(forms[i + 1]!, bound, localMacros, loc);
      }
      return;
    }
    if (!(n instanceof APair)) return;
    if (seen.has(n)) return;
    seen.add(n);
    const loc = n.location ?? span;

    const head = n.car;
    if (head instanceof ASymbol) {
      const form_ = nameOf(head);
      if (form_ !== null && !bound.has(form_)) {
        if (localMacros.has(form_)) return;
        const effectiveForm = initial.has(form_) ? keywordAliases.get(form_) : form_;
        if (effectiveForm !== undefined) {
          switch (effectiveForm) {
            case "quote":
              return;
            case "quasiquote": {
              const arg = n.cdr instanceof APair ? n.cdr.car : undefined;
              walkQuasi(arg, 1, bound, localMacros, loc);
              return;
            }
            case "lambda": {
              if (!(n.cdr instanceof APair)) return;
              const params = formalNames(n.cdr.car);
              walkBody(n.cdr.cdr, new Set([...bound, ...params]), localMacros, loc);
              return;
            }
            case "let": {
              if (!(n.cdr instanceof APair)) return;
              if (n.cdr.car instanceof ASymbol) {
                const loopName = nameOf(n.cdr.car);
                const afterName = n.cdr.cdr;
                if (!(afterName instanceof APair)) return;
                const names: string[] = loopName === null ? [] : [loopName];
                for (const b of readBindings(afterName.car, true)) {
                  if (b.name !== null) names.push(b.name);
                  if (b.rest.length > 0) walk(b.rest[0], bound, localMacros, loc);
                }
                walkBody(afterName.cdr, new Set([...bound, ...names]), localMacros, loc);
                return;
              }
              const names: string[] = [];
              for (const b of readBindings(n.cdr.car, true)) {
                if (b.name !== null) names.push(b.name);
                if (b.rest.length > 0) walk(b.rest[0], bound, localMacros, loc);
              }
              walkBody(n.cdr.cdr, new Set([...bound, ...names]), localMacros, loc);
              return;
            }
            case "let*": {
              if (!(n.cdr instanceof APair)) return;
              let cur: ReadonlySet<string> = bound;
              for (const b of readBindings(n.cdr.car, true)) {
                if (b.rest.length > 0) walk(b.rest[0], cur, localMacros, loc);
                if (b.name !== null) cur = new Set([...cur, b.name]);
              }
              walkBody(n.cdr.cdr, cur, localMacros, loc);
              return;
            }
            case "letrec":
            case "letrec*": {
              if (!(n.cdr instanceof APair)) return;
              const names: string[] = [];
              const inits: unknown[] = [];
              for (const b of readBindings(n.cdr.car, true)) {
                if (b.name !== null) names.push(b.name);
                if (b.rest.length > 0) inits.push(b.rest[0]);
              }
              const all = new Set([...bound, ...names]);
              for (const init of inits) walk(init, all, localMacros, loc);
              walkBody(n.cdr.cdr, all, localMacros, loc);
              return;
            }
            case "let-syntax":
            case "letrec-syntax": {
              if (!(n.cdr instanceof APair)) return;
              const mNames: string[] = [];
              for (const b of readBindings(n.cdr.car, false)) {
                if (b.name !== null) mNames.push(b.name);
              }
              // Do NOT walk transformer specs in b.rest (syntax-symbol-define-migration.test.ts);
              // DO walk the body with claw names bound as local opaque macros.
              walkBody(n.cdr.cdr, bound, new Set([...localMacros, ...mNames]), loc);
              return;
            }
            case "do": {
              if (!(n.cdr instanceof APair)) return;
              const names: string[] = [];
              const laters: unknown[] = [];
              for (const b of readBindings(n.cdr.car, false)) {
                if (b.name !== null) names.push(b.name);
                if (b.rest.length > 0) walk(b.rest[0], bound, localMacros, loc);
                for (const step of b.rest.slice(1)) laters.push(step);
              }
              const inner = new Set([...bound, ...names]);
              for (const step of laters) walk(step, inner, localMacros, loc);
              walkBody(n.cdr.cdr, inner, localMacros, loc);
              return;
            }
            case "define": {
              if (!(n.cdr instanceof APair)) return;
              const target = n.cdr.car;
              if (target instanceof APair) {
                const fnName = target.car instanceof ASymbol ? nameOf(target.car) : null;
                const params = formalNames(target.cdr);
                const inner = new Set([
                  ...bound,
                  // eslint-disable-next-line unicorn/no-negated-condition -- include the define name only when it is a symbol
                  ...(fnName !== null ? [fnName] : []),
                  ...params,
                ]);
                walkBody(n.cdr.cdr, inner, localMacros, loc);
                return;
              }
              if (target instanceof ASymbol) {
                const dn = nameOf(target);
                const inner = dn === null ? bound : new Set([...bound, dn]);
                walkBody(n.cdr.cdr, inner, localMacros, loc);
                return;
              }
              break;
            }
            case "define-syntax":
            case "define-syntax-rule":
              return;
            case "try": {
              if (!(n.cdr instanceof APair)) return;
              walk(n.cdr.car, bound, localMacros, loc);
              for (const clause of chainOf(n.cdr.cdr)) {
                if (!(clause instanceof APair) || !(clause.car instanceof ASymbol)) continue;
                const marker = nameOf(clause.car);
                if (marker === null || bound.has(marker)) continue;
                if (marker === "catch") {
                  const rest = clause.cdr;
                  if (!(rest instanceof APair)) continue;
                  const varSpec = rest.car;
                  const varName =
                    varSpec instanceof APair && varSpec.car instanceof ASymbol ? nameOf(varSpec.car) : null;
                  const inner = varName === null ? bound : new Set([...bound, varName]);
                  walkBody(rest.cdr, inner, localMacros, loc);
                } else if (marker === "finally") {
                  walkBody(clause.cdr, bound, localMacros, loc);
                }
              }
              return;
            }
            case "cond": {
              for (const clause of chainOf(n.cdr)) {
                const parts =
                  clause instanceof AVector && clause.evalElements
                    ? [...clause.__vector__]
                    : clause instanceof APair
                      ? chainOf(clause)
                      : null;
                if (parts === null || parts.length === 0) continue;
                const test = parts[0];
                const isElse =
                  test instanceof ASymbol &&
                  ((!bound.has("else") && nameOf(test) === "else") || nameOf(test) === ":else");
                if (!isElse) walk(test, bound, localMacros, loc);
                walkClauseBodyItems(parts.slice(1), bound, localMacros, loc);
              }
              return;
            }
            case "case": {
              const parts = chainOf(n.cdr);
              if (parts.length > 0) walk(parts[0], bound, localMacros, loc);
              for (const clause of parts.slice(1)) {
                const clauseParts =
                  clause instanceof AVector && clause.evalElements
                    ? [...clause.__vector__]
                    : clause instanceof APair
                      ? chainOf(clause)
                      : null;
                if (clauseParts === null || clauseParts.length === 0) continue;
                walkClauseBodyItems(clauseParts.slice(1), bound, localMacros, loc);
              }
              return;
            }
            case "when":
            case "unless":
            case "while": {
              if (!(n.cdr instanceof APair)) return;
              walk(n.cdr.car, bound, localMacros, loc);
              walkBody(n.cdr.cdr, bound, localMacros, loc);
              return;
            }
            case "begin":
            case "if":
            case "and":
            case "or": {
              if (effectiveForm === "begin") {
                walkBody(n.cdr, bound, localMacros, loc);
                return;
              }
              for (const el of chainOf(n.cdr)) walk(el, bound, localMacros, loc);
              return;
            }
            default: {
              const policy = macroPolicyOf(effectiveForm);
              if (policy !== undefined) {
                if (!initial.has(effectiveForm)) emit(effectiveForm, loc);
                if (policy === "expression") {
                  for (const el of chainOf(n.cdr)) walk(el, bound, localMacros, loc);
                }
                return;
              }
              break;
            }
          }
        }
      }
    }
    // Application (or unmodeled / shadowed form): every element is expression space.
    for (const el of chainOf(n)) walk(el, bound, localMacros, loc);
  };

  /** Quasiquote space: symbols are data except under unshadowed `unquote`/`unquote-splicing`
   *  at depth 1; nested quasiquote increments depth (R7RS nesting). */
  const walkQuasi = (
    n: unknown,
    depth: number,
    bound: ReadonlySet<string>,
    localMacros: ReadonlySet<string>,
    span: SourceLocation | undefined,
  ): void => {
    if (n instanceof AVector) {
      if (seen.has(n)) return;
      seen.add(n);
      const loc = n.location ?? span;
      for (const el of n.__vector__) walkQuasi(el, depth, bound, localMacros, loc);
      return;
    }
    if (ADict.isDictLiteral(n)) {
      if (seen.has(n)) return;
      seen.add(n);
      const loc = n.location ?? span;
      for (const el of n.literalForms) walkQuasi(el, depth, bound, localMacros, loc);
      return;
    }
    if (!(n instanceof APair)) return;
    if (seen.has(n)) return;
    seen.add(n);
    const loc = n.location ?? span;
    const head = n.car;
    if (head instanceof ASymbol) {
      const hn = nameOf(head);
      if (hn !== null && !bound.has(hn)) {
        if (hn === "unquote" || hn === "unquote-splicing") {
          const arg = n.cdr instanceof APair ? n.cdr.car : undefined;
          if (depth === 1) walk(arg, bound, localMacros, loc);
          else walkQuasi(arg, depth - 1, bound, localMacros, loc);
          return;
        }
        if (hn === "quasiquote") {
          const arg = n.cdr instanceof APair ? n.cdr.car : undefined;
          walkQuasi(arg, depth + 1, bound, localMacros, loc);
          return;
        }
      }
    }
    for (const el of chainOf(n)) walkQuasi(el, depth, bound, localMacros, loc);
  };

  walk(form, new Set<string>(), new Set<string>(), form instanceof APair ? form.location : undefined);
  return out;
}
