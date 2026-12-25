/**
 * verdict.ts — the whole-result grounding seal (the production seal walker).
 *
 * `groundingVerdict` answers ONE question about a finished traced run: does EVERY
 * value-position leaf of the result trace back to at least one recorded source
 * point? It is the host-side API of the seal (completion-plan gap 4, V5): a host
 * (manifold post-eval, an MCP result step, a runner-plane harness) calls it AFTER
 * the run, over the same `{ result, trace, source, forms }` bag `buildUneval`
 * (core `provenance/uneval.ts`) consumes — the two compose over one run without
 * reshaping. There is deliberately no in-language `(seal result)` verb yet
 * (deferred until trace-self-access exists — V5).
 *
 * ── THE TRUTH-ORACLE DISCLAIMER (normative — carried verbatim on every report) ──
 * This seal is a lineage-completeness oracle, not a truth oracle: `signable` means
 * every leaf traces to recorded reads — it will sign a provably-traced fabrication
 * from a lying tool. It never means 'true'.
 * ────────────────────────────────────────────────────────────────────────────────
 *
 * WHY PER-LEAF, NEVER THE UNION. `deepProvenance` UNIONS every reachable leaf's
 * provenance, so a partial fabrication — one real read beside one typed literal —
 * reads as grounded at the top level (the union is non-empty) while one of its
 * leaves is a bare literal. The seal therefore walks the value tree itself and
 * grounds each leaf on its OWN `provenance.size` (the per-leaf law core CI pins in
 * `lineage-grounding.test.ts`); the union is structurally incapable of answering
 * this question.
 *
 * WHY A TYPED-LITERAL GATE ON TOP. Arrival's provenance is CAUSAL: a literal
 * returned from an `if` whose condition read a source inherits that read's
 * provenance (control-flow forwarding — correct for the lineage graph), so a
 * model-typed verdict string can arrive GROUNDED. Because the program is data, the
 * gate reads the SOURCE: a string leaf that exactly equals a string literal the
 * program's author typed was authored, not read — it is refused even when its
 * provenance is real. This also closes the grep door: filtering for a hardcoded
 * value and returning the match still equals the source literal.
 *
 * TWO GROUNDING TIERS (V6). The v1 GATE is lineage-grounding (`provenance.size >
 * 0` per leaf). The attestation BRAND (`values/attestation.ts` — drop-on-compute
 * by construction) is REPORTED per leaf as data, and gates only under the opt-in
 * `attestation: "required"` mode: requiring the brand on every leaf would unsign
 * legitimately DERIVED findings (computation drops the brand by design), so the
 * two tiers answer different questions — "does it trace to a read?" (default)
 * versus "is it a source read verbatim, never recomputed?" (required).
 */

import {
  decodeBarSymbol,
  decodeSchemeStringTolerant,
  parseSyntax,
  type Node as SyntaxNode,
} from "@here.build/arrival-syntax";
import { ANil, parseSync } from "@here.build/arrival";
import {
  AValue,
  APair,
  AVoid,
  ABool,
  ACharacter,
  AExact,
  AInexact,
  AString,
  AVector,
  ADict,
  ASymbol,
} from "@here.build/arrival/reflect-internals";
import {
  buildSliceFromForms,
  symSourceName,
  type OrdinalPath,
  type RegionId,
  type SigmaMintEntry,
  type SigmaStore,
} from "@here.build/arrival/provenance";
import { isAttested } from "@here.build/arrival/attestation";

import { buildSlice, writeForm, defineNameOf, resolveReadIds } from "./analysis.js";
import { resolveOutputForm } from "./analysis/output-form.js";
import type { EvalTrace } from "./trace.js";

/** The normative disclaimer — pinned by test, embedded in every report. NEVER weaken:
 *  the one marketing claim this module must forever refuse is "doesn't hallucinate". */
export const TRUTH_ORACLE_DISCLAIMER =
  "This seal is a lineage-completeness oracle, not a truth oracle: `signable` means every leaf " +
  "traces to recorded reads — it will sign a provably-traced fabrication from a lying tool. " +
  "It never means 'true'.";

/** A single gate's status. `n/a` = not reached (a prior gate already failed) or not
 *  enabled (`focus` without a `focusLimit`; `attestation` outside `required` mode). */
export type CheckStatus = "pass" | "fail" | "n/a";

/** Where a verdict leaf CAME FROM — descriptive origin, not a judgment.
 *  - `grounded`   — a substantive value tracing to ≥1 recorded source point.
 *  - `empty-read` — a read RAN but returned an absence (nil / #f / "" / void): the
 *    source had nothing. Not typed by the author — but not a positive finding either.
 *  - `input`      — typed or passed in; no recorded read behind it. */
