// ----------------------------------------------------------------------
// The syntax-rules macro engine — facade over the pattern matcher (extract_patterns,
// syntax-rules/match.ts), the template transcriber (transform_syntax,
// syntax-rules/transcribe.ts), and data-position un-renaming (restore_data_gensyms, here).
// Consumed by the syntax-rules builtin (env/macros/macros.ts).
//
// EVALUATE-FREE: rewrites code, never runs it.
//
// NO MODULE-LEVEL ENV: hygiene identity flows in through the injected HygieneScope
// (useResolver, captured defResolver, capabilities.globalRoot as unshadowed-base
// identity) and the per-run ctx — the syntax-rules caller threads them.
//
// MINT DOOR / SPAN PROPAGATION: see syntax-rules/mint.ts.
//
// Attribution: derived from LIPS Scheme (Jakub T. Jankiewicz) — see LICENSE.
// Lineage: hygienic macro expansion (Kohlbecker et al. 1986; Clinger & Rees 1991);
// R7RS §4.3.2 syntax-rules; ellipsis sub-patterns per SRFI-46.
// ----------------------------------------------------------------------
import type { RunContext } from "../run/RunContext.js";
import { ADict } from "../values/primitives/ADict.js";
import { ANil } from "../values/primitives/ANil.js";
import { APair } from "../values/primitives/APair.js";
import { AKeywordSymbol, ASymbol } from "../values/primitives/ASymbol.js";
import { AVector } from "../values/primitives/AVector.js";
import type { SchemeValue } from "../values/types.js";
import type { GensymRecord } from "./syntax-rules/transcribe.js";
import {
  carrySpan,
  consCell,
  HYGIENE_GENSYMS,
  isMinted,
  markMinted,
  type MintSet,
  type Pair,
} from "./syntax-rules/mint.js";

type RestoreMode =
  | { readonly kind: "code" }
  | { readonly kind: "quote" }
  | { readonly kind: "qq"; readonly depth: number };

const MODE_CODE: RestoreMode = { kind: "code" };
const MODE_QUOTE: RestoreMode = { kind: "quote" };
const qqMode = (depth: number): RestoreMode => ({ kind: "qq", depth });

/**
 * Restore hygiene-renamed gensyms to their literal symbols strictly in DATA positions
 * (`quote`, `quasiquote` excluding depth-1 `unquote` / `unquote-splicing` code holes),
 * descending iteratively through expansion-minted `APair`, `AVector`, and `ADict` nodes.
 */
