/**
 * `@here.build/arrival-syntax` lexScheme token stream → Scheme data — the single text→datum entry point.
 */
import { lexScheme, LineIndex, type Token, TokenFlags, TokenKind } from "@here.build/arrival-syntax";
import foldCase from "fold-case";
import invariant from "tiny-invariant";
import { ParseError, type SourceLocation, Unterminated } from "../errors.js";
import { complexDoor } from "../values/numbers.js";
import { ABytevector } from "../values/primitives/ABytevector.js";
import { ADict, staticDictKey } from "../values/primitives/ADict.js";
import { AExact } from "../values/primitives/AExact.js";
import { nil } from "../values/primitives/ANil.js";
import { APair, __tieKnot } from "../values/primitives/APair.js";
import { AString } from "../values/primitives/AString.js";
import { AKeywordSymbol, ASymbol } from "../values/primitives/ASymbol.js";
import { EMPTY_PROVENANCE } from "../values/primitives/AValue.js";
import { AVector } from "../values/primitives/AVector.js";
import { EOF, eof } from "../values/primitives/EOF.js";
import type { AListAlike, SchemeValue } from "../values/types.js";
import { DatumReference } from "./DatumReference.js";
import { isUnquoteForm, suffixKeyName } from "./dict-grammar.js";
import { parse_argument } from "./parsing.js";
import * as specials from "./specials.js";
import type { TokenMeta } from "./tokenize.js";

const maxNestingDepth = 2000;

interface ParserOptions {
  meta?: boolean;
  formatter?: (token: TokenMeta) => TokenMeta;
  /** Source identifier (filename / module path) stamped onto locations. */
  source?: string;
  /** Strict (R7RS-faithful) parse — rejects loose-mode reader tolerances. */
  strict?: boolean;
}

interface LabelCell {
  resolved: boolean;
  value?: SchemeValue;
}

function foldTokenText(raw: string, kind: TokenKind, flags: number): string {
  if (kind === TokenKind.String) return raw;
  if (kind === TokenKind.Char) {
    const payload = raw.slice(2);
    return [...payload].length > 1 ? `#\\${foldCase(payload)}` : raw;
  }
  if ((flags & TokenFlags.HasBarEscape) !== 0) {
    // Only fold unquoted segments outside `|...|`; bar segments keep original casing.
    const out: string[] = [];
    let start = 0;
    let i = 0;
    while (i < raw.length) {
      if (raw.charCodeAt(i) !== 124 /* | */) {
        i++;
        continue;
      }
      if (i > start) out.push(foldCase(raw.slice(start, i)));
      const barStart = i;
      i++;
      while (i < raw.length) {
        if (raw.charCodeAt(i) === 92 /* \ */) {
          i += 2;
          continue;
        }
        if (raw.charCodeAt(i) === 124 /* | */) {
          i++;
          break;
        }
        i++;
      }
      out.push(raw.slice(barStart, i));
      start = i;
    }
    if (start < raw.length) out.push(foldCase(raw.slice(start)));
    return out.join("");
  }
  return foldCase(raw);
}

/** `#!fold-case` (R7RS §2.1) helper preserving bar segments and char literals; kept pure on decoded token text. */
function isCloserToken(tok: Token | undefined): boolean {
  return (
    tok !== undefined &&
    (tok.kind === TokenKind.RParen || tok.kind === TokenKind.RBracket || tok.kind === TokenKind.RBrace)
  );
}

export class Parser {
  private readonly _formatter?: (token: TokenMeta) => TokenMeta;
  private readonly _meta: boolean;
  private readonly _source?: string;
  private readonly _strict: boolean;
  private readonly _refs = new Map<number, LabelCell>();
  private readonly _state = { parentheses: 0, brackets: [] as string[], fold_case: false };

  private _src = "";
  private _lineIndex = new LineIndex("");
  private _tokens: readonly Token[] = [];
  private _pos = 0;
  private _discardDepth = 0;

