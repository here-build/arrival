export type DecodeFailure = {
  readonly ok: false;
  readonly code: string;
  readonly message: string;
  readonly offset: number;
};

/** Result of strict R7RS escape decoding without throwing host exceptions. */
export type DecodeResult = { readonly ok: true; readonly value: string } | DecodeFailure;

const SINGLE_CHAR_ESCAPES: Record<number, string> = {
  97: "\u0007", // \a alarm (hex escape avoids raw control char in source)
  98: "\b", // \b backspace
  116: "\t", // \t tab
  110: "\n", // \n newline
  114: "\r", // \r return
  34: '"', // \" double quote
  92: "\\", // \\ backslash
  124: "|", // \| vertical bar (R7RS §7.1.1 inside both strings and |...|)
};

function isAsciiHex(cc: number): boolean {
  return (cc >= 48 && cc <= 57) || (cc >= 65 && cc <= 70) || (cc >= 97 && cc <= 102);
}

function isIntralineWs(cc: number): boolean {
  return cc === 32 /* space */ || cc === 9 /* \t */;
}

/** Validate and decode `\x<hex>;` scalar escape starting right after `\x`. */
export function parseHexScalarEscape(
  src: string,
  startAfterX: number,
  errorCode: string,
): { readonly ok: true; readonly value: string; readonly nextIndex: number } | DecodeFailure {
  const n = src.length;
  let j = startAfterX;
  while (j < n && isAsciiHex(src.charCodeAt(j))) j++;
  if (j === startAfterX) {
    return {
      ok: false,
      code: errorCode,
      message: String.raw`empty \x hex scalar escape; expected digits followed by ';'`,
      offset: startAfterX - 2,
    };
  }
  if (j >= n || src.charCodeAt(j) !== 59 /* ; */) {
    return {
      ok: false,
      code: errorCode,
      message: String.raw`unterminated \x hex scalar escape; R7RS requires a trailing ';' (e.g. \x41;)`,
      offset: startAfterX - 2,
    };
  }
  const cp = Number.parseInt(src.slice(startAfterX, j), 16);
  if (!Number.isFinite(cp) || cp > 0x10_ff_ff || (cp >= 0xd8_00 && cp <= 0xdf_ff)) {
    return {
      ok: false,
      code: errorCode,
      message: `invalid Unicode scalar value U+${cp.toString(16).toUpperCase()} in hex escape`,
      offset: startAfterX - 2,
    };
  }
  return { ok: true, value: String.fromCodePoint(cp), nextIndex: j + 1 };
}

/** Skip R7RS intraline continuation: `<intraline>* <line-ending> <intraline>*`, or return `-1`. */
function matchLineContinuation(src: string, afterSlash: number): number {
  const n = src.length;
  let j = afterSlash;
  while (j < n && isIntralineWs(src.charCodeAt(j))) j++;
  if (j >= n) return -1;
  const cc = src.charCodeAt(j);
  if (cc === 13 /* \r */) {
    j += src.charCodeAt(j + 1) === 10 /* \n */ ? 2 : 1;
  } else if (cc === 10 /* \n */) {
    j += 1;
  } else {
    return -1;
  }
  while (j < n && isIntralineWs(src.charCodeAt(j))) j++;
  return j;
}

/** Decode a single R7RS hex scalar digit run without `;`, returning `null` if invalid or surrogate. */
export function decodeHexScalar(hex: string): string | null {
  if (hex.length === 0) return null;
  for (let i = 0; i < hex.length; i++) {
    if (!isAsciiHex(hex.charCodeAt(i))) return null;
  }
  const cp = Number.parseInt(hex, 16);
  if (!Number.isFinite(cp) || cp > 0x10_ff_ff || (cp >= 0xd8_00 && cp <= 0xdf_ff)) return null;
  return String.fromCodePoint(cp);
}