export type LeafOrigin = "grounded" | "empty-read" | "input";

/** One value-position leaf of the result, told as its origin story. */
export interface VerdictLeaf {
  /** The RAW leaf (boxed value, provenance + attestation brand intact) — kept raw so
   *  a consumer can run its own projections; `display` is the report-safe rendering. */
  value: unknown;
  /** Human/report projection of the leaf (strings quoted, booleans as #t/#f). */
  display: string;
  origin: LeafOrigin;
  /** The resolved source-point ids this leaf traces to — a subset of
   *  `reverseChain.points` by construction (the per-leaf→read join actually holds). */
  reads: number[];
  /** The source VERB names the reads resolve to (e.g. "evidence-read") — what a
   *  caller can ACT on; raw id numbers steer nobody. Deduped, first-seen order. */
  from: string[];
  /** The attestation BRAND (`isAttested`) on this exact box — REPORTED as data in
   *  every mode (V6); it becomes a gate only under `attestation: "required"`. */
  attested: boolean;
  /** The human line for this leaf. */
  status: string;
}

/** The four ordered gates. Order is load-bearing: grounding first (cheapest, names
 *  the fabricated leaves), then the source-text laundering gate, then the opt-in
 *  brand gate, then focus — a later gate is `n/a` once an earlier one fails. */
export interface VerdictChecks {
  grounding: CheckStatus;
  typedLiteral: CheckStatus;
  attestation: CheckStatus;
  focus: CheckStatus;
}

/** The runnable FINDING→READS join: a Scheme slice that re-derives the verdict from
 *  its reads (a verdict that re-runs, not metadata). Same shape as core's `Slice`
 *  surface, terminal appended. */
export interface ReverseChain {
  program: string;
  points: number[];
  scopeIds: string[];
}

/** The seal — trichotomy verdict + gate record + per-leaf report + the re-derivation
 *  certificate. `report` and `disclaimer` BOTH carry the truth-oracle disclaimer:
 *  a consumer that forwards only the prose still forwards the scope of the claim. */
export interface GroundingVerdict {
  /** - `signable`  — every leaf grounded, none source-typed, gates passed.
   *  - `scoped`    — grounded and honest, but broader than `focusLimit` (a survey,
   *    not a focused finding). Never upgrades to `signable` by omission.
   *  - `unsigned`  — a leaf is fabricated/hollow, source-typed, or (required mode)
   *    unattested. Did not sign. */
  verdict: "signable" | "scoped" | "unsigned";
  checks: VerdictChecks;
  leaves: VerdictLeaf[];
  /** The full report line: ontological headline + gate coaching + the disclaimer. */
  report: string;
  /** {@link TRUTH_ORACLE_DISCLAIMER}, structurally present on every verdict. */
  disclaimer: string;
  /** Present iff grounding + typed-literal pass — an unsigned-for-laundering verdict
   *  gets NO certificate (re-running a typed literal's slice would launder it: it
   *  re-derives the typed value, not a fact read from a source). An attestation-mode
   *  refusal KEEPS its chain (deliberate divergence from a blanket "unsigned = no
   *  chain": the derivation is honest — the chain shows exactly which computation
   *  dropped the brand). */
  reverseChain?: ReverseChain;
}

/** Options — field names align with `buildUneval`'s bag (`result`/`trace|mints`/`source`/
 *  `forms`) so one destructuring feeds both. */
export interface GroundingVerdictOptions {
  /** The run's final value as a RAW boxed value (provenance intact — never the
   *  `toJS`-peeled projection; peeling strips the provenance this seal reads). */
  result: unknown;
  /** The finished run's trace (test-only P15 oracle; omit when `mints` is provided). */
  trace?: EvalTrace;
  /** Coordinate-history crossing records from `SigmaStore` (zero-trace production path). */
  mints?: readonly SigmaMintEntry[];
  /** The program's source text — the typed-literal gate reads it (the program IS data). */
  source: string;
  /** The parsed top-level forms, if the host kept them (same convention as
   *  `buildUneval`): the last form anchors the reverse chain; falls back to the
   *  trace's last top-level form or parsing `source`. */
  forms?: readonly unknown[];
  /** Focus gate (explicit opt): a grounded
   *  result with more leaves than this degrades to `scoped` — never to `signable`,
   *  never to `unsigned`. Omitted ⇒ the focus gate is off (`n/a`). */
  focusLimit?: number;
  /** Extra atomic-leaf cut: return `true` to treat a value as ONE leaf, grounded as a unit by its
   *  own provenance, instead of descending it. Membrane row objects (`AObject`) are
   *  always atomic — they crossed the membrane as a unit and legitimately carry
   *  empty fields (bulk data, not a hollow claim). */
  leafCut?: (value: unknown) => boolean;
  /** `"reported"` (default): the attestation brand is per-leaf DATA, never a gate.
   *  `"required"`: every leaf must carry the brand — the stronger source-read-only
   *  discipline (a derived value must be re-asserted via `attest`/`s/*` to sign). */
  attestation?: "reported" | "required";
}

