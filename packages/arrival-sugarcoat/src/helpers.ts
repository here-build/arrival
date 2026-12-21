import {
  normalizePolyglotScheme,
  parseSyntax,
  type Node,
} from "@here.build/arrival-syntax";

// ── reader errors & options ───────────────────────────────────────────────────

export class SugarcoatSyntaxError extends SyntaxError {
  constructor(message: string) {
    super(message);
    this.name = "SugarcoatSyntaxError";
  }
}

/** R7RS portable depth limit for `c[ad]+r` accessor fusion. */
export const R7RS_ACCESSOR_DEPTH = 4;

/** Reader knobs. `accessorDepth` caps pair-accessor subscript fusion (see
 *  R7RS_ACCESSOR_DEPTH); omit for the portable default, `Infinity` for unbounded. */
export interface ReadOpts {
  accessorDepth?: number;
}

/** Split into top-level forms (blank-line separated), keeping each form's absolute
 *  start offset in `text` — so spans computed within a form map back to the buffer.
 *  Used by lenient consumers (param hints) to read forms one-at-a-time and skip an
 *  unparseable one rather than losing the whole file. */
export function splitFormsWithBase(text: string): { text: string; base: number }[] {
  const out: { text: string; base: number }[] = [];
  const sep = /\n[ \t]*\n+/g;
  let last = 0;
  for (let m = sep.exec(text); m; m = sep.exec(text)) {
    out.push({ text: text.slice(last, m.index), base: last });
    last = m.index + m[0].length;
  }
  out.push({ text: text.slice(last), base: last });
  return out;
}

/** Byte spans of the top-level forms in Scheme source, derived from `@here.build/arrival-syntax`.
 *  `parseSyntax` skips inter-form whitespace, `;` / `#|...|#` comments, and `#;` datum comments
 *  identically to `parseSexprs`, keeping `#;` and surrounding formatting intact on splice. */
export function topFormSpans(src: string): Array<{ start: number; end: number }> {
  const { forms } = parseSyntax(src, { tolerant: true });
  return forms.filter((f) => f.span != null).map((f) => ({ start: f.span![0], end: f.span![1] }));
}

// ── renderer options ──────────────────────────────────────────────────────────

export interface SugarcoatOpts {
  width: number;
  neoteric: boolean;
  curly: boolean;
  /** Heads whose args are key→value pairs: `dict` + every name bound to a
   *  `(require "….prompt")` callable. */
  kwargHeads: Set<string>;
  /** Glyph vocabulary: `"ascii"` (default) or `"math"` (Agda-style Unicode skin). */
  skin: "ascii" | "math";
  /** Render empty-list literal `'()` as `nil` when unshadowed. */
  nilGlyph: boolean;
  /** Modernize string assembly (`string-append` → `@{…}`, drop redundant coercions). */
  strTolerant: boolean;
}

export const DEFAULT_OPTS: SugarcoatOpts = {
  width: 120,
  neoteric: false,
  curly: true,
  kwargHeads: new Set(["dict"]),
  skin: "ascii",
  nilGlyph: false,
  strTolerant: true,
};

// ── span alignment types ──────────────────────────────────────────────────────

/** One paired node: the same datum's span in both projections. `exact` means
 *  both sides are the SAME atom text (so positions translate offset-precise);
 *  inexact pairs (lists, glyph-swapped atoms) translate by containment only. */
export interface SugarcoatSpanPair {
  sugarcoatStart: number;
  sugarcoatEnd: number;
  schemeStart: number;
  schemeEnd: number;
  exact: boolean;
}

export interface SugarcoatAlignment {
  /** Canonical Scheme reprint of the sugarcoat buffer. */
  scheme: string;
  pairs: SugarcoatSpanPair[];
  /** Sugarcoat position → Scheme position, through EXACT atom pairs only. */
  toScheme(sugarcoatPos: number): number | null;
  /** Scheme span → sugarcoat span. Offset-exact within an exact atom; otherwise
   *  the innermost containing pair's whole sugarcoat span; null when uncovered. */
  toSugarcoat(schemeStart: number, schemeLength: number): { start: number; length: number } | null;
}

// ── pair-accessor decomposition ───────────────────────────────────────────────

export type PairStep = { pull: number } | { drop: number };

/** Decompose a `c[ad]+r` accessor word into its PULL/DROP chain in OPERAND order
 *  (step 0 applies to the operand first). null if `head` is not an accessor. */
export function decodeAccessor(head: string): PairStep[] | null {
  const m = /^c([ad]+)r$/.exec(head);
  if (!m) return null;
  const letters = m[1]!;
  const steps: PairStep[] = [];
  let d = 0;
  for (let i = letters.length - 1; i >= 0; i--) {
    if (letters[i] === "d") {
      d++;
    } else {
      steps.push({ pull: d });
      d = 0;
    }
  }
  if (d > 0) steps.push({ drop: d });
  return steps;
}

/** Inverse of decodeAccessor: a PULL/DROP chain → the `c[ad]+r` word. */
export function encodeAccessor(steps: PairStep[]): string {
  const letters = [...steps]
    .reverse()
    .map((s) => ("pull" in s ? `a${"d".repeat(s.pull)}` : "d".repeat(s.drop)))
    .join("");
  return `c${letters}r`;
}

/** Cost of a step in accessor-word letters: pull k = `dᵏa` (k+1), drop k = `dᵏ`. */
export const accessorStepLetters = (s: PairStep): number => ("pull" in s ? s.pull + 1 : s.drop);

// ── AST helpers ───────────────────────────────────────────────────────────────

/** Lower arrival polyglot supersets + sugar free `[]`/`{}` to Scheme R7RS-shaped nodes.
 *  Delegates to shared `normalizePolyglotScheme` in `@here.build/arrival-syntax`. */
export function normalizePolyglot(forms: Node[]): Node[] {
  return normalizePolyglotScheme(forms, { allowCurlyInfix: true, lowerContainersInQuote: true });
}

const isAtom = (n: Node | undefined): n is { atom: string; str?: boolean } => n != null && "atom" in n;

/** Structural equality on parsed trees (atom text + string-ness; list shape). */
export function nodeEq(a: Node, b: Node): boolean {
  if (isAtom(a) && isAtom(b)) return a.atom === b.atom && !!a.str === !!b.str;
  if (!isAtom(a) && !isAtom(b)) return a.list.length === b.list.length && a.list.every((x, i) => nodeEq(x, b.list[i]!));
  return false;
}
