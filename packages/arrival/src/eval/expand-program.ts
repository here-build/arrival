/**
 * Phase 1.5 — Pre-execution hygienic macro expansion (`expandProgram`).
 *
 * Transforms `ParsedProgram` forms into an `ExpandedProgram` BEFORE execution and BEFORE
 * `buildWireframe`:
 *   - `syntax-rules`, `define-syntax`, `define-syntax-rule`, `let-syntax`, `letrec-syntax`,
 *     and all `Macro` / `Syntax` expanders run once at compile/expand time (zero runtime
 *     re-expansion inside loops).
 *   - `guard` is preserved intact so `wireframe/builder.ts` builds `guard` nodes natively,
 *     while its clause test/arm bodies and protected body are recursively expanded.
 *   - Hygiene (`hygieneBindings` on `Resolver.meta[HYGIENE_BINDINGS_KEY]` plus targeted
 *     α-renaming under local shadows) keeps both unshadowed references readable for wires
 *     and shadowed references hygienically isolated.
 *   - Stamps deterministic structural `[SITE_ID]` coordinates (`stampSiteIds`) on every
 *     expanded AST container node.
 */
import type { AmbientValue, EnvWithInternals } from "../env/AmbientRuntime.js";
import { EvalError } from "../errors.js";
import {
  TEMPLATE_LOCAL_GENSYMS,
  getLexicalBinding,
  makeLexicalMarker,
  type ExpandLexicalBinding,
} from "./syntax-rules/transcribe.js";
import { stampUseSiteSpan, is_data_marked } from "./evaluator.js";
import type { ParsedProgram } from "./exec-phases.js";
import { Macro } from "./Macro.js";
import { HYGIENE_BINDINGS_KEY, Resolver } from "./Resolver.js";
import { Syntax } from "./Syntax.js";
import { stampSiteIds } from "../provenance/scope-id.js";
import type { RunContext } from "../run/RunContext.js";
import type { Diagnostic } from "../static-validation/validate-program.js";
import { AKernelKeyword } from "../values/AKernelKeyword.js";
import { ADict } from "../values/primitives/ADict.js";
import { ANil, nil } from "../values/primitives/ANil.js";
import { APair } from "../values/primitives/APair.js";
import { AKeywordSymbol, ASymbol } from "../values/primitives/ASymbol.js";
import { AValue, EMPTY_PROVENANCE } from "../values/primitives/AValue.js";
import { AVector } from "../values/primitives/AVector.js";
import { gensym } from "../values/values-repr.js";
import { TF_EXPAND } from "../values/tagless-final.js";
import type { SchemeValue } from "../values/types.js";

const MAX_MACRO_EXPANSION_DEPTH = 1000;

export interface ExpandedProgram extends ParsedProgram {
  readonly expanded: true;
  readonly hygieneBindings: ReadonlyMap<symbol, AmbientValue>;
}

export function isExpandedProgram(program: ParsedProgram): program is ExpandedProgram {
  return (program as { expanded?: unknown }).expanded === true;
}

export interface ExpandProgramOptions {
  readonly sitePrefix?: string;
}

interface PlaceholderRecord {
  readonly lex: ExpandLexicalBinding;
  readonly canonical: ASymbol;
}

interface ExpandContextState {
  readonly runCtx: RunContext;
  readonly hygieneBindings: Map<symbol, AmbientValue>;
  readonly lexicalByPlaceholder: Map<symbol, PlaceholderRecord>;
  readonly usedNames: Set<string>;
  frameSeq: number;
  hygCounter: number;
}

function collectUsedNames(forms: readonly SchemeValue[], into: Set<string>): void {
  const seen = new Set<object>();
  const stack: unknown[] = [...forms];
  while (stack.length > 0) {
    let node = stack.pop();
    while (node !== null && typeof node === "object") {
      if (node instanceof ASymbol) {
        if (typeof node.__name__ === "string") into.add(node.__name__);
        break;
      }
      if (seen.has(node)) break;
      seen.add(node);
      if (node instanceof APair) {
        stack.push(node.car);
        node = node.cdr;
        continue;
      }
      if (node instanceof AVector) {
        for (const el of node.__vector__) stack.push(el);
        break;
      }
      if (ADict.isDictLiteral(node)) {
        for (const el of node.literalForms) stack.push(el);
      }
      break;
    }
  }
}

function freshHygSym(state: ExpandContextState, base: string): ASymbol {
  const cleanBase = base.replaceAll(/\s+/g, "_") || "g";
  let candidate = `__hyg$${cleanBase}$${state.hygCounter++}`;
  while (state.usedNames.has(candidate)) {
    candidate = `__hyg$${cleanBase}$${state.hygCounter++}`;
  }
  state.usedNames.add(candidate);
  return new ASymbol(candidate, EMPTY_PROVENANCE, true, true);
}

function makePlainSym(name: string): ASymbol {
  return new ASymbol(name, EMPTY_PROVENANCE, true, true);
}

function pairListToArray(node: SchemeValue): { items: SchemeValue[]; tail: SchemeValue; proper: boolean } {
  const items: SchemeValue[] = [];
  let cur: SchemeValue = node;
  while (cur instanceof APair) {
    items.push(cur.car);
    cur = cur.cdr;
  }
  return { items, tail: cur, proper: cur instanceof ANil };
}

function rebuildListWith(
  orig: APair<SchemeValue, SchemeValue>,
  items: readonly SchemeValue[],
  tail: SchemeValue = nil,
): SchemeValue {
  let cur: SchemeValue = orig;
  let same = true;
  for (let i = 0; i < items.length; i++) {
    if (!(cur instanceof APair) || cur.car !== items[i]) {
      same = false;
      break;
    }
    cur = cur.cdr;
  }
  if (same && cur === tail) return orig;
  if (items.length === 0) return tail;
  let acc: SchemeValue = tail;
  for (let i = items.length - 1; i > 0; i--) {
    acc = new APair(items[i], acc);
  }
  return new APair(items[0], acc, orig.provenance, orig.location);
}

function rebuildPairNode(
  orig: APair<SchemeValue, SchemeValue>,
  car: SchemeValue,
  cdr: SchemeValue,
): APair<SchemeValue, SchemeValue> {
  if (car === orig.car && cdr === orig.cdr) return orig;
  return new APair(car, cdr, orig.provenance, orig.location);
}

/** Kernel special-form names handled natively by the evaluator (never invoke as call/macro). */
const KERNEL_NAMES = new Set([
  "if",
  "begin",
  "quote",
  "quasiquote",
  "define",
  "lambda",
  "let",
  "let*",
  "letrec",
  "letrec*",
  "and",
  "or",
  "cond",
  "case",
  "when",
  "unless",
  "do",
  "while",
  "try",
]);

function isPreludeOnlyMacro(fn: Macro | Syntax): boolean {
  const contract = (fn as { contract?: { preludeOnly?: boolean } }).contract;
  return contract?.preludeOnly === true;
}

function canExpandTransformer(val: unknown): val is Macro | Syntax {
  if (val instanceof Syntax) return true;
  if (val instanceof Macro) return !isPreludeOnlyMacro(val);
  return false;
}

/** Look up `sym` at expand time, consulting `resolver` first, then `state.hygieneBindings`. */
function lookupExpand(sym: ASymbol, resolver: Resolver, state: ExpandContextState): AmbientValue | undefined {
  const direct = resolver.lookup(sym.__name__, state.runCtx);
  if (direct !== undefined) return direct;
  if (typeof sym.__name__ === "symbol") {
    return state.hygieneBindings.get(sym.__name__);
  }
  return undefined;
}

function kernelNameOf(head: unknown, resolver: Resolver, state: ExpandContextState): string | undefined {
  if (!(head instanceof ASymbol) || head instanceof AKeywordSymbol) return undefined;
  const resolved = lookupExpand(head, resolver, state);
  if (resolved instanceof AKernelKeyword) return resolved.name;
  if (resolved === undefined && typeof head.__name__ === "string" && KERNEL_NAMES.has(head.__name__)) {
    return head.__name__;
  }
  return undefined;
}

function isUnshadowedLit(node: unknown, kw: string, resolver: Resolver, state: ExpandContextState): node is ASymbol {
  if (!(node instanceof ASymbol) || node instanceof AKeywordSymbol) return false;
  if (node.literal() !== kw) return false;
  const resolved = lookupExpand(node, resolver, state);
  if (kw === "quasiquote") {
    return resolved === undefined || (resolved instanceof AKernelKeyword && resolved.name === "quasiquote");
  }
  return resolved === undefined;
}

/** Try un-renaming a hygiene gensym `sym` back to its readable literal iff the literal
 *  currently resolves to the EXACT SAME non-lexical value at `resolver`. */
function normalizeSymbolLeaf(
  sym: ASymbol,
  resolver: Resolver,
  state: ExpandContextState,
  localGensymTargets: ReadonlyMap<symbol, ASymbol>,
  capturedLexicals: Set<ExpandLexicalBinding>,
): ASymbol {
  if (sym instanceof AKeywordSymbol || typeof sym.__name__ !== "symbol") return sym;

  const ph = state.lexicalByPlaceholder.get(sym.__name__);
  if (ph !== undefined) {
    capturedLexicals.add(ph.lex);
    return sym;
  }

  const localTarget = localGensymTargets.get(sym.__name__);
  if (localTarget !== undefined) return localTarget;

  const hygVal = state.hygieneBindings.get(sym.__name__);
  if (hygVal === undefined) return sym;

  const lit = sym.literal();
  if (lit.length === 0 || state.lexicalByPlaceholder.has(sym.__name__) || TEMPLATE_LOCAL_GENSYMS.has(sym)) {
    return sym;
  }
  const atUse = resolver.lookup(lit, state.runCtx);
  if (atUse !== undefined) {
    return atUse === hygVal ? makePlainSym(lit) : sym;
  }
  // Synthesized c[ad]+r procedure: unshadowed iff resolver.lookup(lit) misses and synthesize matches.
  if (resolver.synthesize(lit) === hygVal) return makePlainSym(lit);
  return sym;
}

