// slice.ts — the reverse-chain slicer (Galois `uneval`, naive baseline).
//
// Given the OUTPUT EXPRESSION of a run, produce the runnable top-level forms its value depends on
// — a sound, re-runnable reverse chain (Perera–Cheney `uneval`; arrival's PURITY invariant is the
// soundness theorem). Re-running the slice reproduces the value.
//
// SELECTION IS BY STATIC BACKWARD REFERENCE-CLOSURE, not the provenance cone. The cone approach is
// unsound for this purpose: it walks UPSTREAM from the value to its evidence reads,
// so it structurally cannot name the value's own binding form or any pure-combinator consumer
// between the reads and the output (string-append/if/list/quasiquote bodies are not provenance
// points, and the forward "keep defines referenced by kept forms" closure never reaches a
// CONSUMER). The fix inverts it: seed from the symbols the OUTPUT expression references, then
// transitively keep every top-level (define name …) reachable through references. That keeps the
// whole consumer chain by construction and is trivially runnable (a closed subset of forms that
// already ran). Granularity is top-level form: sound + runnable, a superset of the least slice
// (intra-form minimal slicing is the deferred increment).
//
// The provenance points are still surfaced (`points`) — derived from which reads land in the kept
// forms — as the attestation per-leaf→read join key and a UI source-highlight seed.

import {
  encodeSchemeString,
  formatBarSymbol,
  formatCharLiteral,
  formatSchemeNumber,
  needsBarQuoting,
} from "@here.build/arrival-syntax";
import invariant from "tiny-invariant";

import type { SourceLocation } from "../errors.js";
import { AValue } from "../values/primitives/AValue.js";
import { tf } from "../values/tagless-final.js";
import { scopeId, siteIdOf } from "./scope-id.js";
import { clauseElements, isPair, isSymbol, kindOf, symName, symSourceName, walkQuasi } from "./surface.js";
import type { EvalTrace, Invocation } from "./trace.js";

/** Duck shape of an ADict (values/primitives/ADict.ts) — kept duck-typed like every other
 *  kind here (this module never imports value classes, only discriminates on `.kind`).
 *  `literalForms` present ⇒ the node is a reader-minted `{…}` dict literal — the exact
 *  twin of a vector's `evalElements` flag (see the "vector" case below). */
type DuckDict = { literalForms?: readonly unknown[]; keys(): string[]; get(name: string): unknown };

/** Re-serialize a homoiconic form to RE-PARSEABLE Scheme — total over the datum algebra. The
 *  shared value serializer is display-only (drops string quotes; renders boxed vectors as
 *  `[object Object]`), so a rendered slice wouldn't round-trip. Strings are JSON.stringify'd;
 *  vectors/bytevectors/dicts get their reader syntax; symbol/char/number/bool/nil round-trip via their
 *  own `toString`; anything NON-serializable (a procedure, a host object) THROWS — a slice must
 *  never silently emit `[object Object]` and re-parse to a different datum. */
export function writeForm(node: unknown): string {
  // `seen` guards against a cyclic/shared structure (a reader-built `#0=(a . #0#)`): without it the
  // pair/vector recursion spins to a RangeError. A cyclic datum has no finite read syntax — throw a
  // clear error (errors-as-doors) rather than hang.
  return writeDatum(node, new Set<unknown>());
}

/** `writeForm` with a SUBSTITUTION hook — the wireframe builder's serializer. `sub` is
 *  consulted on every node BEFORE ordinary serialization; a non-undefined return replaces that
 *  subtree verbatim (the wire emitter substitutes each cut designated subterm with its minted
 *  param name, so the emitted wire lambda references node egresses by parameter, never by
 *  re-serializing the port call — the closed-wire-lambda rule). */
export function writeFormWith(
  node: unknown,
  sub: (n: unknown) => string | undefined,
  subCell?: (cell: unknown) => string | undefined,
  subElement?: (container: unknown, index: number) => string | undefined,
  rewrite?: (n: unknown) => unknown,
): string {
  return writeDatum(node, new Set<unknown>(), sub, subCell, subElement, rewrite);
}

