/** We must keep `Symbol` (value) because computed properties like
 *  `[Symbol.iterator]()` are resolved through it in the lib files.
 *  (Historical: dropping it caused 93 internal errors.) */
export const KEEP_VALUES = new Set(["Symbol"]);

/**
 * Strips top-level `declare var`/`var` and `declare function`/`function` declarations
 * (except the ones in KEEP_VALUES) from TypeScript's `lib.*.d.ts` files.
 * Pure text/brace-depth scanner — zero dependency on `ts.createSourceFile` so it works
 * identically in Node and browser under TypeScript 7.
 */
export function stripGlobalValues(_name: string, text: string): string {
  const n = text.length;
  let out = "";
  let i = 0;
  let depth = 0;

  const skipString = (pos: number, quote: string): number => {
    let p = pos + 1;
    while (p < n) {
      const ch = text[p]!;
      if (ch === "\\") {
        p += 2;
        continue;
      }
      if (ch === quote) return p + 1;
      p += 1;
    }
    return p;
  };

  const skipLineComment = (pos: number): number => {
    const nl = text.indexOf("\n", pos);
    return nl === -1 ? n : nl + 1;
  };

  const skipBlockComment = (pos: number): number => {
    const end = text.indexOf("*/", pos + 2);
    return end === -1 ? n : end + 2;
  };

  /** Advance from the start of a top-level statement to the end of that statement (`;`). */
  const findStatementEnd = (start: number): number => {
    let p = start;
    let d = 0;
    while (p < n) {
      const ch = text[p]!;
      if (ch === "/" && text[p + 1] === "/") {
        p = skipLineComment(p);
        continue;
      }
      if (ch === "/" && text[p + 1] === "*") {
        p = skipBlockComment(p);
        continue;
      }
      if (ch === '"' || ch === "'" || ch === "`") {
        p = skipString(p, ch);
        continue;
      }
      if (ch === "{" || ch === "(" || ch === "[") {
        d += 1;
      } else if (ch === "}" || ch === ")" || ch === "]") {
        if (d > 0) d -= 1;
      } else if (ch === ";" && d === 0) {
        return p + 1;
      }
      p += 1;
    }
    return n;
  };

  while (i < n) {
    if (depth === 0) {
      // Match top-level `[declare ]var <ident>` or `[declare ]function <ident>`
      const slice = text.slice(i);
      const varMatch = /^(?:declare\s+)?var\s+([A-Za-z_$][A-Za-z0-9_$]*)\b/.exec(slice);
      if (varMatch) {
        const ident = varMatch[1]!;
        const end = findStatementEnd(i);
        if (KEEP_VALUES.has(ident)) {
          out += text.slice(i, end);
        }
        i = end;
        continue;
      }
      const fnMatch = /^(?:declare\s+)?function\s+([A-Za-z_$][A-Za-z0-9_$]*)\b/.exec(slice);
      if (fnMatch) {
        const end = findStatementEnd(i);
        i = end;
        continue;
      }
    }

    const ch = text[i]!;
    if (ch === "/" && text[i + 1] === "/") {
      const end = skipLineComment(i);
      out += text.slice(i, end);
      i = end;
      continue;
    }
    if (ch === "/" && text[i + 1] === "*") {
      const end = skipBlockComment(i);
      out += text.slice(i, end);
      i = end;
      continue;
    }
    if (ch === '"' || ch === "'" || ch === "`") {
      const end = skipString(i, ch);
      out += text.slice(i, end);
      i = end;
      continue;
    }
    if (ch === "{") depth += 1;
    else if (ch === "}" && depth > 0) depth -= 1;
    out += ch;
    i += 1;
  }

  return out;
}

/** Apply stripping to a list of lib names using a loader that returns the raw
 *  source for a given lib filename. Used by both Node (fs) and browser (glob)
 *  paths to produce identical support file maps. */
export function stripLibFiles(
  names: readonly string[],
  loader: (name: string) => string,
): readonly (readonly [string, string])[] {
  return names.map((name) => [name, stripGlobalValues(name, loader(name))] as const);
}
