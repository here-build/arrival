/** Half-open UTF-16 byte/code-unit range `[start, end)` in original source text. */
export type Span = readonly [start: number, end: number];

/** Structured lexical or syntactic diagnostic emitted without throwing in tolerant mode. */
export interface SyntaxDiagnostic {
  readonly code: string;
  readonly message: string;
  readonly span: Span;
  readonly unterminated?: boolean;
  readonly hint?: string;
}

/** Syntax error thrown by strict {@link parseSexprs} / {@link parseSyntax} when tolerant is false. */
export class ArrivalSyntaxError extends Error {
  readonly code: string;
  readonly span: Span;
  readonly unterminated: boolean;
  readonly hint?: string;

  constructor(code: string, message: string, span: Span, opts?: { unterminated?: boolean; hint?: string }) {
    super(message);
    this.name = "ArrivalSyntaxError";
    this.code = code;
    this.span = span;
    this.unterminated = opts?.unterminated ?? false;
    this.hint = opts?.hint;
  }
}