/** Re-serialize an inexact/number datum to a RE-PARSEABLE numeral. JS `String()` (via the boxed
 *  `toString`) has two failure modes the reader rejects: an integer-valued inexact in exponential
 *  form gets a spurious trailing `.0` (`1.5e+300.0` — re-parses as a SYMBOL), and negative zero
 *  loses its sign. Fix both at the slice boundary (the shared number repr is display-only). */
function writeNumber(node: unknown): string {
  const r = (node as { real?: unknown }).real;
  if (typeof r === "number" && Object.is(r, -0)) return "-0.0";
  // `1.5e+300.0` → `1.5e+300`: strip a `.0` that follows an exponent (an exponent already marks it
  // inexact, so the `.0` the boxed toString appends for integer-valued inexacts is both redundant
  // and unreadable).
  return String(node).replace(/(e[+-]?\d+)\.0$/i, "$1");
}

interface GensymNameState {
  readonly map: Map<symbol, string>;
  readonly used: Set<string>;
}

function writeDatum(
  node: unknown,
  seen: Set<unknown>,
  sub?: (n: unknown) => string | undefined,
  subCell?: (cell: unknown) => string | undefined,
  subElement?: (container: unknown, index: number) => string | undefined,
  rewrite?: (n: unknown) => unknown,
  gensymState: GensymNameState = { map: new Map(), used: new Set() },
): string {
  // Substitution hook first (writeFormWith): a matched subtree is replaced verbatim, never descended.
  const replaced = sub?.(node);
  if (replaced !== undefined) return replaced;
  const rewritten = rewrite?.(node);
  if (rewritten !== undefined && rewritten !== node) {
    return writeDatum(rewritten, seen, sub, subCell, subElement, rewrite, gensymState);
  }
  // Raw JS primitives — defensive; parsed forms are boxed, but a stray unbox shouldn't corrupt.
  if (typeof node === "string") return encodeSchemeString(node);
  if (typeof node === "number") return formatSchemeNumber(node);
  if (typeof node === "bigint") return String(node);
  if (typeof node === "boolean") return node ? "#t" : "#f";
  invariant(node !== null && node !== undefined, () => `writeForm: cannot serialize ${String(node)} to Scheme source`);
  const kind = kindOf(node);
  // A cyclic datum has no finite read syntax (errors-as-doors: construct a new value, don't cycle).
  const CYCLE = "writeForm: cyclic datum has no read syntax — cannot serialize to re-runnable Scheme";
  switch (kind) {
    case "pair": {
      invariant(!seen.has(node), CYCLE);
      const spineSeen: unknown[] = [node];
      seen.add(node);
      try {
        const parts: string[] = [];
        let cur: unknown = node;
        while (isPair(cur)) {
          parts.push(subCell?.(cur) ?? writeDatum(cur.car, seen, sub, subCell, subElement, rewrite, gensymState));
          cur = cur.cdr;
          // A substituted tail replaces the rest of the spine (a cut pair in cdr position).
          const tailSub = sub?.(cur);
          if (tailSub !== undefined) {
            parts.push(".", tailSub);
            return `(${parts.join(" ")})`;
          }
          if (isPair(cur)) {
            invariant(!seen.has(cur), CYCLE);
            seen.add(cur); // every spine cell, not just the head — a cdr-cycle never returns to the head
            spineSeen.push(cur);
          }
        }
        if (kindOf(cur) !== "nil")
          parts.push(".", writeDatum(cur, seen, sub, subCell, subElement, rewrite, gensymState)); // improper/dotted tail
        return `(${parts.join(" ")})`;
      } finally {
        for (const cell of spineSeen) seen.delete(cell);
      }
    }
    case "string":
      return encodeSchemeString((node as { __string__: string }).__string__);
    case "vector": {
      invariant(!seen.has(node), CYCLE);
      seen.add(node);
      try {
        const evalEl = (node as { evalElements?: boolean }).evalElements === true;
        const body = (node as { __vector__: unknown[] }).__vector__
          .map(
            (el, i) =>
              (evalEl ? subElement?.(node, i) : undefined) ??
              writeDatum(el, seen, sub, subCell, subElement, rewrite, gensymState),
          )
          .join(" ");
        // `evalElements` (AVector.ts) marks a `[…]` reader literal — re-emit its OWN read
        // syntax, not the R7RS `#(…)` constant syntax; the two re-parse to different
        // datum kinds under `quote` (a `[…]` re-read STAYS a `[…]` node).
        return evalEl ? `[${body}]` : `#(${body})`;
      } finally {
        seen.delete(node);
      }
    }
    case "dict": {
      invariant(!seen.has(node), CYCLE);
      seen.add(node);
      try {
        const dict = node as DuckDict;
        if (dict.literalForms !== undefined) {
          return `{${dict.literalForms
            .map(
              (el, i) => subElement?.(node, i) ?? writeDatum(el, seen, sub, subCell, subElement, rewrite, gensymState),
            )
            .join(" ")}}`;
        }
        const parts = dict.keys().map((name) => {
          const keyTok =
            !needsBarQuoting(name) && !name.startsWith(":") && !name.endsWith(":")
              ? `:${name}`
              : encodeSchemeString(name);
          return `${keyTok} ${writeDatum(dict.get(name), seen, sub, subCell, subElement, rewrite, gensymState)}`;
        });
        return `{${parts.join(" ")}}`;
      } finally {
        seen.delete(node);
      }
    }
    case "bytevector":
      return `#u8(${[...(node as { __bytevector__: Uint8Array }).__bytevector__].join(" ")})`;
    case "number":
      return writeNumber(node);
    case "symbol": {
      const rawName = (node as { __name__: unknown }).__name__;
      if (typeof rawName === "string") {
        gensymState.used.add(rawName);
        return formatBarSymbol(rawName);
      }
      if (typeof rawName === "symbol") {
        // Uninterned JS symbols are macro-hygiene gensyms; allocate deterministic per-slice aliases avoiding `gensymState.used` collisions.
        let mapped = gensymState.map.get(rawName);
        if (mapped === undefined) {
          const base = String(node);
          let candidate = base;
          let suffix = 1;
          while (gensymState.used.has(candidate)) {
            candidate = `${base}$${suffix++}`;
          }
          gensymState.used.add(candidate);
          gensymState.map.set(rawName, candidate);
          mapped = candidate;
        }
        return formatBarSymbol(mapped);
      }
      return formatBarSymbol(String(node));
    }
    case "character": {
      const ch = (node as { __char__?: unknown }).__char__;
      return typeof ch === "string" ? formatCharLiteral(ch) : String(node);
    }
    case "boolean":
    case "nil":
      return String(node);
    default:
      // A procedure / host object has no read syntax — a slice must be re-runnable source, so fail
      // loud rather than emit `[object Object]` that re-parses to a different datum.
      invariant(false, () => `writeForm: non-serializable datum kind "${kind ?? typeof node}" — no read syntax`);
  }
}