  constructor({ meta = false, formatter, source, strict = false }: ParserOptions = {}) {
    this._meta = meta;
    this._formatter = formatter;
    this._source = source;
    this._strict = strict;
  }

  parse(arg: string | AString): void {
    const src = arg instanceof AString ? arg.valueOf() : arg;
    this._src = src;
    this._lineIndex = new LineIndex(src);
    this._tokens = lexScheme(src, { attachTrivia: true, tolerant: true, strict: this._strict }).tokens;
    this._pos = 0;
    this._discardDepth = 0;
    this._refs.clear();
    this._state.parentheses = 0;
    this._state.brackets.length = 0;
    this._state.fold_case = false;
  }

  reset(): void {
    this._refs.clear();
    this._state.parentheses = 0;
    this._state.brackets.length = 0;
  }

  _getLocation(tok: Token | undefined = this._peekTokenSync(true)): SourceLocation | undefined {
    if (!tok) return undefined;
    const lc = this._lineIndex.offsetToLine1Col0(tok.span[0]);
    return {
      line: lc.line,
      col: lc.col,
      offset: tok.span[0],
      source: this._source,
    };
  }

  async peek(): Promise<TokenMeta | string | EOF> {
    const tok = this._peekTokenSync();
    if (!tok) return eof;
    const tokenText = this._effectiveTokenText(tok);
    if (this._meta) {
      const lc = this._lineIndex.offsetToLineCol(tok.span[0]);
      return { token: tokenText, col: lc.col, offset: tok.span[0], line: lc.line };
    }
    return tokenText;
  }

  async read(): Promise<TokenMeta | string | EOF> {
    const res = await this.peek();
    this.skip();
    return res;
  }

  skip(): void {
    if (this._pos < this._tokens.length) this._pos++;
  }

  private _effectiveTokenText(tok: Token): string {
    let raw = tok.raw;
    if (this._formatter) {
      const lc = this._lineIndex.offsetToLineCol(tok.span[0]);
      raw = this._formatter({ token: raw, col: lc.col, offset: tok.span[0], line: lc.line }).token;
    }
    if (this._state.fold_case) {
      raw = foldTokenText(raw, tok.kind, tok.flags);
    }
    return raw;
  }

  private _peekRawNonTrivia(fromIndex = this._pos): Token | undefined {
    let idx = fromIndex;
    while (idx < this._tokens.length) {
      const t = this._tokens[idx]!;
      if (t.kind === TokenKind.Whitespace || t.kind === TokenKind.LineComment) {
        idx++;
        continue;
      }
      if (t.kind === TokenKind.BlockComment) {
        if ((t.flags & TokenFlags.Unterminated) !== 0) {
          throw new Unterminated(t.errorMessage ?? "unterminated block comment '#|'", this._getLocation(t));
        }
        idx++;
        continue;
      }
      return t;
    }
    return undefined;
  }