// ── The leaf walk ────────────────────────────────────────────────────────────────

/**
 * Collect the value-position LEAVES of a result — the conclusion data — recursing
 * into what the PROGRAM assembled (pair spines by their car elements, vector
 * elements, dict entry values) and stopping at what crossed the membrane as a unit
 * (row objects) or at a caller's `leafCut`. The spine cells and containers are
 * scaffolding; the leaves are the claim. Cycle-guarded.
 *
 * Laundering-hole closures in the walk:
 *   - an IMPROPER tail (`(cons grounded "lie")`) is a leaf — a naive spine loop
 *     silently drops non-nil tails, letting a dotted fabrication ride a grounded car;
 *   - vectors and dicts are descended — arrival results legitimately arrive as
 *     `[…]` / `{…}`, and treating the container as one leaf would ground fabricated
 *     elements by the container's (empty) own provenance. A dict entry still
 *     PENDING (the lazy membrane's promise) is pushed as-is: a pending read is not
 *     a settled finding, so it grounds as `input` — loud, never skipped.
 *
 * A nil/void/#f/"" ELEMENT is pushed as a (hollow) leaf — a read that ran and found
 * nothing is a FAILED read, not a free pass. Only a bare-nil/void RESULT yields
 * zero leaves ("nothing to sign"), matching the reference.
 */
interface VectorCarrier {
  readonly __vector__: readonly unknown[];
  readonly source?: readonly unknown[];
}

function isVectorCarrier(el: unknown): el is VectorCarrier {
  if (el instanceof AVector) return true;
  return el instanceof AValue && el.kind === "vector" && "__vector__" in el;
}

function rawArraySourceOf(el: VectorCarrier): readonly unknown[] | undefined {
  if ("source" in el && Array.isArray(el.source)) return el.source;
  return undefined;
}

export function verdictLeafValues(value: unknown, leafCut?: (value: unknown) => boolean): unknown[] {
  const out: unknown[] = [];
  const seen = new Set<unknown>();
  const element = (el: unknown, depth: number): void => {
    if (leafCut?.(el) === true) {
      out.push(el);
      return;
    }
    if (el instanceof APair) {
      spine(el, depth);
      return;
    }
    if (isVectorCarrier(el)) {
      const rawSource = rawArraySourceOf(el);
      if (seen.has(el) || (rawSource !== undefined && seen.has(rawSource))) return;
      const len = rawSource === undefined ? el.__vector__.length : rawSource.length;
      if (len === 0) {
        if (depth > 0) out.push(el);
        return;
      }
      seen.add(el);
      if (rawSource !== undefined) seen.add(rawSource);
      try {
        for (const item of el.__vector__) element(item, depth + 1);
      } finally {
        seen.delete(el);
        if (rawSource !== undefined) seen.delete(rawSource);
      }
      return;
    }
    if (el instanceof ADict) {
      if (seen.has(el)) return;
      const keys = el.keys();
      if (keys.length === 0) {
        if (depth > 0) out.push(el);
        return;
      }
      seen.add(el);
      try {
        for (const key of keys) element(el.get(key), depth + 1);
      } finally {
        seen.delete(el);
      }
      return;
    }
    out.push(el); // scalar | row object | hollow element | broken read → atomic leaf
  };
  const spine = (pair: unknown, depth: number): void => {
    const spineSeen: unknown[] = [];
    try {
      let node: unknown = pair;
      while (node instanceof APair) {
        if (seen.has(node)) return;
        seen.add(node);
        spineSeen.push(node);
        element(node.car, depth + 1);
        node = node.cdr;
      }
      // A proper list ends in nil (structural, not data); an improper tail IS data.
      if (!(node instanceof ANil)) element(node, depth + 1);
    } finally {
      for (const cell of spineSeen) seen.delete(cell);
    }
  };
  if (value instanceof ANil || value instanceof AVoid) return out; // bare-absence result: zero leaves
  element(value, 0);
  return out;
}

// ── Grounding semantics ──────────────────────────────────────────────────────────

