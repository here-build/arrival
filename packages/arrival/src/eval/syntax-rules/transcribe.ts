// ----------------------------------------------------------------------
// syntax-rules TEMPLATE TRANSCRIBER — R7RS §4.3.2, with the HYGIENE layer.
//
// Walks a template against the binding tree match.ts produced. `<sub> ...` is driven by the
// pattern variables occurring in <sub> whose binding is still repeated at this level (a
// variable's `Rep.depth` exceeds the number of ellipses wrapping its occurrence inside <sub>);
// all driving variables must have the same repetition count. Variables of lower depth are
// constants across iterations. `<sub> ... ...` flattens one more level. `(... <template>)`
// instantiates <template> with ellipses treated as ordinary identifiers; a custom ellipsis
// identifier comes in through `ellipsis`.
//
// HYGIENE: every template-introduced identifier is renamed to a gensym (rename()), with the
// def-time binding copied onto it, and recorded in `names` so restore_data_gensyms can
// un-rename DATA positions. Vector templates `#(…)` are constants: their free identifiers
// are left alone (only pattern variables substitute).
//
// SPAN PROPAGATION: every pair this module mints is stamped with the span of the template
// node it was built from (carrySpan); substituted pattern variables ride by reference.
//
// Attribution: derived from LIPS Scheme (Jakub T. Jankiewicz) — see LICENSE.
// ----------------------------------------------------------------------
import { CONSTANT_CTX, type RunContext } from "../../run/RunContext.js";
import type { Resolver } from "../Resolver.js";
import type { LexicalScopeWithInternals } from "../LexicalScope.js";
import { EvalError } from "../../errors.js";
import { AKeywordSymbol, ASymbol } from "../../values/primitives/ASymbol.js";
import { AOpaqueHandle } from "../../values/primitives/AOpaqueHandle.js";
import { AVector } from "../../values/primitives/AVector.js";
import { ADict, type DictLiteralNode, staticDictKey } from "../../values/primitives/ADict.js";
import { isUnquoteForm } from "../../reader/dict-grammar.js";
import { APair } from "../../values/primitives/APair.js";
import { ANil, nil } from "../../values/primitives/ANil.js";
import type { SchemeValue } from "../../values/types.js";
import { gensym } from "../../values/values-repr.js";
import { Macro } from "../Macro.js";
import { carrySpan, consCell, HYGIENE_GENSYMS, listFromArray, markMinted, type MintSet, type Pair } from "./mint.js";
import { ellipsisIsLiteral, newBindings, Rep, type Bindings, type EllipsisId } from "./match.js";

/** Expand-time lexical variable metadata carried across macro expansion boundaries via AOpaqueHandle. */
export interface ExpandLexicalBinding {
  readonly name: string | symbol;
  readonly targetSym: ASymbol;
  readonly frameId: number;
  readonly isTopLevel: boolean;
}

const LEXICAL_MARKER_BINDINGS = new WeakMap<object, ExpandLexicalBinding>();

export function makeLexicalMarker(binding: ExpandLexicalBinding, ctx: RunContext = CONSTANT_CTX): AOpaqueHandle {
  const token = {};
  LEXICAL_MARKER_BINDINGS.set(token, binding);
  return AOpaqueHandle.for(ctx, token);
}

export function getLexicalBinding(value: unknown): ExpandLexicalBinding | undefined {
  return value instanceof AOpaqueHandle ? LEXICAL_MARKER_BINDINGS.get(value.instance) : undefined;
}

/** Registry of gensyms minted by Transcriber for template-introduced local binders (`define`/`let`/`lambda`). */
export const TEMPLATE_LOCAL_GENSYMS = new WeakSet<ASymbol>();

// The renamed-gensym record kept so `restore_data_gensyms` can un-rename DATA positions.
export interface GensymRecord {
  name: string | symbol;
  gensym: ASymbol;
}

// `transform_syntax`'s options — the template (`expr`), the matcher output (`bindings`),
// the literal-`symbols` name-list, the def-time syntax-child RESOLVER (`scope`), the
// `names` accumulator, and the `ellipsis` marker. Plain JS handles, not SchemeValues.
export interface TransformOptions {
  bindings: Bindings;
  expr: SchemeValue;
  scope: Resolver;
  symbols: unknown[];
  names: GensymRecord[];
  ellipsis: EllipsisId;
  /** The live per-run context — every template-instantiation mint goes through it, so
   *  expansion output carries the run's identity and charges its meter. */
  ctx: RunContext;
  /** Optional per-expansion minted object set isolated to this expansion. */
  minted?: MintSet;
  /** Optional collector for outer lexical bindings captured during expansion. */
  capturedLexicals?: Set<ExpandLexicalBinding>;
  /** Optional pre-computed set of local binder identifiers introduced by the template. */
  localBinders?: ReadonlySet<string | symbol>;
}

interface Mode {
  /** `(... t)` escape: the ellipsis identifier is an ordinary identifier. */
  disabled: boolean;
  /** Inside a `#(…)` constant: identifiers are not renamed. */
  raw: boolean;
  /** Inside `'quote`: pattern vars substitute and symbols rename, without binding-form scoping. */
  inQuote?: boolean;
  /** Current quasiquote nesting depth (> 0 inside `` `... ``). */
  qqDepth: number;
  /** Scope-aware template-introduced binder renames (`name` -> fresh `ASymbol` gensym). */
  localRenames?: ReadonlyMap<string | symbol, ASymbol>;
}
const CODE: Mode = { disabled: false, raw: false, qqDepth: 0 };