/** A reverse-chain slice: the runnable derivation + the structured data downstream consumers need
 *  (the attestation per-leaf→read join, a UI source highlight). */
export interface Slice {
  /** The reachable top-level DEFINE forms, in source order, as runnable Scheme. The caller appends
   *  its terminator (the output expression, or a `(define result …)` + selector). */
  program: string;
  /** The provenance-point ids whose producing form is in the slice — the evidence READS the
   *  derivation makes. The per-leaf→read join key. */
  points: number[];
  /** `scopeId` of each kept form (stable source-location keys, for UI highlighting). */
  scopeIds: string[];
  formNodes: unknown[];
}

export function defineNameOf(form: unknown): string | null {
  if (!isPair(form) || !isSymbol(form.car) || symName(form.car) !== "define") return null;
  if (!isPair(form.cdr)) return null;
  const head = form.cdr.car;
  if (isPair(head) && isSymbol(head.car)) return symName(head.car);
  if (isSymbol(head)) return symName(head);
  return null;
}

function syntaxDefineNameOf(form: unknown): string | null {
  if (!isPair(form) || !isSymbol(form.car) || !isPair(form.cdr)) return null;
  const head = symName(form.car);
  if (head === "define-syntax") {
    return isSymbol(form.cdr.car) ? symName(form.cdr.car) : null;
  }
  if (head === "define-syntax-rule") {
    const pat = form.cdr.car;
    return isPair(pat) && isSymbol(pat.car) ? symName(pat.car) : null;
  }
  return null;
}