  private _peekTokenSync(noDiscard = false): Token | undefined {
    while (this._pos < this._tokens.length) {
      const tok = this._tokens[this._pos]!;
      if (tok.kind === TokenKind.Whitespace || tok.kind === TokenKind.LineComment) {
        this._pos++;
        continue;
      }
      if (tok.kind === TokenKind.BlockComment) {
        if ((tok.flags & TokenFlags.Unterminated) !== 0) {
          throw new Unterminated(tok.errorMessage ?? "unterminated block comment '#|'", this._getLocation(tok));
        }
        this._pos++;
        continue;
      }
      if (tok.kind === TokenKind.Directive) {
        this._pos++;
        const lower = tok.raw.toLowerCase();
        if (lower === "#!fold-case") this._state.fold_case = true;
        else if (lower === "#!no-fold-case") this._state.fold_case = false;
        continue;
      }
      if (!noDiscard && tok.kind === TokenKind.DatumComment) {
        const loc = this._getLocation(tok);
        if (tok.raw === "#_" && this._strict && this._discardDepth === 0) {
          throw new ParseError(
            "`#_' is Clojure's datum discard comment; strict R7RS spells it `#;'.",
            loc,
            "E-STRICT-CLOJURE-DISCARD",
          );
        }
        this._pos++;
        const nextTok = this._peekTokenSync(true);
        if (!nextTok) throw new Unterminated("syntax error: eof found after comment", loc);
        if (isCloserToken(nextTok)) {
          throw new ParseError(
            `Parse Error: expecting datum after '${tok.raw}'`,
            this._getLocation(nextTok),
            "E-EXPECTING-DATUM",
          );
        }
        this._discardDepth++;
        const existingKeys = new Set(this._refs.keys());
        try {
          const discarded = this._read_object_sync();
          if (discarded === eof) throw new Unterminated("syntax error: eof found after comment", loc);
        } finally {
          this._discardDepth--;
          for (const k of this._refs.keys()) {
            if (!existingKeys.has(k)) this._refs.delete(k);
          }
        }
        continue;
      }
      return tok;
    }
    return undefined;
  }

  private _enterNesting(expectedClose: string, loc?: SourceLocation): void {
    this._state.brackets.push(expectedClose);
    if (++this._state.parentheses > maxNestingDepth) {
      throw new ParseError(`input nesting depth exceeded ${maxNestingDepth}`, loc);
    }
  }

  private _exitNesting(closeToken: string, loc?: SourceLocation): void {
    const expected = this._state.brackets.pop();
    if (expected === undefined) {
      throw new ParseError(`unexpected '${closeToken}'`, loc, "E-BRACKET-UNEXPECTED");
    }
    if (closeToken !== expected) {
      throw new ParseError(
        `mismatched bracket: expected '${expected}' but found '${closeToken}'`,
        loc,
        "E-BRACKET-MISMATCH",
      );
    }
    --this._state.parentheses;
  }

  private _looksLikeBacktickTemplate(qqTok: Token): boolean {
    const qqLine = this._lineIndex.offsetToLineCol(qqTok.span[0]).line;
    for (let idx = this._pos + 1; idx < this._tokens.length; idx++) {
      const t = this._tokens[idx]!;
      const tLine = this._lineIndex.offsetToLineCol(t.span[0]).line;
      if (tLine !== qqLine) break;
      if (t.kind === TokenKind.Symbol && t.raw === "$") {
        const next = this._tokens[idx + 1];
        if (next && next.kind === TokenKind.LBrace && (next.flags & TokenFlags.AdjacentToPrev) !== 0) {
          // Verify another backtick closes later on the same line (template string `${...}`).
          for (let j = idx + 2; j < this._tokens.length; j++) {
            const after = this._tokens[j]!;
            if (this._lineIndex.offsetToLineCol(after.span[0]).line !== qqLine) break;
            if (after.kind === TokenKind.Quasiquote) return true;
          }
        }
      }
    }
    return false;
  }

