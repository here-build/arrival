import { decodeSchemeStringTolerant } from "./decode.js";
import { ArrivalSyntaxError, type Span, type SyntaxDiagnostic } from "./errors.js";
import { closeSuffix as computeCloseSuffix, lexScheme, type Token, TokenFlags, TokenKind } from "./lexer.js";

/** Opener that minted a list/vector node. Absent or `"("` means a plain paren list. */
export type ListOpen = "(" | "[" | "{" | "#(" | "#u8(";

export type AtomNode = {
  atom: string;
  str?: boolean;
  decoded?: string;
  raw?: string;
  lead?: string[];
  trail?: string[];
  span?: Span;
};

export type ListNode = {
  list: Node[];
  open?: ListOpen;
  lead?: string[];
  trail?: string[];
  span?: Span;
};

export type Node = AtomNode | ListNode;

export interface ParseSyntaxOptions {
  /** Return partial trees + diagnostics instead of throwing {@link ArrivalSyntaxError}. Default: `false`. */
  readonly tolerant?: boolean;
  /** Report strict R7RS diagnostics on Arrival/Clojure sugar (`#null`, `#void`, `#_`). Default: `false`. */
  readonly strict?: boolean;
  /** Also throw on lexical `Invalid` tokens such as unknown `#...` prefixes when `tolerant: false`. Default: `false`. */
  readonly rejectInvalidTokens?: boolean;
}

export interface ParseSyntaxResult {
  readonly forms: Node[];
  readonly diagnostics: readonly SyntaxDiagnostic[];
  readonly closeSuffix: string;
  readonly closeable: boolean;
  readonly danglingPrefix: boolean;
}

const OPENER_SPEC: Record<string, { open: ListOpen; closeKind: TokenKind; closeChar: string }> = {
  [TokenKind.LParen]: { open: "(", closeKind: TokenKind.RParen, closeChar: ")" },
  [TokenKind.LBracket]: { open: "[", closeKind: TokenKind.RBracket, closeChar: "]" },
  [TokenKind.LBrace]: { open: "{", closeKind: TokenKind.RBrace, closeChar: "}" },
  [TokenKind.VectorOpen]: { open: "#(", closeKind: TokenKind.RParen, closeChar: ")" },
  [TokenKind.BytevectorOpen]: { open: "#u8(", closeKind: TokenKind.RParen, closeChar: ")" },
};

const PREFIX_HEAD: Record<string, string> = {
  [TokenKind.Quote]: "quote",
  [TokenKind.Quasiquote]: "quasiquote",
  [TokenKind.Unquote]: "unquote",
  [TokenKind.UnquoteSplicing]: "unquote-splicing",
};

function isClosingKind(kind: TokenKind): boolean {
  return kind === TokenKind.RParen || kind === TokenKind.RBracket || kind === TokenKind.RBrace;
}

function isTriviaKind(kind: TokenKind): boolean {
  return kind === TokenKind.Whitespace || kind === TokenKind.LineComment || kind === TokenKind.BlockComment;
}

function isSimpleValidAtom(raw: string): { readonly atom: string; readonly rawOriginal?: string } {
  if (raw.length > 2 && raw.startsWith("#:") && raw.charCodeAt(2) !== 58 /* : */) {
    return { atom: `:${raw.slice(2)}`, rawOriginal: raw };
  }
  return { atom: raw };
}

/**
 * Parse `src` into span- and comment-preserving {@link Node} trees using {@link lexScheme}.
 */