/** All top-level binding names introduced by a form, flattening top-level `(begin …)` wrappers. */
export function topLevelBindingNames(form: unknown): string[] {
  const def = defineNameOf(form);
  if (def !== null) return [def];
  const syn = syntaxDefineNameOf(form);
  if (syn !== null) return [syn];
  if (isPair(form) && isSymbol(form.car) && symName(form.car) === "begin") {
    const names: string[] = [];
    for (let cur: unknown = form.cdr; isPair(cur); cur = cur.cdr) {
      names.push(...topLevelBindingNames(cur.car));
    }
    return names;
  }
  return [];
}

function extractFormalNames(formals: unknown): string[] {
  if (isSymbol(formals)) return [symName(formals)];
  if (kindOf(formals) === "vector" && (formals as { evalElements?: boolean }).evalElements === true) {
    const out: string[] = [];
    for (const el of (formals as { __vector__: unknown[] }).__vector__) {
      if (isSymbol(el)) out.push(symName(el));
    }
    return out;
  }
  const out: string[] = [];
  let cur: unknown = formals;
  while (isPair(cur)) {
    if (isSymbol(cur.car)) out.push(symName(cur.car));
    cur = cur.cdr;
  }
  if (isSymbol(cur)) out.push(symName(cur));
  return out;
}

function extractBindingClauses(
  bindingsNode: unknown,
): { name?: string; init?: unknown; step?: unknown }[] {
  if (kindOf(bindingsNode) === "vector" && (bindingsNode as { evalElements?: boolean }).evalElements === true) {
    const vec = (bindingsNode as { __vector__: unknown[] }).__vector__;
    const out: { name?: string; init?: unknown }[] = [];
    for (let i = 0; i + 1 < vec.length; i += 2) {
      const n = vec[i];
      out.push({ ...(isSymbol(n) ? { name: symName(n) } : {}), init: vec[i + 1] });
    }
    return out;
  }
  const out: { name?: string; init?: unknown; step?: unknown }[] = [];
  for (let cur: unknown = bindingsNode; isPair(cur); cur = cur.cdr) {
    const els = clauseElements(cur.car);
    if (!els || els.length === 0) continue;
    const first = els[0];
    out.push({
      ...(isSymbol(first) ? { name: symName(first) } : {}),
      ...(els.length >= 2 ? { init: els[1] } : {}),
      ...(els.length >= 3 ? { step: els[2] } : {}),
    });
  }
  return out;
}

/** Every free symbol name referenced anywhere in a form's EVALUATED tree (cycle-guarded,
 *  kind-discriminated, and scope-aware over lexical binders).
 *    - `{…}` dict literals (`literalForms`) and `[…]` vectors are EVALUATED forms — descended;
 *      `#(…)` constant vectors and `case` datum lists are DATA — skipped;
 *    - `(quote datum)` is DATA — skipped; `quasiquote` descends only its unquoted parts;
 *    - `lambda`/`case-lambda`/`let`/`let*`/`letrec`/`letrec*`/`do`/`guard`/`try`/`define`
 *      subtract their lexical binders so shadowed names never pull in unrelated top-level defines. */