const names_ = (names: Iterable<string | symbol>) => [...names].map((n) => String(n)).join(", ");

function collectFormalsInto(formals: SchemeValue, out: Set<string | symbol>): void {
  if (formals instanceof ASymbol && !(formals instanceof AKeywordSymbol)) {
    out.add(formals.valueOf());
    return;
  }
  if (formals instanceof AVector && formals.evalElements) {
    for (const el of formals.__vector__) {
      if (el instanceof ASymbol && !(el instanceof AKeywordSymbol)) out.add(el.valueOf());
    }
    return;
  }
  let cur: SchemeValue = formals;
  while (cur instanceof APair) {
    if (cur.car instanceof ASymbol && !(cur.car instanceof AKeywordSymbol)) out.add(cur.car.valueOf());
    cur = cur.cdr;
  }
  if (cur instanceof ASymbol && !(cur instanceof AKeywordSymbol)) out.add(cur.valueOf());
}

function collectBindingsListInto(bindings: SchemeValue, out: Set<string | symbol>): void {
  if (bindings instanceof AVector && bindings.evalElements) {
    const els = bindings.__vector__;
    for (let i = 0; i < els.length; i += 2) {
      const target = els[i];
      if (target instanceof ASymbol && !(target instanceof AKeywordSymbol)) out.add(target.valueOf());
    }
    return;
  }
  let cur: SchemeValue = bindings;
  while (cur instanceof APair) {
    const entry = cur.car;
    if (entry instanceof APair && entry.car instanceof ASymbol && !(entry.car instanceof AKeywordSymbol)) {
      out.add(entry.car.valueOf());
    } else if (entry instanceof AVector && entry.evalElements && entry.__vector__.length > 0) {
      const target = entry.__vector__[0];
      if (target instanceof ASymbol && !(target instanceof AKeywordSymbol)) out.add(target.valueOf());
    }
    cur = cur.cdr;
  }
}

/** Collect identifier names introduced in binding positions inside a syntax-rules template. */
export function collectTemplateLocalBinders(
  template: SchemeValue,
  ellipsis: EllipsisId = "...",
  ellipsisLiteral = false,
): Set<string | symbol> {
  const out = new Set<string | symbol>();
  const walk = (node: SchemeValue, inQuote: boolean, qqDepth: number): void => {
    if (node instanceof AVector) {
      for (const el of node.__vector__) walk(el, inQuote || (!node.evalElements && qqDepth === 0), qqDepth);
      return;
    }
    if (ADict.isDictLiteral(node)) {
      for (const el of node.literalForms) walk(el, inQuote, qqDepth);
      return;
    }
    if (!(node instanceof APair)) return;
    if (
      !ellipsisLiteral &&
      node.car instanceof ASymbol &&
      ASymbol.is(node.car, ellipsis) &&
      node.cdr instanceof APair &&
      node.cdr.cdr instanceof ANil
    ) {
      walk(node.cdr.car, inQuote, qqDepth);
      return;
    }
    const head = node.car;
    let nextInQuote = inQuote;
    let nextQqDepth = qqDepth;
    if (head instanceof ASymbol && !(head instanceof AKeywordSymbol)) {
      const lit = head.literal();
      if (!inQuote && qqDepth === 0) {
        switch (lit) {
          case "quote":
            nextInQuote = true;
            break;
          case "quasiquote":
            nextQqDepth = 1;
            break;
          case "define":
          case "define-syntax": {
            if (node.cdr instanceof APair) {
              const target = node.cdr.car;
              if (target instanceof ASymbol && !(target instanceof AKeywordSymbol)) {
                out.add(target.valueOf());
              } else if (
                target instanceof APair &&
                target.car instanceof ASymbol &&
                !(target.car instanceof AKeywordSymbol)
              ) {
                out.add(target.car.valueOf());
                collectFormalsInto(target.cdr, out);
              }
            }
            break;
          }
          case "lambda": {
            if (node.cdr instanceof APair) collectFormalsInto(node.cdr.car, out);
            break;
          }
          case "let":
          case "let*":
          case "letrec":
          case "letrec*":
          case "let-syntax":
          case "letrec-syntax":
          case "do": {
            if (node.cdr instanceof APair) {
              if (lit === "let" && node.cdr.car instanceof ASymbol && !(node.cdr.car instanceof AKeywordSymbol)) {
                out.add(node.cdr.car.valueOf());
                if (node.cdr.cdr instanceof APair) collectBindingsListInto(node.cdr.cdr.car, out);
              } else {
                collectBindingsListInto(node.cdr.car, out);
              }
            }
            break;
          }
          case "guard": {
            if (node.cdr instanceof APair && node.cdr.car instanceof APair) {
              const v = node.cdr.car.car;
              if (v instanceof ASymbol && !(v instanceof AKeywordSymbol)) out.add(v.valueOf());
            }
            break;
          }
          case "catch": {
            if (node.cdr instanceof APair) collectFormalsInto(node.cdr.car, out);
            break;
          }
          default:
            break;
        }
      } else if (qqDepth > 0) {
        if (lit === "quasiquote") nextQqDepth = qqDepth + 1;
        else if ((lit === "unquote" || lit === "unquote-splicing") && qqDepth === 1) nextQqDepth = 0;
        else if (lit === "unquote" || lit === "unquote-splicing") nextQqDepth = qqDepth - 1;
      }
    }
    walk(node.car, inQuote, qqDepth);
    walk(node.cdr, nextInQuote, nextQqDepth);
  };
  walk(template, false, 0);
  return out;
}

