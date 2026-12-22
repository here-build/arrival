// provenance/uneval.ts — the WIRE-EMISSION half of uneval: a wire is a closed arrival
// lambda. The wireframe builder hands `unevalWire` a surface expression, the `let`-frames it
// sat under, and the designated subterms it CUT to nodes; `unevalWire` closes the residue into
// `(lambda (p…) body)` — pure data, serializable, content-addressable (hashed by the wireframe
// hasher), applied by γ.
//
// This is a wireframe-BUILD-time production dependency (`wireframe/builder.ts`'s `emitWire`
// calls `unevalWire` directly), not analysis of a finished trace — it belongs to the static
// plane alongside the rest of `wireframe/`. The retrospective sibling (`buildUneval`/
// `Uneval`/`UnevalContainer` — reverse-slices a FINISHED trace) lives in
// `@here.build/arrival-provenance`'s `analysis/uneval.ts`; the two share no code, helpers,
// or imports.

import { formatBarSymbol } from "@here.build/arrival-syntax";
import { WireLocalityError } from "../errors.js";

import { writeFormWith } from "./slice.js";
import { scopeId } from "./scope-id.js";
import { isPair, literalElements } from "./surface.js";
import { freeVars, type FreeVarsOptions } from "./wireframe/free-vars.js";
import type { EmittedWire, WireFrame, WireParam } from "./wireframe/types.js";

export interface WireEmission {
  /** The wire body's surface form (reader Pairs; spans intact). */
  readonly expr: unknown;
  /** Enclosing `let`-family frames, OUTERMOST first — re-wrapped verbatim around the
   *  body so binding structure (incl. parallel-`let` scoping) survives lambda-lifting.
   *  Verbatim wrapping is sound (purity: γ recomputes); minimal pruning is a later
   *  refinement — granularity is the accepted phrasing-sensitivity LIMIT. */
  readonly frames: readonly WireFrame[];
  /** Designated subterms CUT out of wire space: surface pair → wireframe node id.
   *  Each occurrence in `expr`/frames becomes a minted param wired to that node. */
  readonly cuts: ReadonlyMap<unknown, number>;
  /** Bare-NAME cuts, keyed per OCCURRENCE: operand cons cell (whose `car` is the interned
   *  role symbol) → node id. The symbol is interned, so identity-keying it (`cuts`) would
   *  merge every occurrence of `src-a` in the graph into one node; the cell is unique per
   *  (parent form, operand index). */
  readonly occurrenceCuts?: ReadonlyMap<unknown, number>;
  /** Bare-NAME cuts inside evaluated `[...]` / `{...}` literal containers, keyed per
   *  `(container, elementIndex)` → node id (without polluting `cuts` with interned `ASymbol`). */
  readonly elementCuts?: ReadonlyMap<unknown, ReadonlyMap<number, number>>;
  /** Subtree rewrites applied during emission (e.g. stripped dropped forms / internal define lambdas). */
  readonly rewrites?: ReadonlyMap<unknown, unknown>;
  /** Names lexically bound outside the emitted frames (enclosing lambda/fan/binder formals and
   *  value defines) — forces those names to emit as `slot` params even if they shadow a
   *  prelude/base/material name. */
  readonly lexicalBound?: ReadonlySet<string>;
  /** Cut → the node INPUT slot it denotes (a `do` result's loop var = the recur's `argK`). */
  readonly cutSlots?: ReadonlyMap<unknown, string>;
  /** Wire span override (site identity) for a body with no span of its own (a bare symbol). */
  readonly span?: string;
  /** The cons cell that HOLDS `expr` when `expr` is itself a bare-name occurrence cut
   *  (`(emit! src-a)` — the wire body is just the symbol). */
  readonly exprCell?: unknown;
  /** The `(container, index)` literal element that HOLDS `expr` when `expr` came from
   *  `[...]` or `{...}` projection (`(:fn {:fn define-fn})`). */
  readonly exprElement?: { readonly container: unknown; readonly index: number };
  /** PURE program-prelude define names (the prelude-membership partition) — referenced BY NAME. */
  readonly preludeNames: ReadonlySet<string>;
  /** Port-reaching define names — must NEVER survive into a wire body as a free
   *  value reference: name indirection would smuggle sources. */
  readonly materialNames: ReadonlySet<string>;
  /** Is this name resolvable in the hermetic BASE env (natives, macros, base packs)?
   *  Base references stay by-name — the hermetic assembler provides them. */
  readonly isBaseName: (name: string) => boolean;
}

type CollectedCut =
  | { readonly kind: "node"; readonly key: unknown; readonly node: number }
  | { readonly kind: "element"; readonly container: unknown; readonly index: number; readonly node: number };