/** Alpha-rename unshadowed occurrences of string identifier `oldName` to `newSym` inside `node`. */
function alphaRenameBoundVar(node: SchemeValue, oldName: string, newSym: ASymbol): SchemeValue {
  if (node instanceof ASymbol) {
    if (node instanceof AKeywordSymbol) return node;
    return node.__name__ === oldName ? newSym : node;
  }
  if (node instanceof AVector) {
    if (!node.evalElements) return node;
    let changed = false;
    const next = node.__vector__.map((el) => {
      const r = alphaRenameBoundVar(el, oldName, newSym);
      if (r !== el) changed = true;
      return r;
    });
    if (!changed) return node;
    const v = new AVector(next, node.provenance, node.location);
    v.evalElements = true;
    if (node.lowerCtor !== undefined) v.lowerCtor = node.lowerCtor;
    return v;
  }
  if (ADict.isDictLiteral(node)) {
    let changed = false;
    const next = node.literalForms.map((el) => {
      const r = alphaRenameBoundVar(el, oldName, newSym);
      if (r !== el) changed = true;
      return r;
    });
    if (!changed) return node;
    const d = ADict.fromLiteralForms(next, node.location);
    if (node.lowerCtor !== undefined) d.lowerCtor = node.lowerCtor;
    return d;
  }
  if (!(node instanceof APair)) return node;

  const head = node.car;
  if (head instanceof ASymbol && !(head instanceof AKeywordSymbol)) {
    const lit = typeof head.__name__ === "string" ? head.__name__ : undefined;
    if (lit === "quote") return node;
    if (lit === "quasiquote" && node.cdr instanceof APair) {
      return rebuildPairNode(node, head, alphaRenameQuasi(node.cdr, 1, oldName, newSym));
    }
    if (lit === "lambda" && node.cdr instanceof APair) {
      if (formalsContain(node.cdr.car, oldName)) return node;
      return rebuildPairNode(
        node,
        head,
        rebuildPairNode(node.cdr, node.cdr.car, alphaRenameBodySeq(node.cdr.cdr, oldName, newSym)),
      );
    }
    if ((lit === "let" || lit === "let*" || lit === "letrec" || lit === "letrec*") && node.cdr instanceof APair) {
      if (lit === "let" && node.cdr.car instanceof ASymbol && node.cdr.cdr instanceof APair) {
        const loopName = node.cdr.car;
        const bindingsList = node.cdr.cdr.car;
        const nextBindings = alphaRenameBindingInits(bindingsList, false, oldName, newSym);
        const shadowed = loopName.__name__ === oldName || bindingListNames(bindingsList).has(oldName);
        const nextBody = shadowed ? node.cdr.cdr.cdr : alphaRenameBodySeq(node.cdr.cdr.cdr, oldName, newSym);
        return rebuildPairNode(
          node,
          head,
          rebuildPairNode(node.cdr, loopName, rebuildPairNode(node.cdr.cdr, nextBindings, nextBody)),
        );
      }
      const seq = lit === "let*";
      const rec = lit === "letrec" || lit === "letrec*";
      const bindingsList = node.cdr.car;
      const shadowed = bindingListNames(bindingsList).has(oldName);
      if (rec && shadowed) return node;
      const nextBindings = alphaRenameBindingInits(bindingsList, seq, oldName, newSym);
      const nextBody = shadowed ? node.cdr.cdr : alphaRenameBodySeq(node.cdr.cdr, oldName, newSym);
      return rebuildPairNode(node, head, rebuildPairNode(node.cdr, nextBindings, nextBody));
    }
    if (lit === "do" && node.cdr instanceof APair && node.cdr.cdr instanceof APair) {
      const bindingsList = node.cdr.car;
      const shadowed = bindingListNames(bindingsList).has(oldName);
      const nextBindings = alphaRenameDoBindings(bindingsList, !shadowed, oldName, newSym);
      const nextClause = shadowed ? node.cdr.cdr.car : alphaRenameBoundVar(node.cdr.cdr.car, oldName, newSym);
      const nextBody = shadowed ? node.cdr.cdr.cdr : alphaRenameBodySeq(node.cdr.cdr.cdr, oldName, newSym);
      return rebuildPairNode(
        node,
        head,
        rebuildPairNode(node.cdr, nextBindings, rebuildPairNode(node.cdr.cdr, nextClause, nextBody)),
      );
    }
    if (lit === "guard" && node.cdr instanceof APair && node.cdr.car instanceof APair) {
      const spec = node.cdr.car;
      const varSym = spec.car;
      const nextClauses =
        varSym instanceof ASymbol && varSym.__name__ === oldName
          ? spec.cdr
          : alphaRenameBoundVar(spec.cdr, oldName, newSym);
      const nextBody = alphaRenameBodySeq(node.cdr.cdr, oldName, newSym);
      return rebuildPairNode(
        node,
        head,
        rebuildPairNode(node.cdr, rebuildPairNode(spec, varSym, nextClauses), nextBody),
      );
    }
    if (lit === "case" && node.cdr instanceof APair) {
      const key = alphaRenameBoundVar(node.cdr.car, oldName, newSym);
      const nextClauses = mapListSpine(node.cdr.cdr, (clause) => {
        if (clause instanceof APair && clause.cdr instanceof APair) {
          return rebuildPairNode(clause, clause.car, alphaRenameBoundVar(clause.cdr, oldName, newSym));
        }
        if (clause instanceof AVector && clause.evalElements && clause.__vector__.length > 1) {
          const [datums, ...restEls] = clause.__vector__;
          let ch = false;
          const mapped = restEls.map((r) => {
            const nxt = alphaRenameBoundVar(r, oldName, newSym);
            if (nxt !== r) ch = true;
            return nxt;
          });
          if (!ch) return clause;
          const v = new AVector([datums, ...mapped], clause.provenance, clause.location);
          v.evalElements = true;
          return v;
        }
        return alphaRenameBoundVar(clause, oldName, newSym);
      });
      return rebuildPairNode(node, head, rebuildPairNode(node.cdr, key, nextClauses));
    }
    if (lit === "try") {
      return alphaRenameTry(node, oldName, newSym);
    }
  }
  const pairs: APair<SchemeValue, SchemeValue>[] = [];
  const cars: SchemeValue[] = [];
  let cur: SchemeValue = node;
  while (cur instanceof APair) {
    pairs.push(cur);
    cars.push(alphaRenameBoundVar(cur.car, oldName, newSym));
    cur = cur.cdr;
  }
  let acc: SchemeValue = alphaRenameBoundVar(cur, oldName, newSym);
  for (let i = pairs.length - 1; i >= 0; i--) {
    acc = rebuildPairNode(pairs[i], cars[i], acc);
  }
  return acc;
}

function alphaRenameTry(node: APair<SchemeValue, SchemeValue>, oldName: string, newSym: ASymbol): SchemeValue {
  const nextCdr = mapListSpine(node.cdr, (item) => {
    if (
      item instanceof APair &&
      item.car instanceof ASymbol &&
      !(item.car instanceof AKeywordSymbol) &&
      item.car.__name__ === "catch" &&
      item.cdr instanceof APair
    ) {
      if (formalsContain(item.cdr.car, oldName)) return item;
      return rebuildPairNode(
        item,
        item.car,
        rebuildPairNode(item.cdr, item.cdr.car, alphaRenameBoundVar(item.cdr.cdr, oldName, newSym)),
      );
    }
    return alphaRenameBoundVar(item, oldName, newSym);
  });
  return rebuildPairNode(node, node.car, nextCdr);
}

function alphaRenameBodySeq(list: SchemeValue, oldName: string, newSym: ASymbol): SchemeValue {
  if (!(list instanceof APair)) return alphaRenameBoundVar(list, oldName, newSym);
  let shadowed = false;
  let scan: SchemeValue = list;
  while (scan instanceof APair) {
    const f = scan.car;
    if (f instanceof APair && f.car instanceof ASymbol && f.car.__name__ === "define" && f.cdr instanceof APair) {
      const t = f.cdr.car;
      if (t instanceof ASymbol && t.__name__ === oldName) shadowed = true;
      else if (t instanceof APair && t.car instanceof ASymbol && t.car.__name__ === oldName) shadowed = true;
    }
    scan = scan.cdr;
  }
  return shadowed ? list : alphaRenameBoundVar(list, oldName, newSym);
}

function alphaRenameQuasi(node: SchemeValue, depth: number, oldName: string, newSym: ASymbol): SchemeValue {
  if (node instanceof AVector) {
    let ch = false;
    const next = node.__vector__.map((el) => {
      const r = alphaRenameQuasi(el, depth, oldName, newSym);
      if (r !== el) ch = true;
      return r;
    });
    if (!ch) return node;
    const v = new AVector(next, node.provenance, node.location);
    v.evalElements = node.evalElements;
    if (node.lowerCtor !== undefined) v.lowerCtor = node.lowerCtor;
    return v;
  }
  if (ADict.isDictLiteral(node)) {
    let ch = false;
    const next = node.literalForms.map((el) => {
      const r = alphaRenameQuasi(el, depth, oldName, newSym);
      if (r !== el) ch = true;
      return r;
    });
    if (!ch) return node;
    const d = ADict.fromLiteralForms(next, node.location);
    if (node.lowerCtor !== undefined) d.lowerCtor = node.lowerCtor;
    return d;
  }
  if (!(node instanceof APair)) return node;
  if (node.car instanceof ASymbol && !(node.car instanceof AKeywordSymbol)) {
    const lit = node.car.literal();
    if ((lit === "unquote" || lit === "unquote-splicing") && node.cdr instanceof APair) {
      const nextCdr =
        depth === 1
          ? alphaRenameBoundVar(node.cdr, oldName, newSym)
          : alphaRenameQuasi(node.cdr, depth - 1, oldName, newSym);
      return rebuildPairNode(node, node.car, nextCdr);
    }
    if (lit === "quasiquote" && node.cdr instanceof APair) {
      return rebuildPairNode(node, node.car, alphaRenameQuasi(node.cdr, depth + 1, oldName, newSym));
    }
  }
  return rebuildPairNode(
    node,
    alphaRenameQuasi(node.car, depth, oldName, newSym),
    alphaRenameQuasi(node.cdr, depth, oldName, newSym),
  );
}

function mapListSpine(list: SchemeValue, fn: (item: SchemeValue) => SchemeValue): SchemeValue {
  if (!(list instanceof APair)) return list;
  const pairs: APair<SchemeValue, SchemeValue>[] = [];
  const cars: SchemeValue[] = [];
  let cur: SchemeValue = list;
  while (cur instanceof APair) {
    pairs.push(cur);
    cars.push(fn(cur.car));
    cur = cur.cdr;
  }
  let acc: SchemeValue = cur;
  for (let i = pairs.length - 1; i >= 0; i--) {
    acc = rebuildPairNode(pairs[i], cars[i], acc);
  }
  return acc;
}

function formalsContain(formals: SchemeValue, target: string): boolean {
  if (formals instanceof ASymbol) return formals.__name__ === target;
  if (formals instanceof AVector && formals.evalElements) {
    return formals.__vector__.some((el) => el instanceof ASymbol && el.__name__ === target);
  }
  let cur: SchemeValue = formals;
  while (cur instanceof APair) {
    if (cur.car instanceof ASymbol && cur.car.__name__ === target) return true;
    cur = cur.cdr;
  }
  return cur instanceof ASymbol && cur.__name__ === target;
}

function bindingListNames(bindings: SchemeValue): Set<string> {
  const out = new Set<string>();
  if (bindings instanceof AVector && bindings.evalElements) {
    for (let i = 0; i < bindings.__vector__.length; i += 2) {
      const b = bindings.__vector__[i];
      if (b instanceof ASymbol && typeof b.__name__ === "string") out.add(b.__name__);
    }
    return out;
  }
  let cur: SchemeValue = bindings;
  while (cur instanceof APair) {
    const entry = cur.car;
    const sym =
      entry instanceof APair
        ? entry.car
        : entry instanceof AVector && entry.evalElements
          ? entry.__vector__[0]
          : undefined;
    if (sym instanceof ASymbol && typeof sym.__name__ === "string") out.add(sym.__name__);
    cur = cur.cdr;
  }
  return out;
}

function alphaRenameBindingInits(
  bindings: SchemeValue,
  sequential: boolean,
  oldName: string,
  newSym: ASymbol,
): SchemeValue {
  if (bindings instanceof AVector && bindings.evalElements) {
    const els = bindings.__vector__;
    let shadowed = false;
    let changed = false;
    const next: SchemeValue[] = [];
    for (let i = 0; i < els.length; i += 2) {
      const k = els[i];
      const v =
        i + 1 < els.length ? (shadowed ? els[i + 1] : alphaRenameBoundVar(els[i + 1], oldName, newSym)) : undefined;
      if (v !== els[i + 1]) changed = true;
      next.push(k);
      if (i + 1 < els.length) next.push(v!);
      if (sequential && k instanceof ASymbol && k.__name__ === oldName) shadowed = true;
    }
    if (!changed) return bindings;
    const vec = new AVector(next, bindings.provenance, bindings.location);
    vec.evalElements = true;
    return vec;
  }
  if (!(bindings instanceof APair)) return bindings;
  let shadowed = false;
  const walk = (node: SchemeValue): SchemeValue => {
    if (!(node instanceof APair)) return node;
    const entry = node.car;
    let nextEntry = entry;
    let nextShadowed = shadowed;
    if (entry instanceof APair) {
      if (!shadowed) nextEntry = rebuildPairNode(entry, entry.car, alphaRenameBoundVar(entry.cdr, oldName, newSym));
      if (sequential && entry.car instanceof ASymbol && entry.car.__name__ === oldName) nextShadowed = true;
    } else if (entry instanceof AVector && entry.evalElements && entry.__vector__.length >= 2) {
      const [sym, ...rhs] = entry.__vector__;
      if (!shadowed) {
        let ch = false;
        const mapped = rhs.map((r) => {
          const m = alphaRenameBoundVar(r, oldName, newSym);
          if (m !== r) ch = true;
          return m;
        });
        if (ch) {
          const vec = new AVector([sym, ...mapped], entry.provenance, entry.location);
          vec.evalElements = true;
          nextEntry = vec;
        }
      }
      if (sequential && sym instanceof ASymbol && sym.__name__ === oldName) nextShadowed = true;
    }
    shadowed = nextShadowed;
    return rebuildPairNode(node, nextEntry, walk(node.cdr));
  };
  return walk(bindings);
}