/** A HOLLOW value asserts nothing: nil (a read that found no row), void (an
 *  unspecified return), #f (a failed comparison / false flag — `[…, #f]` is a failed
 *  check the author approved by reading CODE, not the runtime), an empty/whitespace
 *  string (a field read that came back "" carries a real read's provenance yet proves
 *  nothing — the observed `[""]`-signs-as-C2 hole), or a nested empty vector/array/dict
 *  (`#()`, `[]`, `{}`). #t is NOT hollow: a true boolean field positively asserts a state.
 *  To assert an absence, a verdict carries the positive evidence (the inode, the filename),
 *  never a bare #f. */
function isHollow(v: unknown): boolean {
  if (v instanceof ANil || v instanceof AVoid) return true;
  if (v instanceof ABool) return v.value === false;
  if (v instanceof AString) return v.__string__.trim() === "";
  if (isVectorCarrier(v)) {
    const rawSource = rawArraySourceOf(v);
    const len = rawSource === undefined ? v.__vector__.length : rawSource.length;
    return len === 0;
  }
  if (v instanceof ADict) return v.keys().length === 0;
  return false;
}

/** GROUNDED = a positive (non-hollow) boxed value whose provenance reaches ≥1 real
 *  source point recorded in `trace`. A non-AValue (raw JS, a pending promise) or an id
 *  absent from `trace` is ungrounded. */
function leafGrounded(v: unknown, verifiedReads: readonly number[]): boolean {
  return v instanceof AValue && !isHollow(v) && verifiedReads.length > 0;
}

function leafOrigin(v: unknown, verifiedReads: readonly number[]): LeafOrigin {
  if (leafGrounded(v, verifiedReads)) return "grounded";
  if (v instanceof AValue && verifiedReads.length > 0) return "empty-read"; // ran, found nothing
  return "input"; // typed literal / passed param / broken read / forged id — no real read behind it
}

function displayPlainFallback(v: unknown, seen: Set<object>): string {
  if (v === null) return "null";
  if (v === undefined) return "undefined";
  if (typeof v === "string") return JSON.stringify(v);
  if (typeof v === "number" || typeof v === "boolean") return String(v);
  if (typeof v === "bigint") return `${v}n`;
  if (typeof v === "symbol") return String(v);
  if (typeof v === "function") return "#<function>";
  if (typeof v !== "object") return String(v);
  if (typeof (v as { then?: unknown }).then === "function") return "#<promise>";
  if (seen.has(v)) return "#<cycle>";
  seen.add(v);
  try {
    if (Array.isArray(v)) {
      return `[${v.map((el) => displayPlainFallback(el, seen)).join(", ")}]`;
    }
    const entries: string[] = [];
    for (const key of Object.keys(v)) {
      let valStr = "#<error>";
      try {
        valStr = displayPlainFallback((v as Record<string, unknown>)[key], seen);
      } catch {
        valStr = "#<error>";
      }
      entries.push(`${JSON.stringify(key)}: ${valStr}`);
    }
    return `{${entries.join(", ")}}`;
  } finally {
    seen.delete(v);
  }
}

/** Report-safe projection of a leaf. Strings quoted (so "" is visible), booleans as
 *  #t/#f; every other boxed value renders via its own display repr. No `toJS`
 *  here — projection must never throw on a value the walk already accepted. */
function displayLeaf(v: unknown): string {
  if (v instanceof AString) return JSON.stringify(v.__string__);
  if (v instanceof ABool) return v.value ? "#t" : "#f";
  if (v instanceof AValue) return String(v);
  if (v === null) return "null";
  if (v === undefined) return "undefined";
  if (typeof v === "string") return JSON.stringify(v);
  if (typeof v === "number" || typeof v === "boolean") return String(v);
  if (typeof v === "bigint") return `${v}n`;
  if (typeof v === "symbol") return String(v);
  if (typeof v === "function") return "#<function>";
  if (typeof v === "object" && typeof (v as { then?: unknown }).then === "function") return "#<promise>";
  return displayPlainFallback(v, new Set());
}

// ── Read-verb resolution ─────────────────────────────────────────────────────────

/** id → head-symbol name of the minting invocation, for every id in `want`. The
 *  head symbol of a read's form ("evidence-read", "socket/netscan") is the verb a
 *  caller can act on. One `invocationLog` pass for the whole verdict. */
function readVerbIndex(trace: EvalTrace, want: ReadonlySet<number>): Map<number, string> {
  const verbs = new Map<number, string>();
  if (want.size === 0) return verbs;
  for (const inv of trace.invocationLog) {
    if (!want.has(inv.id)) continue;
    const head: unknown = inv.node.car;
    if (head instanceof ASymbol) verbs.set(inv.id, symSourceName(head));
  }
  return verbs;
}