/**
 * Decode the raw interior of an R7RS double-quoted string (without surrounding `"`).
 * Handles R7RS §6.7 / §7.1.1 escapes (`\a`, `\b`, `\t`, `\n`, `\r`, `\"`, `\\`, `\|`,
 * `\x<hex>;`, intraline `\` line continuations), literal tabs, and CRLF/CR → LF normalization.
 */
export function decodeSchemeString(rawInner: string): DecodeResult {
  const out: string[] = [];
  const n = rawInner.length;
  for (let i = 0; i < n; i++) {
    const cc = rawInner.charCodeAt(i);
    if (cc === 13 /* \r */) {
      if (rawInner.charCodeAt(i + 1) === 10 /* \n */) i++;
      out.push("\n");
      continue;
    }
    if (cc !== 92 /* \ */) {
      out.push(rawInner[i]!);
      continue;
    }
    if (i + 1 >= n) {
      return { ok: false, code: "E-STRING-ESCAPE", message: "trailing backslash in string literal", offset: i };
    }
    const cont = matchLineContinuation(rawInner, i + 1);
    if (cont !== -1) {
      i = cont - 1;
      continue;
    }
    const esc = rawInner.charCodeAt(i + 1);
    const mapped = SINGLE_CHAR_ESCAPES[esc];
    if (mapped !== undefined) {
      out.push(mapped);
      i++;
      continue;
    }
    if (esc === 120 /* x */) {
      const hex = parseHexScalarEscape(rawInner, i + 2, "E-STRING-ESCAPE");
      if (!hex.ok) return hex;
      out.push(hex.value);
      i = hex.nextIndex - 1;
      continue;
    }
    const escChar = rawInner[i + 1]!;
    const msg =
      esc === 117 /* u */
        ? String.raw`invalid escape '\u' in R7RS string literal — use R7RS hex escape '\x<hex>;'`
        : `invalid escape sequence '\\${escChar}' in string literal`;
    return { ok: false, code: "E-STRING-ESCAPE", message: msg, offset: i };
  }
  return { ok: true, value: out.join("") };
}

/** Tolerant R7RS string decoder for IDE/lint paths: never throws, keeps malformed escapes verbatim. */
export function decodeSchemeStringTolerant(rawInner: string): string {
  const out: string[] = [];
  const n = rawInner.length;
  for (let i = 0; i < n; i++) {
    const cc = rawInner.charCodeAt(i);
    if (cc === 13 /* \r */) {
      if (rawInner.charCodeAt(i + 1) === 10 /* \n */) i++;
      out.push("\n");
      continue;
    }
    if (cc !== 92 /* \ */ || i + 1 >= n) {
      out.push(rawInner[i]!);
      continue;
    }
    const cont = matchLineContinuation(rawInner, i + 1);
    if (cont !== -1) {
      i = cont - 1;
      continue;
    }
    const esc = rawInner.charCodeAt(i + 1);
    const mapped = SINGLE_CHAR_ESCAPES[esc];
    if (mapped !== undefined) {
      out.push(mapped);
      i++;
      continue;
    }
    if (esc === 120 /* x */) {
      const hex = parseHexScalarEscape(rawInner, i + 2, "E-STRING-ESCAPE");
      if (hex.ok) {
        out.push(hex.value);
        i = hex.nextIndex - 1;
        continue;
      }
    }
    out.push("\\", rawInner[i + 1]!);
    i++;
  }
  return out.join("");
}

/**
 * Decode the raw interior of an R7RS bar-quoted symbol segment (without enclosing `|...|`).
 */