class Transcriber {
  private readonly gensyms: Record<string | symbol, ASymbol> = Object.create(null);
  private readonly flatLocalGensyms = new Map<string | symbol, ASymbol>();
  /** Per-template-node cache of {variable → deepest ellipsis nesting inside the node}. */
  private readonly depthCache = new WeakMap<object, Map<string | symbol, number>>();
  private readonly nestedCache = new WeakMap<object, boolean>();
  private readonly defChild: LexicalScopeWithInternals<Resolver>;
  private readonly explicitLocalBinders: ReadonlySet<string | symbol> | undefined;

  constructor(private readonly o: TransformOptions) {
    // `scope` is the def-time syntax-child RESOLVER (`defResolver.child("syntax")`); the
    // engine consults its refFrame/lookupSettled/define instead of raw env .ref/.get/.set.
    this.defChild = o.scope as LexicalScopeWithInternals<Resolver>;
    this.ellipsisLiteral = ellipsisIsLiteral(o.symbols, o.ellipsis);
    this.explicitLocalBinders = o.localBinders;
  }

  private get ctx() {
    return this.o.ctx;
  }

  private readonly ellipsisLiteral: boolean;

  private isEllipsis(x: unknown): boolean {
    return !this.ellipsisLiteral && ASymbol.is(x, this.o.ellipsis);
  }

  // ---- hygiene -------------------------------------------------------------------

  private mintLocalBinderGensym(symbol: ASymbol): ASymbol {
    const g = gensym(symbol.literal());
    HYGIENE_GENSYMS.add(g);
    TEMPLATE_LOCAL_GENSYMS.add(g);
    this.o.names.push({ name: symbol.literal(), gensym: g });
    return g;
  }

  private transform(symbol: ASymbol, mode?: Mode): SchemeValue {
    const name = symbol.valueOf();
    if (this.o.symbols.includes(name)) return symbol;
    const localHit = mode?.localRenames?.get(name);
    if (localHit !== undefined) return localHit;
    if (this.explicitLocalBinders?.has(name)) {
      let flat = this.flatLocalGensyms.get(name);
      if (flat === undefined) {
        flat = this.mintLocalBinderGensym(symbol);
        this.flatLocalGensyms.set(name, flat);
      }
      return flat;
    }
    return this.rename(name, symbol);
  }

  /** Rename a template-introduced identifier to a gensym carrying its def-time binding.
   *  Resolution order (hygiene): (1) the identifier ITSELF — a nested macro's template names a
   *  gensym an outer expansion introduced, and that binding lives under the gensym; (2) on a
   *  miss, for a gensym, its ORIGINAL literal (a nested template that names an ordinary free
   *  identifier); (3) the c[ad]+r family, which the resolver synthesizes rather than binds.
   *  An identifier that resolves nowhere is a free reference: renamed, bound to nothing, and
   *  unbound at use — it never resolves to a use-site binding of the same name. */
  private rename(name: string | symbol, symbol: ASymbol): ASymbol {
    const cached = this.gensyms[name];
    if (cached) return cached;
    let key = name;
    let value = this.defChild.lookupSettled(name);
    if (value === undefined && typeof name === "symbol") {
      key = symbol.literal();
      if (this.gensyms[key]) return this.gensyms[key];
      value = this.defChild.lookupSettled(key);
    }
    const lex = getLexicalBinding(value);
    if (lex !== undefined) {
      this.o.capturedLexicals?.add(lex);
      this.o.names.push({ name: symbol.literal(), gensym: lex.targetSym });
      this.gensyms[key] = lex.targetSym;
      if (key !== name) this.gensyms[name] = lex.targetSym;
      return lex.targetSym;
    }
    value ??= this.defChild.synthesize(key);
    const gensym_name = gensym(symbol.literal());
    HYGIENE_GENSYMS.add(gensym_name);
    // Copy the bound value (if any) onto the gensym so the expansion resolves it.
    if (value !== undefined) this.defChild.env.bind(gensym_name, value);
    // Record the rename so restore_data_gensyms can un-rename the data positions.
    this.o.names.push({ name: symbol.literal(), gensym: gensym_name });
    this.gensyms[key] = gensym_name;
    if (key !== name) this.gensyms[name] = gensym_name;
    return gensym_name;
  }

  // ---- ellipsis driving ----------------------------------------------------------

  /** {variable → deepest ellipsis nesting at which it occurs inside `t`} for variables bound
   *  in `env`. Mirrors expand()'s reading of the template (escapes, ellipsis runs). */
  private occurrenceDepths(t: SchemeValue, env: Bindings): Map<string | symbol, number> {
    const cached = typeof t === "object" ? this.depthCache.get(t) : undefined;
    if (cached) return cached;
    const out = new Map<string | symbol, number>();
    this.collectDepths(t, 0, false, env, out);
    if (typeof t === "object") this.depthCache.set(t, out);
    return out;
  }

  private collectDepths(
    t: SchemeValue,
    depth: number,
    disabled: boolean,
    env: Bindings,
    out: Map<string | symbol, number>,
  ): void {
    if (t instanceof AKeywordSymbol) return;
    if (t instanceof ASymbol) {
      const name = t.valueOf();
      if (env[name] !== undefined) out.set(name, Math.max(out.get(name) ?? 0, depth));
    } else if (t instanceof AVector) {
      this.collectSpine(listFromArray(this.ctx, t.__vector__), depth, disabled, env, out);
    } else if (ADict.isDictLiteral(t)) {
      for (const f of t.literalForms) {
        this.collectDepths(f, depth, disabled, env, out);
      }
    } else if (t instanceof APair) {
      if (!disabled && this.isEllipsis(t.car) && t.cdr instanceof APair) {
        this.collectDepths(t.cdr.car, depth, true, env, out);
      } else {
        this.collectSpine(t, depth, disabled, env, out);
      }
    }
  }