  private read_list_sync(
    openLoc?: SourceLocation,
    {
      dotted = true,
      what = "list",
      open = "(",
      at = openLoc,
    }: { dotted?: boolean; what?: string; open?: string; at?: SourceLocation } = {},
  ): AListAlike {
    const items: Array<{ node: unknown; loc: SourceLocation | undefined }> = [];
    let tail: unknown = nil;
    let dot = false;
    while (true) {
      const tok = this._peekTokenSync();
      if (!tok) {
        throw new Unterminated(`unterminated ${what} '${open}'`, at);
      }
      const loc = this._getLocation(tok);
      if (tok.kind === TokenKind.RParen) {
        this._exitNesting(")", loc);
        this.skip();
        break;
      }
      if (tok.kind === TokenKind.Dot && items.length > 0) {
        if (!dotted) {
          throw new ParseError("'.' not allowed in a vector", loc, "E-LITERAL-DOT");
        }
        if (dot) throw new ParseError("more than one element after dot", loc, "E-DOT-EXTRA-ELEMENT");
        this.skip();
        const afterDot = this._peekTokenSync();
        if (!afterDot) throw new Unterminated("Expecting expression, eof found", loc);
        if (isCloserToken(afterDot)) {
          throw new ParseError(
            "Parse Error: expecting datum after '.'",
            this._getLocation(afterDot),
            "E-EXPECTING-DATUM",
          );
        }
        tail = this._read_object_sync();
        if (tail === eof) {
          throw new Unterminated("Expecting expression, eof found", loc);
        }
        dot = true;
      } else {
        if (dot) throw new ParseError("more than one element after dot", loc, "E-DOT-EXTRA-ELEMENT");
        items.push({ node: this._read_object_sync(), loc });
      }
    }
    let chain: unknown = tail;
    for (let i = items.length - 1; i >= 0; i--) {
      const loc = i === 0 ? (openLoc ?? items[i]!.loc) : items[i]!.loc;
      const cell = new APair(items[i]!.node as SchemeValue, chain as SchemeValue, EMPTY_PROVENANCE, loc);
      chain = cell;
    }
    return chain as AListAlike;
  }

  private read_literal_elements_sync(
    closeKind: TokenKind,
    closeChar: string,
    isMap: boolean,
    what: string,
  ): SchemeValue[] {
    const elements: SchemeValue[] = [];
    let separatorConsumed = false;
    let colonConsumed = false;
    while (true) {
      const tok = this._peekTokenSync();
      if (!tok) {
        throw new Unterminated(`unterminated ${what} '${isMap ? "{" : "["}'`);
      }
      const loc = this._getLocation(tok);
      if (tok.kind === closeKind) {
        this._exitNesting(closeChar, loc);
        this.skip();
        break;
      }
      if (tok.kind === TokenKind.Unquote) {
        const nextSig = this._peekRawNonTrivia(this._pos + 1);
        const nextAdjacent = nextSig !== undefined && (nextSig.flags & TokenFlags.AdjacentToPrev) !== 0;
        if (isMap && elements.length % 2 === 1 && ((tok.flags & TokenFlags.AdjacentToPrev) !== 0 || !nextAdjacent)) {
          throw new ParseError(
            "unexpected ',' after dict key — commas separate key-value pairs, not a key from its value: write {:a 1, :b 2}",
            loc,
            "E-DICT-ODD-ARITY",
          );
        }
        const canSeparate = elements.length > 0 && !separatorConsumed && (!isMap || elements.length % 2 === 0);
        if (canSeparate) {
          separatorConsumed = true;
          this.skip();
          continue;
        }
      }
      if (tok.kind === TokenKind.Symbol && tok.raw === ":" && isMap && elements.length % 2 === 1 && !colonConsumed) {
        colonConsumed = true;
        this.skip();
        continue;
      }
      if (tok.kind === TokenKind.Dot) {
        throw new ParseError(`'.' not allowed in a ${what}`, loc, "E-LITERAL-DOT");
      }
      const node = this._read_object_sync();
      if (node === eof) {
        throw new Unterminated(`unterminated ${what} '${isMap ? "{" : "["}'`);
      }
      elements.push(node as SchemeValue);
      separatorConsumed = false;
      colonConsumed = false;
    }
    return elements;
  }