function alphaRenameDoBindings(
  bindings: SchemeValue,
  renameStep: boolean,
  oldName: string,
  newSym: ASymbol,
): SchemeValue {
  if (!(bindings instanceof APair)) return bindings;
  const entry = bindings.car;
  let nextEntry = entry;
  if (entry instanceof AVector && entry.evalElements && entry.__vector__.length >= 2) {
    const [varSym, initExpr, ...stepEls] = entry.__vector__;
    const nextInit = alphaRenameBoundVar(initExpr, oldName, newSym);
    let ch = nextInit !== initExpr;
    const nextSteps = stepEls.map((st) => {
      if (!renameStep) return st;
      const r = alphaRenameBoundVar(st, oldName, newSym);
      if (r !== st) ch = true;
      return r;
    });
    if (ch) {
      const vec = new AVector([varSym, nextInit, ...nextSteps], entry.provenance, entry.location);
      vec.evalElements = true;
      nextEntry = vec;
    }
  } else if (entry instanceof APair && entry.cdr instanceof APair) {
    const initCell = entry.cdr;
    const nextInit = alphaRenameBoundVar(initCell.car, oldName, newSym);
    const nextStepCell = renameStep ? alphaRenameBoundVar(initCell.cdr, oldName, newSym) : initCell.cdr;
    nextEntry = rebuildPairNode(entry, entry.car, rebuildPairNode(initCell, nextInit, nextStepCell));
  }
  return rebuildPairNode(bindings, nextEntry, alphaRenameDoBindings(bindings.cdr, renameStep, oldName, newSym));
}

/** Bind a local variable symbol into `env`, returning the clean rewritten symbol (normalizing
 *  gensym template binders to collision-free `__hyg$...` strings) and its placeholder metadata. */
function bindLocalSymbol(
  sym: ASymbol,
  resolver: Resolver,
  frameId: number,
  isTopLevel: boolean,
  state: ExpandContextState,
  localGensymTargets: Map<symbol, ASymbol>,
): { readonly emitted: ASymbol; readonly lex: ExpandLexicalBinding } {
  let emitted = sym;
  if (typeof sym.__name__ === "symbol") {
    let normalized = localGensymTargets.get(sym.__name__);
    if (normalized === undefined) {
      normalized = freshHygSym(state, sym.literal());
      localGensymTargets.set(sym.__name__, normalized);
    }
    emitted = normalized;
  }
  // Bind via a fresh placeholder gensym rather than mutating ASymbol so shadow-splitting and nested expansions resolve lexically before finalization.
  const placeholder = gensym(emitted.literal());
  const lex: ExpandLexicalBinding = {
    name: emitted.__name__,
    targetSym: placeholder,
    frameId,
    isTopLevel,
  };
  state.lexicalByPlaceholder.set(placeholder.__name__ as symbol, { lex, canonical: emitted });
  const marker = makeLexicalMarker(lex, state.runCtx);
  const env = resolver.env as EnvWithInternals;
  env.bind(sym, marker);
  if (emitted !== sym) env.bind(emitted, marker);
  return { emitted, lex };
}

function finalizePlaceholders(
  node: SchemeValue,
  state: ExpandContextState,
  targetLexicals: ReadonlySet<ExpandLexicalBinding>,
): SchemeValue {
  if (targetLexicals.size === 0) return node;
  if (node instanceof ASymbol) {
    if (typeof node.__name__ === "symbol") {
      const rec = state.lexicalByPlaceholder.get(node.__name__);
      if (rec !== undefined && targetLexicals.has(rec.lex)) return rec.canonical;
    }
    return node;
  }
  if (node instanceof APair) {
    if (node.car instanceof ASymbol && !(node.car instanceof AKeywordSymbol) && node.car.__name__ === "quote") {
      return node;
    }
    const pairs: APair<SchemeValue, SchemeValue>[] = [];
    const cars: SchemeValue[] = [];
    let cur: SchemeValue = node;
    while (cur instanceof APair) {
      pairs.push(cur);
      cars.push(finalizePlaceholders(cur.car, state, targetLexicals));
      cur = cur.cdr;
    }
    let acc: SchemeValue = finalizePlaceholders(cur, state, targetLexicals);
    for (let i = pairs.length - 1; i >= 0; i--) {
      acc = rebuildPairNode(pairs[i], cars[i], acc);
    }
    return acc;
  }
  if (node instanceof AVector) {
    let changed = false;
    const next = node.__vector__.map((el) => {
      const r = finalizePlaceholders(el, state, targetLexicals);
      if (r !== el) changed = true;
      return r;
    });
    if (!changed) return node;
    const v = new AVector(next, node.provenance, node.location);
    v.evalElements = node.evalElements;
    if (node.lowerCtor !== undefined) v.lowerCtor = node.lowerCtor;
    return v;
  }
  if (ADict.isDictLiteral(node)) {
    let changed = false;
    const next = node.literalForms.map((el) => {
      const r = finalizePlaceholders(el, state, targetLexicals);
      if (r !== el) changed = true;
      return r;
    });
    if (!changed) return node;
    const d = ADict.fromLiteralForms(next, node.location);
    if (node.lowerCtor !== undefined) d.lowerCtor = node.lowerCtor;
    return d;
  }
  return node;
}

function extractSyntaxRulesTransformer(
  expr: SchemeValue,
  resolver: Resolver,
  state: ExpandContextState,
): Syntax | Macro | undefined {
  if (!(expr instanceof APair) || !(expr.car instanceof ASymbol) || expr.car instanceof AKeywordSymbol) {
    return undefined;
  }
  const resolved = lookupExpand(expr.car, resolver, state);
  if (resolved instanceof Macro && resolved.__name__ === "syntax-rules") {
    const stx = resolved.invoke(expr.cdr, { env: resolver.env, resolver, runCtx: state.runCtx }, true);
    if (stx instanceof Syntax || stx instanceof Macro) return stx;
  }
  return undefined;
}

interface EnclosingExpandFrame {
  readonly frameId: number;
  readonly boundLexes: Set<ExpandLexicalBinding>;
}

function preScanTopLevelDefines(
  forms: readonly SchemeValue[],
  baseResolver: Resolver,
  topResolver: Resolver,
  state: ExpandContextState,
  localGensymTargets: Map<symbol, ASymbol>,
  topLexicals: Map<string | symbol, ExpandLexicalBinding> = new Map(),
  created: Set<ExpandLexicalBinding> = new Set(),
): Set<ExpandLexicalBinding> {
  for (const form of forms) {
    if (!(form instanceof APair) || !(form.car instanceof ASymbol) || form.car instanceof AKeywordSymbol) continue;
    const head = form.car.literal();
    if (head === "begin") {
      const beginResolved = baseResolver.lookup(form.car.__name__, state.runCtx);
      if (beginResolved === undefined || (beginResolved instanceof AKernelKeyword && beginResolved.name === "begin")) {
        const inner = pairListToArray(form.cdr);
        if (inner.proper) {
          preScanTopLevelDefines(
            inner.items,
            baseResolver,
            topResolver,
            state,
            localGensymTargets,
            topLexicals,
            created,
          );
        }
      }
      continue;
    }
    if (head !== "define" || !(form.cdr instanceof APair)) continue;
    const target = form.cdr.car;
    const nameSym =
      target instanceof ASymbol
        ? target
        : target instanceof APair && target.car instanceof ASymbol
          ? target.car
          : undefined;
    if (!(nameSym instanceof ASymbol) || nameSym instanceof AKeywordSymbol) continue;
    if (typeof nameSym.__name__ === "string") {
      // Skip ancestor-bound names so Ruling 1a shadow-splitting continues to read ancestor values pre-split.
      if (baseResolver.lookup(nameSym.__name__, state.runCtx) !== undefined) continue;
      // Do not register `(define m (syntax-rules ...))` as a value lexical marker here.
      if (target === nameSym && form.cdr.cdr instanceof APair) {
        const rhs = form.cdr.cdr.car;
        if (rhs instanceof APair && rhs.car instanceof ASymbol && rhs.car.literal() === "syntax-rules") continue;
      }
      if (topLexicals.has(nameSym.__name__)) continue;
    }
    const { lex } = bindLocalSymbol(nameSym, topResolver, 0, true, state, localGensymTargets);
    created.add(lex);
    topLexicals.set(lex.name, lex);
  }
  return created;
}

/**
 * Expand all macros hygienically in `input` before execution/wireframe lowering, stamping
 * deterministic structural `[SITE_ID]` coordinates across all resulting AST containers.
 */