  private collectSpine(
    list: SchemeValue,
    depth: number,
    disabled: boolean,
    env: Bindings,
    out: Map<string | symbol, number>,
  ): void {
    let cur: SchemeValue = list;
    while (cur instanceof APair) {
      let next: SchemeValue = cur.cdr;
      let runs = 0;
      while (!disabled && next instanceof APair && this.isEllipsis(next.car)) {
        runs++;
        next = next.cdr;
      }
      this.collectDepths(cur.car, depth + runs, disabled, env, out);
      cur = next;
    }
    this.collectDepths(cur, depth, disabled, env, out);
  }

  /** The variables that drive `sub ...`: still repeated at this level. */
  private drivers(sub: SchemeValue, env: Bindings): (string | symbol)[] {
    const driven: (string | symbol)[] = [];
    for (const [name, inner] of this.occurrenceDepths(sub, env)) {
      const b = env[name];
      if (b instanceof Rep && b.depth > inner) driven.push(name);
    }
    return driven;
  }

  /** Instantiate `sub` once per repetition, through `runs` stacked ellipses (`sub ... ...`). */
  private expandRepeated(sub: SchemeValue, env: Bindings, runs: number, mode: Mode): SchemeValue[] {
    const driven = this.drivers(sub, env);
    if (driven.length === 0) {
      throw new EvalError("syntax-rules: no pattern variable to repeat under `...` in template", {
        hint: "an ellipsis in a template must follow a sub-template containing a pattern variable that the pattern matched with `...`",
      });
    }
    const reps = driven.map((n) => env[n] as Rep);
    const len = reps[0].items.length;
    if (reps.some((r) => r.items.length !== len)) {
      throw new EvalError(
        `syntax-rules: pattern variables ${names_(driven)} are repeated different numbers of times (${reps
          .map((r) => r.items.length)
          .join(" vs ")}) under one \`...\``,
        { hint: "variables expanded together under one ellipsis must have matched the same number of repetitions" },
      );
    }
    const out: SchemeValue[] = [];
    for (let i = 0; i < len; i++) {
      const inner: Bindings = Object.assign(newBindings(), env);
      driven.forEach((n, k) => {
        inner[n] = reps[k].items[i];
      });
      if (runs > 1) out.push(...this.expandRepeated(sub, inner, runs - 1, mode));
      else out.push(this.expand(sub, inner, mode));
    }
    return out;
  }

  // ---- expansion -----------------------------------------------------------------

  expand(t: SchemeValue, env: Bindings, mode: Mode): SchemeValue {
    if (t instanceof AKeywordSymbol) return t;
    if (t instanceof ASymbol) return this.expandSymbol(t, env, mode);
    if (t instanceof APair) return this.expandPair(t, env, mode);
    if (t instanceof AVector) return this.expandVector(t, env, mode);
    if (ADict.isDictLiteral(t)) return this.expandDict(t, env, mode);
    return t;
  }

  private expandSymbol(t: ASymbol, env: Bindings, mode: Mode): SchemeValue {
    if (t instanceof AKeywordSymbol) return t;
    if (this.isEllipsis(t)) {
      if (mode.disabled) return t;
      throw new EvalError("syntax-rules: misplaced `...` in template", {
        hint: "`...` must follow a sub-template; to emit a literal `...` write (... ...)",
      });
    }
    const bound = env[t.valueOf()];
    if (bound instanceof Rep) {
      throw new EvalError(`syntax-rules: missing ellipsis symbol next to name \`${t.literal()}'`, {
        hint: `pattern variable ${t.literal()} was matched with ${bound.depth} level(s) of \`...\`; follow it with that many \`...\` in the template`,
      });
    }
    if (bound !== undefined) return bound;
    return mode.raw ? t : this.transform(t, mode);
  }

  private expandVector(t: AVector, env: Bindings, mode: Mode): SchemeValue {
    const innerRaw = mode.raw || (!t.evalElements && mode.qqDepth === 0);
    const list = this.expandPair(listFromArray(this.ctx, t.__vector__), env, {
      ...mode,
      raw: innerRaw,
    });
    const items: SchemeValue[] = [];
    let cur: SchemeValue = list;
    while (cur instanceof APair) {
      items.push(cur.car);
      cur = cur.cdr;
    }
    const v = new AVector(items, t.provenance, t.location);
    v.evalElements = t.evalElements;
    if (t.evalElements && !innerRaw) {
      v.lowerCtor = this.transform(new ASymbol("vector"), mode) as ASymbol;
    }
    return markMinted(v, this.o.minted);
  }

  private expandDict(t: DictLiteralNode, env: Bindings, mode: Mode): SchemeValue {
    const expandedForms: SchemeValue[] = [];
    const seen = new Set<string>();
    const forms = t.literalForms;
    for (let i = 0; i + 1 < forms.length; i += 2) {
      const k = forms[i];
      const expandedKey = isUnquoteForm(k) ? this.expand(k, env, mode) : k;
      const sk = staticDictKey(expandedKey);
      if (sk !== null) {
        if (seen.has(sk)) {
          throw new EvalError(`duplicate dict literal key :${sk} in macro expansion — each key may appear once`, {
            code: "E-DICT-DUP-KEY",
          });
        }
        seen.add(sk);
      }
      const val = this.expand(forms[i + 1], env, mode);
      expandedForms.push(expandedKey, val);
    }
    const d = ADict.fromLiteralForms(expandedForms, t.location);
    if (!mode.raw) {
      d.lowerCtor = this.transform(new ASymbol("dict"), mode) as ASymbol;
    }
    return markMinted(d, this.o.minted);
  }