export function referencedSymbols(form: unknown): Set<string> {
  const out = new Set<string>();
  const active = new Set<unknown>();
  const seenQuasi = new Set<unknown>();

  const walkList = (list: unknown, bound: ReadonlySet<string>): void => {
    for (let cur: unknown = list; isPair(cur); cur = cur.cdr) walk(cur.car, bound);
  };

  const walkBody = (body: unknown, bound: ReadonlySet<string>): void => {
    let bodyBound = bound;
    let copied = false;
    for (let cur: unknown = body; isPair(cur); cur = cur.cdr) {
      const defName = defineNameOf(cur.car);
      if (defName !== null) {
        if (!copied) {
          bodyBound = new Set(bound);
          copied = true;
        }
        (bodyBound as Set<string>).add(defName);
      }
    }
    walkList(body, bodyBound);
  };

  const walk = (n: unknown, bound: ReadonlySet<string>): void => {
    if (n === null || typeof n !== "object") return;
    if (isSymbol(n)) {
      const name = symName(n);
      if (!bound.has(name)) out.add(name);
      return;
    }
    if (active.has(n)) return;
    active.add(n);
    try {
      if (isPair(n)) {
        if (isSymbol(n.car) && isPair(n.cdr)) {
          const head = symName(n.car);
          if (!bound.has(head)) {
            if (head === "quote") return; // data, not references
            if (head === "quasiquote") {
              out.add(head);
              walkQuasi(n.cdr.car, 1, (u) => walk(u, bound), seenQuasi);
              return;
            }
            if (head === "lambda") {
              out.add(head);
              const inner = new Set(bound);
              for (const p of extractFormalNames(n.cdr.car)) inner.add(p);
              walkBody(n.cdr.cdr, inner);
              return;
            }
            if (head === "case-lambda") {
              out.add(head);
              for (let cur: unknown = n.cdr; isPair(cur); cur = cur.cdr) {
                const els = clauseElements(cur.car);
                if (!els || els.length === 0) continue;
                const inner = new Set(bound);
                for (const p of extractFormalNames(els[0])) inner.add(p);
                for (let i = 1; i < els.length; i++) walk(els[i], inner);
              }
              return;
            }
            if (head === "define") {
              out.add(head);
              if (isPair(n.cdr.car)) {
                const inner = new Set(bound);
                for (const p of extractFormalNames(n.cdr.car.cdr)) inner.add(p);
                walkBody(n.cdr.cdr, inner);
              } else {
                walkList(n.cdr.cdr, bound);
              }
              return;
            }
            if (head === "let") {
              out.add(head);
              if (isSymbol(n.cdr.car) && isPair(n.cdr.cdr)) {
                const loopName = symName(n.cdr.car);
                const bindings = extractBindingClauses(n.cdr.cdr.car);
                for (const b of bindings) if (b.init !== undefined) walk(b.init, bound);
                const inner = new Set(bound);
                inner.add(loopName);
                for (const b of bindings) if (b.name !== undefined) inner.add(b.name);
                walkBody(n.cdr.cdr.cdr, inner);
              } else {
                const bindings = extractBindingClauses(n.cdr.car);
                for (const b of bindings) if (b.init !== undefined) walk(b.init, bound);
                const inner = new Set(bound);
                for (const b of bindings) if (b.name !== undefined) inner.add(b.name);
                walkBody(n.cdr.cdr, inner);
              }
              return;
            }
            if (head === "let*") {
              out.add(head);
              const bindings = extractBindingClauses(n.cdr.car);
              const cur = new Set(bound);
              for (const b of bindings) {
                if (b.init !== undefined) walk(b.init, cur);
                if (b.name !== undefined) cur.add(b.name);
              }
              walkBody(n.cdr.cdr, cur);
              return;
            }
            if (head === "letrec" || head === "letrec*") {
              out.add(head);
              const bindings = extractBindingClauses(n.cdr.car);
              const inner = new Set(bound);
              for (const b of bindings) if (b.name !== undefined) inner.add(b.name);
              for (const b of bindings) if (b.init !== undefined) walk(b.init, inner);
              walkBody(n.cdr.cdr, inner);
              return;
            }
            if (head === "do") {
              out.add(head);
              const bindings = extractBindingClauses(n.cdr.car);
              for (const b of bindings) if (b.init !== undefined) walk(b.init, bound);
              const inner = new Set(bound);
              for (const b of bindings) if (b.name !== undefined) inner.add(b.name);
              for (const b of bindings) if (b.step !== undefined) walk(b.step, inner);
              walkList(n.cdr.cdr, inner);
              return;
            }
            if (head === "guard") {
              out.add(head);
              const spec = clauseElements(n.cdr.car);
              walkList(n.cdr.cdr, bound);
              if (spec && spec.length > 0) {
                const inner = new Set(bound);
                if (isSymbol(spec[0])) inner.add(symName(spec[0]));
                for (let i = 1; i < spec.length; i++) walk(spec[i], inner);
              }
              return;
            }
            if (head === "try") {
              out.add(head);
              for (let cur: unknown = n.cdr; isPair(cur); cur = cur.cdr) {
                const item = cur.car;
                if (isPair(item) && isSymbol(item.car) && symName(item.car) === "catch" && isPair(item.cdr)) {
                  const inner = new Set(bound);
                  for (const p of extractFormalNames(item.cdr.car)) inner.add(p);
                  walkBody(item.cdr.cdr, inner);
                } else {
                  walk(item, bound);
                }
              }
              return;
            }
            if (head === "case") {
              out.add(head);
              walk(n.cdr.car, bound);
              for (let cur: unknown = n.cdr.cdr; isPair(cur); cur = cur.cdr) {
                const els = clauseElements(cur.car);
                if (!els || els.length === 0) continue;
                const first = els[0];
                if (isSymbol(first) && (symSourceName(first) === "else" || symName(first) === ":else")) {
                  for (let i = 1; i < els.length; i++) walk(els[i], bound);
                } else {
                  const hasArrow = els.length >= 3 && isSymbol(els[1]) && symSourceName(els[1]) === "=>";
                  const bodyStart = hasArrow ? 2 : 1;
                  for (let i = bodyStart; i < els.length; i++) walk(els[i], bound);
                }
              }
              return;
            }
          }
        }
        walk(n.car, bound);
        walk(n.cdr, bound);
        return;
      }
      const kind = kindOf(n);
      if (kind === "vector") {
        if ((n as { evalElements?: boolean }).evalElements === true) {
          for (const el of (n as { __vector__: unknown[] }).__vector__) walk(el, bound);
        }
      } else if (kind === "dict") {
        for (const el of (n as DuckDict).literalForms ?? []) walk(el, bound);
      }
    } finally {
      active.delete(n);
    }
  };
  walk(form, new Set<string>());
  return out;
}