/** Every interned symbol name occurring anywhere under `n` (descends everything,
 *  including quoted data — collision avoidance wants the COARSEST view). */
function allSymbolNames(
  n: unknown,
  into: Set<string>,
  seen: Set<unknown>,
  rewrites?: ReadonlyMap<unknown, unknown>,
): void {
  if (n === null || typeof n !== "object" || seen.has(n)) return;
  seen.add(n);
  const rewritten = rewrites?.get(n);
  if (rewritten !== undefined && rewritten !== n) {
    allSymbolNames(rewritten, into, seen, rewrites);
    return;
  }
  const kind = (n as { kind?: string }).kind;
  if (kind === "symbol") {
    const name = (n as { __name__: string | symbol }).__name__;
    if (typeof name === "string") into.add(name);
    return;
  }
  if (kind === "pair") {
    allSymbolNames((n as { car: unknown }).car, into, seen, rewrites);
    allSymbolNames((n as { cdr: unknown }).cdr, into, seen, rewrites);
    return;
  }
  if (kind === "vector") {
    for (const el of (n as { __vector__: unknown[] }).__vector__) allSymbolNames(el, into, seen, rewrites);
  } else if (kind === "dict") {
    for (const el of literalElements(n) ?? []) allSymbolNames(el, into, seen, rewrites);
  }
}

/** Cuts occurring in the wire's body space (frames' RHSs then the body expr),
 *  in deterministic first-encounter order; never descends INTO a cut. */
function collectCuts(e: WireEmission): CollectedCut[] {
  const found: CollectedCut[] = [];
  const seen = new Set<unknown>();
  const walk = (n: unknown): void => {
    if (n === null || typeof n !== "object") return;
    const cutId = e.cuts.get(n);
    if (cutId !== undefined) {
      if (!seen.has(n)) {
        seen.add(n);
        found.push({ kind: "node", key: n, node: cutId });
      }
      return; // the cut's interior belongs to the node's own wires
    }
    const rewritten = e.rewrites?.get(n);
    if (rewritten !== undefined && rewritten !== n) {
      if (!seen.has(n)) {
        seen.add(n);
        walk(rewritten);
      }
      return;
    }
    if (seen.has(n)) return;
    seen.add(n);
    if (isPair(n)) {
      const occId = e.occurrenceCuts?.get(n);
      if (occId === undefined) walk(n.car);
      else found.push({ kind: "node", key: n, node: occId }); // operand cell whose car is a cut bare name
      walk(n.cdr);
      return;
    }
    const els = literalElements(n);
    if (els !== undefined) {
      const elCuts = e.elementCuts?.get(n);
      for (let i = 0; i < els.length; i++) {
        const elId = elCuts?.get(i);
        if (elId === undefined) walk(els[i]);
        else found.push({ kind: "element", container: n, index: i, node: elId });
      }
    }
  };
  for (const frame of e.frames) {
    for (const entry of frame.entries) {
      const cellId = entry.cell === undefined ? undefined : e.occurrenceCuts?.get(entry.cell);
      if (cellId === undefined) walk(entry.rhs);
      else found.push({ kind: "node", key: entry.cell, node: cellId });
    }
  }
  const exprCellId = e.exprCell === undefined ? undefined : e.occurrenceCuts?.get(e.exprCell);
  const exprElId =
    e.exprElement === undefined ? undefined : e.elementCuts?.get(e.exprElement.container)?.get(e.exprElement.index);
  if (exprCellId !== undefined) found.push({ kind: "node", key: e.exprCell, node: exprCellId });
  else if (exprElId !== undefined && e.exprElement !== undefined) {
    found.push({ kind: "element", container: e.exprElement.container, index: e.exprElement.index, node: exprElId });
  } else {
    walk(e.expr);
  }
  return found;
}

export function foldFramesFreeVars(
  initialFv: ReadonlySet<string>,
  frames: readonly WireFrame[],
  startIdx: number,
  opts: FreeVarsOptions,
): Set<string> {
  let fv = new Set<string>(initialFv);
  for (let i = frames.length - 1; i >= startIdx; i--) {
    const frame = frames[i];
    if (frame === undefined) continue;
    const names = new Set(frame.entries.map((en) => en.name));
    if (frame.kind === "let") {
      const next = new Set<string>([...fv].filter((n) => !names.has(n)));
      for (const en of frame.entries) {
        for (const n of freeVars(en.rhs, { ...opts, formCell: en.cell })) next.add(n);
      }
      fv = next;
    } else if (frame.kind === "let*") {
      for (let j = frame.entries.length - 1; j >= 0; j--) {
        const en = frame.entries[j]!;
        fv.delete(en.name);
        for (const n of freeVars(en.rhs, { ...opts, formCell: en.cell })) fv.add(n);
      }
    } else {
      // letrec / letrec*: all names bind everywhere (inits included).
      for (const en of frame.entries) {
        for (const n of freeVars(en.rhs, { ...opts, formCell: en.cell })) fv.add(n);
      }
      fv = new Set<string>([...fv].filter((n) => !names.has(n)));
    }
  }
  return fv;
}