export function restore_data_gensyms(
  node: SchemeValue,
  gensyms: readonly GensymRecord[],
  ctx: RunContext,
  minted?: MintSet,
): SchemeValue {
  const byGensym = new Map<ASymbol, string>();
  for (const g of gensyms) {
    byGensym.set(g.gensym, typeof g.name === "string" ? g.name : g.gensym.literal());
  }

  const restoreSymbol = (sym: ASymbol): ASymbol => {
    if (sym instanceof AKeywordSymbol) return sym;
    const recorded = byGensym.get(sym);
    if (recorded !== undefined) return new ASymbol(recorded);
    if (HYGIENE_GENSYMS.has(sym)) return new ASymbol(sym.literal());
    return sym;
  };

  const isNestedRules = (head: unknown): boolean =>
    head instanceof ASymbol &&
    !(head instanceof AKeywordSymbol) &&
    (head.literal() === "syntax-rules" || byGensym.get(head) === "syntax-rules");

  const isDottedUnquoteTail = (cell: unknown): boolean =>
    cell instanceof APair &&
    cell.car instanceof ASymbol &&
    !(cell.car instanceof AKeywordSymbol) &&
    cell.car.literal() === "unquote" &&
    cell.cdr instanceof APair &&
    cell.cdr.cdr instanceof ANil;

  const isContainerMinted = (x: unknown): boolean => isMinted(x, minted);

  type Frame =
    | { readonly kind: "visit"; readonly value: SchemeValue; readonly mode: RestoreMode }
    | {
        readonly kind: "rebuild-pair";
        readonly orig: SchemeValue;
        readonly cells: readonly Pair[];
        readonly count: number; // cells.length values popped for cars + 1 value popped for tail
      }
    | {
        readonly kind: "rebuild-vector";
        readonly orig: AVector;
        readonly count: number;
      }
    | {
        readonly kind: "rebuild-dict";
        readonly orig: ADict & { readonly literalForms: readonly SchemeValue[] };
        readonly count: number;
      };

  const results: SchemeValue[] = [];
  const stack: Frame[] = [{ kind: "visit", value: node, mode: MODE_CODE }];

  while (stack.length > 0) {
    const frame = stack.pop()!;
    if (frame.kind === "visit") {
      const { value, mode } = frame;
      if (value instanceof ASymbol) {
        results.push(mode.kind === "code" ? value : restoreSymbol(value));
        continue;
      }
      if (!isContainerMinted(value)) {
        results.push(value);
        continue;
      }
      if (value instanceof AVector) {
        const items = value.__vector__;
        if (items.length === 0) {
          results.push(value);
          continue;
        }
        // Inside constant `#(...)` in code mode: elements are un-evaluated literal data,
        // so restore gensyms as in `quote` mode (unless already under `quasiquote`, where `unquote` holes stay active).
        const childMode = !value.evalElements && mode.kind === "code" ? MODE_QUOTE : mode;
        stack.push({ kind: "rebuild-vector", orig: value, count: items.length });
        for (let i = items.length - 1; i >= 0; i--) {
          stack.push({ kind: "visit", value: items[i], mode: childMode });
        }
        continue;
      }
      if (ADict.isDictLiteral(value)) {
        const forms = value.literalForms;
        if (forms.length === 0) {
          results.push(value);
          continue;
        }
        stack.push({ kind: "rebuild-dict", orig: value, count: forms.length });
        for (let i = forms.length - 1; i >= 0; i--) {
          stack.push({ kind: "visit", value: forms[i], mode });
        }
        continue;
      }
      if (value instanceof APair) {
        if (mode.kind === "code" && isNestedRules(value.car)) {
          results.push(value);
          continue;
        }
        const cells: Pair[] = [];
        const cellModes: RestoreMode[] = [];
        let cur: SchemeValue = value;
        let spineMode = mode;

        while (cur instanceof APair && isContainerMinted(cur)) {
          // Only inside `qq` mode and strictly in dotted-tail position `(a . ,x)` does
          // a non-head `unquote` terminate the spine as its own `(unquote x)` tail form.
          if (cells.length > 0 && mode.kind === "qq" && isDottedUnquoteTail(cur)) {
            break;
          }
          const head = cur.car;
          let headMode = spineMode;
          let nextSpineMode = spineMode;
          if (cells.length === 0 && head instanceof ASymbol && !(head instanceof AKeywordSymbol)) {
            const lit = byGensym.get(head) ?? head.literal();
            if (spineMode.kind === "code") {
              if (lit === "quote") {
                nextSpineMode = MODE_QUOTE;
              } else if (lit === "quasiquote") {
                nextSpineMode = qqMode(1);
              }
            } else if (spineMode.kind === "qq") {
              if (lit === "quasiquote") {
                nextSpineMode = qqMode(spineMode.depth + 1);
              } else if (lit === "unquote" || lit === "unquote-splicing") {
                if (spineMode.depth === 1) {
                  // Keep `#:unquote` hygienic when shadowed at use site, while matching
                  // `.literal() === "unquote"` in processQuasiquote at depth 1.
                  headMode = MODE_CODE;
                  nextSpineMode = MODE_CODE; // operands evaluate in code mode
                } else {
                  nextSpineMode = qqMode(spineMode.depth - 1);
                }
              }
            }
          }
          cells.push(cur);
          cellModes.push(headMode);
          cur = cur.cdr;
          spineMode = nextSpineMode;
        }

        // Compute tail in spineMode (if `cur` broke out on dotted `. ,x` inside `qq`, it sees `mode`).
        const tailMode = cells.length > 0 && mode.kind === "qq" && isDottedUnquoteTail(cur) ? mode : spineMode;
        stack.push({ kind: "rebuild-pair", orig: value, cells, count: cells.length });
        stack.push({ kind: "visit", value: cur, mode: tailMode });
        for (let i = cells.length - 1; i >= 0; i--) {
          stack.push({ kind: "visit", value: cells[i].car, mode: cellModes[i] });
        }
        continue;
      }
      results.push(value);
      continue;
    }

    if (frame.kind === "rebuild-vector") {
      const nextItems = Array.from<SchemeValue>({ length: frame.count });
      let changed = false;
      for (let i = frame.count - 1; i >= 0; i--) {
        const v = results.pop()!;
        nextItems[i] = v;
        if (v !== frame.orig.__vector__[i]) changed = true;
      }
      if (changed) {
        const vec = new AVector(nextItems, frame.orig.provenance, frame.orig.location);
        vec.evalElements = frame.orig.evalElements;
        if (frame.orig.lowerCtor !== undefined) vec.lowerCtor = frame.orig.lowerCtor;
        results.push(markMinted(vec, minted));
      } else {
        results.push(frame.orig);
      }
      continue;
    }

    if (frame.kind === "rebuild-dict") {
      const nextForms = Array.from<SchemeValue>({ length: frame.count });
      let changed = false;
      for (let i = frame.count - 1; i >= 0; i--) {
        const v = results.pop()!;
        nextForms[i] = v;
        if (v !== frame.orig.literalForms[i]) changed = true;
      }
      if (changed) {
        const dict = ADict.fromLiteralForms(nextForms, frame.orig.location);
        if (frame.orig.lowerCtor !== undefined) dict.lowerCtor = frame.orig.lowerCtor;
        results.push(markMinted(dict, minted));
      } else {
        results.push(frame.orig);
      }
      continue;
    }

    // rebuild-pair: children were pushed tail-last and popped LIFO so `results` holds cars[0..n-1], tail.
    const tail = results.pop()!;
    const cars = Array.from<SchemeValue>({ length: frame.count });
    let changed = frame.cells.length > 0 ? tail !== frame.cells[frame.cells.length - 1].cdr : false;
    for (let i = frame.count - 1; i >= 0; i--) {
      const c = results.pop()!;
      cars[i] = c;
      if (c !== frame.cells[i].car) changed = true;
    }
    if (changed) {
      let acc = tail;
      for (let i = frame.cells.length - 1; i >= 0; i--) {
        acc = carrySpan(consCell(ctx, cars[i], acc, minted), frame.cells[i], minted);
      }
      results.push(acc);
    } else {
      results.push(frame.orig);
    }
  }

  return results[0]!;
}