/** Evidence-read id join space. Under FORWARD field projection, `(:field x)` forwards the
 *  producer's point (no separate field-point id), so every provenance id is already an
 *  evidence-read id — this is identity. `_trace` is accepted for grounding-seal call-site symmetry
 *  and is unused. */
export function resolveReadIds(_trace: EvalTrace | undefined, ids: Iterable<number>): number[] {
  return [...ids];
}

export interface FormSliceMint {
  readonly stampIds: readonly number[];
  readonly site?: string;
  readonly siteId?: string;
  readonly rootSite?: string;
}

export type SliceMintInput =
  | FormSliceMint
  | {
      readonly record: { readonly site?: string; readonly siteId?: string; readonly rootSite?: string };
      readonly payload: { readonly stampIds: readonly number[] };
    };

/** The last-entered top-level form in the trace (the run's output expression) — the natural anchor
 *  for a self-contained reverse chain. Scans `invocationLog` backwards in chronological enter order. */
export function lastTopLevelForm(trace: EvalTrace): unknown {
  const log = trace.invocationLog;
  for (let i = log.length - 1; i >= 0; i--) {
    if (log[i]!.parent === null) return log[i]!.node;
  }
  return undefined;
}

function collectSliceDefines(orderedForms: readonly unknown[], outputNode: unknown): unknown[] {
  const formOrder = new Map<unknown, number>();
  for (let i = 0; i < orderedForms.length; i++) {
    const f = orderedForms[i];
    if (!formOrder.has(f)) formOrder.set(f, i);
  }

  // Index top-level bindings by name — ALL of them, not just the last (including
  // `define-syntax`/`define-syntax-rule` and `(begin (define …))` wrappers). Keeping every
  // form for a referenced name in chronological order reproduces rebinding sequences.
  const defineForms = new Map<string, unknown[]>();
  for (const node of formOrder.keys()) {
    for (const name of topLevelBindingNames(node)) {
      const arr = defineForms.get(name);
      if (arr) arr.push(node);
      else defineForms.set(name, [node]);
    }
  }

  // STATIC BACKWARD CLOSURE: seed from the anchor symbols, then keep any top-level define a kept
  // form references, to a fixpoint.
  const anchorSymbols =
    outputNode === undefined || outputNode === null ? new Set<string>() : referencedSymbols(outputNode);
  const kept = new Set<unknown>();
  const keepName = (sym: string): boolean => {
    let added = false;
    for (const def of defineForms.get(sym) ?? []) {
      if (!kept.has(def)) {
        kept.add(def);
        added = true;
      }
    }
    return added;
  };
  for (const sym of anchorSymbols) keepName(sym);
  const refsOf = new Map<unknown, ReadonlySet<string>>();
  const refsFor = (node: unknown): ReadonlySet<string> => {
    let refs = refsOf.get(node);
    if (refs === undefined) {
      refs = referencedSymbols(node);
      refsOf.set(node, refs);
    }
    return refs;
  };
  let changed = true;
  while (changed) {
    changed = false;
    for (const node of kept) {
      for (const sym of refsFor(node)) {
        if (keepName(sym)) changed = true;
      }
    }
  }

  return [...kept].toSorted((a, b) => (formOrder.get(a) ?? 0) - (formOrder.get(b) ?? 0));
}