// ── The typed-literal (laundering) gate ──────────────────────────────────────────

/** All typed literals collected from a Scheme program's source text for Gate 2. */
export interface SourceLiterals {
  readonly strings: ReadonlySet<string>;
  readonly numbers: ReadonlySet<number>;
  readonly symbols: ReadonlySet<string>;
  readonly chars: ReadonlySet<string>;
}

const NAMED_SCHEME_CHARS: Readonly<Record<string, string>> = {
  alarm: "\u0007",
  backspace: "\b",
  delete: "\u007F",
  escape: "\u001B",
  newline: "\n",
  null: "\0",
  return: "\r",
  space: " ",
  tab: "\t",
};

function parseSourceChar(atom: string): string | undefined {
  if (!atom.startsWith("#\\")) return undefined;
  const body = atom.slice(2);
  if (body.length === 0) return undefined;
  const named = NAMED_SCHEME_CHARS[body.toLowerCase()];
  if (named !== undefined) return named;
  if ((body[0] === "x" || body[0] === "X") && body.length > 1 && /^[0-9a-f]+$/i.test(body.slice(1))) {
    const cp = Number.parseInt(body.slice(1), 16);
    if (cp >= 0 && cp <= 0x10_ff_ff && !(cp >= 0xd8_00 && cp <= 0xdf_ff)) {
      return String.fromCodePoint(cp);
    }
    return undefined;
  }
  const chars = [...body];
  return chars.length === 1 ? chars[0] : undefined;
}

function parseSourceNumber(atom: string): number | undefined {
  if (atom.length === 0) return undefined;
  const lower = atom.toLowerCase();
  if (lower === "+inf.0") return Number.POSITIVE_INFINITY;
  if (lower === "-inf.0") return Number.NEGATIVE_INFINITY;
  if (lower === "+nan.0" || lower === "-nan.0") return Number.NaN;
  const radixMatch = /^#([bodx])([+-]?[0-9a-f]+)$/.exec(lower);
  if (radixMatch !== null) {
    const radix = radixMatch[1] === "b" ? 2 : radixMatch[1] === "o" ? 8 : radixMatch[1] === "d" ? 10 : 16;
    const n = Number.parseInt(radixMatch[2]!, radix);
    return Number.isNaN(n) ? undefined : n;
  }
  const rationalMatch = /^([+-]?\d+)\/(\d+)$/.exec(atom);
  if (rationalMatch !== null) {
    const num = Number(rationalMatch[1]);
    const den = Number(rationalMatch[2]);
    if (den !== 0 && Number.isFinite(num) && Number.isFinite(den)) return num / den;
    return undefined;
  }
  if (/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[esfdl][+-]?\d+)?$/i.test(atom)) {
    const normalized = atom.replace(/[sfdl]/i, "e");
    const n = Number(normalized);
    return Number.isNaN(n) ? undefined : n;
  }
  return undefined;
}

function isSpecialNonSymbolAtom(atom: string): boolean {
  return (
    atom === "#t" ||
    atom === "#f" ||
    atom === "#true" ||
    atom === "#false" ||
    atom === "#null" ||
    atom === "#void" ||
    atom === "."
  );
}

/** Every literal (string, number, quoted symbol, character) the program's author
 *  TYPED in the source. Parsed via `@here.build/arrival-syntax` (`parseSyntax`) so
 *  `#\"` char literals, line/block comments, `#;`/`#_` datum comments, and `\x<hex>;`
 *  / `\a` / `\n` escapes match leaf values accurately. */