  private make_dict_literal(elements: SchemeValue[], loc: SourceLocation | undefined): SchemeValue {
    if (
      elements.length % 2 !== 0 &&
      elements.some((el) => el instanceof ASymbol && !(el instanceof AKeywordSymbol) && el.literal() === "...")
    ) {
      throw new ParseError(
        "ellipsis `...` inside a `{...}` dict literal is not supported because dict literals require an even number of alternating key/value forms at read time — construct dynamic dicts in macro templates with `(apply dict ...)` or `(alist->dict (list (cons k v) ...))`",
        loc,
        "E-DICT-ELLIPSIS-UNSUPPORTED",
      );
    }
    const head = elements[0];
    const headLooksLikeKey = suffixKeyName(head) !== null || staticDictKey(head) !== null || isUnquoteForm(head);
    if (elements.length % 2 === 1 && elements.length >= 3 && elements[1] instanceof ASymbol && !headLooksLikeKey) {
      const op = String(elements[1]);
      throw new ParseError(
        `\`{…}\` is a dict literal, not an infix expression — this reader has no curly-infix ` +
          `mode (SRFI-105 n-expressions are not supported here). '${op}' in the middle position ` +
          `looks like an infix operator; if you meant (${op} …), write the s-expression directly. ` +
          `A dict literal needs alternating :keyword/value pairs, e.g. {:a 1 :b 2} — see ` +
          `E-DICT-BAD-KEY/E-DICT-ODD-ARITY below for that grammar. Infix/neoteric syntax ` +
          `(where \`{a * b}\` DOES mean (* a b)) lives in arrival-sugarcoat, not core arrival.`,
        loc,
        "E-DICT-INFIX-BANNED",
      );
    }
    const seen = new Set<string>();
    for (let i = 0; i < elements.length; i += 2) {
      const suffixKey = suffixKeyName(elements[i]);
      if (suffixKey !== null) {
        elements[i] = new ASymbol(`:${suffixKey}`);
      }
      const keyDatum = elements[i];
      const key = staticDictKey(keyDatum);
      if (key === null) {
        if (isUnquoteForm(keyDatum)) continue;
        const shown = String(keyDatum);
        const glued = keyDatum instanceof ASymbol && /^[^:\s]+:[^:]/.test(shown);
        throw new ParseError(
          `dict literal key must be a :keyword, a "string", or a name with a trailing colon (name:), ` +
            `got ${shown} — write {:name "Ada"}, {name: "Ada"} or {"name" "Ada"}; ` +
            `for computed keys use (dict …)${
              glued ? ` (${shown} is glued — add a space after the colon: {${shown.replace(":", ": ")}})` : ""
            }`,
          loc,
          "E-DICT-BAD-KEY",
        );
      }
      if (seen.has(key)) {
        throw new ParseError(
          `duplicate dict literal key :${key} — each key may appear once (:${key} and "${key}" are the same key)`,
          loc,
          "E-DICT-DUP-KEY",
        );
      }
      seen.add(key);
    }
    if (elements.length % 2 !== 0) {
      throw new ParseError(
        `dict literal {…} has ${elements.length} element(s) — expected alternating key value pairs, ` +
          `e.g. {:name "Ada" :age 36} (a key is missing its value)`,
        loc,
        "E-DICT-ODD-ARITY",
      );
    }
    return ADict.fromLiteralForms(elements, loc);
  }

  private settleReferences(
    elements: SchemeValue[],
    loc: SourceLocation | null | undefined,
    cycleOk: boolean,
  ): SchemeValue[] {
    return elements.map((el) => {
      if (!(el instanceof DatumReference)) return el;
      const cell = el.data as LabelCell;
      if (cell.resolved) return cell.value as SchemeValue;
      if (cycleOk) return el as unknown as SchemeValue;
      throw new ParseError(
        `datum label #${el.name}# refers to a datum still being read — a circular reference through a dict literal is not supported; build the cycle through a list or vector`,
        loc ?? undefined,
        "E-DATUM-LABEL-CYCLE",
      );
    });
  }

  private _resolve_object_sync(object: SchemeValue, seen: Set<unknown> = new Set()): SchemeValue {
    if (object instanceof APair) {
      return this._resolve_pair_sync(object, seen);
    }
    if (seen.has(object)) return object;
    if (object instanceof AVector) {
      seen.add(object);
      const slots = object.__vector__ as SchemeValue[];
      for (const [i, el] of slots.entries()) {
        if (el instanceof DatumReference) slots[i] = (el.data as LabelCell).value as SchemeValue;
        else this._resolve_object_sync(el, seen);
      }
    } else if (object instanceof ADict && object.literalForms !== undefined) {
      seen.add(object);
      for (const el of object.literalForms) this._resolve_object_sync(el, seen);
    }
    return object;
  }