export function decodeBarSymbol(rawInner: string): DecodeResult {
  const out: string[] = [];
  const n = rawInner.length;
  for (let i = 0; i < n; i++) {
    const cc = rawInner.charCodeAt(i);
    if (cc !== 92 /* \ */) {
      out.push(rawInner[i]!);
      continue;
    }
    if (i + 1 >= n) {
      return { ok: false, code: "E-SYMBOL-BAR-ESCAPE", message: "trailing backslash inside |...| symbol", offset: i };
    }
    const cont = matchLineContinuation(rawInner, i + 1);
    if (cont !== -1) {
      i = cont - 1;
      continue;
    }
    const esc = rawInner.charCodeAt(i + 1);
    const mapped = SINGLE_CHAR_ESCAPES[esc];
    if (mapped !== undefined) {
      out.push(mapped);
      i++;
      continue;
    }
    if (esc === 120 /* x */) {
      const hex = parseHexScalarEscape(rawInner, i + 2, "E-SYMBOL-BAR-ESCAPE");
      if (!hex.ok) return hex;
      out.push(hex.value);
      i = hex.nextIndex - 1;
      continue;
    }
    return {
      ok: false,
      code: "E-SYMBOL-BAR-ESCAPE",
      message: `invalid escape '\\${rawInner[i + 1]!}' inside |...| symbol`,
      offset: i,
    };
  }
  return { ok: true, value: out.join("") };
}

/** One piece of a symbol token, tagged with whether it came from a `|...|` segment. */
export interface SymbolSegment {
  readonly text: string;
  readonly quoted: boolean;
}

/**
 * Decode a symbol token that may compose unquoted and `|...|` bar-quoted runs
 * (e.g. `|with\| bar|`, `a|b c|d`, `:|24|`, `||`).
 */
export function decodeComposedSymbolSegments(
  raw: string,
): { readonly ok: true; readonly segments: readonly SymbolSegment[] } | DecodeFailure {
  const segments: SymbolSegment[] = [];
  const n = raw.length;
  let plainStart = 0;
  let i = 0;
  while (i < n) {
    if (raw.charCodeAt(i) !== 124 /* | */) {
      i++;
      continue;
    }
    if (i > plainStart) {
      segments.push({ text: raw.slice(plainStart, i), quoted: false });
    }
    const barStart = i + 1;
    let j = barStart;
    while (j < n) {
      const cc = raw.charCodeAt(j);
      if (cc === 92 /* \ */) {
        j += 2;
        continue;
      }
      if (cc === 124 /* | */) break;
      j++;
    }
    if (j >= n || raw.charCodeAt(j) !== 124 /* | */) {
      return {
        ok: false,
        code: "E-UNTERMINATED",
        message: "unterminated bar-quoted symbol '|'",
        offset: i,
      };
    }
    const decoded = decodeBarSymbol(raw.slice(barStart, j));
    if (!decoded.ok) return decoded;
    segments.push({ text: decoded.value, quoted: true });
    i = j + 1;
    plainStart = i;
  }
  if (plainStart < n) {
    segments.push({ text: raw.slice(plainStart, n), quoted: false });
  }
  return { ok: true, segments };
}

/** Convenience wrapper decoding a possibly-composed `|...|` symbol into one string. */
export function decodeComposedSymbol(raw: string): DecodeResult {
  const segs = decodeComposedSymbolSegments(raw);
  if (!segs.ok) return segs;
  return { ok: true, value: segs.segments.map((s) => s.text).join("") };
}