function finalizeSlice(ordered: unknown[], points: number[]): Slice {
  const program = ordered.map((n) => writeForm(n)).join("\n");
  // Structural backstop: writeForm throws on a non-serializable datum, but assert no object slipped
  // through any raw path — a slice must never carry `[object Object]`.
  invariant(!program.includes("[object "), "buildSlice: emitted a non-serialized object — writeForm coverage gap");
  return { program, points, scopeIds: ordered.map((n) => scopeId(n)), formNodes: ordered };
}

function sameLocation(a: SourceLocation, b: SourceLocation): boolean {
  return a.source === b.source && a.line === b.line && a.col === b.col;
}

/** Extract `<defName>` from a capability `symbol.define` site (`op@<cap>#<defName>:<line>:<col>`). */
function defineNameFromSite(site: string): string | undefined {
  const atIdx = site.indexOf("@");
  if (atIdx === -1) return undefined;
  const tail = site.slice(atIdx + 1);
  const posMatch = /:(\d+:\d+)$/.exec(tail);
  if (posMatch === null) return undefined;
  const sourcePart = tail.slice(0, posMatch.index);
  const hashIdx = sourcePart.lastIndexOf("#");
  if (hashIdx === -1) return undefined;
  const defName = sourcePart.slice(hashIdx + 1);
  return defName.length > 0 ? defName : undefined;
}

function collectKeptSites(
  nodes: readonly unknown[],
  keptRootSites: Set<string>,
  keptSubSites: Set<string>,
  keptSubSiteIds: Set<string>,
  keptSymbols: Set<string>,
): void {
  const seen = new Set<unknown>();
  const walk = (n: unknown): void => {
    if (n === null || typeof n !== "object" || seen.has(n)) return;
    seen.add(n);
    const sid = siteIdOf(n);
    if (sid !== undefined) keptSubSiteIds.add(sid);
    if (isPair(n)) {
      keptSubSites.add(scopeId(n));
      walk(n.car);
      walk(n.cdr);
      return;
    }
    const kind = kindOf(n);
    if (kind === "vector") {
      if ((n as { evalElements?: boolean }).evalElements === true) {
        for (const el of (n as { __vector__: unknown[] }).__vector__) walk(el);
      }
    } else if (kind === "dict") {
      for (const el of (n as DuckDict).literalForms ?? []) walk(el);
    }
  };
  for (const root of nodes) {
    if (root === null || root === undefined) continue;
    const rootSid = siteIdOf(root);
    if (rootSid !== undefined) keptSubSiteIds.add(rootSid);
    if (root instanceof AValue && root.location !== undefined) keptRootSites.add(scopeId(root));
    const lowered = root instanceof AValue ? (root[tf("lower")]?.() ?? undefined) : undefined;
    const effective = lowered ?? root;
    if (isPair(effective)) keptRootSites.add(scopeId(effective));
    if (effective instanceof AValue && effective.location !== undefined) keptRootSites.add(scopeId(effective));
    walk(effective);
    for (const sym of referencedSymbols(effective)) keptSymbols.add(sym);
  }
}