  private bindTemplateLocalSymbol(sym: SchemeValue, env: Bindings, renames: Map<string | symbol, ASymbol>): void {
    if (
      sym instanceof ASymbol &&
      !(sym instanceof AKeywordSymbol) &&
      !this.o.symbols.includes(sym.valueOf()) &&
      env[sym.valueOf()] === undefined
    ) {
      renames.set(sym.valueOf(), this.mintLocalBinderGensym(sym));
    }
  }

  private bindTemplateFormals(formals: SchemeValue, env: Bindings, renames: Map<string | symbol, ASymbol>): void {
    if (formals instanceof ASymbol) {
      this.bindTemplateLocalSymbol(formals, env, renames);
      return;
    }
    if (formals instanceof AVector && formals.evalElements) {
      for (const el of formals.__vector__) this.bindTemplateLocalSymbol(el, env, renames);
      return;
    }
    let cur: SchemeValue = formals;
    while (cur instanceof APair) {
      this.bindTemplateLocalSymbol(cur.car, env, renames);
      cur = cur.cdr;
    }
    if (cur instanceof ASymbol) this.bindTemplateLocalSymbol(cur, env, renames);
  }

  private isTemplateSpecialBinder(sym: ASymbol, env: Bindings, mode: Mode): string | undefined {
    const name = sym.valueOf();
    if (env[name] !== undefined || mode.localRenames?.has(name) || this.o.symbols.includes(name)) return undefined;
    const defVal = this.defChild.lookupSettled(name);
    if (getLexicalBinding(defVal) !== undefined) return undefined;
    return sym.literal();
  }

  private preScanBeginSeq(
    list: SchemeValue,
    env: Bindings,
    mode: Mode,
    targetRenames: Map<string | symbol, ASymbol>,
    seqDefined: Set<string | symbol>,
  ): void {
    let cur = list;
    while (cur instanceof APair) {
      if (!mode.disabled && cur.cdr instanceof APair && this.isEllipsis(cur.cdr.car)) {
        cur = cur.cdr.cdr;
        continue;
      }
      const elem = cur.car;
      if (elem instanceof APair && elem.car instanceof ASymbol && !(elem.car instanceof AKeywordSymbol)) {
        const defLit = this.isTemplateSpecialBinder(elem.car, env, mode);
        if (defLit === "begin") {
          this.preScanBeginSeq(elem.cdr, env, mode, targetRenames, seqDefined);
        } else if ((defLit === "define" || defLit === "define-syntax") && elem.cdr instanceof APair) {
          const target = elem.cdr.car;
          let targetSym: ASymbol | undefined;
          if (target instanceof ASymbol) targetSym = target;
          else if (target instanceof APair && target.car instanceof ASymbol) targetSym = target.car;
          if (targetSym !== undefined) {
            const tv = targetSym.valueOf();
            if (!seqDefined.has(tv)) {
              seqDefined.add(tv);
              this.bindTemplateLocalSymbol(targetSym, env, targetRenames);
            }
          }
        }
      }
      cur = cur.cdr;
    }
  }

  private expandBeginSeq(
    list: SchemeValue,
    env: Bindings,
    mode: Mode,
    isSeqEntry = true,
    outerRenamesForValueRhs?: ReadonlyMap<string | symbol, ASymbol>,
  ): SchemeValue {
    if (!(list instanceof APair)) return this.expand(list, env, mode);
    if (!mode.disabled && list.cdr instanceof APair && this.isEllipsis(list.cdr.car)) {
      return this.expand(list, env, mode);
    }
    let seqMode = mode;
    const outerRenames = outerRenamesForValueRhs ?? mode.localRenames;
    if (isSeqEntry) {
      const seqRenames = new Map(mode.localRenames);
      const seqDefined = new Set<string | symbol>();
      this.preScanBeginSeq(list, env, mode, seqRenames, seqDefined);
      if (seqDefined.size > 0) seqMode = { ...mode, localRenames: seqRenames };
    }
    const elem = list.car;
    let expandedCar: SchemeValue;
    let handledDefine = false;
    if (elem instanceof APair && elem.car instanceof ASymbol && !(elem.car instanceof AKeywordSymbol)) {
      const defLit = this.isTemplateSpecialBinder(elem.car, env, mode);
      if ((defLit === "define" || defLit === "define-syntax") && elem.cdr instanceof APair) {
        const target = elem.cdr.car;
        let targetSym: ASymbol | undefined;
        if (target instanceof ASymbol) targetSym = target;
        else if (target instanceof APair && target.car instanceof ASymbol) targetSym = target.car;
        const prebound = targetSym === undefined ? undefined : seqMode.localRenames?.get(targetSym.valueOf());
        let valueRhsMode = seqMode;
        if (targetSym !== undefined && target instanceof ASymbol) {
          const tv = targetSym.valueOf();
          const outerHit = outerRenames?.get(tv);
          if (outerHit !== undefined && outerHit !== prebound) {
            const nextMap = new Map(seqMode.localRenames);
            nextMap.set(tv, outerHit);
            valueRhsMode = { ...seqMode, localRenames: nextMap };
          }
        }
        expandedCar = this.expandTemplateDefine(elem, env, seqMode, prebound, valueRhsMode);
        handledDefine = true;
      }
    }
    if (!handledDefine) {
      expandedCar = this.expand(elem, env, seqMode);
    }
    const expandedCdr = this.expandBeginSeq(list.cdr, env, seqMode, false, outerRenames);
    return carrySpan(consCell(this.ctx, expandedCar!, expandedCdr, this.o.minted), list, this.o.minted);
  }

