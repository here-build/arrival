// Chibi harness v2 — manifest.ts (docs/test-suite-architecture.md F4).
//
// Builds an ordered `Manifest` of `Step`s from the raw r7rs-tests.scm corpus text, entirely at
// collection time (top-level await in the spec). Two passes:
//
//   1. `splitTopLevelForms` — a STRUCTURAL splitter (paren/bracket depth, strings, `;` line
//      comments, nested `#| … |#` block comments, `#\` char literals, `#;` datum comments). It
//      matches NO content patterns — the "find complex forms" job v1's `stripComplexForms`
//      did is replaced entirely by step 2 below (the reader is the detector, not a regex).
//   2. Per-form `readerParse` + head-symbol classification. A slice whose parse throws becomes
//      an `unreadable` step (carrying the reader's own door message) instead of aborting
//      anything. A parseable form is classified by its head symbol:
//        - `test-begin`/`test-end` → section markers (never executed; the manifest already
//          carries the nesting, so the runner doesn't need to interpret these at all).
//        - `import` → DROPPED. arrival has no scheme-level `import` special form (`require` is
//          the loader's door); the corpus's one occurrence
//          (line 3) would otherwise become a poisoned "setup" step. This is head-symbol
//          matched — the same mechanism as every other classification here — not a content
//          regex, so it stays within the "reader/structure, never content" discipline.
//        - a `test`/`test-assert`/`test-error`/`test-values`/`test-numeric-syntax` head → a
//          standalone `TestStep`.
//        - a `let`/`let*`/`letrec`/`letrec*`/`let-values`/`let*-values`/`let-syntax`/
//          `letrec-syntax`/`begin` head whose DIRECT body forms include at least one test-head
//          form → a `block` step (§3.1 "Block steps"): the corpus is genuinely stateful (a
//          `(let () (define count 0) …)` idiom), so these execute as ONE unit with k outcome
//          slots. (Broader than the harness design's literal "let/letrec" phrasing — the corpus
//          also nests single test forms under `let-syntax`/`letrec-syntax`/`begin`, e.g. lines
//          557-567 and 569-573; recognizing only bare `let` would silently drop those test rows
//          from the manifest, which is worse than the minor scope broadening.)
//        - anything else → a `setup` step (a `define`, a bare statement, …), executed for its
//          side effects but never itself a vitest row.
//
// `datumSymbols` is a plain recursive walk over the parsed datum (APair spine + AVector
// elements), collecting every `ASymbol.__name__` string it finds — this is what the
// registries (registries.ts) match on, replacing v1's substring matching over stringified
// names.

export type TestFormKind = "test" | "test-assert" | "test-error" | "test-values" | "test-numeric-syntax";

export interface TestStep {
  kind: "test";
  /** Corpus order, execution key. Unique across the whole manifest (setups + tests + blocks +
   *  unreadable share one sequence, so the cursor in runner.ts can advance monotonically
   *  across ALL of them, not just test steps). */
  index: number;
  /** Innermost enclosing section name ("6.2 Numbers"), or "(preamble)" before the first
   *  `test-begin`. */
  section: string;
  /** Full section nesting, outermost first (["R7RS", "6.13 Input and output", "Read syntax"]). */
  sectionPath: string[];
  formKind: TestFormKind;
  /** Exact source slice for a standalone test; for a block MEMBER, a reconstructed exact slice
   *  of just that member's own sub-form (see `blockMembers` below) — display/forensics only,
   *  never re-executed on its own (the owning block execs as one unit; see runner.ts). */
  text: string;
  /** r7rs-tests.scm line. For a block member this is the OWNING BLOCK's start line (an
   *  approximation — the structural splitter does not track per-child line offsets within an
   *  already-sliced block; acceptable since this field is forensics-only for members). */
  line: number;
  /** Display name: normalized (whitespace-collapsed) form text, ≤200 chars. */
  name: string;
  /** Every identifier referenced anywhere in this form's datum (recursive walk) — what the
   *  registries (registries.ts) match on. */
  symbols: ReadonlySet<string>;
  /** false for a standalone top-level test step; true for a step reachable only via a `block`
   *  step's `members` array. */
  nested: boolean;
  /** 0-based position within the owning block's `members` array. Present iff `nested`. */
  slot?: number;
}

export type Step =
  | { kind: "section-begin"; name: string; line: number }
  | { kind: "section-end"; line: number }
  | { kind: "setup"; index: number; section: string; sectionPath: string[]; text: string; line: number }
  | TestStep
  | {
      kind: "block";
      index: number;
      section: string;
      sectionPath: string[];
      text: string;
      line: number;
      members: TestStep[];
    }
  | {
      kind: "unreadable";
      index: number;
      section: string;
      sectionPath: string[];
      text: string;
      line: number;
      readerError: string;
    };

