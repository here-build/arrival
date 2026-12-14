/**
 * Binding-aware free variables for wire-locality at emission:
 * `FV(body) ⊆ params ∪ prelude-names`. Not `referencedSymbols` (counts bound
 * locals + quoted data — wrong for hermetic demand).
 *
 * Scope-aware over CLASSIFIED_SPECIAL_FORMS + define/case/quasiquote/while. Unmodeled
 * heads walk as applications (over-approx FV — never miss a free name).
 * Excluded: keywords, gensyms, quoted/vector data.
 */

import {
  bindingEntries,
  clauseElements,
  isPair,
  isSymbol,
  kindOf,
  literalElements,
  symSourceName,
  walkQuasi,
  type DuckPair,
  type DuckSymbol,
} from "../surface.js";

function nameOf(s: DuckSymbol): string | null {
  return typeof s.__name__ === "string" ? s.__name__ : null;
}

const isKeywordName = (name: string): boolean => name.length > 1 && name.startsWith(":");

function chainOf(n: unknown): unknown[] {
  const out: unknown[] = [];
  const visited = new Set<unknown>();
  let cur: unknown = n;
  while (isPair(cur)) {
    if (visited.has(cur)) break;
    visited.add(cur);
    out.push(cur.car);
    cur = cur.cdr;
  }
  if (!isPair(cur) && kindOf(cur) !== "nil" && cur !== undefined && cur !== null) out.push(cur);
  return out;
}

function formalNames(formals: unknown): string[] {
  const out: string[] = [];
  if (isSymbol(formals)) {
    const n = nameOf(formals);
    if (n !== null) out.push(n);
    return out;
  }
  if (kindOf(formals) === "vector" && (formals as { evalElements?: boolean }).evalElements === true) {
    const vec = (formals as { __vector__?: readonly unknown[] }).__vector__;
    if (Array.isArray(vec)) {
      for (const el of vec) {
        if (isSymbol(el)) {
          const n = nameOf(el);
          if (n !== null) out.push(n);
        }
      }
    }
    return out;
  }
  const visited = new Set<unknown>();
  let cur: unknown = formals;
  while (isPair(cur)) {
    if (visited.has(cur)) break;
    visited.add(cur);
    if (isSymbol(cur.car)) {
      const n = nameOf(cur.car);
      if (n !== null) out.push(n);
    }
    cur = cur.cdr;
  }
  if (isSymbol(cur)) {
    const n = nameOf(cur);
    if (n !== null) out.push(n); // dotted rest formal
  }
  return out;
}

export interface FreeVarsOptions {
  /** Cut subterms are opaque holes — not this body's FV. */
  readonly cuts?: ReadonlyMap<unknown, unknown>;
  /** Bare-name occurrence cuts keyed by the operand cons cell holding the symbol. */
  readonly occurrenceCuts?: ReadonlyMap<unknown, unknown>;
  /** Bare-name occurrence cuts keyed by `(container, elementIndex)` for `[...]`/`{...}` literals. */
  readonly elementCuts?: ReadonlyMap<unknown, ReadonlyMap<number, unknown>>;
  /** Subtree rewrites applied dynamically during emission (e.g. stripped dropped forms / internal define lambdas). */
  readonly rewrites?: ReadonlyMap<unknown, unknown>;
  /** The cons cell holding `form` itself, when `form` is a bare-name occurrence. */
  readonly formCell?: unknown;
  /** The `(container, index)` literal element holding `form`, when `form` came from `[...]` / `{...}`. */
  readonly formElement?: { readonly container: unknown; readonly index: number };
}