  private _resolve_pair_sync(pair: AListAlike, seen: Set<unknown> = new Set()): AListAlike {
    if (pair instanceof APair) {
      if (seen.has(pair)) return pair;
      seen.add(pair);
      if (pair.car instanceof DatumReference) {
        __tieKnot(pair, "car", (pair.car.data as LabelCell).value as SchemeValue);
      } else {
        this._resolve_object_sync(pair.car, seen);
      }
      if (pair.cdr instanceof DatumReference) {
        __tieKnot(pair, "cdr", (pair.cdr.data as LabelCell).value as SchemeValue);
      } else {
        this._resolve_object_sync(pair.cdr, seen);
      }
    }
    return pair;
  }

  private _markCyclesDeep(value: SchemeValue, seen: Set<unknown> = new Set()): void {
    if (seen.has(value)) return;
    if (value instanceof APair) {
      value.mark_cycles();
      seen.add(value);
      this._markCyclesDeep(value.car, seen);
      this._markCyclesDeep(value.cdr, seen);
    } else if (value instanceof AVector) {
      seen.add(value);
      for (const el of value.__vector__) this._markCyclesDeep(el, seen);
    } else if (value instanceof ADict && value.literalForms !== undefined) {
      seen.add(value);
      for (const el of value.literalForms) this._markCyclesDeep(el, seen);
    }
  }

  read_object_sync(): SchemeValue | EOF {
    this.reset();
    const read = this._read_object_sync();
    if (read instanceof DatumReference) {
      const cell = read.data as LabelCell;
      if (!cell.resolved || cell.value instanceof DatumReference) {
        throw new ParseError(
          `unresolved or cyclic datum label #${read.name}#`,
          this._getLocation(),
          "E-DATUM-LABEL-CYCLE",
        );
      }
      return cell.value as SchemeValue;
    }
    if (this._refs.size > 0 && !(read instanceof EOF)) {
      const resolved = this._resolve_object_sync(read);
      this._markCyclesDeep(resolved);
      return resolved;
    }
    return read;
  }

  async read_object(): Promise<SchemeValue | EOF> {
    return this.read_object_sync();
  }

  parseAllSync(): SchemeValue[] {
    const out: SchemeValue[] = [];
    while (true) {
      const obj = this.read_object_sync();
      if (obj instanceof EOF) break;
      out.push(obj);
    }
    return out;
  }