const SITE_WITH_SOURCE_RE = /^([^@]+)@.+:(\d+:\d+(?:#.*)?)$/;

function stripSiteSource(site: string): string {
  const match = SITE_WITH_SOURCE_RE.exec(site);
  return match ? `${match[1]}@${match[2]}` : site;
}

/** Trace-free reverse-chain slicer matching Σ mints by `rootSite` (when present) else `siteId` / `site`. */
export function buildSliceFromForms(opts: {
  readonly forms: readonly unknown[];
  readonly outputNode?: unknown;
  readonly mints?: readonly SliceMintInput[];
}): Slice {
  const outputNode = opts.outputNode === undefined ? opts.forms.at(-1) : opts.outputNode;
  const ordered = collectSliceDefines(opts.forms, outputNode);
  const keptRootSites = new Set<string>();
  const keptSubSites = new Set<string>();
  const keptSubSiteIds = new Set<string>();
  const keptSymbols = new Set<string>();
  collectKeptSites(
    outputNode == null ? ordered : [...ordered, outputNode],
    keptRootSites,
    keptSubSites,
    keptSubSiteIds,
    keptSymbols,
  );
  const keptNormRootSites = new Set([...keptRootSites].map(stripSiteSource));
  const keptNormSubSites = new Set([...keptSubSites].map(stripSiteSource));

  const points: number[] = [];
  const seenPoints = new Set<number>();
  for (const rawMint of opts.mints ?? []) {
    const stampIds = "payload" in rawMint ? rawMint.payload.stampIds : rawMint.stampIds;
    const site = "record" in rawMint ? rawMint.record.site : rawMint.site;
    const siteId = "record" in rawMint ? rawMint.record.siteId : rawMint.siteId;
    const rootSite = "record" in rawMint ? rawMint.record.rootSite : rawMint.rootSite;
    const defName = site === undefined ? undefined : defineNameFromSite(site);
    const defineMatched = defName !== undefined && keptSymbols.has(defName);
    const matched =
      rootSite === undefined
        ? (siteId !== undefined && keptSubSiteIds.has(siteId)) ||
          (site !== undefined && (keptSubSites.has(site) || keptNormSubSites.has(stripSiteSource(site)))) ||
          defineMatched
        : keptRootSites.has(rootSite) ||
          keptSubSites.has(rootSite) ||
          keptNormRootSites.has(stripSiteSource(rootSite)) ||
          keptNormSubSites.has(stripSiteSource(rootSite));
    if (!matched) continue;
    for (const id of stampIds) {
      if (!seenPoints.has(id)) {
        seenPoints.add(id);
        points.push(id);
      }
    }
  }

  return finalizeSlice(ordered, points);
}

/** Build the reverse-chain slice: the reachable top-level defines that the run's OUTPUT FORM
 *  depends on, by STATIC BACKWARD REFERENCE-CLOSURE from the symbols it references. Pure +
 *  deterministic. `program` is the DEFINES ONLY (in source order); the caller appends its
 *  terminator (the output expression, or `(define result …)` + selector). `points` counts the
 *  evidence reads in the kept defines AND in the output form itself (its inline reads — the common
 *  forensic case `(list (:Field (car (read))))` has no defines at all). */
export function buildSlice(trace: EvalTrace, outputNode: unknown): Slice {
  // Earliest enter id per top-level form node fixes emission order even across re-entries.
  const firstEnterIdByForm = new Map<unknown, number>();
  const rootOf = (inv: Invocation): Invocation => {
    let c = inv;
    while (c.parent) c = c.parent;
    return c;
  };
  for (const inv of trace.invocationLog) {
    const root = rootOf(inv);
    const prev = firstEnterIdByForm.get(root.node);
    if (prev === undefined || root.id < prev) firstEnterIdByForm.set(root.node, root.id);
  }
  const orderedForms = [...firstEnterIdByForm.keys()].toSorted(
    (a, b) => (firstEnterIdByForm.get(a) ?? 0) - (firstEnterIdByForm.get(b) ?? 0),
  );
  const ordered = collectSliceDefines(orderedForms, outputNode);
  const kept = new Set<unknown>(ordered);

  // points = the provenance-point reads whose producing form is in the slice OR in the output form,
  // emitted in chronological `invocationLog` enter order.
  const loweredOutput = outputNode instanceof AValue ? (outputNode[tf("lower")]?.() ?? undefined) : undefined;
  const outputLoc = outputNode instanceof AValue ? outputNode.location : undefined;
  const outputScope =
    outputNode instanceof AValue && outputNode.location !== undefined ? scopeId(outputNode) : undefined;
  const points: number[] = [];
  for (const inv of trace.invocationLog) {
    if (!inv.isProvenancePoint) continue;
    const root = rootOf(inv).node;
    const rootLoc = root instanceof AValue ? root.location : undefined;
    if (
      kept.has(root) ||
      root === outputNode ||
      (loweredOutput !== undefined && root === loweredOutput) ||
      (rootLoc !== undefined &&
        ((outputScope !== undefined && scopeId(root) === outputScope) ||
          (outputLoc !== undefined && sameLocation(rootLoc, outputLoc))))
    ) {
      points.push(inv.id);
    }
  }

  return finalizeSlice(ordered, points);
}