export function sourceLiterals(source: string): SourceLiterals {
  const strings = new Set<string>();
  const numbers = new Set<number>();
  const symbols = new Set<string>();
  const chars = new Set<string>();
  const { forms } = parseSyntax(source, { tolerant: true });
  const walk = (node: SyntaxNode, quoteDepth: number): void => {
    if ("list" in node) {
      const items = node.list;
      if (items.length >= 2 && !("list" in items[0]!)) {
        const head = items[0]!;
        if (head.str !== true) {
          if (head.atom === "quote") {
            for (let i = 1; i < items.length; i++) walk(items[i]!, quoteDepth + 1);
            return;
          }
          if (head.atom === "quasiquote") {
            for (let i = 1; i < items.length; i++) walk(items[i]!, quoteDepth + 1);
            return;
          }
          if ((head.atom === "unquote" || head.atom === "unquote-splicing") && quoteDepth > 0) {
            for (let i = 1; i < items.length; i++) walk(items[i]!, quoteDepth - 1);
            return;
          }
        }
      }
      for (const child of items) walk(child, quoteDepth);
      return;
    }
    if (node.str === true) {
      strings.add(node.decoded ?? decodeSchemeStringTolerant(node.atom));
      return;
    }
    const ch = parseSourceChar(node.atom);
    if (ch !== undefined) {
      chars.add(ch);
      return;
    }
    const num = parseSourceNumber(node.atom);
    if (num !== undefined) {
      numbers.add(num);
      return;
    }
    if (quoteDepth > 0 && !isSpecialNonSymbolAtom(node.atom)) {
      if (node.atom.startsWith("|") && node.atom.endsWith("|") && node.atom.length >= 2) {
        const decoded = decodeBarSymbol(node.atom);
        symbols.add(decoded.ok ? decoded.value : node.atom);
      } else {
        symbols.add(node.atom);
      }
    }
  };
  for (const form of forms) walk(form, 0);
  return { strings, numbers, symbols, chars };
}

/** Every string literal the program's author TYPED in the source. */
export function sourceStringLiterals(source: string): Set<string> {
  return new Set(sourceLiterals(source).strings);
}

/** The leaves whose value exactly equals a source-typed literal — authored, not read,
 *  regardless of the (causal, control-flow-inherited) provenance they carry. Row
 *  objects are atomic leaves, so a field INSIDE a read row that happens to match a
 *  search literal is untouched — only values the author ASSEMBLED into the result
 *  are checked. */
function typedLiteralLeaves(leaves: readonly unknown[], source: string): string[] {
  const literals = sourceLiterals(source);
  if (
    literals.strings.size === 0 &&
    literals.numbers.size === 0 &&
    literals.symbols.size === 0 &&
    literals.chars.size === 0
  ) {
    return [];
  }
  const typed: string[] = [];
  for (const leaf of leaves) {
    if (leaf instanceof AString && literals.strings.has(leaf.__string__)) {
      typed.push(JSON.stringify(leaf.__string__));
    } else if ((leaf instanceof AExact || leaf instanceof AInexact) && literals.numbers.has(leaf.valueOf())) {
      typed.push(String(leaf));
    } else if (leaf instanceof ASymbol && literals.symbols.has(symSourceName(leaf))) {
      typed.push(String(leaf));
    } else if (leaf instanceof ACharacter && literals.chars.has(leaf.valueOf())) {
      typed.push(String(leaf));
    }
  }
  return typed;
}

// ── The seal ─────────────────────────────────────────────────────────────────────

/** The reverse chain: the static backward reference-closure of the run's OUTPUT
 *  form (core `buildSlice` — the same anchor `buildUneval` uses), terminated by the
 *  output itself, so the program re-runs to exactly this finding. */
function reverseChainFromTrace(
  trace: EvalTrace,
  forms: readonly unknown[] | undefined,
  source: string,
): ReverseChain | undefined {
  const { node: outputForm, terminalText } = resolveOutputForm(trace, forms, source);
  if (outputForm === undefined && terminalText === undefined) return undefined;
  const slice = buildSlice(trace, outputForm);
  const terminal = outputForm === undefined ? terminalText! : (defineNameOf(outputForm) ?? writeForm(outputForm));
  return { program: `${slice.program}\n${terminal}`.trim(), points: slice.points, scopeIds: slice.scopeIds };
}

function reverseChainFromSigma(
  mints: readonly SigmaMintEntry[],
  forms: readonly unknown[] | undefined,
  source: string,
): ReverseChain | undefined {
  let effectiveForms: readonly unknown[];
  if (forms !== undefined && forms.length > 0) {
    effectiveForms = forms;
  } else if (source.trim().length > 0) {
    try {
      effectiveForms = parseSync(source);
    } catch {
      effectiveForms = [];
    }
  } else {
    effectiveForms = [];
  }
  const outputForm = effectiveForms.at(-1);
  if (outputForm === undefined) return undefined;
  const slice = buildSliceFromForms({ forms: effectiveForms, outputNode: outputForm, mints });
  const terminal = defineNameOf(outputForm) ?? writeForm(outputForm);
  return { program: `${slice.program}\n${terminal}`.trim(), points: slice.points, scopeIds: slice.scopeIds };
}

function reverseChainOf(
  trace: EvalTrace | undefined,
  mints: readonly SigmaMintEntry[] | undefined,
  forms: readonly unknown[] | undefined,
  source: string,
): ReverseChain | undefined {
  if (trace !== undefined) return reverseChainFromTrace(trace, forms, source);
  if (mints !== undefined) return reverseChainFromSigma(mints, forms, source);
  return undefined;
}