export function parseSyntax(src: string, opts: ParseSyntaxOptions = {}): ParseSyntaxResult {
  const tolerant = Boolean(opts.tolerant);
  const rejectInvalidTokens = Boolean(opts.rejectInvalidTokens);
  const lex = lexScheme(src, { attachTrivia: true, tolerant: true, strict: opts.strict });
  const toks = lex.tokens;
  const n = toks.length;
  const diagnostics: SyntaxDiagnostic[] = [...lex.diagnostics];

  let pos = 0;
  let pendingLead: string[] = [];
  let lastNode: Node | null = null;
  let sawNewlineSinceNode = false;
  let danglingPrefix = false;

  const skipTrivia = (): void => {
    while (pos < n) {
      const t = toks[pos]!;
      if (t.kind === TokenKind.Whitespace) {
        if (t.raw.includes("\n") || t.raw.includes("\r")) sawNewlineSinceNode = true;
        pos++;
        continue;
      }
      if (t.kind === TokenKind.BlockComment) {
        if (t.raw.includes("\n") || t.raw.includes("\r")) sawNewlineSinceNode = true;
        pos++;
        continue;
      }
      if (t.kind === TokenKind.LineComment) {
        const text = t.raw.replace(/\s+$/, "");
        if (!sawNewlineSinceNode && lastNode !== null) {
          (lastNode.trail ??= []).push(text);
        } else {
          pendingLead.push(text);
        }
        pos++;
        continue;
      }
      break;
    }
  };

  const peekSigAfterCurrent = (): Token | undefined => {
    for (let k = pos + 1; k < n; k++) {
      if (!isTriviaKind(toks[k]!.kind)) return toks[k];
    }
    return undefined;
  };

  const recordSyntaxError = (diag: SyntaxDiagnostic): void => {
    diagnostics.push(diag);
    if (!tolerant) {
      throw new ArrivalSyntaxError(diag.code, diag.message, diag.span, {
        unterminated: diag.unterminated,
        hint: diag.hint,
      });
    }
  };

  const attachLead = (node: Node, lead: string[]): Node => {
    if (lead.length > 0) node.lead = lead;
    lastNode = node;
    sawNewlineSinceNode = false;
    return node;
  };

  const readDatum = (): Node => {
    skipTrivia();
    while (pos < n && toks[pos]!.kind === TokenKind.DatumComment) {
      const dcTok = toks[pos]!;
      pos++;
      const savedLead = pendingLead;
      const savedLast = lastNode;
      const savedNl = sawNewlineSinceNode;
      pendingLead = [];
      skipTrivia();
      if (pos >= n || isClosingKind(toks[pos]!.kind)) {
        danglingPrefix = true;
        recordSyntaxError({
          code: pos >= n ? "E-UNTERMINATED" : "E-EXPECTING-DATUM",
          message:
            pos >= n ? "Expecting expression, eof found after datum comment" : `expected datum after '${dcTok.raw}'`,
          span: dcTok.span,
          unterminated: pos >= n,
        });
        pendingLead = savedLead;
        lastNode = savedLast;
        sawNewlineSinceNode = savedNl;
        break;
      }
      readDatum();
      pendingLead = savedLead;
      lastNode = savedLast;
      sawNewlineSinceNode = savedNl;
      skipTrivia();
    }

    const lead = pendingLead;
    pendingLead = [];
    const t = toks[pos];
    if (!t) {
      recordSyntaxError({
        code: "E-UNTERMINATED",
        message: "Expecting expression, eof found",
        span: [src.length, src.length],
        unterminated: true,
      });
      return attachLead({ atom: "", span: [src.length, src.length] }, lead);
    }

    const spec = OPENER_SPEC[t.kind];
    if (spec) {
      return attachLead(readList(t, spec), lead);
    }

    if (isClosingKind(t.kind)) {
      pos++;
      recordSyntaxError({
        code: "E-UNEXPECTED-CLOSER",
        message: `unexpected '${t.raw}' at offset ${t.span[0]}`,
        span: t.span,
      });
      return attachLead({ atom: t.raw, span: t.span }, lead);
    }

    const prefixHead = PREFIX_HEAD[t.kind];
    if (prefixHead) {
      pos++;
      skipTrivia();
      const nextTok = toks[pos];
      if (!nextTok || isClosingKind(nextTok.kind)) {
        danglingPrefix = true;
        recordSyntaxError({
          code: nextTok ? "E-EXPECTING-DATUM" : "E-UNTERMINATED",
          message: nextTok
            ? `expected datum after '${t.raw}' before '${nextTok.raw}'`
            : "Expecting expression, eof found",
          span: t.span,
          unterminated: !nextTok,
        });
        // Preserve `span: undefined` on the synthetic head atom (structural.ts law).
        return attachLead({ list: [{ atom: prefixHead }, { atom: "" }], span: t.span }, lead);
      }
      const target = readDatum();
      const end = target.span ? target.span[1] : src.length;
      // Preserve `span: undefined` on the synthetic head atom (structural.ts law).
      return attachLead({ list: [{ atom: prefixHead }, target], span: [t.span[0], end] }, lead);
    }

    if (t.kind === TokenKind.DatumLabelDef || t.kind === TokenKind.DatumLabelRef) {
      pos++;
      if (t.kind === TokenKind.DatumLabelDef) {
        skipTrivia();
        const nextTok = toks[pos];
        if (!nextTok || isClosingKind(nextTok.kind)) {
          danglingPrefix = true;
          recordSyntaxError({
            code: nextTok ? "E-EXPECTING-DATUM" : "E-UNTERMINATED",
            message: nextTok ? `expected datum after '${t.raw}'` : "Expecting expression, eof found",
            span: t.span,
            unterminated: !nextTok,
          });
          return attachLead({ atom: t.raw, span: t.span }, lead);
        }
        const datum = readDatum();
        const end = datum.span ? datum.span[1] : src.length;
        return attachLead({ list: [{ atom: t.raw }, datum], span: [t.span[0], end] }, lead);
      }
      return attachLead({ atom: t.raw, span: t.span }, lead);
    }

    if (t.kind === TokenKind.String) {
      pos++;
      if (!tolerant && (t.flags & TokenFlags.Unterminated) !== 0) {
        throw new ArrivalSyntaxError("E-UNTERMINATED", "unterminated string literal '\"'", t.span, {
          unterminated: true,
        });
      }
      const inner = (t.flags & TokenFlags.Unterminated) === 0 ? t.raw.slice(1, -1) : t.raw.slice(1);
      return attachLead(
        {
          atom: inner,
          str: true,
          decoded: decodeSchemeStringTolerant(inner),
          span: t.span,
        },
        lead,
      );
    }

    pos++;
    if (rejectInvalidTokens && t.kind === TokenKind.Invalid && t.errorCode) {
      recordSyntaxError({
        code: t.errorCode,
        message: t.errorMessage ?? t.errorCode,
        span: t.span,
        unterminated: (t.flags & TokenFlags.Unterminated) !== 0,
      });
    } else if (!tolerant && (t.flags & TokenFlags.Unterminated) !== 0) {
      throw new ArrivalSyntaxError(
        t.errorCode ?? "E-UNTERMINATED",
        t.errorMessage ?? `unterminated token '${t.raw}'`,
        t.span,
        { unterminated: true },
      );
    }
    const { atom, rawOriginal } = isSimpleValidAtom(t.raw);
    return attachLead(
      rawOriginal === undefined ? { atom, span: t.span } : { atom, raw: rawOriginal, span: t.span },
      lead,
    );
  };

  function readList(openTok: Token, spec: { open: ListOpen; closeKind: TokenKind; closeChar: string }): ListNode {
    pos++; // consume opener
    const items: Node[] = [];
    let sepConsumed = false;
    let colonConsumed = false;

    for (;;) {
      skipTrivia();
      const t = toks[pos];
      if (!t) {
        pendingLead = [];
        recordSyntaxError({
          code: "E-UNTERMINATED",
          message: `unbalanced '${spec.open}'`,
          span: [openTok.span[0], src.length],
          unterminated: true,
        });
        return spec.open === "("
          ? { list: items, span: [openTok.span[0], src.length] }
          : { list: items, open: spec.open, span: [openTok.span[0], src.length] };
      }

      if (t.kind === spec.closeKind) {
        pendingLead = [];
        pos++;
        const span: Span = [openTok.span[0], t.span[1]];
        return spec.open === "(" ? { list: items, span } : { list: items, open: spec.open, span };
      }

      if (isClosingKind(t.kind)) {
        pendingLead = [];
        pos++;
        recordSyntaxError({
          code: "E-MISMATCHED-DELIMITER",
          message: `mismatched delimiter: expected '${spec.closeChar}' to close '${spec.open}', got '${t.raw}'`,
          span: t.span,
        });
        const span: Span = [openTok.span[0], t.span[1]];
        return spec.open === "(" ? { list: items, span } : { list: items, open: spec.open, span };
      }

      // Comma & JSON colon separators inside `[...]` and `{...}` (`grammar.md §COMMA`).
      if (spec.open === "[" && t.kind === TokenKind.Unquote) {
        const nextSig = peekSigAfterCurrent();
        const detached = !nextSig || nextSig.span[0] > t.span[1];
        if ((items.length > 0 && !sepConsumed) || detached) {
          pos++;
          sepConsumed = true;
          continue;
        }
      }
      if (spec.open === "{") {
        if (t.kind === TokenKind.Unquote) {
          const nextSig = peekSigAfterCurrent();
          const detached = !nextSig || nextSig.span[0] > t.span[1];
          if ((items.length > 0 && items.length % 2 === 0 && !sepConsumed) || detached) {
            pos++;
            sepConsumed = true;
            continue;
          }
        }
        if (items.length % 2 === 1 && !colonConsumed && t.kind === TokenKind.Symbol && t.raw === ":") {
          pos++;
          colonConsumed = true;
          continue;
        }
      }

      items.push(readDatum());
      sepConsumed = false;
      colonConsumed = false;
    }
  }

  // Reject unterminated lexical block comments cleanly in strict mode (`tolerant: false`).
  if (!tolerant && lex.unterminatedKind === "block-comment") {
    const firstBcDiag = lex.diagnostics.find((d) => d.code === "E-UNTERMINATED");
    if (firstBcDiag) {
      throw new ArrivalSyntaxError(firstBcDiag.code, firstBcDiag.message, firstBcDiag.span, { unterminated: true });
    }
  }

  const forms: Node[] = [];
  for (;;) {
    skipTrivia();
    if (pos >= n) break;
    if (toks[pos]!.kind === TokenKind.DatumComment) {
      const dcTok = toks[pos]!;
      pos++;
      const savedLead = pendingLead;
      const savedLast = lastNode;
      const savedNl = sawNewlineSinceNode;
      pendingLead = [];
      skipTrivia();
      if (pos >= n) {
        danglingPrefix = true;
        recordSyntaxError({
          code: "E-UNTERMINATED",
          message: "Expecting expression, eof found after datum comment",
          span: dcTok.span,
          unterminated: true,
        });
        pendingLead = savedLead;
        break;
      }
      readDatum();
      pendingLead = savedLead;
      lastNode = savedLast;
      sawNewlineSinceNode = savedNl;
      continue;
    }
    forms.push(readDatum());
  }

  return {
    forms,
    diagnostics,
    closeSuffix: computeCloseSuffix(src),
    closeable: lex.unterminatedKind === null && !danglingPrefix,
    danglingPrefix,
  };
}

/** Strict Scheme s-expression forest parser (throws {@link ArrivalSyntaxError} on syntax errors). */
export function parseSexprs(src: string): Node[] {
  return parseSyntax(src, { tolerant: false }).forms;
}

/** Never-throwing tolerant parser returning partial trees, diagnostics, and closing stack info. */
export function parseSexprsTolerant(src: string): ParseSyntaxResult {
  return parseSyntax(src, { tolerant: true });
}