/** Free names in first-encounter order (drives wire param order). */
export function freeVars(form: unknown, opts: FreeVarsOptions = {}): Set<string> {
  if (
    opts.formElement !== undefined &&
    opts.elementCuts?.get(opts.formElement.container)?.has(opts.formElement.index)
  ) {
    return new Set<string>();
  }
  const out = new Set<string>();
  const seen = new Set<unknown>();

  const walkBody = (body: unknown, bound: ReadonlySet<string>): void => {
    let bodyBound = bound;
    if (!bound.has("define")) {
      const defined: string[] = [];
      for (const stmt of chainOf(body)) {
        if (!isPair(stmt) || !isSymbol(stmt.car) || symSourceName(stmt.car) !== "define") continue;
        if (!isPair(stmt.cdr)) continue;
        const target = stmt.cdr.car;
        const dn = isPair(target)
          ? isSymbol(target.car)
            ? nameOf(target.car)
            : null
          : isSymbol(target)
            ? nameOf(target)
            : null;
        if (dn !== null) defined.push(dn);
      }
      if (defined.length > 0) bodyBound = new Set([...bound, ...defined]);
    }
    walkCells(body, bodyBound);
  };

  const walk = (n: unknown, bound: ReadonlySet<string>, cell?: unknown): void => {
    if (opts.cuts?.has(n)) return;
    const rewritten = opts.rewrites?.get(n);
    if (rewritten !== undefined && rewritten !== n) {
      walk(rewritten, bound, cell);
      return;
    }
    if (isSymbol(n)) {
      if (cell !== undefined && opts.occurrenceCuts?.has(cell)) return; // cut bare-name occurrence
      const name = nameOf(n);
      if (name === null || isKeywordName(name)) return;
      if (!bound.has(name)) out.add(name);
      return;
    }
    if (!isPair(n)) {
      // `[…]` / `{…}` literals are EVALUATED (their elements are expressions).
      const els = literalElements(n);
      if (els !== undefined && !seen.has(n)) {
        seen.add(n);
        try {
          const elCuts = opts.elementCuts?.get(n);
          for (let i = 0; i < els.length; i++) {
            if (elCuts?.has(i)) continue;
            walk(els[i], bound);
          }
        } finally {
          seen.delete(n);
        }
      }
      return;
    }
    if (seen.has(n)) return;
    seen.add(n);
    try {
      const head = n.car;
      if (isSymbol(head)) {
        const form_ = symSourceName(head);
        const notShadowed = typeof head.__name__ !== "string" || !bound.has(form_);
        if (notShadowed) {
          switch (form_) {
            case "quote":
              return;
            case "quasiquote": {
              const arg = isPair(n.cdr) ? n.cdr.car : undefined;
              walkQuasi(arg, 1, (u, ucell) => walk(u, bound, ucell));
              return;
            }
            case "lambda": {
              if (!isPair(n.cdr)) return;
              const params = formalNames(n.cdr.car);
              walkBody(n.cdr.cdr, new Set([...bound, ...params]));
              return;
            }
            case "let": {
              if (!isPair(n.cdr)) return;
              if (isSymbol(n.cdr.car)) {
                const loopName = nameOf(n.cdr.car);
                const afterName = n.cdr.cdr;
                if (!isPair(afterName)) return;
                const names: string[] = loopName === null ? [] : [loopName];
                for (const b of bindingEntries(afterName.car)) {
                  names.push(b.name);
                  if (b.rest.length > 0) walk(b.rest[0], bound, b.cells?.[0]);
                }
                walkBody(afterName.cdr, new Set([...bound, ...names]));
                return;
              }
              const names: string[] = [];
              for (const b of bindingEntries(n.cdr.car)) {
                names.push(b.name);
                if (b.rest.length > 0) walk(b.rest[0], bound, b.cells?.[0]);
              }
              walkBody(n.cdr.cdr, new Set([...bound, ...names]));
              return;
            }
            case "let*": {
              if (!isPair(n.cdr)) return;
              let cur = new Set(bound);
              for (const b of bindingEntries(n.cdr.car)) {
                if (b.rest.length > 0) walk(b.rest[0], cur, b.cells?.[0]);
                cur = new Set([...cur, b.name]);
              }
              walkBody(n.cdr.cdr, cur);
              return;
            }
            case "letrec":
            case "letrec*": {
              if (!isPair(n.cdr)) return;
              const names: string[] = [];
              const inits: { form: unknown; cell: unknown }[] = [];
              for (const b of bindingEntries(n.cdr.car)) {
                names.push(b.name);
                if (b.rest.length > 0) inits.push({ form: b.rest[0], cell: b.cells?.[0] });
              }
              const all = new Set([...bound, ...names]);
              for (const init of inits) walk(init.form, all, init.cell);
              walkBody(n.cdr.cdr, all);
              return;
            }
            case "do": {
              if (!isPair(n.cdr)) return;
              const names: string[] = [];
              const laters: unknown[] = [];
              for (const b of bindingEntries(n.cdr.car, false)) {
                names.push(b.name);
                if (b.rest.length > 0) walk(b.rest[0], bound, b.cells?.[0]);
                for (const step of b.rest.slice(1)) laters.push(step);
              }
              const inner = new Set([...bound, ...names]);
              for (const step of laters) walk(step, inner);
              const afterBindings = n.cdr.cdr;
              if (isPair(afterBindings)) {
                for (const el of clauseElements(afterBindings.car) ?? []) walk(el, inner);
                walkBody(afterBindings.cdr, inner);
              }
              return;
            }
            case "define": {
              if (!isPair(n.cdr)) return;
              const target = n.cdr.car;
              if (isPair(target)) {
                const fnName = isSymbol(target.car) ? nameOf(target.car) : null;
                const params = formalNames(target.cdr);
                const inner = new Set([...bound, ...(fnName === null ? [] : [fnName]), ...params]);
                walkBody(n.cdr.cdr, inner);
                return;
              }
              if (isSymbol(target)) {
                const dn = nameOf(target);
                const inner = dn === null ? bound : new Set([...bound, dn]);
                walkBody(n.cdr.cdr, inner);
                return;
              }
              break;
            }
            case "try": {
              if (!isPair(n.cdr)) return;
              const visited = new Set<unknown>();
              let cur: unknown = n.cdr;
              while (isPair(cur)) {
                if (visited.has(cur)) break;
                visited.add(cur);
                const clause = cur.car;
                const marker =
                  isPair(clause) &&
                  isSymbol(clause.car) &&
                  (typeof clause.car.__name__ !== "string" || !bound.has(symSourceName(clause.car)))
                    ? symSourceName(clause.car)
                    : null;
                if (marker === "catch") {
                  const rest = (clause as DuckPair).cdr;
                  if (isPair(rest)) {
                    const varSpec = rest.car;
                    const varName = isPair(varSpec) && isSymbol(varSpec.car) ? nameOf(varSpec.car) : null;
                    const inner = varName === null ? bound : new Set([...bound, varName]);
                    walkBody(rest.cdr, inner);
                  }
                } else if (marker === "finally") {
                  walkBody((clause as DuckPair).cdr, bound);
                } else {
                  walk(clause, bound, cur);
                }
                cur = cur.cdr;
              }
              return;
            }
            case "guard": {
              if (!isPair(n.cdr)) return;
              const spec = n.cdr.car;
              if (isPair(spec)) {
                const varName = isSymbol(spec.car) ? nameOf(spec.car) : null;
                const inner = varName === null ? bound : new Set([...bound, varName]);
                walkCondClauses(spec.cdr, inner);
              }
              walkBody(n.cdr.cdr, bound);
              return;
            }
            case "cond": {
              walkCondClauses(n.cdr, bound);
              return;
            }
            case "define-syntax":
            case "define-syntax-rule":
              return;
            case "let-syntax":
            case "letrec-syntax": {
              if (!isPair(n.cdr)) return;
              const macroNames = bindingEntries(n.cdr.car, false).map((b) => b.name);
              walkBody(n.cdr.cdr, new Set([...bound, ...macroNames]));
              return;
            }
            case "case": {
              const parts = chainOf(n.cdr);
              if (parts.length > 0) walk(parts[0], bound, n.cdr);
              for (const clause of parts.slice(1)) {
                const els = clauseElements(clause);
                if (els === undefined) continue;
                const hasArrow =
                  els.length >= 3 &&
                  isSymbol(els[1]) &&
                  (typeof els[1].__name__ !== "string" || !bound.has("=>")) &&
                  symSourceName(els[1]) === "=>";
                els.forEach((bodyForm, i) => {
                  if (i === 0) return;
                  if (hasArrow && i === 1) return;
                  let cell: unknown;
                  if (isPair(clause)) {
                    cell = clause;
                    for (let k = 0; k < i && isPair(cell); k++) cell = (cell as DuckPair).cdr;
                  }
                  walk(bodyForm, bound, cell);
                });
              }
              return;
            }
            case "begin":
            case "if":
            case "when":
            case "unless":
            case "and":
            case "or":
            case "set!":
            case "while": {
              walkCells(n.cdr, bound);
              return;
            }
            default:
              break;
          }
        }
      }
      walkCells(n, bound);
    } finally {
      seen.delete(n);
    }
  };

  /** Walk a chain by CELL (bare-name occurrence cuts are keyed per cell); dotted tail too. */
  const walkCells = (list: unknown, bound: ReadonlySet<string>): void => {
    const spine = new Set<unknown>();
    let cur: unknown = list;
    while (isPair(cur)) {
      if (spine.has(cur)) return;
      spine.add(cur);
      walk(cur.car, bound, cur);
      cur = cur.cdr;
    }
    if (kindOf(cur) !== "nil" && cur !== undefined && cur !== null) walk(cur, bound);
  };

  const walkCondClauses = (clauses: unknown, bound: ReadonlySet<string>): void => {
    for (const clause of chainOf(clauses)) {
      const parts = clauseElements(clause);
      if (parts === undefined || parts.length === 0) continue;
      const cellOf = (i: number): unknown => {
        if (!isPair(clause)) return undefined;
        let cur: unknown = clause;
        for (let k = 0; k < i && isPair(cur); k++) cur = (cur as DuckPair).cdr;
        return cur;
      };
      const test = parts[0];
      const isElse =
        isSymbol(test) &&
        (((!bound.has("else") || typeof test.__name__ !== "string") && symSourceName(test) === "else") ||
          nameOf(test) === ":else");
      if (!isElse) walk(test, bound, cellOf(0));
      const hasArrow =
        !isElse &&
        parts.length >= 3 &&
        isSymbol(parts[1]) &&
        (typeof parts[1].__name__ !== "string" || !bound.has("=>")) &&
        symSourceName(parts[1]) === "=>";
      parts.forEach((bodyForm, i) => {
        if (i === 0) return;
        if (hasArrow && i === 1) return;
        walk(bodyForm, bound, cellOf(i));
      });
    }
  };

  walk(form, new Set<string>(), opts.formCell);
  return out;
}