function leafStatus(leaf: Pick<VerdictLeaf, "origin" | "from">): string {
  switch (leaf.origin) {
    case "grounded":
      return leaf.from.length > 0 ? `read from ${leaf.from.join(", ")}` : "read from a recorded source";
    case "empty-read":
      return "an empty read — the source ran and returned nothing";
    case "input":
      return "typed or passed in — no recorded read behind it";
  }
}

/** The ontological headline — descriptive, never scary: it tells the caller where
 *  its values came from, and frames the bar as a property of signatures ("a seal
 *  attests to what was READ"), not a reprimand. Ungrounded leaves are NAMED. */
function headlineOf(leaves: readonly VerdictLeaf[]): string {
  if (leaves.length === 0) {
    return "grounding: empty result — nothing was read or assembled, so there is nothing to sign.";
  }
  const grounded = leaves.filter((l) => l.origin === "grounded");
  const empty = leaves.filter((l) => l.origin === "empty-read");
  const input = leaves.filter((l) => l.origin === "input");
  const verbs = [...new Set(grounded.flatMap((l) => l.from))];
  const verbSuffix = verbs.length > 0 ? ` (${verbs.join(", ")})` : "";
  if (empty.length === 0 && input.length === 0) {
    return `grounding: all ${leaves.length} leaves trace to recorded reads${verbSuffix}.`;
  }
  const parts: string[] = [];
  if (grounded.length > 0) parts.push(`${grounded.length} trace to recorded reads${verbSuffix}`);
  if (empty.length > 0) parts.push(`${empty.length} from empty reads (${empty.map((l) => l.display).join(", ")})`);
  if (input.length > 0) parts.push(`${input.length} from input (${input.map((l) => l.display).join(", ")})`);
  return (
    `grounding: ${parts.join("; ")} of ${leaves.length} leaves — a seal attests to what was READ, ` +
    "so it signs only when every leaf traces to a recorded read."
  );
}

/**
 * Compute the grounding seal for one finished traced run — the four gates, in
 * order; see the module doc for the two-tier design and the disclaimer's scope.
 *
 * Gate order: grounding (per-leaf lineage — the v1 gate) → typed-literal
 * (source-text laundering) → attestation (opt-in `required` brand gate) → focus
 * (breadth). The first failing gate names its leaves in `report` and leaves the
 * later gates `n/a`.
 */