export async function expandProgram(
  input: ParsedProgram | readonly SchemeValue[],
  resolver: Resolver,
  runCtx: RunContext,
  opts: ExpandProgramOptions = {},
): Promise<ExpandedProgram> {
  const inputProgram: ParsedProgram = Array.isArray(input)
    ? { forms: input as readonly SchemeValue[], strict: runCtx.strict }
    : (input as ParsedProgram);

  const initialHygiene = resolver.meta?.get(HYGIENE_BINDINGS_KEY) as ReadonlyMap<symbol, AmbientValue> | undefined;
  const state: ExpandContextState = {
    runCtx,
    hygieneBindings: new Map(initialHygiene),
    lexicalByPlaceholder: new Map(),
    usedNames: new Set(),
    frameSeq: 0,
    hygCounter: 0,
  };
  collectUsedNames(inputProgram.forms, state.usedNames);

  const expandTopEnv = resolver.env.child("expand-root") as EnvWithInternals;
  const topResolver = new Resolver(expandTopEnv, resolver.capabilities, "user", resolver.meta).withMeta(
    HYGIENE_BINDINGS_KEY,
    state.hygieneBindings,
  );
  const topLocalGensymTargets = new Map<symbol, ASymbol>();
  const capturedAtTop = new Set<ExpandLexicalBinding>();

  const preScanned = preScanTopLevelDefines(inputProgram.forms, resolver, topResolver, state, topLocalGensymTargets);

  async function expandMacroHead(
    pair: APair<SchemeValue, SchemeValue>,
    fn: Macro | Syntax,
    useResolver: Resolver,
    capturedLexicals: Set<ExpandLexicalBinding>,
    depth: number,
  ): Promise<{ expr: SchemeValue; resolver: Resolver }> {
    const nextDepth = depth + 1;
    if (nextDepth > MAX_MACRO_EXPANSION_DEPTH) {
      throw new EvalError("macro expansion exceeded maximum recursion depth", {
        code: "E-MACRO-RECURSION-LIMIT",
        hint: "ensure recursive syntax-rules patterns reach a base case before expanding infinitely",
      });
    }
    const rawExpansion = fn[TF_EXPAND](pair, {
      env: useResolver.env,
      resolver: useResolver,
      runCtx: state.runCtx,
      capturedLexicals,
    });
    let expr = await rawExpansion.expr;
    // Harvest host-macro scope symbols before leaving so nested or delayed forms can still resolve them.
    if (rawExpansion.scope) {
      const rawSymbols = Object.getOwnPropertySymbols(rawExpansion.scope.__env__);
      for (const s of rawSymbols) {
        const boundVal = rawExpansion.scope.__env__[s];
        if (boundVal !== undefined) state.hygieneBindings.set(s, boundVal);
      }
    }
    // Wrap data-marked output in `(quote ...)` so literal macro data stops macro recursion safely.
    if (is_data_marked(expr)) {
      const datum = expr instanceof AValue ? (expr as SchemeValue) : nil;
      expr = new APair(makePlainSym("quote"), new APair(datum, nil), EMPTY_PROVENANCE, pair.location);
    } else if (pair.location !== undefined) {
      expr = stampUseSiteSpan(expr, pair.location);
    }

    const nextResolver = rawExpansion.scope
      ? new Resolver(rawExpansion.scope, useResolver.capabilities, undefined, useResolver.meta)
      : useResolver;
    void nextDepth;
    return { expr, resolver: nextResolver };
  }

  async function expandForm(
    form: SchemeValue,
    curResolver: Resolver,
    isTopLevel: boolean,
    localGensymTargets: Map<symbol, ASymbol>,
    capturedLexicals: Set<ExpandLexicalBinding>,
    depth: number,
    enclosingFrame?: EnclosingExpandFrame,
  ): Promise<SchemeValue> {
    if (form instanceof ASymbol) {
      return normalizeSymbolLeaf(form, curResolver, state, localGensymTargets, capturedLexicals);
    }
    if (form instanceof AVector) {
      if (!form.evalElements) return form;
      let changed = false;
      const expandedItems: SchemeValue[] = [];
      for (const el of form.__vector__) {
        const ex = await expandForm(el, curResolver, false, localGensymTargets, capturedLexicals, depth);
        if (ex !== el) changed = true;
        expandedItems.push(ex);
      }
      let nextLower = form.lowerCtor;
      if (nextLower !== undefined) {
        const normLower = normalizeSymbolLeaf(nextLower, curResolver, state, localGensymTargets, capturedLexicals);
        if (normLower !== nextLower) {
          changed = true;
          nextLower = normLower.__name__ === "vector" ? undefined : normLower;
        }
      }
      if (!changed) return form;
      const vec = new AVector(expandedItems, form.provenance, form.location);
      vec.evalElements = true;
      if (nextLower !== undefined) vec.lowerCtor = nextLower;
      return vec;
    }
    if (ADict.isDictLiteral(form)) {
      let changed = false;
      const expandedForms: SchemeValue[] = [];
      for (const el of form.literalForms) {
        const ex = await expandForm(el, curResolver, false, localGensymTargets, capturedLexicals, depth);
        if (ex !== el) changed = true;
        expandedForms.push(ex);
      }
      let nextLower = form.lowerCtor;
      if (nextLower !== undefined) {
        const normLower = normalizeSymbolLeaf(nextLower, curResolver, state, localGensymTargets, capturedLexicals);
        if (normLower !== nextLower) {
          changed = true;
          nextLower = normLower.__name__ === "dict" ? undefined : normLower;
        }
      }
      if (!changed) return form;
      const d = ADict.fromLiteralForms(expandedForms, form.location);
      if (nextLower !== undefined) d.lowerCtor = nextLower;
      return d;
    }
    if (!(form instanceof APair)) return form;

    // 1. Preserved `guard` macro call: expand clauses (under `var`) and body (outer env) cleanly
    //    without lowering `guard` away, keeping `wireframe/builder.ts`'s guard node intact.
    if (form.car instanceof ASymbol && !(form.car instanceof AKeywordSymbol)) {
      const headResolved = lookupExpand(form.car, curResolver, state);
      if (headResolved instanceof Macro && headResolved.__name__ === "guard") {
        return expandGuardForm(form, curResolver, localGensymTargets, capturedLexicals, depth);
      }
      if (
        headResolved instanceof Macro &&
        (headResolved.__name__ === "let-syntax" || headResolved.__name__ === "letrec-syntax")
      ) {
        return expandLetSyntaxForm(
          form,
          headResolved.__name__,
          curResolver,
          isTopLevel,
          localGensymTargets,
          capturedLexicals,
          depth,
          enclosingFrame,
        );
      }
    }

    // 2. Kernel special forms (value-first dispatch: shadowed keywords act as ordinary calls).
    const kernel = kernelNameOf(form.car, curResolver, state);
    if (kernel !== undefined) {
      const normHead = normalizeSymbolLeaf(
        form.car as ASymbol,
        curResolver,
        state,
        localGensymTargets,
        capturedLexicals,
      );
      return expandKernelForm(
        kernel,
        normHead,
        form,
        curResolver,
        isTopLevel,
        localGensymTargets,
        capturedLexicals,
        depth,
        enclosingFrame,
      );
    }

    // 3. Macro / Syntax expansion (iterative tail trampoline over macro chains).
    let curPair: APair<SchemeValue, SchemeValue> = form;
    let curExpandResolver = curResolver;
    let curDepth = depth;
    for (;;) {
      if (!(curPair.car instanceof ASymbol) || curPair.car instanceof AKeywordSymbol) break;
      const resolved = lookupExpand(curPair.car, curExpandResolver, state);
      if (!canExpandTransformer(resolved)) break;
      if (resolved.__name__ === "define-syntax" || resolved.__name__ === "define-syntax-rule") {
        const { expr: expandedDef } = await expandMacroHead(
          curPair,
          resolved,
          curExpandResolver,
          capturedLexicals,
          curDepth,
        );
        return handleExpandedDefineSyntax(
          expandedDef,
          curExpandResolver,
          localGensymTargets,
          capturedLexicals,
          curDepth,
          curPair.location,
        );
      }
      const { expr: nextExpr, resolver: nextResolver } = await expandMacroHead(
        curPair,
        resolved,
        curExpandResolver,
        capturedLexicals,
        curDepth,
      );
      curDepth++;
      if (nextExpr instanceof APair && nextExpr.car instanceof ASymbol && !(nextExpr.car instanceof AKeywordSymbol)) {
        const nextHead = lookupExpand(nextExpr.car, nextResolver, state);
        const isPreservedMacro =
          nextHead instanceof Macro &&
          (nextHead.__name__ === "guard" ||
            nextHead.__name__ === "let-syntax" ||
            nextHead.__name__ === "letrec-syntax");
        if (
          !isPreservedMacro &&
          kernelNameOf(nextExpr.car, nextResolver, state) === undefined &&
          canExpandTransformer(nextHead)
        ) {
          curPair = nextExpr;
          curExpandResolver = nextResolver;
          continue;
        }
      }
      return expandForm(
        nextExpr,
        nextResolver,
        isTopLevel,
        localGensymTargets,
        capturedLexicals,
        curDepth,
        enclosingFrame,
      );
    }

    const nextCar = await expandForm(form.car, curResolver, false, localGensymTargets, capturedLexicals, depth);
    const nextCdr = await expandArgList(form.cdr, curResolver, localGensymTargets, capturedLexicals, depth);
    return rebuildPairNode(form, nextCar, nextCdr);
  }

  async function handleExpandedDefineSyntax(
    expandedDef: SchemeValue,
    curResolver: Resolver,
    localGensymTargets: Map<symbol, ASymbol>,
    capturedLexicals: Set<ExpandLexicalBinding>,
    depth: number,
    useLoc: APair<SchemeValue, SchemeValue>["location"],
  ): Promise<SchemeValue> {
    if (expandedDef instanceof APair && expandedDef.cdr instanceof APair) {
      const target = expandedDef.cdr.car;
      const rhsRest = expandedDef.cdr.cdr;
      if (target instanceof ASymbol && rhsRest instanceof APair) {
        const rhsRaw = rhsRest.car;
        const stx = extractSyntaxRulesTransformer(rhsRaw, curResolver, state);
        if (stx !== undefined) {
          stx.__name__ = target.literal();
          (curResolver.env as EnvWithInternals).bind(target, stx);
          const normTarget =
            typeof target.__name__ === "symbol" && localGensymTargets.has(target.__name__)
              ? localGensymTargets.get(target.__name__)!
              : target;
          const cleanRhs = await expandSyntaxRulesStaticParts(
            rhsRaw as APair<SchemeValue, SchemeValue>,
            curResolver,
            localGensymTargets,
            capturedLexicals,
          );
          const dsSym = makePlainSym("define-syntax");
          return new APair(dsSym, new APair(normTarget, new APair(cleanRhs, nil)), EMPTY_PROVENANCE, useLoc);
        }
      }
    }
    return expandForm(expandedDef, curResolver, true, localGensymTargets, capturedLexicals, depth + 1);
  }

  async function expandSyntaxRulesStaticParts(
    srForm: APair<SchemeValue, SchemeValue>,
    curResolver: Resolver,
    localGensymTargets: Map<symbol, ASymbol>,
    capturedLexicals: Set<ExpandLexicalBinding>,
  ): Promise<SchemeValue> {
    // Keep syntax-rules pattern/templates intact; only normalize outer hygiene gensyms inside templates.
    const normLeafDeep = (v: SchemeValue): SchemeValue => {
      if (v instanceof ASymbol) {
        if (v instanceof AKeywordSymbol || typeof v.__name__ !== "symbol") return v;
        const localHit = localGensymTargets.get(v.__name__);
        if (localHit !== undefined) return localHit;
        const ph = state.lexicalByPlaceholder.get(v.__name__);
        if (ph !== undefined) {
          capturedLexicals.add(ph.lex);
          return v;
        }
        return normalizeSymbolLeaf(v, curResolver, state, localGensymTargets, capturedLexicals);
      }
      if (v instanceof APair) return rebuildPairNode(v, normLeafDeep(v.car), normLeafDeep(v.cdr));
      if (v instanceof AVector) {
        let ch = false;
        const next = v.__vector__.map((el) => {
          const n = normLeafDeep(el);
          if (n !== el) ch = true;
          return n;
        });
        if (!ch) return v;
        const nv = new AVector(next, v.provenance, v.location);
        nv.evalElements = v.evalElements;
        return nv;
      }
      return v;
    };
    return normLeafDeep(srForm);
  }

  async function expandLetSyntaxForm(
    form: APair<SchemeValue, SchemeValue>,
    kind: "let-syntax" | "letrec-syntax",
    curResolver: Resolver,
    isTopLevel: boolean,
    localGensymTargets: Map<symbol, ASymbol>,
    outerCaptures: Set<ExpandLexicalBinding>,
    depth: number,
    enclosingFrame?: EnclosingExpandFrame,
  ): Promise<SchemeValue> {
    if (!(form.cdr instanceof APair)) return form;
    const rawBindings = form.cdr.car;
    const bodyList = form.cdr.cdr;
    if (!(rawBindings instanceof APair || rawBindings instanceof ANil)) return form;

    const specs = pairListToArray(rawBindings);
    if (!specs.proper) return form;
    const parsedEntries: { readonly name: ASymbol; readonly rhs: SchemeValue }[] = [];
    for (const entry of specs.items) {
      if (
        entry instanceof APair &&
        entry.car instanceof ASymbol &&
        entry.cdr instanceof APair &&
        entry.cdr.cdr instanceof ANil
      ) {
        parsedEntries.push({ name: entry.car, rhs: entry.cdr.car });
      } else if (
        entry instanceof AVector &&
        entry.evalElements &&
        entry.__vector__.length === 2 &&
        entry.__vector__[0] instanceof ASymbol
      ) {
        parsedEntries.push({ name: entry.__vector__[0], rhs: entry.__vector__[1] });
      } else {
        return form; // malformed shape -> let evaluator emit teaching error
      }
    }

    const frameId = ++state.frameSeq;
    const childResolver = curResolver.child(kind, kind === "let-syntax" ? "let" : "letrec");
    const childEnv = childResolver.env as EnvWithInternals;
    const defResolver = kind === "letrec-syntax" ? childResolver : curResolver;
    for (const { name, rhs } of parsedEntries) {
      let boundVal: AmbientValue | undefined = extractSyntaxRulesTransformer(rhs, defResolver, state);
      if (boundVal === undefined && rhs instanceof ASymbol) {
        boundVal = lookupExpand(rhs, defResolver, state);
      }
      if (boundVal === undefined) {
        // Fallback: preserve if transformer is a computed expression
        const expandedBody = await expandBodySequence(
          bodyList,
          childResolver,
          isTopLevel,
          localGensymTargets,
          outerCaptures,
          depth,
          enclosingFrame,
        );
        return rebuildPairNode(form, form.car, rebuildPairNode(form.cdr, rawBindings, expandedBody));
      }
      if (boundVal instanceof Syntax || boundVal instanceof Macro) boundVal.__name__ = name.literal();
      childEnv.bind(name, boundVal);
    }

    const bodyArray = pairListToArray(bodyList);
    if (!bodyArray.proper || bodyArray.items.length === 0) return form;
    const localBoundLexes = new Set<ExpandLexicalBinding>();
    const localCaptures = new Set<ExpandLexicalBinding>();
    const expandedBodyItems = await expandSequenceItems(
      bodyArray.items,
      childResolver,
      false,
      localGensymTargets,
      localCaptures,
      depth,
      { frameId, boundLexes: localBoundLexes },
    );
    const hasScopedDefine =
      localBoundLexes.size > 0 || expandedBodyItems.some((item) => isImmediateDefine(item, childResolver, state));
    if (hasScopedDefine) {
      const localSyms = [...localBoundLexes].map((lex) =>
        typeof lex.name === "string" ? makePlainSym(lex.name) : lex.targetSym,
      );
      const { renamedList } = resolveFrameShadowing(
        localSyms,
        localBoundLexes,
        localCaptures,
        frameId,
        state,
        outerCaptures,
      );
      let wrappedBody = rebuildListWith(form.cdr, expandedBodyItems);
      if (renamedList !== undefined) {
        for (const [oldN, newS] of renamedList) wrappedBody = alphaRenameBodySeq(wrappedBody, oldN, newS);
      }
      wrappedBody = finalizePlaceholders(wrappedBody, state, localBoundLexes);
      return new APair(makePlainSym("let"), new APair(nil, wrappedBody), EMPTY_PROVENANCE, form.location);
    }
    for (const c of localCaptures) outerCaptures.add(c);
    if (expandedBodyItems.length === 1) return expandedBodyItems[0];
    return new APair(
      makePlainSym("begin"),
      rebuildListWith(form.cdr, expandedBodyItems),
      EMPTY_PROVENANCE,
      form.location,
    );
  }

  async function expandGuardForm(
    form: APair<SchemeValue, SchemeValue>,
    curResolver: Resolver,
    localGensymTargets: Map<symbol, ASymbol>,
    outerCaptures: Set<ExpandLexicalBinding>,
    depth: number,
  ): Promise<SchemeValue> {
    if (!(form.cdr instanceof APair) || !(form.cdr.car instanceof APair)) return form;
    const spec = form.cdr.car;
    const varRaw = spec.car;
    if (!(varRaw instanceof ASymbol) || varRaw instanceof AKeywordSymbol) return form;

    const expandedBody = await expandBodySequence(
      form.cdr.cdr,
      curResolver,
      false,
      localGensymTargets,
      outerCaptures,
      depth,
    );

    const frameId = ++state.frameSeq;
    const clauseResolver = curResolver.child("guard", "catch");
    const { emitted: varSym, lex } = bindLocalSymbol(varRaw, clauseResolver, frameId, false, state, localGensymTargets);
    const clauseCaptures = new Set<ExpandLexicalBinding>();
    const rawClauses = pairListToArray(spec.cdr);
    const expandedClauseItems: SchemeValue[] = [];
    for (const c of rawClauses.items) {
      expandedClauseItems.push(
        await expandCondLikeClause(c, clauseResolver, localGensymTargets, clauseCaptures, depth),
      );
    }
    let nextSpecCdr: SchemeValue = rebuildListWith(spec, expandedClauseItems, rawClauses.tail);

    const { finalSym, renamedList } = resolveFrameShadowing(
      [varSym],
      lexSetFrom([lex]),
      clauseCaptures,
      frameId,
      state,
      outerCaptures,
    );
    if (renamedList !== undefined) {
      nextSpecCdr = alphaRenameBoundVar(
        nextSpecCdr,
        varSym.__name__ as string,
        renamedList.get(varSym.__name__ as string)!,
      );
    }
    nextSpecCdr = finalizePlaceholders(nextSpecCdr, state, new Set([lex]));
    const nextSpec = rebuildPairNode(spec, finalSym[0], nextSpecCdr);
    const normHead = normalizeSymbolLeaf(form.car as ASymbol, curResolver, state, localGensymTargets, outerCaptures);
    return rebuildPairNode(form, normHead, rebuildPairNode(form.cdr, nextSpec, expandedBody));
  }

  async function expandArgList(
    node: SchemeValue,
    curResolver: Resolver,
    localGensymTargets: Map<symbol, ASymbol>,
    capturedLexicals: Set<ExpandLexicalBinding>,
    depth: number,
  ): Promise<SchemeValue> {
    if (!(node instanceof APair)) {
      return node instanceof ANil
        ? node
        : expandForm(node, curResolver, false, localGensymTargets, capturedLexicals, depth);
    }
    const pairs: APair<SchemeValue, SchemeValue>[] = [];
    const cars: SchemeValue[] = [];
    let cur: SchemeValue = node;
    while (cur instanceof APair) {
      pairs.push(cur);
      cars.push(await expandForm(cur.car, curResolver, false, localGensymTargets, capturedLexicals, depth));
      cur = cur.cdr;
    }
    let acc: SchemeValue =
      cur instanceof ANil
        ? cur
        : await expandForm(cur, curResolver, false, localGensymTargets, capturedLexicals, depth);
    for (let i = pairs.length - 1; i >= 0; i--) {
      acc = rebuildPairNode(pairs[i], cars[i], acc);
    }
    return acc;
  }

  async function expandQuasiquote(
    node: SchemeValue,
    level: number,
    curResolver: Resolver,
    localGensymTargets: Map<symbol, ASymbol>,
    capturedLexicals: Set<ExpandLexicalBinding>,
    depth: number,
  ): Promise<SchemeValue> {
    if (node instanceof AVector) {
      let ch = false;
      const items: SchemeValue[] = [];
      for (const el of node.__vector__) {
        const ex = await expandQuasiquote(el, level, curResolver, localGensymTargets, capturedLexicals, depth);
        if (ex !== el) ch = true;
        items.push(ex);
      }
      if (!ch) return node;
      const v = new AVector(items, node.provenance, node.location);
      v.evalElements = node.evalElements;
      if (node.lowerCtor !== undefined) v.lowerCtor = node.lowerCtor;
      return v;
    }
    if (ADict.isDictLiteral(node)) {
      let ch = false;
      const items: SchemeValue[] = [];
      for (const el of node.literalForms) {
        const ex = await expandQuasiquote(el, level, curResolver, localGensymTargets, capturedLexicals, depth);
        if (ex !== el) ch = true;
        items.push(ex);
      }
      if (!ch) return node;
      const d = ADict.fromLiteralForms(items, node.location);
      if (node.lowerCtor !== undefined) d.lowerCtor = node.lowerCtor;
      return d;
    }
    if (!(node instanceof APair)) return node;
    if (
      isUnshadowedLit(node.car, "unquote", curResolver, state) ||
      isUnshadowedLit(node.car, "unquote-splicing", curResolver, state)
    ) {
      if (!(node.cdr instanceof APair)) return node;
      const nextInner =
        level === 1
          ? await expandForm(node.cdr.car, curResolver, false, localGensymTargets, capturedLexicals, depth)
          : await expandQuasiquote(node.cdr.car, level - 1, curResolver, localGensymTargets, capturedLexicals, depth);
      return rebuildPairNode(node, node.car, rebuildPairNode(node.cdr, nextInner, node.cdr.cdr));
    }
    if (isUnshadowedLit(node.car, "quasiquote", curResolver, state) && node.cdr instanceof APair) {
      const nextInner = await expandQuasiquote(
        node.cdr.car,
        level + 1,
        curResolver,
        localGensymTargets,
        capturedLexicals,
        depth,
      );
      return rebuildPairNode(node, node.car, rebuildPairNode(node.cdr, nextInner, node.cdr.cdr));
    }
    const car = await expandQuasiquote(node.car, level, curResolver, localGensymTargets, capturedLexicals, depth);
    const cdr = await expandQuasiquote(node.cdr, level, curResolver, localGensymTargets, capturedLexicals, depth);
    return rebuildPairNode(node, car, cdr);
  }

  async function expandCondLikeClause(
    clause: SchemeValue,
    curResolver: Resolver,
    localGensymTargets: Map<symbol, ASymbol>,
    capturedLexicals: Set<ExpandLexicalBinding>,
    depth: number,
  ): Promise<SchemeValue> {
    if (clause instanceof AVector && clause.evalElements) {
      const els = clause.__vector__;
      if (els.length === 0) return clause;
      const nextEls = [...els];
      let ch = false;
      const first = els[0];
      const isElse =
        isUnshadowedLit(first, "else", curResolver, state) ||
        (els.length > 1 && first instanceof AKeywordSymbol && first.literal() === ":else");
      if (!isElse) {
        const t = await expandForm(first, curResolver, false, localGensymTargets, capturedLexicals, depth);
        if (t !== first) {
          nextEls[0] = t;
          ch = true;
        }
      }
      const isArrow = !isElse && els.length === 3 && isUnshadowedLit(els[1], "=>", curResolver, state);
      const startBody = isArrow ? 2 : 1;
      for (let i = startBody; i < els.length; i++) {
        const b = await expandForm(els[i], curResolver, false, localGensymTargets, capturedLexicals, depth);
        if (b !== els[i]) {
          nextEls[i] = b;
          ch = true;
        }
      }
      if (!ch) return clause;
      const v = new AVector(nextEls, clause.provenance, clause.location);
      v.evalElements = true;
      return v;
    }
    if (!(clause instanceof APair)) return clause;
    const test = clause.car;
    const isElse =
      isUnshadowedLit(test, "else", curResolver, state) ||
      (clause.cdr instanceof APair && test instanceof AKeywordSymbol && test.literal() === ":else");
    const nextTest = isElse
      ? test
      : await expandForm(test, curResolver, false, localGensymTargets, capturedLexicals, depth);
    let nextExprs = clause.cdr;
    if (!isElse && clause.cdr instanceof APair && isUnshadowedLit(clause.cdr.car, "=>", curResolver, state)) {
      if (clause.cdr.cdr instanceof APair) {
        const proc = await expandForm(
          clause.cdr.cdr.car,
          curResolver,
          false,
          localGensymTargets,
          capturedLexicals,
          depth,
        );
        nextExprs = rebuildPairNode(
          clause.cdr,
          clause.cdr.car,
          rebuildPairNode(clause.cdr.cdr, proc, clause.cdr.cdr.cdr),
        );
      }
    } else {
      nextExprs = await expandArgList(clause.cdr, curResolver, localGensymTargets, capturedLexicals, depth);
    }
    return rebuildPairNode(clause, nextTest, nextExprs);
  }

  function isImmediateDefine(form: SchemeValue, curResolver: Resolver, ctxState: ExpandContextState): boolean {
    if (!(form instanceof APair) || !(form.car instanceof ASymbol) || form.car instanceof AKeywordSymbol) return false;
    const kw = kernelNameOf(form.car, curResolver, ctxState);
    if (kw === "define") return true;
    if (kw === "begin") {
      const inner = pairListToArray(form.cdr);
      return inner.proper && inner.items.some((it) => isImmediateDefine(it, curResolver, ctxState));
    }
    return false;
  }

  function registerSequenceDefines(
    items: readonly SchemeValue[],
    curResolver: Resolver,
    isTopLevel: boolean,
    localGensymTargets: Map<symbol, ASymbol>,
    enclosingFrame?: EnclosingExpandFrame,
    seenNames: Set<string | symbol> = new Set(),
  ): void {
    const frameId = isTopLevel ? 0 : (enclosingFrame?.frameId ?? state.frameSeq);
    for (const item of items) {
      if (!(item instanceof APair) || !(item.car instanceof ASymbol) || item.car instanceof AKeywordSymbol) continue;
      const kw = kernelNameOf(item.car, curResolver, state);
      if (kw === "begin") {
        const inner = pairListToArray(item.cdr);
        if (inner.proper) {
          registerSequenceDefines(inner.items, curResolver, isTopLevel, localGensymTargets, enclosingFrame, seenNames);
        }
        continue;
      }
      if (kw !== "define" || !(item.cdr instanceof APair)) continue;
      const target = item.cdr.car;
      const isFn = target instanceof APair && target.car instanceof ASymbol && !(target.car instanceof AKeywordSymbol);
      const nameSym = isFn
        ? (target.car as ASymbol)
        : target instanceof ASymbol && !(target instanceof AKeywordSymbol)
          ? target
          : undefined;
      if (nameSym === undefined) continue;
      if (!isFn && item.cdr.cdr instanceof APair) {
        const rhs = item.cdr.cdr.car;
        if (extractSyntaxRulesTransformer(rhs, curResolver, state) !== undefined) continue;
        // Preserve Ruling 1a shadow-splitting for value defines that read an ancestor binding on RHS.
        if (typeof nameSym.__name__ === "string" && curResolver.lookup(nameSym.__name__, state.runCtx) !== undefined) {
          continue;
        }
      }
      const key =
        typeof nameSym.__name__ === "symbol"
          ? (localGensymTargets.get(nameSym.__name__)?.__name__ ?? nameSym.__name__)
          : nameSym.__name__;
      if (seenNames.has(key)) continue;
      const existing = lookupExpand(nameSym, curResolver, state);
      const existingLex = getLexicalBinding(existing);
      if (existingLex !== undefined && (isTopLevel || enclosingFrame?.boundLexes.has(existingLex))) {
        seenNames.add(key);
        continue;
      }
      seenNames.add(key);
      const { lex } = bindLocalSymbol(nameSym, curResolver, frameId, isTopLevel, state, localGensymTargets);
      if (enclosingFrame !== undefined) enclosingFrame.boundLexes.add(lex);
    }
  }

  async function expandSequenceItems(
    items: readonly SchemeValue[],
    curResolver: Resolver,
    isTopLevel: boolean,
    localGensymTargets: Map<symbol, ASymbol>,
    capturedLexicals: Set<ExpandLexicalBinding>,
    depth: number,
    enclosingFrame?: EnclosingExpandFrame,
  ): Promise<SchemeValue[]> {
    registerSequenceDefines(items, curResolver, isTopLevel, localGensymTargets, enclosingFrame);
    const out: SchemeValue[] = [];
    for (const item of items) {
      out.push(
        await expandForm(item, curResolver, isTopLevel, localGensymTargets, capturedLexicals, depth, enclosingFrame),
      );
    }
    return out;
  }

  async function expandBodySequence(
    bodyList: SchemeValue,
    curResolver: Resolver,
    isTopLevel: boolean,
    localGensymTargets: Map<symbol, ASymbol>,
    capturedLexicals: Set<ExpandLexicalBinding>,
    depth: number,
    enclosingFrame?: EnclosingExpandFrame,
  ): Promise<SchemeValue> {
    if (!(bodyList instanceof APair)) return bodyList;
    const { items, tail, proper } = pairListToArray(bodyList);
    registerSequenceDefines(items, curResolver, isTopLevel, localGensymTargets, enclosingFrame);
    const outItems: SchemeValue[] = [];
    for (const item of items) {
      outItems.push(
        await expandForm(item, curResolver, isTopLevel, localGensymTargets, capturedLexicals, depth, enclosingFrame),
      );
    }
    const expandedTail = proper
      ? tail
      : await expandForm(tail, curResolver, false, localGensymTargets, capturedLexicals, depth);
    return rebuildListWith(bodyList, outItems, expandedTail);
  }

  async function expandKernelForm(
    kernel: string,
    normHead: ASymbol,
    form: APair<SchemeValue, SchemeValue>,
    curResolver: Resolver,
    isTopLevel: boolean,
    localGensymTargets: Map<symbol, ASymbol>,
    outerCaptures: Set<ExpandLexicalBinding>,
    depth: number,
    enclosingFrame?: EnclosingExpandFrame,
  ): Promise<SchemeValue> {
    const rest = form.cdr;
    switch (kernel) {
      case "quote":
        return rebuildPairNode(form, normHead, rest);
      case "quasiquote":
        if (!(rest instanceof APair)) return rebuildPairNode(form, normHead, rest);
        return rebuildPairNode(
          form,
          normHead,
          rebuildPairNode(
            rest,
            await expandQuasiquote(rest.car, 1, curResolver, localGensymTargets, outerCaptures, depth),
            rest.cdr,
          ),
        );
      case "if":
      case "when":
      case "unless":
      case "and":
      case "or":
      case "while":
        return rebuildPairNode(
          form,
          normHead,
          await expandArgList(rest, curResolver, localGensymTargets, outerCaptures, depth),
        );
      case "begin": {
        const nextCdr = await expandBodySequence(
          rest,
          curResolver,
          isTopLevel,
          localGensymTargets,
          outerCaptures,
          depth,
          enclosingFrame,
        );
        return rebuildPairNode(form, normHead, nextCdr);
      }
      case "cond": {
        if (!(rest instanceof APair)) return rebuildPairNode(form, normHead, rest);
        const clauses = pairListToArray(rest);
        if (!clauses.proper) return rebuildPairNode(form, normHead, rest);
        const nextClauses: SchemeValue[] = [];
        for (const c of clauses.items) {
          nextClauses.push(await expandCondLikeClause(c, curResolver, localGensymTargets, outerCaptures, depth));
        }
        return rebuildPairNode(form, normHead, rebuildListWith(rest, nextClauses));
      }
      case "case": {
        if (!(rest instanceof APair)) return rebuildPairNode(form, normHead, rest);
        const key = await expandForm(rest.car, curResolver, false, localGensymTargets, outerCaptures, depth);
        const rawClauses = pairListToArray(rest.cdr);
        if (!rawClauses.proper) return rebuildPairNode(form, normHead, rebuildPairNode(rest, key, rest.cdr));
        const nextClauses: SchemeValue[] = [];
        for (const c of rawClauses.items) {
          if (c instanceof AVector && c.evalElements && c.__vector__.length > 0) {
            const [datums, ...cBody] = c.__vector__;
            const nextBody: SchemeValue[] = [];
            let start = 0;
            const hasArrow = cBody.length === 2 && isUnshadowedLit(cBody[0], "=>", curResolver, state);
            if (hasArrow) {
              nextBody.push(cBody[0]);
              start = 1;
            }
            for (let i = start; i < cBody.length; i++) {
              nextBody.push(await expandForm(cBody[i], curResolver, false, localGensymTargets, outerCaptures, depth));
            }
            const v = new AVector([datums, ...nextBody], c.provenance, c.location);
            v.evalElements = true;
            nextClauses.push(v);
          } else if (c instanceof APair && c.cdr instanceof APair) {
            const datums = c.car;
            let nextClauseBody: SchemeValue;
            if (isUnshadowedLit(c.cdr.car, "=>", curResolver, state) && c.cdr.cdr instanceof APair) {
              const p = await expandForm(c.cdr.cdr.car, curResolver, false, localGensymTargets, outerCaptures, depth);
              nextClauseBody = rebuildPairNode(c.cdr, c.cdr.car, rebuildPairNode(c.cdr.cdr, p, c.cdr.cdr.cdr));
            } else {
              nextClauseBody = await expandArgList(c.cdr, curResolver, localGensymTargets, outerCaptures, depth);
            }
            nextClauses.push(rebuildPairNode(c, datums, nextClauseBody));
          } else {
            nextClauses.push(c);
          }
        }
        return rebuildPairNode(form, normHead, rebuildPairNode(rest, key, rebuildListWith(rest, nextClauses)));
      }
      case "lambda": {
        if (!(rest instanceof APair)) return rebuildPairNode(form, normHead, rest);
        const frameId = ++state.frameSeq;
        const bodyResolver = curResolver.child("lambda", "lambda");
        const boundLexes = new Set<ExpandLexicalBinding>();
        const formalNames: ASymbol[] = [];
        const rawFormals = rest.car;
        const bindFormal = (s: SchemeValue): ASymbol => {
          if (!(s instanceof ASymbol) || s instanceof AKeywordSymbol) return s as ASymbol;
          const { emitted, lex } = bindLocalSymbol(s, bodyResolver, frameId, false, state, localGensymTargets);
          boundLexes.add(lex);
          formalNames.push(emitted);
          return emitted;
        };
        let nextFormals: SchemeValue = rawFormals;
        if (rawFormals instanceof ASymbol) {
          nextFormals = bindFormal(rawFormals);
        } else if (rawFormals instanceof AVector && rawFormals.evalElements) {
          const nextEls = rawFormals.__vector__.map(bindFormal);
          const v = new AVector(nextEls, rawFormals.provenance, rawFormals.location);
          v.evalElements = true;
          nextFormals = v;
        } else if (rawFormals instanceof APair) {
          const mapFormals = (n: SchemeValue): SchemeValue => {
            if (n instanceof ANil) return n;
            if (n instanceof ASymbol) return bindFormal(n);
            if (!(n instanceof APair)) return n;
            return rebuildPairNode(n, bindFormal(n.car), mapFormals(n.cdr));
          };
          nextFormals = mapFormals(rawFormals);
        }

        const bodyCaptures = new Set<ExpandLexicalBinding>();
        let nextBody = await expandBodySequence(
          rest.cdr,
          bodyResolver,
          false,
          localGensymTargets,
          bodyCaptures,
          depth,
          {
            frameId,
            boundLexes,
          },
        );
        const { renamedList } = resolveFrameShadowing(
          formalNames,
          boundLexes,
          bodyCaptures,
          frameId,
          state,
          outerCaptures,
        );
        if (renamedList !== undefined) {
          nextFormals = rewriteFormalNames(nextFormals, renamedList);
          for (const [oldN, newS] of renamedList) {
            nextBody = alphaRenameBodySeq(nextBody, oldN, newS);
          }
        }
        nextBody = finalizePlaceholders(nextBody, state, boundLexes);
        return rebuildPairNode(form, normHead, rebuildPairNode(rest, nextFormals, nextBody));
      }
      case "define":
        return expandDefineForm(
          normHead,
          form,
          curResolver,
          isTopLevel,
          localGensymTargets,
          outerCaptures,
          depth,
          enclosingFrame,
        );
      case "let":
      case "let*":
      case "letrec":
      case "letrec*":
        return expandLetForm(kernel, normHead, form, curResolver, localGensymTargets, outerCaptures, depth);
      case "do":
        return expandDoForm(normHead, form, curResolver, localGensymTargets, outerCaptures, depth);
      case "try":
        return expandTryForm(normHead, form, curResolver, localGensymTargets, outerCaptures, depth);
      default:
        return rebuildPairNode(
          form,
          normHead,
          await expandArgList(rest, curResolver, localGensymTargets, outerCaptures, depth),
        );
    }
  }

  async function expandDefineForm(
    normHead: ASymbol,
    form: APair<SchemeValue, SchemeValue>,
    curResolver: Resolver,
    isTopLevel: boolean,
    localGensymTargets: Map<symbol, ASymbol>,
    outerCaptures: Set<ExpandLexicalBinding>,
    depth: number,
    enclosingFrame?: EnclosingExpandFrame,
  ): Promise<SchemeValue> {
    const rest = form.cdr;
    if (!(rest instanceof APair)) return rebuildPairNode(form, normHead, rest);
    const first = rest.car;
    const valueRest = rest.cdr;

    if (first instanceof APair && first.car instanceof ASymbol && !(first.car instanceof AKeywordSymbol)) {
      const fnSymRaw = first.car;
      let fnSym = fnSymRaw;
      let defLex: ExpandLexicalBinding | undefined;
      const existing = curResolver.lookup(fnSymRaw.__name__, state.runCtx);
      const existingLex = getLexicalBinding(existing);
      if (isTopLevel) {
        if (typeof fnSymRaw.__name__ === "symbol" && localGensymTargets.has(fnSymRaw.__name__)) {
          fnSym = localGensymTargets.get(fnSymRaw.__name__)!;
        }
        if (existingLex === undefined) {
          ({ emitted: fnSym, lex: defLex } = bindLocalSymbol(
            fnSymRaw,
            curResolver,
            0,
            true,
            state,
            localGensymTargets,
          ));
        } else {
          defLex = existingLex;
        }
      } else if (existingLex !== undefined && enclosingFrame?.boundLexes.has(existingLex)) {
        defLex = existingLex;
        if (typeof fnSymRaw.__name__ === "symbol") {
          fnSym = localGensymTargets.get(fnSymRaw.__name__) ?? fnSymRaw;
        }
      } else {
        const frameId = enclosingFrame?.frameId ?? (curResolver.kind === "user" ? 0 : state.frameSeq);
        ({ emitted: fnSym, lex: defLex } = bindLocalSymbol(
          fnSymRaw,
          curResolver,
          frameId,
          false,
          state,
          localGensymTargets,
        ));
        if (enclosingFrame !== undefined) enclosingFrame.boundLexes.add(defLex);
      }

      const bodyFrameId = ++state.frameSeq;
      const bodyResolver = curResolver.child("define", "define");
      const boundLexes = new Set<ExpandLexicalBinding>();
      if (defLex !== undefined) boundLexes.add(defLex);
      const paramNames: ASymbol[] = [];
      const bindFormal = (s: SchemeValue): ASymbol => {
        if (!(s instanceof ASymbol) || s instanceof AKeywordSymbol) return s as ASymbol;
        const { emitted, lex } = bindLocalSymbol(s, bodyResolver, bodyFrameId, false, state, localGensymTargets);
        boundLexes.add(lex);
        paramNames.push(emitted);
        return emitted;
      };
      const mapFormals = (n: SchemeValue): SchemeValue => {
        if (n instanceof ANil) return n;
        if (n instanceof ASymbol) return bindFormal(n);
        if (!(n instanceof APair)) return n;
        return rebuildPairNode(n, bindFormal(n.car), mapFormals(n.cdr));
      };
      let nextParams = mapFormals(first.cdr);
      const bodyCaptures = new Set<ExpandLexicalBinding>();
      let nextBody = await expandBodySequence(valueRest, bodyResolver, false, localGensymTargets, bodyCaptures, depth, {
        frameId: bodyFrameId,
        boundLexes,
      });
      const { renamedList } = resolveFrameShadowing(
        paramNames,
        lexSetWithout(boundLexes, defLex),
        bodyCaptures,
        bodyFrameId,
        state,
        outerCaptures,
      );
      if (renamedList !== undefined) {
        nextParams = rewriteFormalNames(nextParams, renamedList);
        for (const [oldN, newS] of renamedList) {
          nextBody = alphaRenameBodySeq(nextBody, oldN, newS);
        }
      }
      nextBody = finalizePlaceholders(nextBody, state, lexSetWithout(boundLexes, defLex));
      return rebuildPairNode(
        form,
        normHead,
        rebuildPairNode(rest, rebuildPairNode(first, fnSym, nextParams), nextBody),
      );
    }

    if (first instanceof ASymbol && !(first instanceof AKeywordSymbol) && valueRest instanceof APair) {
      const rhsRaw = valueRest.car;
      // Preserve explicit `(define m (syntax-rules ...))` while binding `Syntax` into curResolver.
      const stx = extractSyntaxRulesTransformer(rhsRaw, curResolver, state);
      let nextTarget = first;
      if (typeof first.__name__ === "symbol" && localGensymTargets.has(first.__name__)) {
        nextTarget = localGensymTargets.get(first.__name__)!;
      }
      if (stx !== undefined) {
        stx.__name__ = nextTarget.literal();
        (curResolver.env as EnvWithInternals).bind(first, stx);
        if (nextTarget !== first) (curResolver.env as EnvWithInternals).bind(nextTarget, stx);
        const cleanRhs = await expandSyntaxRulesStaticParts(
          rhsRaw as APair<SchemeValue, SchemeValue>,
          curResolver,
          localGensymTargets,
          outerCaptures,
        );
        return rebuildPairNode(
          form,
          normHead,
          rebuildPairNode(rest, nextTarget, rebuildPairNode(valueRest, cleanRhs, valueRest.cdr)),
        );
      }

      // Evaluate RHS before registering name so `(define x (+ x 1))` resolves ancestor `x`.
      const nextRhs = await expandForm(rhsRaw, curResolver, false, localGensymTargets, outerCaptures, depth);
      const existing = curResolver.lookup(first.__name__, state.runCtx);
      const existingLex = getLexicalBinding(existing);
      if (isTopLevel) {
        if (existingLex === undefined) {
          ({ emitted: nextTarget } = bindLocalSymbol(first, curResolver, 0, true, state, localGensymTargets));
        } else if (typeof first.__name__ === "symbol" && localGensymTargets.has(first.__name__)) {
          nextTarget = localGensymTargets.get(first.__name__)!;
        }
      } else if (existingLex === undefined || !enclosingFrame?.boundLexes.has(existingLex)) {
        const frameId = enclosingFrame?.frameId ?? state.frameSeq;
        const res = bindLocalSymbol(first, curResolver, frameId, false, state, localGensymTargets);
        nextTarget = res.emitted;
        if (enclosingFrame !== undefined) enclosingFrame.boundLexes.add(res.lex);
      }
      return rebuildPairNode(
        form,
        normHead,
        rebuildPairNode(rest, nextTarget, rebuildPairNode(valueRest, nextRhs, valueRest.cdr)),
      );
    }

    return rebuildPairNode(form, normHead, rest);
  }

  async function expandLetForm(
    kind: string,
    normHead: ASymbol,
    form: APair<SchemeValue, SchemeValue>,
    curResolver: Resolver,
    localGensymTargets: Map<symbol, ASymbol>,
    outerCaptures: Set<ExpandLexicalBinding>,
    depth: number,
  ): Promise<SchemeValue> {
    const rest = form.cdr;
    if (!(rest instanceof APair)) return rebuildPairNode(form, normHead, rest);
    let namedSym: ASymbol | undefined;
    let bindingsNode: SchemeValue;
    let bodyNode: SchemeValue;
    let afterNamePair: APair<SchemeValue, SchemeValue> | undefined;

    if (kind === "let" && rest.car instanceof ASymbol && !(rest.car instanceof AKeywordSymbol)) {
      if (!(rest.cdr instanceof APair)) return rebuildPairNode(form, normHead, rest);
      namedSym = rest.car;
      afterNamePair = rest.cdr;
      bindingsNode = afterNamePair.car;
      bodyNode = afterNamePair.cdr;
    } else {
      bindingsNode = rest.car;
      bodyNode = rest.cdr;
    }

    interface ParsedLetItem {
      readonly varSym: ASymbol;
      readonly rhs: SchemeValue;
      readonly originalEntry: SchemeValue;
      readonly asVector: boolean;
    }

    let isWholeListVector = false;
    const parsedItems: ParsedLetItem[] = [];
    if (bindingsNode instanceof AVector) {
      if (!bindingsNode.evalElements || bindingsNode.__vector__.length % 2 !== 0) {
        return rebuildPairNode(form, normHead, rest); // malformed bracket shape -> runtime door
      }
      isWholeListVector = true;
      for (let i = 0; i < bindingsNode.__vector__.length; i += 2) {
        const sym = bindingsNode.__vector__[i];
        const rhs = bindingsNode.__vector__[i + 1];
        if (!(sym instanceof ASymbol) || sym instanceof AKeywordSymbol) return rebuildPairNode(form, normHead, rest);
        parsedItems.push({ varSym: sym, rhs, originalEntry: sym, asVector: true });
      }
    } else if (bindingsNode instanceof APair || bindingsNode instanceof ANil) {
      const list = pairListToArray(bindingsNode);
      if (!list.proper) return rebuildPairNode(form, normHead, rest);
      for (const entry of list.items) {
        if (entry instanceof AVector && entry.evalElements && entry.__vector__.length === 2) {
          const [sym, rhs] = entry.__vector__;
          if (!(sym instanceof ASymbol) || sym instanceof AKeywordSymbol) return rebuildPairNode(form, normHead, rest);
          parsedItems.push({ varSym: sym, rhs, originalEntry: entry, asVector: true });
        } else if (
          entry instanceof APair &&
          entry.car instanceof ASymbol &&
          !(entry.car instanceof AKeywordSymbol) &&
          entry.cdr instanceof APair &&
          entry.cdr.cdr instanceof ANil
        ) {
          parsedItems.push({ varSym: entry.car, rhs: entry.cdr.car, originalEntry: entry, asVector: false });
        } else {
          return rebuildPairNode(form, normHead, rest);
        }
      }
    } else {
      return rebuildPairNode(form, normHead, rest);
    }

    const frameId = ++state.frameSeq;
    const letResolver = curResolver.child(kind, kind === "let" ? "let" : kind === "let*" ? "let*" : "letrec");
    const boundLexes = new Set<ExpandLexicalBinding>();
    const localSymNames: ASymbol[] = [];
    const emittedVars: ASymbol[] = [];
    const expandedRhs: SchemeValue[] = [];
    const isSeq = kind === "let*";
    const isRec = kind === "letrec" || kind === "letrec*";

    let emittedLoopSym = namedSym;
    if (namedSym !== undefined) {
      const loopLex = bindLocalSymbol(namedSym, letResolver, frameId, false, state, localGensymTargets);
      emittedLoopSym = loopLex.emitted;
      boundLexes.add(loopLex.lex);
      localSymNames.push(loopLex.emitted);
    }

    const bodyCaptures = new Set<ExpandLexicalBinding>();
    let curSeqResolver = curResolver;
    if (isRec) {
      for (const item of parsedItems) {
        const res = bindLocalSymbol(item.varSym, letResolver, frameId, false, state, localGensymTargets);
        boundLexes.add(res.lex);
        emittedVars.push(res.emitted);
        localSymNames.push(res.emitted);
      }
      for (const item of parsedItems) {
        expandedRhs.push(await expandForm(item.rhs, letResolver, false, localGensymTargets, bodyCaptures, depth));
      }
    } else if (isSeq) {
      for (let i = 0; i < parsedItems.length; i++) {
        const item = parsedItems[i];
        const rhsCaptures = i === 0 ? outerCaptures : bodyCaptures;
        expandedRhs.push(await expandForm(item.rhs, curSeqResolver, false, localGensymTargets, rhsCaptures, depth));
        curSeqResolver = curSeqResolver.child("let*", "let*");
        const res = bindLocalSymbol(item.varSym, curSeqResolver, frameId, false, state, localGensymTargets);
        boundLexes.add(res.lex);
        emittedVars.push(res.emitted);
        localSymNames.push(res.emitted);
      }
    } else {
      for (const item of parsedItems) {
        expandedRhs.push(await expandForm(item.rhs, curResolver, false, localGensymTargets, outerCaptures, depth));
      }
      for (const item of parsedItems) {
        const res = bindLocalSymbol(item.varSym, letResolver, frameId, false, state, localGensymTargets);
        boundLexes.add(res.lex);
        emittedVars.push(res.emitted);
        localSymNames.push(res.emitted);
      }
    }

    const bodyResolver = isSeq && parsedItems.length > 0 ? curSeqResolver : letResolver;

    let nextBody = await expandBodySequence(bodyNode, bodyResolver, false, localGensymTargets, bodyCaptures, depth, {
      frameId,
      boundLexes,
    });
    const { renamedList } = resolveFrameShadowing(
      localSymNames,
      boundLexes,
      bodyCaptures,
      frameId,
      state,
      outerCaptures,
    );

    let nextEmittedVars = emittedVars;
    let nextLoopSym = emittedLoopSym;
    if (renamedList !== undefined) {
      nextEmittedVars = emittedVars.map((v) => renamedList.get(v.__name__ as string) ?? v);
      if (nextLoopSym !== undefined) nextLoopSym = renamedList.get(nextLoopSym.__name__ as string) ?? nextLoopSym;
      if (isRec) {
        for (let i = 0; i < expandedRhs.length; i++) {
          for (const [oldN, newS] of renamedList) {
            expandedRhs[i] = alphaRenameBoundVar(expandedRhs[i], oldN, newS);
          }
        }
      } else if (isSeq) {
        for (const [oldN, newS] of renamedList) {
          let active = false;
          for (let i = 0; i < parsedItems.length; i++) {
            if (active) expandedRhs[i] = alphaRenameBoundVar(expandedRhs[i], oldN, newS);
            if (emittedVars[i].__name__ === oldN) active = true;
          }
        }
      }
      for (const [oldN, newS] of renamedList) {
        nextBody = alphaRenameBodySeq(nextBody, oldN, newS);
      }
    }
    if (isRec) {
      for (let i = 0; i < expandedRhs.length; i++) {
        expandedRhs[i] = finalizePlaceholders(expandedRhs[i], state, boundLexes);
      }
    } else if (isSeq) {
      for (let i = 1; i < expandedRhs.length; i++) {
        expandedRhs[i] = finalizePlaceholders(expandedRhs[i], state, boundLexes);
      }
    }
    nextBody = finalizePlaceholders(nextBody, state, boundLexes);

    let nextBindings: SchemeValue;
    if (isWholeListVector) {
      const els: SchemeValue[] = [];
      for (let i = 0; i < parsedItems.length; i++) {
        els.push(nextEmittedVars[i], expandedRhs[i]);
      }
      const v = new AVector(els, (bindingsNode as AVector).provenance, (bindingsNode as AVector).location);
      v.evalElements = true;
      nextBindings = v;
    } else if (parsedItems.length === 0) {
      nextBindings = nil;
    } else {
      const rebuiltItems: SchemeValue[] = [];
      for (let i = 0; i < parsedItems.length; i++) {
        const item = parsedItems[i];
        if (item.asVector) {
          const origVec = item.originalEntry as AVector;
          const v = new AVector([nextEmittedVars[i], expandedRhs[i]], origVec.provenance, origVec.location);
          v.evalElements = true;
          rebuiltItems.push(v);
        } else {
          const origPair = item.originalEntry as APair<SchemeValue, SchemeValue>;
          const rhsCell = origPair.cdr as APair<SchemeValue, SchemeValue>;
          rebuiltItems.push(
            rebuildPairNode(origPair, nextEmittedVars[i], rebuildPairNode(rhsCell, expandedRhs[i], rhsCell.cdr)),
          );
        }
      }
      nextBindings = rebuildListWith(bindingsNode as APair<SchemeValue, SchemeValue>, rebuiltItems);
    }

    if (afterNamePair !== undefined && nextLoopSym !== undefined) {
      return rebuildPairNode(
        form,
        normHead,
        rebuildPairNode(rest, nextLoopSym, rebuildPairNode(afterNamePair, nextBindings, nextBody)),
      );
    }
    return rebuildPairNode(form, normHead, rebuildPairNode(rest, nextBindings, nextBody));
  }

  async function expandDoForm(
    normHead: ASymbol,
    form: APair<SchemeValue, SchemeValue>,
    curResolver: Resolver,
    localGensymTargets: Map<symbol, ASymbol>,
    outerCaptures: Set<ExpandLexicalBinding>,
    depth: number,
  ): Promise<SchemeValue> {
    const rest = form.cdr;
    if (!(rest instanceof APair) || !(rest.cdr instanceof APair)) return rebuildPairNode(form, normHead, rest);
    const bindingsNode = rest.car;
    const afterBindings = rest.cdr;
    const clauseNode = afterBindings.car;
    const bodyNode = afterBindings.cdr;
    if (!(bindingsNode instanceof APair || bindingsNode instanceof ANil)) {
      return rebuildPairNode(form, normHead, rest); // whole-list bracket disallowed in `do`
    }
    const entries = pairListToArray(bindingsNode);
    if (!entries.proper) return rebuildPairNode(form, normHead, rest);

    interface ParsedDoVar {
      readonly varSym: ASymbol;
      readonly init: SchemeValue;
      readonly step: SchemeValue | undefined;
      readonly orig: SchemeValue;
      readonly asVector: boolean;
    }
    const vars: ParsedDoVar[] = [];
    for (const en of entries.items) {
      if (en instanceof AVector && en.evalElements && (en.__vector__.length === 2 || en.__vector__.length === 3)) {
        const [v, init, step] = en.__vector__;
        if (!(v instanceof ASymbol) || v instanceof AKeywordSymbol) return rebuildPairNode(form, normHead, rest);
        vars.push({ varSym: v, init, step, orig: en, asVector: true });
      } else if (
        en instanceof APair &&
        en.car instanceof ASymbol &&
        !(en.car instanceof AKeywordSymbol) &&
        en.cdr instanceof APair
      ) {
        const step = en.cdr.cdr instanceof APair ? en.cdr.cdr.car : undefined;
        vars.push({ varSym: en.car, init: en.cdr.car, step, orig: en, asVector: false });
      } else {
        return rebuildPairNode(form, normHead, rest);
      }
    }

    const expandedInits: SchemeValue[] = [];
    for (const v of vars) {
      expandedInits.push(await expandForm(v.init, curResolver, false, localGensymTargets, outerCaptures, depth));
    }

    const frameId = ++state.frameSeq;
    const loopResolver = curResolver.child("do", "do");
    const boundLexes = new Set<ExpandLexicalBinding>();
    const emittedVars: ASymbol[] = [];
    for (const v of vars) {
      const res = bindLocalSymbol(v.varSym, loopResolver, frameId, false, state, localGensymTargets);
      boundLexes.add(res.lex);
      emittedVars.push(res.emitted);
    }

    const bodyCaptures = new Set<ExpandLexicalBinding>();
    const expandedSteps: (SchemeValue | undefined)[] = [];
    for (const v of vars) {
      expandedSteps.push(
        v.step === undefined
          ? undefined
          : await expandForm(v.step, loopResolver, false, localGensymTargets, bodyCaptures, depth),
      );
    }
    let nextClause: SchemeValue = clauseNode;
    if (clauseNode instanceof AVector && clauseNode.evalElements && clauseNode.__vector__.length > 0) {
      const nextCls: SchemeValue[] = [];
      for (const el of clauseNode.__vector__) {
        nextCls.push(await expandForm(el, loopResolver, false, localGensymTargets, bodyCaptures, depth));
      }
      const vec = new AVector(nextCls, clauseNode.provenance, clauseNode.location);
      vec.evalElements = true;
      nextClause = vec;
    } else if (clauseNode instanceof APair) {
      nextClause = await expandArgList(clauseNode, loopResolver, localGensymTargets, bodyCaptures, depth);
    }
    let nextBody = await expandBodySequence(bodyNode, loopResolver, false, localGensymTargets, bodyCaptures, depth, {
      frameId,
      boundLexes,
    });

    const { renamedList } = resolveFrameShadowing(emittedVars, boundLexes, bodyCaptures, frameId, state, outerCaptures);
    let finalVars = emittedVars;
    const finalSteps = expandedSteps;
    if (renamedList !== undefined) {
      finalVars = emittedVars.map((v) => renamedList.get(v.__name__ as string) ?? v);
      for (let i = 0; i < finalSteps.length; i++) {
        if (finalSteps[i] !== undefined) {
          for (const [oldN, newS] of renamedList) finalSteps[i] = alphaRenameBoundVar(finalSteps[i]!, oldN, newS);
        }
      }
      for (const [oldN, newS] of renamedList) {
        nextClause = alphaRenameBoundVar(nextClause, oldN, newS);
        nextBody = alphaRenameBodySeq(nextBody, oldN, newS);
      }
    }
    nextClause = finalizePlaceholders(nextClause, state, boundLexes);
    nextBody = finalizePlaceholders(nextBody, state, boundLexes);

    const rebuiltBindings =
      vars.length === 0
        ? nil
        : rebuildListWith(
            bindingsNode as APair<SchemeValue, SchemeValue>,
            vars.map((v, i) => {
              const s =
                finalSteps[i] === undefined ? undefined : finalizePlaceholders(finalSteps[i]!, state, boundLexes);
              if (v.asVector) {
                const origVec = v.orig as AVector;
                const els = s === undefined ? [finalVars[i], expandedInits[i]] : [finalVars[i], expandedInits[i], s];
                const vec = new AVector(els, origVec.provenance, origVec.location);
                vec.evalElements = true;
                return vec;
              }
              const origPair = v.orig as APair<SchemeValue, SchemeValue>;
              const initCell = origPair.cdr as APair<SchemeValue, SchemeValue>;
              const nextCdr =
                s === undefined
                  ? rebuildPairNode(initCell, expandedInits[i], nil)
                  : rebuildPairNode(
                      initCell,
                      expandedInits[i],
                      rebuildPairNode(initCell.cdr as APair<SchemeValue, SchemeValue>, s, nil),
                    );
              return rebuildPairNode(origPair, finalVars[i], nextCdr);
            }),
          );

    return rebuildPairNode(
      form,
      normHead,
      rebuildPairNode(rest, rebuiltBindings, rebuildPairNode(afterBindings, nextClause, nextBody)),
    );
  }

  async function expandTryForm(
    normHead: ASymbol,
    form: APair<SchemeValue, SchemeValue>,
    curResolver: Resolver,
    localGensymTargets: Map<symbol, ASymbol>,
    outerCaptures: Set<ExpandLexicalBinding>,
    depth: number,
  ): Promise<SchemeValue> {
    const rest = form.cdr;
    if (!(rest instanceof APair)) return rebuildPairNode(form, normHead, rest);
    const items = pairListToArray(rest);
    if (!items.proper) return rebuildPairNode(form, normHead, rest);
    const nextItems: SchemeValue[] = [];
    for (const item of items.items) {
      if (
        item instanceof APair &&
        isUnshadowedLit(item.car, "catch", curResolver, state) &&
        item.cdr instanceof APair
      ) {
        const varList = item.cdr.car;
        const handlers = item.cdr.cdr;
        const catchVar = varList instanceof APair && varList.car instanceof ASymbol ? varList.car : undefined;
        if (catchVar === undefined) {
          nextItems.push(item);
          continue;
        }
        const frameId = ++state.frameSeq;
        const catchResolver = curResolver.child("catch", "catch");
        const { emitted, lex } = bindLocalSymbol(catchVar, catchResolver, frameId, false, state, localGensymTargets);
        const catchCaptures = new Set<ExpandLexicalBinding>();
        const catchBoundLexes = lexSetFrom([lex]);
        let nextHandlers = await expandBodySequence(
          handlers,
          catchResolver,
          false,
          localGensymTargets,
          catchCaptures,
          depth,
          {
            frameId,
            boundLexes: catchBoundLexes,
          },
        );
        const { finalSym, renamedList } = resolveFrameShadowing(
          [emitted],
          catchBoundLexes,
          catchCaptures,
          frameId,
          state,
          outerCaptures,
        );
        if (renamedList !== undefined) {
          for (const [oldN, newS] of renamedList) nextHandlers = alphaRenameBodySeq(nextHandlers, oldN, newS);
        }
        nextHandlers = finalizePlaceholders(nextHandlers, state, catchBoundLexes);
        const nextVarList = rebuildPairNode(
          varList as APair<SchemeValue, SchemeValue>,
          finalSym[0],
          (varList as APair<SchemeValue, SchemeValue>).cdr,
        );
        nextItems.push(rebuildPairNode(item, item.car, rebuildPairNode(item.cdr, nextVarList, nextHandlers)));
      } else if (item instanceof APair && isUnshadowedLit(item.car, "finally", curResolver, state)) {
        nextItems.push(
          rebuildPairNode(
            item,
            item.car,
            await expandBodySequence(item.cdr, curResolver, false, localGensymTargets, outerCaptures, depth),
          ),
        );
      } else {
        nextItems.push(await expandForm(item, curResolver, false, localGensymTargets, outerCaptures, depth));
      }
    }
    return rebuildPairNode(form, normHead, rebuildListWith(rest, nextItems));
  }

  const expandedForms: SchemeValue[] = [];
  for (const f of inputProgram.forms) {
    let ex = await expandForm(f, topResolver, true, topLocalGensymTargets, capturedAtTop, 0);
    ex = finalizePlaceholders(ex, state, preScanned);
    expandedForms.push(ex);
  }
  // Second finalize pass resolves forward top-level define refs before stamping final SITE_IDs on expanded AST containers.
  const finalForms = expandedForms.map((f) => finalizePlaceholders(f, state, allRemainingTopLexicals(state)));
  stampSiteIds(finalForms, opts.sitePrefix);

  return {
    forms: finalForms,
    source: inputProgram.source,
    strict: inputProgram.strict,
    diagnostics: inputProgram.diagnostics as readonly Diagnostic[] | undefined,
    programHash: inputProgram.programHash,
    expanded: true,
    hygieneBindings: state.hygieneBindings,
  };

  function resolveFrameShadowing(
    localSyms: readonly ASymbol[],
    ownLexes: ReadonlySet<ExpandLexicalBinding>,
    innerCaptures: ReadonlySet<ExpandLexicalBinding>,
    frameId: number,
    ctxState: ExpandContextState,
    bubbleTo: Set<ExpandLexicalBinding>,
  ): { finalSym: readonly ASymbol[]; renamedList: Map<string, ASymbol> | undefined } {
    const localNames = new Set(localSyms.map((s) => s.__name__));
    const collisions = new Set<string>();
    for (const c of innerCaptures) {
      if (ownLexes.has(c)) continue;
      if (c.frameId < frameId) {
        if (typeof c.name === "string" && localNames.has(c.name)) collisions.add(c.name);
        bubbleTo.add(c);
      }
    }
    if (collisions.size === 0) return { finalSym: localSyms, renamedList: undefined };
    const renamedList = new Map<string, ASymbol>();
    for (const col of collisions) renamedList.set(col, freshHygSym(ctxState, col));
    const finalSym = localSyms.map((s) => (typeof s.__name__ === "string" ? (renamedList.get(s.__name__) ?? s) : s));
    return { finalSym, renamedList };
  }
}