/** FV of the FRAMED body — `freeVars` of the expr composed backwards through the
 *  frames per each frame kind's scoping rule (let: parallel; let*: sequential;
 *  letrec/letrec*: recursive). Cuts contribute nothing (they become params). */
function framedFreeVars(e: WireEmission): Set<string> {
  const opts: FreeVarsOptions = {
    cuts: e.cuts,
    occurrenceCuts: e.occurrenceCuts,
    elementCuts: e.elementCuts,
    rewrites: e.rewrites,
  };
  return foldFramesFreeVars(
    freeVars(e.expr, { ...opts, formCell: e.exprCell, formElement: e.exprElement }),
    e.frames,
    0,
    opts,
  );
}

/** Prune dead bindings backwards from `e.expr`, always preserving `pinned` synthetic frames verbatim. */
export function pruneDeadFrames(e: WireEmission): readonly WireFrame[] {
  if (e.frames.length === 0) return e.frames;
  const opts: FreeVarsOptions = {
    cuts: e.cuts,
    occurrenceCuts: e.occurrenceCuts,
    elementCuts: e.elementCuts,
    rewrites: e.rewrites,
  };
  let need = freeVars(e.expr, { ...opts, formCell: e.exprCell, formElement: e.exprElement });
  const keptReversed: WireFrame[] = [];

  for (let i = e.frames.length - 1; i >= 0; i--) {
    const frame = e.frames[i]!;
    if (frame.pinned) {
      keptReversed.push(frame);
      need = foldFramesFreeVars(need, [frame], 0, opts);
      continue;
    }
    if (frame.entries.length === 0) continue;

    switch (frame.kind) {
      case "let": {
        const liveEntries = frame.entries.filter((en) => need.has(en.name));
        // Clear all bound names BEFORE scanning surviving RHSs so `(let ((x (+ x 1))) x)` preserves outer `x`.
        for (const en of frame.entries) need.delete(en.name);
        for (const en of liveEntries) {
          for (const n of freeVars(en.rhs, { ...opts, formCell: en.cell })) need.add(n);
        }
        if (liveEntries.length > 0) keptReversed.push({ kind: "let", entries: liveEntries });
        break;
      }
      case "let*": {
        const liveReversed: (typeof frame.entries)[number][] = [];
        for (let j = frame.entries.length - 1; j >= 0; j--) {
          const en = frame.entries[j]!;
          if (!need.has(en.name)) continue;
          liveReversed.push(en);
          need.delete(en.name);
          for (const n of freeVars(en.rhs, { ...opts, formCell: en.cell })) need.add(n);
        }
        if (liveReversed.length > 0) {
          liveReversed.reverse();
          keptReversed.push({ kind: "let*", entries: liveReversed });
        }
        break;
      }
      case "letrec":
      case "letrec*": {
        // Fixpoint pulls mutually-recursive RHS cycles; preserve original frame.kind so forward/self references stay legal.
        const liveIdx = new Set<number>();
        let changed = true;
        while (changed) {
          changed = false;
          for (let j = 0; j < frame.entries.length; j++) {
            if (liveIdx.has(j)) continue;
            const en = frame.entries[j]!;
            if (!need.has(en.name)) continue;
            liveIdx.add(j);
            changed = true;
            for (const n of freeVars(en.rhs, { ...opts, formCell: en.cell })) need.add(n);
          }
        }
        for (const en of frame.entries) need.delete(en.name);
        if (liveIdx.size > 0) {
          const liveEntries = frame.entries.filter((_, j) => liveIdx.has(j));
          keptReversed.push({ kind: frame.kind, entries: liveEntries });
        }
        break;
      }
    }
  }

  keptReversed.reverse();
  return keptReversed;
}

/**
 * Emit ONE closed wire lambda — THE wire-locality enforcement point: checked AT
 * EMISSION, never a post-hoc audit; a wire that would violate locality is
 * unrepresentable because this door refuses to mint it.
 *
 * - Free variables resolve, in teaching order: outer lexical binding → emitted
 *   `slot` param; port-reaching define → the `WireLocalityError` door (it must be
 *   a `template-ref` NODE — as a first-class value it would smuggle its ports
 *   past γ's frozen-payload rule); pure prelude name → stays by-name (captures
 *   that resolve to prelude or native names are REFERENCES, never payloads);
 *   hermetic-base name → by-name; anything else → an ingress SLOT param.
 * - Cut designated subterms become minted `inN` params (collision-checked against
 *   every symbol and frame binding in body space), each carrying its node id in `paramRefs`.
 * - Prunes dead `let`/`let*`/`letrec` bindings/frames backwards per scoping rules while
 *   keeping live `let` structure verbatim as `parse`-able Pairs-with-spans.
 */