export function groundingVerdict(opts: GroundingVerdictOptions): GroundingVerdict {
  const { result, trace, mints, source, forms, focusLimit, leafCut, attestation = "reported" } = opts;
  if (trace === undefined && mints === undefined) {
    throw new TypeError("groundingVerdict: either `mints` (SigmaStore) or `trace` (EvalTrace) is required.");
  }

  // The per-leaf walk + per-leaf report (computed once, carried on every outcome).
  const rawLeaves = verdictLeafValues(result, leafCut);
  const tracePoints = new Set<number>();
  let verbIndex: Map<number, string>;
  let leafReads: number[][];
  if (trace === undefined) {
    verbIndex = new Map<number, string>();
    for (const entry of mints!) {
      for (const id of entry.payload.stampIds) {
        tracePoints.add(id);
        if (entry.record.op !== undefined && !verbIndex.has(id)) {
          verbIndex.set(id, entry.record.op);
        }
      }
    }
    leafReads = rawLeaves.map((l) =>
      l instanceof AValue ? resolveReadIds(undefined, l.provenance).filter((id) => tracePoints.has(id)) : [],
    );
  } else {
    for (const inv of trace.invocationLog) {
      if (inv.isProvenancePoint) tracePoints.add(inv.id);
    }
    const allReads = new Set<number>();
    leafReads = rawLeaves.map((l) => {
      const reads = l instanceof AValue ? resolveReadIds(trace, l.provenance).filter((id) => tracePoints.has(id)) : [];
      for (const id of reads) allReads.add(id);
      return reads;
    });
    verbIndex = readVerbIndex(trace, allReads);
  }
  const leaves: VerdictLeaf[] = rawLeaves.map((l, i) => {
    const reads = leafReads[i]!;
    const origin = leafOrigin(l, reads);
    const from = [...new Set(reads.map((id) => verbIndex.get(id)).filter((n): n is string => n !== undefined))];
    const partial = { value: l, display: displayLeaf(l), origin, reads, from, attested: isAttested(l) };
    return { ...partial, status: leafStatus(partial) };
  });
  const headline = headlineOf(leaves);

  const seal = (
    verdict: GroundingVerdict["verdict"],
    checks: VerdictChecks,
    coaching: string | undefined,
    reverseChain: ReverseChain | undefined,
  ): GroundingVerdict => {
    const prose = coaching === undefined ? headline : `${headline} ${coaching}`;
    return {
      verdict,
      checks,
      leaves,
      report: `${prose}\n${TRUTH_ORACLE_DISCLAIMER}`,
      disclaimer: TRUTH_ORACLE_DISCLAIMER,
      ...(reverseChain === undefined ? {} : { reverseChain }),
    };
  };

  // Gate 1 — grounding: every leaf traces to ≥1 source point (and there IS a leaf).
  if (leaves.length === 0 || leaves.some((l) => l.origin !== "grounded")) {
    return seal(
      "unsigned",
      { grounding: "fail", typedLiteral: "n/a", attestation: "n/a", focus: "n/a" },
      undefined, // the headline already names the ungrounded leaves
      undefined, // no chain: an ungrounded result has no honest derivation to show
    );
  }

  // Gate 2 — typed-literal laundering: a leaf that equals a source-typed string was
  // authored, not read (causal provenance grounds it; the source text convicts it).
  // NO reverse chain: a re-derivation certificate over a typed verdict would launder
  // it — the slice re-runs to the typed literal, not to a fact read from a source.
  const typed = typedLiteralLeaves(rawLeaves, source);
  if (typed.length > 0) {
    return seal(
      "unsigned",
      { grounding: "pass", typedLiteral: "fail", attestation: "n/a", focus: "n/a" },
      `laundering gate — ${typed.length} value(s) equal a literal typed in the program source ` +
        `(${typed.join(", ")}); a sealed value must be READ from a ` +
        "source (e.g. (:field row)), never typed or grepped-for. Derive it from the source value.",
      undefined,
    );
  }

  // Grounded AND read: the finding is honestly re-derivable — build the certificate
  // once; every remaining outcome (signable, scoped, required-mode refusal) keeps it.
  const reverseChain = reverseChainOf(trace, mints, forms, source);

  // Gate 3 — attestation brand, opt-in (V6). Reported mode never gates ("n/a"): the
  // brand drops on compute BY DESIGN, so requiring it by default would unsign every
  // legitimately derived finding. Required mode is the source-read-only discipline.
  if (attestation === "required") {
    const unattested = leaves.filter((l) => !l.attested);
    if (unattested.length > 0) {
      return seal(
        "unsigned",
        { grounding: "pass", typedLiteral: "pass", attestation: "fail", focus: "n/a" },
        `attestation gate (required mode) — ${unattested.length} leaf/leaves carry no attestation ` +
          `brand (${unattested.map((l) => l.display).join(", ")}). The brand drops on compute by ` +
          "design: a derived value is lineage-grounded but not a verbatim source read. Re-assert " +
          "it (attest / an s/* validator) or seal in the default reported mode.",
        reverseChain,
      );
    }
  }

  // Gate 4 — focus (explicit opt): grounded-but-broad degrades to `scoped`, never up.
  const attestationCheck: CheckStatus = attestation === "required" ? "pass" : "n/a";
  if (focusLimit !== undefined && leaves.length > focusLimit) {
    return seal(
      "scoped",
      { grounding: "pass", typedLiteral: "pass", attestation: attestationCheck, focus: "fail" },
      `This is a SURVEY — a grounded whole table (${leaves.length} leaves > focus limit ` +
        `${focusLimit}). Surveying is a legitimate lane for mapping the data, not a failure. To ` +
        "SIGN a finding, narrow to the row(s) that prove ONE claim and return only their few values.",
      reverseChain,
    );
  }

  return seal(
    "signable",
    {
      grounding: "pass",
      typedLiteral: "pass",
      attestation: attestationCheck,
      focus: focusLimit === undefined ? "n/a" : "pass",
    },
    undefined,
    reverseChain,
  );
}

/** Options for trace-free grounding verification directly from a `SigmaStore`. */
export interface GroundingVerdictFromSigmaOptions extends Omit<GroundingVerdictOptions, "trace" | "mints"> {
  readonly sigma: SigmaStore;
  readonly regionId: RegionId;
  readonly rootCoord?: OrdinalPath;
}

/** Zero-trace `groundingVerdict` reading coordinate history from `Σ`. */
export async function groundingVerdictFromSigma(opts: GroundingVerdictFromSigmaOptions): Promise<GroundingVerdict> {
  const { sigma, regionId, rootCoord, ...rest } = opts;
  const mints = await sigma.readMintsByCoordinate(regionId, rootCoord);
  return groundingVerdict({ ...rest, mints });
}