function skipStringLiteral(text: string, i: number): number {
  i++; // opening quote
  const len = text.length;
  while (i < len) {
    if (text[i] === "\\") {
      i += 2;
      continue;
    }
    if (text[i] === '"') {
      i++;
      break;
    }
    i++;
  }
  return i;
}

/** `|…|` pipe-quoted symbol literal (R7RS §7.1.1) — `\|`/`\\` are its only escapes (mirrors
 *  `ASymbol.toString`'s bar-quoting). WITHOUT this, a `"` inside one (e.g. the corpus's
 *  `'|\"|`, r7rs-tests.scm:2268) is misread by `scanBalancedForm` as opening a real string
 *  literal, desyncing paren-depth tracking for everything after — the bug this fixes covers
 *  ~10KB / most of "Numeric syntax" collapsing into one bogus slice. */
function skipPipeSymbol(text: string, i: number): number {
  i++; // opening |
  const len = text.length;
  while (i < len) {
    if (text[i] === "\\") {
      i += 2;
      continue;
    }
    if (text[i] === "|") {
      i++;
      break;
    }
    i++;
  }
  return i;
}

/** `#| … |#`, nesting-aware (3 in the corpus, per design doc §0). `i` points at the leading
 *  `#`; returns the index just past the matching `|#`. */
function skipBlockComment(text: string, i: number): number {
  i += 2;
  let depth = 1;
  const len = text.length;
  while (i < len && depth > 0) {
    if (text[i] === "#" && text[i + 1] === "|") {
      depth++;
      i += 2;
      continue;
    }
    if (text[i] === "|" && text[i + 1] === "#") {
      depth--;
      i += 2;
      continue;
    }
    i++;
  }
  return i;
}

/** `#\` char literal: at least one char after the backslash, extended through any further
 *  alnum/hyphen run (named literals: `#\newline`, `#\x41`). `i` points at the leading `#`. */
function skipCharLiteral(text: string, i: number): number {
  const len = text.length;
  let j = i + 3;
  while (j < len && /[A-Z0-9-]/i.test(text[j])) j++;
  return j;
}

/** Skip exactly one datum starting at `i` (leading whitespace/comments first) — the `#;`
 *  prefix's operand (13 in the corpus, all inside string literals per a direct check of this
 *  corpus, but handled generally regardless). Reuses `scanBalancedForm` for a parenthesized
 *  datum; a bare-token scan otherwise. */
function skipDatumComment(text: string, i: number): number {
  const len = text.length;
  while (i < len) {
    const ch = text[i];
    if (ch === " " || ch === "\t" || ch === "\r" || ch === "\n") {
      i++;
      continue;
    }
    if (ch === ";") {
      const nl = text.indexOf("\n", i);
      i = nl === -1 ? len : nl + 1;
      continue;
    }
    if (ch === "#" && text[i + 1] === "|") {
      i = skipBlockComment(text, i);
      continue;
    }
    if (ch === "#" && text[i + 1] === ";") {
      i = skipDatumComment(text, i + 2); // nested datum comment
      continue;
    }
    break;
  }
  if (i >= len) return i;
  if (text[i] === "(" || text[i] === "[") return scanBalancedForm(text, i);
  if (text[i] === '"') return skipStringLiteral(text, i);
  if (text[i] === "#" && text[i + 1] === "\\") return skipCharLiteral(text, i);
  if (text[i] === "|") return skipPipeSymbol(text, i);
  let j = i;
  while (j < len && !/[\s()[\]";]/.test(text[j])) j++;
  return j === i ? i + 1 : j; // never stall on a lone delimiter char
}

/** Scan a balanced `( … )`/`[ … ]` form starting at `i` (the opening bracket). Structural
 *  only — see the module header. Returns the index just past the matching close. */
function scanBalancedForm(text: string, i: number): number {
  const len = text.length;
  let depth = 0;
  while (i < len) {
    const ch = text[i];
    if (ch === '"') {
      i = skipStringLiteral(text, i);
      continue;
    }
    if (ch === ";") {
      const nl = text.indexOf("\n", i);
      i = nl === -1 ? len : nl + 1;
      continue;
    }
    if (ch === "#" && text[i + 1] === "|") {
      i = skipBlockComment(text, i);
      continue;
    }
    if (ch === "#" && text[i + 1] === ";") {
      i = skipDatumComment(text, i + 2);
      continue;
    }
    if (ch === "#" && text[i + 1] === "\\") {
      i = skipCharLiteral(text, i);
      continue;
    }
    if (ch === "|") {
      i = skipPipeSymbol(text, i);
      continue;
    }
    if (ch === "(" || ch === "[") {
      depth++;
      i++;
      continue;
    }
    if (ch === ")" || ch === "]") {
      depth--;
      i++;
      if (depth === 0) return i;
      continue;
    }
    i++;
  }
  return i; // unterminated — defensive only; a well-formed corpus never reaches this
}