  private _read_object_sync(): SchemeValue | EOF | DatumReference {
    const tok = this._peekTokenSync();
    if (!tok) return eof;
    const loc = this._getLocation(tok);
    const effective = this._effectiveTokenText(tok);

    if (tok.kind === TokenKind.Invalid) {
      if (tok.raw === "#\\") {
        throw new ParseError(String.raw`Empty character literal '#\'`, loc, "E-CHAR-INVALID");
      }
      if ((tok.flags & TokenFlags.Unterminated) !== 0) {
        throw new Unterminated(tok.errorMessage ?? `unterminated '${tok.raw}'`, loc);
      }
      if (tok.errorCode === "E-COMPLEX-UNSUPPORTED") complexDoor();
      throw new ParseError(
        tok.errorMessage ?? `Invalid Syntax: invalid token ${tok.raw}`,
        loc,
        tok.errorCode ?? "E-LEXER-INVALID-TOKEN",
      );
    }

    if (tok.kind === TokenKind.String && (tok.flags & TokenFlags.Unterminated) !== 0) {
      throw new Unterminated("unterminated string literal '\"'", loc);
    }

    if (tok.kind === TokenKind.Symbol && (tok.flags & TokenFlags.HasBarEscape) === 0) {
      if (tok.raw.startsWith("//") || tok.raw.startsWith("/*")) {
        throw new ParseError(
          "Not a Scheme comment starter — use ';' for line comments, '#| ... |#' for block comments, or '#;datum' to discard one form.",
          loc,
          "E-COMMENT-STYLE-FOREIGN",
        );
      }
      if (tok.raw.startsWith("^")) {
        const nextSig = this._peekRawNonTrivia(this._pos + 1);
        const adjacent = nextSig !== undefined && (nextSig.flags & TokenFlags.AdjacentToPrev) !== 0;
        if (tok.raw.length > 1 || adjacent) {
          throw new ParseError(
            "Clojure '^' metadata syntax is not supported — Arrival tracks provenance automatically. Drop the '^...' prefix.",
            loc,
            "E-READER-METADATA-PREFIX",
          );
        }
      }
    }

    if (tok.kind === TokenKind.VectorOpen) {
      this.skip();
      this._enterNesting(")", loc);
      const list = this.read_list_sync(undefined, { dotted: false, what: "vector literal", open: "#(", at: loc });
      const items: SchemeValue[] = [];
      for (let node: unknown = list; node instanceof APair; node = node.cdr) items.push(node.car);
      return new AVector(this.settleReferences(items, loc, true), EMPTY_PROVENANCE, loc);
    }

    if (tok.kind === TokenKind.BytevectorOpen) {
      this.skip();
      this._enterNesting(")", loc);
      const list = this.read_list_sync(undefined, { dotted: false, what: "bytevector literal", open: "#u8(", at: loc });
      const rawItems: SchemeValue[] = [];
      for (let node: unknown = list; node instanceof APair; node = node.cdr) rawItems.push(node.car);
      const settled = this.settleReferences(rawItems, loc, false);
      const bytes: number[] = [];
      for (const el of settled) {
        if (!(el instanceof AExact && el.isInteger && el.num >= 0 && el.num <= 255)) {
          throw new ParseError(
            `bytevector literal elements must be exact integers 0..255, got ${String(el)} — write #u8(1 2 255)`,
            loc,
            "E-BYTEVECTOR-ELEMENT",
          );
        }
        bytes.push(el.num);
      }
      return new ABytevector(new Uint8Array(bytes), EMPTY_PROVENANCE, loc);
    }

    if (
      tok.kind === TokenKind.Quote ||
      tok.kind === TokenKind.Quasiquote ||
      tok.kind === TokenKind.Unquote ||
      tok.kind === TokenKind.UnquoteSplicing ||
      (tok.kind === TokenKind.SpecialLit && tok.raw === "#attachment")
    ) {
      if (tok.kind === TokenKind.Quasiquote && this._discardDepth === 0 && this._looksLikeBacktickTemplate(tok)) {
        throw new ParseError(
          'Backticks are quasiquote, not JS template strings. Build strings with (str "a " b) or (join ", " xs).',
          loc,
          "E-BACKTICK-TEMPLATE-STRING",
        );
      }
      const special = specials.get(tok.raw);
      this.skip();
      const peeked = this._peekTokenSync();
      if (isCloserToken(peeked)) {
        throw new ParseError(
          `Parse Error: expecting datum after '${tok.raw}'`,
          this._getLocation(peeked),
          "E-EXPECTING-DATUM",
        );
      }
      const object = this._read_object_sync();
      if (object === eof) {
        throw new Unterminated("Expecting expression, eof found", loc);
      }
      if (this._discardDepth === 0) {
        const afterTok = this._peekRawNonTrivia();
        if (afterTok && (afterTok.flags & TokenFlags.AdjacentToPrev) !== 0) {
          if (tok.kind === TokenKind.Quote && afterTok.kind === TokenKind.Quote) {
            throw new ParseError(
              "Single quotes '...' are not string delimiters ('x is (quote x)). Write strings with double quotes \"...\".",
              this._getLocation(afterTok),
              "E-SINGLE-QUOTED-STRING",
            );
          }
          if (tok.kind === TokenKind.Quasiquote && afterTok.kind === TokenKind.Quasiquote) {
            throw new ParseError(
              'Backticks are quasiquote, not JS template strings. Build strings with (str "a " b) or (join ", " xs).',
              this._getLocation(afterTok),
              "E-BACKTICK-TEMPLATE-STRING",
            );
          }
        }
      }
      const inner = new APair(object as SchemeValue, nil, EMPTY_PROVENANCE, loc);
      return new APair(special.symbol, inner, EMPTY_PROVENANCE, loc);
    }

    if (tok.kind === TokenKind.DatumLabelRef) {
      const id = Number(tok.raw.slice(1, -1));
      this.skip();
      const cell = this._refs.get(id);
      if (!cell) {
        throw new ParseError(`Parse Error: invalid datum label #${id}#`, loc, "E-DATUM-LABEL-UNDEFINED");
      }
      if (cell.resolved) return cell.value as SchemeValue;
      return new DatumReference(String(id), cell);
    }

    if (tok.kind === TokenKind.DatumLabelDef) {
      const id = Number(tok.raw.slice(1, -1));
      if (this._discardDepth === 0 && this._refs.has(id)) {
        throw new ParseError(`duplicate datum label #${id}=`, loc, "E-DATUM-LABEL-DUPLICATE");
      }
      this.skip();
      const afterDef = this._peekTokenSync();
      if (!afterDef) {
        throw new ParseError(`Parse Error: expecting datum after '${tok.raw}'`, loc, "E-EXPECTING-DATUM");
      }
      if (isCloserToken(afterDef)) {
        throw new ParseError(
          `Parse Error: expecting datum after '${tok.raw}'`,
          this._getLocation(afterDef),
          "E-EXPECTING-DATUM",
        );
      }
      const cell: LabelCell = { resolved: false };
      this._refs.set(id, cell);
      let labeled = this._read_object_sync();
      if (labeled instanceof DatumReference) {
        const refCell = labeled.data as LabelCell;
        if (!refCell.resolved) {
          throw new ParseError(`self-referential datum label #${id}=#${labeled.name}#`, loc, "E-DATUM-LABEL-CYCLE");
        }
        labeled = refCell.value as SchemeValue;
      }
      invariant(labeled !== eof, "unexpected eof in datum label definition");
      cell.resolved = true;
      cell.value = labeled as SchemeValue;
      return labeled;
    }

    if (tok.kind === TokenKind.LBracket) {
      this._enterNesting("]", loc);
      this.skip();
      const elements = this.read_literal_elements_sync(TokenKind.RBracket, "]", false, "vector literal");
      const vec = new AVector(this.settleReferences(elements, loc, true), EMPTY_PROVENANCE, loc);
      vec.evalElements = true;
      return vec;
    }
    if (tok.kind === TokenKind.RBracket) {
      this._exitNesting("]", loc);
    }

    if (tok.kind === TokenKind.LBrace) {
      this._enterNesting("}", loc);
      this.skip();
      const elements = this.read_literal_elements_sync(TokenKind.RBrace, "}", true, "dict literal");
      if (this._discardDepth > 0) return nil;
      return this.make_dict_literal(this.settleReferences(elements, loc, false), loc);
    }
    if (tok.kind === TokenKind.RBrace) {
      this._exitNesting("}", loc);
    }

    if (tok.kind === TokenKind.RParen) {
      this._exitNesting(")", loc);
    }

    if (tok.kind === TokenKind.LParen) {
      this._enterNesting(")", loc);
      this.skip();
      let list = this.read_list_sync(loc);
      if (loc && list instanceof APair) list = list.withLocation(loc);
      return list;
    }

    this.skip();
    return parse_argument(effective, this._strict, loc);
  }
}
