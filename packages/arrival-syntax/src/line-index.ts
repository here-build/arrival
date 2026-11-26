import type { Span } from "./errors.js";

/** 0-based line / 0-based UTF-16 column coordinate in source text. */
export interface LineCol {
  readonly line: number;
  readonly col: number;
}

/**
 * Immutable line-start offset table built in one `charCodeAt` pass over the ORIGINAL
 * source string without stripping `\r` (preserving exact UTF-16 offsets across LF, CRLF,
 * and standalone CR).
 */
export class LineIndex {
  readonly length: number;
  readonly starts: readonly number[];

  constructor(src: string) {
    this.length = src.length;
    const starts = [0];
    for (let i = 0; i < src.length; i++) {
      const cc = src.charCodeAt(i);
      if (cc === 13 /* \r */) {
        if (src.charCodeAt(i + 1) === 10 /* \n */) i++;
        starts.push(i + 1);
      } else if (cc === 10 /* \n */) {
        starts.push(i + 1);
      }
    }
    this.starts = starts;
  }

  get lineCount(): number {
    return this.starts.length;
  }

  /** Map a UTF-16 offset into `{ line, col }` (0-based line, 0-based col). */
  offsetToLineCol(offset: number): LineCol {
    const clamped = offset < 0 ? 0 : Math.min(offset, this.length);
    const starts = this.starts;
    let lo = 0;
    let hi = starts.length - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >>> 1;
      if (starts[mid]! <= clamped) lo = mid;
      else hi = mid - 1;
    }
    return { line: lo, col: clamped - starts[lo]! };
  }

  /** Map a UTF-16 offset into Arrival reader coordinates (1-based line, 0-based col). */
  offsetToLine1Col0(offset: number): LineCol {
    const lc = this.offsetToLineCol(offset);
    return { line: lc.line + 1, col: lc.col };
  }

  /** Convert a half-open UTF-16 span `[start, end)` into start/end line/col coordinates. */
  spanToLineCols(span: Span): { readonly start: LineCol; readonly end: LineCol } {
    return {
      start: this.offsetToLineCol(span[0]),
      end: this.offsetToLineCol(span[1]),
    };
  }
}