  private expandTemplateDefine(
    t: Pair,
    env: Bindings,
    mode: Mode,
    preboundTarget?: ASymbol,
    valueRhsMode: Mode = mode,
  ): SchemeValue {
    if (!(t.cdr instanceof APair)) return t;
    const head = this.expand(t.car, env, mode);
    const target = t.cdr.car;
    if (target instanceof APair && target.car instanceof ASymbol) {
      const bodyRenames = new Map(mode.localRenames);
      if (preboundTarget === undefined) this.bindTemplateLocalSymbol(target.car, env, bodyRenames);
      else bodyRenames.set(target.car.valueOf(), preboundTarget);
      this.bindTemplateFormals(target.cdr, env, bodyRenames);
      const bodyMode = { ...mode, localRenames: bodyRenames };
      const expandedTarget = this.expand(target, env, bodyMode);
      const expandedBody = this.expandBeginSeq(t.cdr.cdr, env, bodyMode);
      const cdrPair = carrySpan(consCell(this.ctx, expandedTarget, expandedBody, this.o.minted), t.cdr, this.o.minted);
      return carrySpan(consCell(this.ctx, head, cdrPair, this.o.minted), t, this.o.minted);
    }
    if (target instanceof ASymbol) {
      const targetRenames = new Map(mode.localRenames);
      if (preboundTarget === undefined) this.bindTemplateLocalSymbol(target, env, targetRenames);
      else targetRenames.set(target.valueOf(), preboundTarget);
      const targetSym = this.expand(target, env, { ...mode, localRenames: targetRenames });
      const rhs = this.expand(t.cdr.cdr, env, valueRhsMode);
      const cdrPair = carrySpan(consCell(this.ctx, targetSym, rhs, this.o.minted), t.cdr, this.o.minted);
      return carrySpan(consCell(this.ctx, head, cdrPair, this.o.minted), t, this.o.minted);
    }
    return carrySpan(consCell(this.ctx, head, this.expand(t.cdr, env, mode), this.o.minted), t, this.o.minted);
  }