const DELIM_OR_SPECIAL_CODES = new Set<number>([
  9,
  10,
  11,
  12,
  13,
  32, // whitespace
  40,
  41, // ( )
  91,
  93, // [ ]
  123,
  125, // { }
  34, // "
  59, // ;
  124, // |
  92, // \
  44, // ,
  96, // `
  39, // '
  35, // #
]);
const PLAIN_NUMBER_LOOKALIKE_RE = /^(?:[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?|[+-]?\d+\/\d+|[+-]?(?:inf|nan)\.0)$/i;

/** True if printing `name` unquoted could fail to re-read as the exact same symbol. */
export function needsBarQuoting(name: string): boolean {
  if (name.length === 0 || name === ".") return true;
  for (let i = 0; i < name.length; i++) {
    const cc = name.charCodeAt(i);
    if (cc < 32 || cc === 127 || DELIM_OR_SPECIAL_CODES.has(cc)) return true;
    // Also treat Unicode whitespace (e.g. NBSP, EM SPACE) as requiring quotes.
    if (cc > 127 && /\s/.test(name[i]!)) return true;
  }
  if (name.charCodeAt(0) === 58 /* : */ && name.length > 1) return false;
  if (PLAIN_NUMBER_LOOKALIKE_RE.test(name)) return true;
  return false;
}

/** Escape a symbol's characters for `|...|` representation (R7RS §7.1.1). */
export function escapeBarContent(name: string): string {
  const out: string[] = [];
  for (let i = 0; i < name.length; i++) {
    const cc = name.charCodeAt(i);
    if (cc === 124 /* | */) out.push(String.raw`\|`);
    else if (cc === 92 /* \ */) out.push("\\\\");
    else if (cc === 7) out.push(String.raw`\a`);
    else if (cc === 8) out.push(String.raw`\b`);
    else if (cc === 9) out.push(String.raw`\t`);
    else if (cc === 10) out.push(String.raw`\n`);
    else if (cc === 13) out.push(String.raw`\r`);
    else if (cc < 32 || cc === 127) out.push(String.raw`\x${cc.toString(16)};`);
    else out.push(name[i]!);
  }
  return out.join("");
}

/** Format `name` in R7RS external syntax so `parse(formatBarSymbol(name))` recovers `name`. */
export function formatBarSymbol(name: string): string {
  if (!needsBarQuoting(name)) return name;
  return `|${escapeBarContent(name)}|`;
}

/**
 * Encode `value` as an R7RS §6.7 double-quoted string literal (`"..."`) using
 * mnemonic escapes (`\\`, `\"`, `\a`, `\b`, `\t`, `\n`, `\r`) and `\x<hex>;`
 * for all remaining C0/DEL control characters (never JSON-only `\u` or `\f`).
 */
export function encodeSchemeString(value: string): string {
  const out: string[] = ['"'];
  for (let i = 0; i < value.length; i++) {
    const cc = value.charCodeAt(i);
    if (cc === 92 /* \ */) out.push("\\\\");
    else if (cc === 34 /* " */) out.push(String.raw`\"`);
    else if (cc === 7) out.push(String.raw`\a`);
    else if (cc === 8) out.push(String.raw`\b`);
    else if (cc === 9) out.push(String.raw`\t`);
    else if (cc === 10) out.push(String.raw`\n`);
    else if (cc === 13) out.push(String.raw`\r`);
    else if (cc < 32 || cc === 127) out.push(String.raw`\x${cc.toString(16)};`);
    else out.push(value[i]!);
  }
  out.push('"');
  return out.join("");
}

/** Format an unboxed JS number in canonical R7RS external syntax (`-0.0`, `+nan.0`, `+inf.0`, `-inf.0`). */
export function formatSchemeNumber(n: number): string {
  if (Number.isNaN(n)) return "+nan.0";
  if (n === Infinity) return "+inf.0";
  if (n === -Infinity) return "-inf.0";
  if (Object.is(n, -0)) return "-0.0";
  return String(n);
}

const CANONICAL_NAMED_CHARS: Readonly<Record<string, string>> = {
  "\u0007": String.raw`#\alarm`,
  "\b": String.raw`#\backspace`,
  "\u007F": String.raw`#\delete`,
  "\u001B": String.raw`#\escape`,
  "\n": String.raw`#\newline`,
  "\0": String.raw`#\null`,
  "\r": String.raw`#\return`,
  " ": String.raw`#\space`,
  "\t": String.raw`#\tab`,
};

/** Format a single character value in R7RS character-literal syntax (`#\space`, `#\x1`, `#\a`). */
export function formatCharLiteral(ch: string): string {
  const named = CANONICAL_NAMED_CHARS[ch];
  if (named !== undefined) return named;
  if ([...ch].length === 1) {
    const cp = ch.codePointAt(0)!;
    if (cp < 32 || cp === 127) return String.raw`#\x${cp.toString(16)}`;
  }
  return `#\\${ch}`;
}