function lexSetFrom(items: readonly ExpandLexicalBinding[]): Set<ExpandLexicalBinding> {
  return new Set(items);
}

function lexSetWithout(
  set: ReadonlySet<ExpandLexicalBinding>,
  drop: ExpandLexicalBinding | undefined,
): Set<ExpandLexicalBinding> {
  if (drop === undefined) return new Set(set);
  const next = new Set(set);
  next.delete(drop);
  return next;
}

function rewriteFormalNames(formals: SchemeValue, map: ReadonlyMap<string, ASymbol>): SchemeValue {
  if (formals instanceof ASymbol) {
    return typeof formals.__name__ === "string" ? (map.get(formals.__name__) ?? formals) : formals;
  }
  if (formals instanceof AVector && formals.evalElements) {
    const els = formals.__vector__.map((el) =>
      el instanceof ASymbol && typeof el.__name__ === "string" ? (map.get(el.__name__) ?? el) : el,
    );
    const v = new AVector(els, formals.provenance, formals.location);
    v.evalElements = true;
    return v;
  }
  if (formals instanceof APair) {
    return rebuildPairNode(formals, rewriteFormalNames(formals.car, map), rewriteFormalNames(formals.cdr, map));
  }
  return formals;
}

function allRemainingTopLexicals(state: ExpandContextState): Set<ExpandLexicalBinding> {
  const out = new Set<ExpandLexicalBinding>();
  for (const rec of state.lexicalByPlaceholder.values()) {
    if (rec.lex.isTopLevel) out.add(rec.lex);
  }
  return out;
}