export function unevalWire(e: WireEmission): EmittedWire {
  const span = e.span ?? scopeId(e.expr);
  const pruned: WireEmission = e.frames.length > 0 ? { ...e, frames: pruneDeadFrames(e) } : e;

  // 1 — ingress partition of the framed body's free variables.
  const slots: string[] = [];
  for (const name of framedFreeVars(pruned)) {
    if (pruned.lexicalBound?.has(name)) {
      slots.push(name);
      continue;
    }
    if (pruned.materialNames.has(name)) {
      // INTERNAL INVARIANT: the builder cuts every material-define occurrence used as a VALUE to a
      // `closure{ref:define}` node (and every call to a `template-ref`), so a material name is
      // never a free variable of a wire body. Reaching this is a builder bug, not a user error.
      throw new WireLocalityError(
        name,
        span,
        `internal: builder failed to cut a material-define occurrence ("${name}") — carrying a ` +
          `port-reaching define by name would let γ re-invoke its ports on replay`,
      );
    }
    if (pruned.preludeNames.has(name)) continue; // pure prelude — reference BY NAME
    if (pruned.isBaseName(name)) continue; // hermetic base (native/macro/pack) — by name
    slots.push(name); // program/template ingress — the run env binds it
  }

  // 2 — mint collision-free params for the cut node egresses.
  const cutItems = collectCuts(pruned);
  const used = new Set<string>(slots);
  {
    const seen = new Set<unknown>();
    for (const frame of pruned.frames) {
      for (const entry of frame.entries) {
        used.add(entry.name);
        allSymbolNames(entry.rhs, used, seen, pruned.rewrites);
      }
    }
    allSymbolNames(pruned.expr, used, seen, pruned.rewrites);
  }
  const cutNames = new Map<unknown, string>();
  const elementCutNames = new Map<unknown, Map<number, string>>();
  const cutRefs: WireParam[] = [];
  let mint = 0;
  for (const item of cutItems) {
    let name = `in${mint++}`;
    while (used.has(name) || pruned.isBaseName(name) || pruned.preludeNames.has(name)) name = `in${mint++}`;
    used.add(name);
    let slot: string | undefined;
    if (item.kind === "node") {
      cutNames.set(item.key, name);
      slot = pruned.cutSlots?.get(item.key);
    } else {
      let byIdx = elementCutNames.get(item.container);
      if (byIdx === undefined) {
        byIdx = new Map<number, string>();
        elementCutNames.set(item.container, byIdx);
      }
      byIdx.set(item.index, name);
    }
    cutRefs.push(
      slot === undefined ? { kind: "node", name, node: item.node } : { kind: "node", name, node: item.node, slot },
    );
  }

  // 3 — serialize: body with cut substitution, re-wrapped in its pruned frames, closed.
  const sub = (n: unknown): string | undefined => (pruned.occurrenceCuts?.has(n) ? undefined : cutNames.get(n));
  const subCell = (cell: unknown): string | undefined =>
    pruned.occurrenceCuts?.has(cell) ? cutNames.get(cell) : undefined;
  const subElement = (container: unknown, index: number): string | undefined =>
    elementCutNames.get(container)?.get(index);
  const rewrite = (n: unknown): unknown => pruned.rewrites?.get(n);

  let rootCut: string | undefined;
  if (pruned.exprCell !== undefined && cutNames.has(pruned.exprCell)) {
    rootCut = cutNames.get(pruned.exprCell);
  } else if (pruned.exprElement !== undefined) {
    rootCut = subElement(pruned.exprElement.container, pruned.exprElement.index);
  }
  let body = rootCut ?? writeFormWith(pruned.expr, sub, subCell, subElement, rewrite);
  for (let i = pruned.frames.length - 1; i >= 0; i--) {
    const frame = pruned.frames[i]!;
    const binds = frame.entries
      .map(
        (en) =>
          `(${formatBarSymbol(en.name)} ${(en.cell === undefined ? undefined : cutNames.get(en.cell)) ?? writeFormWith(en.rhs, sub, subCell, subElement, rewrite)})`,
      )
      .join(" ");
    body = `(${frame.kind} (${binds}) ${body})`;
  }

  const paramRefs: WireParam[] = [...slots.map((name): WireParam => ({ kind: "slot", name })), ...cutRefs];
  const params: string[] = paramRefs.map((r) => r.name);
  return { source: `(lambda (${params.map(formatBarSymbol).join(" ")}) ${body})`, params, paramRefs, span };
}