  private expandScopedBindings(lit: string, rest: Pair, env: Bindings, mode: Mode): SchemeValue {
    const isSequential = lit === "let*";
    const isRecursive = lit === "letrec" || lit === "letrec*" || lit === "letrec-syntax";
    const outerRenames = new Map(mode.localRenames);
    let namedLoopPair: { readonly nameSym: ASymbol; readonly bindingsRest: Pair } | undefined;
    let bindingList: SchemeValue = rest.car;
    let bodyList: SchemeValue = rest.cdr;

    if (lit === "let" && rest.car instanceof ASymbol && rest.cdr instanceof APair) {
      this.bindTemplateLocalSymbol(rest.car, env, outerRenames);
      namedLoopPair = { nameSym: rest.car, bindingsRest: rest.cdr };
      bindingList = rest.cdr.car;
      bodyList = rest.cdr.cdr;
    }

    const collectFromBindings = (node: SchemeValue, targetMap: Map<string | symbol, ASymbol>): void => {
      if (node instanceof AVector && node.evalElements) {
        for (let i = 0; i < node.__vector__.length; i += 2) {
          this.bindTemplateLocalSymbol(node.__vector__[i], env, targetMap);
        }
        return;
      }
      let cur = node;
      while (cur instanceof APair) {
        if (!mode.disabled && cur.cdr instanceof APair && this.isEllipsis(cur.cdr.car)) {
          cur = cur.cdr.cdr;
          continue;
        }
        const entry = cur.car;
        if (entry instanceof APair) this.bindTemplateLocalSymbol(entry.car, env, targetMap);
        else if (entry instanceof AVector && entry.evalElements && entry.__vector__.length > 0) {
          this.bindTemplateLocalSymbol(entry.__vector__[0], env, targetMap);
        }
        cur = cur.cdr;
      }
    };

    const innerRenames = new Map(outerRenames);
    if (!isSequential) collectFromBindings(bindingList, innerRenames);

    const rhsMode: Mode = isRecursive
      ? { ...mode, localRenames: innerRenames }
      : { ...mode, localRenames: outerRenames };
    let expandedBindings: SchemeValue;
    if (bindingList instanceof AVector && bindingList.evalElements) {
      const items: SchemeValue[] = [];
      const els = bindingList.__vector__;
      for (let i = 0; i < els.length; i += 2) {
        const varEl = els[i];
        if (i + 1 < els.length) {
          const rhsExpanded = this.expand(
            els[i + 1],
            env,
            isSequential ? { ...mode, localRenames: innerRenames } : rhsMode,
          );
          if (isSequential) this.bindTemplateLocalSymbol(varEl, env, innerRenames);
          items.push(this.expand(varEl, env, { ...mode, localRenames: innerRenames }), rhsExpanded);
        } else {
          if (isSequential) this.bindTemplateLocalSymbol(varEl, env, innerRenames);
          items.push(this.expand(varEl, env, { ...mode, localRenames: innerRenames }));
        }
      }
      const vec = new AVector(items, bindingList.provenance, bindingList.location);
      vec.evalElements = true;
      expandedBindings = markMinted(vec, this.o.minted);
    } else if (bindingList instanceof APair) {
      const expandBindingEntries = (node: SchemeValue): SchemeValue => {
        if (!(node instanceof APair)) return this.expand(node, env, rhsMode);
        if (!mode.disabled && node.cdr instanceof APair && this.isEllipsis(node.cdr.car)) {
          return this.expand(node, env, rhsMode);
        }
        const entry = node.car;
        let expandedEntry: SchemeValue;
        if (entry instanceof APair && entry.cdr instanceof APair) {
          let curRhs: SchemeValue;
          if (lit === "do" && entry.cdr.cdr instanceof APair) {
            const expInit = this.expand(entry.cdr.car, env, rhsMode);
            const expStep = this.expand(entry.cdr.cdr, env, { ...mode, localRenames: innerRenames });
            curRhs = carrySpan(consCell(this.ctx, expInit, expStep, this.o.minted), entry.cdr, this.o.minted);
          } else {
            curRhs = this.expand(entry.cdr, env, isSequential ? { ...mode, localRenames: innerRenames } : rhsMode);
          }
          if (isSequential) this.bindTemplateLocalSymbol(entry.car, env, innerRenames);
          const curVar = this.expand(entry.car, env, { ...mode, localRenames: innerRenames });
          expandedEntry = carrySpan(consCell(this.ctx, curVar, curRhs, this.o.minted), entry, this.o.minted);
        } else if (entry instanceof AVector && entry.evalElements && entry.__vector__.length >= 2) {
          const curRhs =
            lit === "do" && entry.__vector__.length >= 3
              ? [
                  this.expand(entry.__vector__[1], env, rhsMode),
                  ...entry.__vector__
                    .slice(2)
                    .map((stepEl) => this.expand(stepEl, env, { ...mode, localRenames: innerRenames })),
                ]
              : entry.__vector__
                  .slice(1)
                  .map((rhsEl) =>
                    this.expand(rhsEl, env, isSequential ? { ...mode, localRenames: innerRenames } : rhsMode),
                  );
          if (isSequential) this.bindTemplateLocalSymbol(entry.__vector__[0], env, innerRenames);
          const curVar = this.expand(entry.__vector__[0], env, { ...mode, localRenames: innerRenames });
          const vec = new AVector([curVar, ...curRhs], entry.provenance, entry.location);
          vec.evalElements = true;
          expandedEntry = markMinted(vec, this.o.minted);
        } else {
          expandedEntry = this.expand(entry, env, rhsMode);
        }
        return carrySpan(
          consCell(this.ctx, expandedEntry, expandBindingEntries(node.cdr), this.o.minted),
          node,
          this.o.minted,
        );
      };
      expandedBindings = expandBindingEntries(bindingList);
    } else {
      expandedBindings = this.expand(bindingList, env, rhsMode);
    }

    const bodyMode: Mode = { ...mode, localRenames: innerRenames };
    const expandedBody =
      lit === "do" ? this.expand(bodyList, env, bodyMode) : this.expandBeginSeq(bodyList, env, bodyMode);

    if (namedLoopPair !== undefined) {
      const loopSym = this.expand(namedLoopPair.nameSym, env, bodyMode);
      const afterName = carrySpan(
        consCell(this.ctx, expandedBindings, expandedBody, this.o.minted),
        namedLoopPair.bindingsRest,
        this.o.minted,
      );
      return carrySpan(consCell(this.ctx, loopSym, afterName, this.o.minted), rest, this.o.minted);
    }
    return carrySpan(consCell(this.ctx, expandedBindings, expandedBody, this.o.minted), rest, this.o.minted);
  }

  private expandPair(t: Pair | ANil, env: Bindings, mode: Mode): SchemeValue {
    if (!(t instanceof APair)) return t;
    if (!mode.disabled && this.isEllipsis(t.car)) {
      // Escape `(... <template>)`.
      if (t.cdr instanceof APair && t.cdr.cdr instanceof ANil) {
        return this.expand(t.cdr.car, env, { ...mode, disabled: true });
      }
      throw new EvalError("syntax-rules: misplaced `...` in template", {
        hint: "`...` must follow a sub-template; to emit a literal `...` write (... ...)",
      });
    }
    if (!mode.disabled && t.cdr instanceof APair && this.isEllipsis(t.cdr.car)) {
      return this.expandEllipsisRun(t, env, mode);
    }
    let restMode = mode;
    if (t.car instanceof ASymbol && !(t.car instanceof AKeywordSymbol) && env[t.car.valueOf()] === undefined) {
      const lit = t.car.literal();
      if (!mode.raw && !mode.inQuote && mode.qqDepth === 0) {
        const binderKind = this.isTemplateSpecialBinder(t.car, env, mode);
        if (binderKind === "quote") {
          return carrySpan(
            consCell(
              this.ctx,
              this.expand(t.car, env, mode),
              this.expand(t.cdr, env, { ...mode, inQuote: true }),
              this.o.minted,
            ),
            t,
            this.o.minted,
          );
        }
        if (binderKind === "begin") {
          const head = this.expand(t.car, env, mode);
          const body = this.expandBeginSeq(t.cdr, env, mode);
          return carrySpan(consCell(this.ctx, head, body, this.o.minted), t, this.o.minted);
        }
        if ((binderKind === "define" || binderKind === "define-syntax") && t.cdr instanceof APair) {
          return this.expandTemplateDefine(t, env, mode);
        }
        if (binderKind === "lambda" && t.cdr instanceof APair) {
          const head = this.expand(t.car, env, mode);
          const bodyRenames = new Map(mode.localRenames);
          this.bindTemplateFormals(t.cdr.car, env, bodyRenames);
          const bodyMode = { ...mode, localRenames: bodyRenames };
          const formals = this.expand(t.cdr.car, env, bodyMode);
          const body = this.expandBeginSeq(t.cdr.cdr, env, bodyMode);
          const cdrPair = carrySpan(consCell(this.ctx, formals, body, this.o.minted), t.cdr, this.o.minted);
          return carrySpan(consCell(this.ctx, head, cdrPair, this.o.minted), t, this.o.minted);
        }
        if (
          (binderKind === "let" ||
            binderKind === "let*" ||
            binderKind === "letrec" ||
            binderKind === "letrec*" ||
            binderKind === "let-syntax" ||
            binderKind === "letrec-syntax" ||
            binderKind === "do") &&
          t.cdr instanceof APair
        ) {
          const head = this.expand(t.car, env, mode);
          const body = this.expandScopedBindings(binderKind, t.cdr, env, mode);
          return carrySpan(consCell(this.ctx, head, body, this.o.minted), t, this.o.minted);
        }
        if (binderKind === "guard" && t.cdr instanceof APair && t.cdr.car instanceof APair) {
          const head = this.expand(t.car, env, mode);
          const spec = t.cdr.car;
          const clauseRenames = new Map(mode.localRenames);
          this.bindTemplateLocalSymbol(spec.car, env, clauseRenames);
          const clauseMode = { ...mode, localRenames: clauseRenames };
          const expandedSpec = this.expand(spec, env, clauseMode);
          const expandedBody = this.expandBeginSeq(t.cdr.cdr, env, mode);
          const cdrPair = carrySpan(
            consCell(this.ctx, expandedSpec, expandedBody, this.o.minted),
            t.cdr,
            this.o.minted,
          );
          return carrySpan(consCell(this.ctx, head, cdrPair, this.o.minted), t, this.o.minted);
        }
      }
      if (lit === "quasiquote") {
        restMode = { ...mode, qqDepth: mode.qqDepth + 1 };
      } else if (mode.qqDepth >= 1 && (lit === "unquote" || lit === "unquote-splicing")) {
        const nextDepth = mode.qqDepth - 1;
        restMode = { ...mode, qqDepth: nextDepth, raw: nextDepth === 0 ? false : mode.raw };
      }
    }
    const head = this.expand(t.car, env, mode);
    const rest = this.isNestedSyntaxRules(t)
      ? this.expandNestedRules(t.cdr as Pair, env, mode)
      : this.expand(t.cdr, env, restMode);
    return carrySpan(consCell(this.ctx, head, rest, this.o.minted), t, this.o.minted);
  }

  /** `(sub ... rest)`: instantiate sub per repetition, then the rest of the list. */
  private expandEllipsisRun(t: Pair, env: Bindings, mode: Mode): SchemeValue {
    let after: SchemeValue = t.cdr;
    let runs = 0;
    while (after instanceof APair && this.isEllipsis(after.car)) {
      runs++;
      after = after.cdr;
    }
    const items = this.expandRepeated(t.car, env, runs, mode);
    let acc = this.expand(after, env, mode);
    for (let i = items.length; i--; ) {
      acc = carrySpan(consCell(this.ctx, items[i], acc, this.o.minted), t, this.o.minted);
    }
    return acc;
  }

  // A template that builds a nested `(syntax-rules …)`: its literals list MUST still be
  // hygienically renamed (for R7RS §4.3.2 bound-identifier=? matching) and pattern-substituted,
  // with ellipsis disabled inside the literals list; rules expand normally.
  private isNestedSyntaxRules(t: Pair): boolean {
    const cached = this.nestedCache.get(t);
    if (cached !== undefined) return cached;
    const value = t.car instanceof ASymbol && t.cdr instanceof APair ? this.defChild.lookupSettled(t.car) : undefined;
    const is = value instanceof Macro && value.__name__ === "syntax-rules";
    this.nestedCache.set(t, is);
    return is;
  }

  private expandNestedRules(args: Pair, env: Bindings, mode: Mode): SchemeValue {
    if (args.car instanceof ASymbol) {
      // (syntax-rules ::: (lits) rule …): custom ellipsis and literals rename normally (with
      // ellipsis interpretation disabled in `<literals>`).
      const ell = this.expand(args.car, env, { ...mode, disabled: true });
      const afterEll = args.cdr;
      const inner =
        afterEll instanceof APair
          ? carrySpan(
              consCell(
                this.ctx,
                this.expand(afterEll.car, env, { ...mode, disabled: true }),
                this.expand(afterEll.cdr, env, mode),
                this.o.minted,
              ),
              afterEll,
              this.o.minted,
            )
          : nil;
      return carrySpan(consCell(this.ctx, ell, inner, this.o.minted), args, this.o.minted);
    }
    return carrySpan(
      consCell(
        this.ctx,
        this.expand(args.car, env, { ...mode, disabled: true }),
        this.expand(args.cdr, env, mode),
        this.o.minted,
      ),
      args,
      this.o.minted,
    );
  }

  run(): SchemeValue {
    return this.expand(this.o.expr, this.o.bindings, CODE);
  }
}

export function transform_syntax(options: TransformOptions): SchemeValue {
  return new Transcriber(options).run();
}
