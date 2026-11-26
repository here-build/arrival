// Pure token→value parsers for the Scheme numeric tower (exact/inexact, rational, complex, radix
// prefixes), string literals, characters, and symbols. No I/O, no lexer state — given a token string,
// returns the boxed value. Numeric-grammar helpers originate from the heritage reader.
import { decodeComposedSymbolSegments, decodeHexScalar, decodeSchemeString } from "@here.build/arrival-syntax";
import invariant from "tiny-invariant";
import { schemeFalse, schemeTrue } from "../values/primitives/ABool.js";
import { AString } from "../values/primitives/AString.js";
import { ASymbol } from "../values/primitives/ASymbol.js";
import { AExact } from "../values/primitives/AExact.js";
import { AInexact } from "../values/primitives/AInexact.js";
import { EMPTY_PROVENANCE } from "../values/primitives/AValue.js";
import { complexDoor } from "../values/numbers.js";
import { mintExact } from "../values/mint-numeric.js";
import { ParseError, Unterminated, strictGate, type SourceLocation } from "../errors.js";
import { complex_re, float_re, int_re, parsable_contants, pre_num_parse_re, rational_re } from "./lexical-grammar.js";
import { ACharacter } from "../values/primitives/ACharacter.js";
import type { SchemeValue } from "../values/types.js";

const RADIX_BIGINT: Record<number, { re: RegExp; prefix: string }> = {
  2: { re: /^[01]+$/, prefix: "0b" },
  8: { re: /^[0-7]+$/, prefix: "0o" },
  10: { re: /^\d+$/, prefix: "" },
  16: { re: /^[0-9a-f]+$/i, prefix: "0x" },
};

// Radix-aware bigint parser — the only consumer is the exact/rational/float parsers below.
function parseBigInt(str: string, radix: number = 10): bigint {
  let body = str.trim();
  const negative = body.startsWith("-");
  if (negative || body.startsWith("+")) {
    body = body.slice(1);
  }
  const spec = RADIX_BIGINT[radix];
  if (spec !== undefined && body.length > 0 && spec.re.test(body)) {
    const value = BigInt(`${spec.prefix}${body}`);
    return negative ? -value : value;
  }
  let result = 0n;
  const base = BigInt(radix);
  for (const char of body.toLowerCase()) {
    const digit = Number.parseInt(char, radix);
    invariant(!Number.isNaN(digit), `Invalid digit '${char}' for radix ${radix}`);
    result = result * base + BigInt(digit);
  }
  return negative ? -result : result;
}

// Safe-integer gate for exact literals: a source literal whose exact magnitude would leave `Number.isSafeInteger`
// range THROWS a teaching ParseError rather than silently truncating or minting an
// impossible AExact component — the RATIO design has no bignum escape hatch.
// parse_rational/parse_integer/parse_float here are the one number-literal parser: the reader's
// LIVE path, also called by `string->number` (env/r7rs/strings.ts).
const PARSE_SAFE_MAX = BigInt(Number.MAX_SAFE_INTEGER);
const PARSE_SAFE_MIN = BigInt(Number.MIN_SAFE_INTEGER);

function exactOverflowInLiteral(original: string): never {
  throw new ParseError(
    `exact literal ${original} exceeds safe-integer range — write it inexact (use #i, or an inexact form) if approximation is acceptable`,
    undefined,
    "E-NUMERIC-OVERFLOW",
  );
}

// Gates a magnitude read EXACTLY via `parseBigInt` (arbitrarily many source digits, no
// per-digit float rounding) before it is ever narrowed to a `number` — sound because a
// bigint magnitude outside [PARSE_SAFE_MIN, PARSE_SAFE_MAX] can never round back INTO
// that range on conversion (same argument as AExact.cmp's overflow fallback: rounding
// only ever lands on a representable neighbor of equal-or-greater distance from zero).
function toSafeExactComponent(magnitude: bigint, original: string): number {
  if (magnitude > PARSE_SAFE_MAX || magnitude < PARSE_SAFE_MIN) exactOverflowInLiteral(original);
  return Number(magnitude);
}

function gcdBigInt(a: bigint, b: bigint): bigint {
  let x = a < 0n ? -a : a;
  let y = b < 0n ? -b : b;
  while (y !== 0n) {
    const t = x % y;
    x = y;
    y = t;
  }
  return x === 0n ? 1n : x;
}

const EXACT_DECIMAL_RE = /^([+-]?)(?:(\d+)(?:\.(\d*))?|\.(\d+))(?:e([+-]?\d+))?$/i;

function parseExactDecimalAsRatio(body: string, original: string, loc?: SourceLocation): AExact {
  const m = EXACT_DECIMAL_RE.exec(body);
  if (!m) {
    throw new ParseError(`Invalid exact decimal literal: ${original}`, loc, "E-NUMERIC-CONSTANT");
  }
  const negative = m[1] === "-";
  const intDigits = m[2] ?? "0";
  const fracDigits = m[3] ?? m[4] ?? "";
  const rawDigits = `${intDigits}${fracDigits}`.replace(/^0+/, "");
  if (rawDigits.length === 0) {
    return mintExact(0, 1, undefined, "parse float", loc);
  }
  const exp = (m[5] ? Number.parseInt(m[5], 10) : 0) - fracDigits.length;
  if (!Number.isSafeInteger(exp) || Math.abs(exp) > 30) {
    exactOverflowInLiteral(original);
  }
  const coeff = BigInt(rawDigits);
  let numBig: bigint;
  let denomBig: bigint;
  if (exp >= 0) {
    numBig = coeff * 10n ** BigInt(exp);
    denomBig = 1n;
  } else {
    const rawDenom = 10n ** BigInt(-exp);
    const g = gcdBigInt(coeff, rawDenom);
    numBig = coeff / g;
    denomBig = rawDenom / g;
  }
  if (negative) numBig = -numBig;
  return mintExact(
    toSafeExactComponent(numBig, original),
    toSafeExactComponent(denomBig, original),
    undefined,
    "parse float",
    loc,
  );
}

function num_pre_parse(arg: string): {
  radix?: number;
  inexact?: boolean;
  exact?: boolean;
  number?: string;
} {
  const parts = arg.match(pre_num_parse_re);
  const options: {
    radix?: number;
    inexact?: boolean;
    exact?: boolean;
    number?: string;
  } = {};
  if (parts![1]) {
    // eslint-disable-next-line unicorn/prefer-spread -- prefix flags are ASCII source units (`split("")`), not code points
    const type = new Set(parts![1].replaceAll("#", "").toLowerCase().split(""));
    if (type.has("x")) {
      options.radix = 16;
    } else if (type.has("o")) {
      options.radix = 8;
    } else if (type.has("b")) {
      options.radix = 2;
    } else if (type.has("d")) {
      options.radix = 10;
    }
    if (type.has("i")) {
      options.inexact = true;
    }
    if (type.has("e")) {
      options.exact = true;
    }
  }
  options.number = parts![2];
  return options;
}

// The exported numeric parsers are DUAL-USE (the reader's leaf path AND the live
// `string->number` in env/r7rs/strings.ts) — hence the optional trailing `loc`: the
// reader passes the literal's own source span; the runtime caller omits it (a
// runtime-computed number has no source span of its own).
export function parse_rational(arg: string, radix = 10, loc?: SourceLocation): AExact | AInexact {
  const parse = num_pre_parse(arg);
  const parts = parse.number!.split("/");
  const r = parse.radix || radix;
  const numBig = parseBigInt(parts[0], r);
  const denomBig = parseBigInt(parts[1], r);
  if (denomBig === 0n) {
    throw new ParseError(`Invalid rational literal '${arg}': denominator cannot be zero`, loc, "E-NUMERIC-CONSTANT");
  }
  if (parse.inexact) {
    return new AInexact(Number(numBig) / Number(denomBig), EMPTY_PROVENANCE, loc);
  }
  // Components gated BEFORE the mint (never decline-to-parse: a rejected rational token
  // must throw, not fall through to `parse_symbol` — the named hazard of the one-number design).
  return mintExact(
    toSafeExactComponent(numBig, arg),
    toSafeExactComponent(denomBig, arg),
    undefined,
    "parse rational",
    loc,
  );
}

export function parse_integer(arg: string, radix = 10, loc?: SourceLocation): AExact | AInexact {
  const parse = num_pre_parse(arg);
  const r = parse.radix || radix;
  if (parse.inexact) {
    return new AInexact(Number.parseInt(parse.number!, r), EMPTY_PROVENANCE, loc);
  }
  return mintExact(toSafeExactComponent(parseBigInt(parse.number!, r), arg), 1, undefined, "parse integer", loc);
}

function parse_character(arg: string, loc?: SourceLocation): ACharacter {
  const payload = arg.slice(2);
  if (payload.length === 0) {
    throw new ParseError(String.raw`Empty character literal '#\'`, loc, "E-CHAR-INVALID");
  }
  const codepoints = [...payload];
  if (codepoints.length === 1) {
    return new ACharacter(payload, EMPTY_PROVENANCE, loc);
  }
  if ((payload[0] === "x" || payload[0] === "X") && /^[0-9a-f]+$/i.test(payload.slice(1))) {
    const decoded = decodeHexScalar(payload.slice(1));
    if (decoded === null) {
      throw new ParseError(`Invalid Unicode scalar value in character literal '${arg}'`, loc, "E-CHAR-INVALID");
    }
    return new ACharacter(decoded, EMPTY_PROVENANCE, loc);
  }
  const lower = payload.toLowerCase();
  if (Object.hasOwn(ACharacter.__names__, lower)) {
    return new ACharacter(lower, EMPTY_PROVENANCE, loc);
  }
  if (/^u[0-9a-f]{4}$/i.test(payload)) {
    throw new ParseError(
      String.raw`Invalid character literal '${arg}' — R7RS uses hex scalar notation #\x${payload.slice(1)}, not #\u...`,
      loc,
      "E-CHAR-INVALID",
    );
  }
  throw new ParseError(`Unknown character name '${arg}'`, loc, "E-CHAR-INVALID");
}

export function parse_float(arg: string, loc?: SourceLocation): AExact | AInexact {
  const parse = num_pre_parse(arg);
  if (parse.exact && !parse.inexact) {
    return parseExactDecimalAsRatio(parse.number!, arg, loc);
  }
  return new AInexact(Number.parseFloat(parse.number!), EMPTY_PROVENANCE, loc);
}

export function parse_complex(_arg: string, _radix = 10): AExact | AInexact {
  // Complex literals are DOORED — arrival is reals-only (R7RS § 6.2.3 permits
  // omitting complex). The reader recognized the complex shape upstream (complex_re);
  // here we reject it with the teaching message instead of building a complex value.
  // Even a zero-imaginary literal (3+0i) is complex-tower notation we don't support —
  // write the real (3). `string->number` catches this and returns #f per R7RS
  // "not a number"; a literal in source surfaces the door.
  return complexDoor();
}

function parse_string(token: string, loc?: SourceLocation): AString {
  const decoded = decodeSchemeString(token.slice(1, -1));
  if (!decoded.ok) {
    throw new ParseError(decoded.message, loc, decoded.code);
  }
  const str = new AString(decoded.value, EMPTY_PROVENANCE, loc);
  str.freeze();
  return str;
}

function parse_symbol(arg: string, loc?: SourceLocation): ASymbol {
  if (!arg.includes("|")) {
    return new ASymbol(arg);
  }
  const decoded = decodeComposedSymbolSegments(arg);
  if (!decoded.ok) {
    if (decoded.code === "E-UNTERMINATED") {
      throw new Unterminated(decoded.message, loc);
    }
    throw new ParseError(decoded.message, loc, decoded.code);
  }
  const name = decoded.segments.map((s) => s.text).join("");
  if (decoded.segments[0]?.quoted === true && name.startsWith("#:")) {
    return ASymbol.plain(name);
  }
  return new ASymbol(name);
}

// ── Self-evaluating literal constants ──
// Hoisted to module scope so every `+inf.0` / `-inf.0` / `+nan.0` in source shares ONE instance.
// MUST stay boxed SchemeInexact, not raw JS numbers: a bare primitive leaks an un-AValue past
// the parser and breaks every downstream consumer that assumes numerics are SchemeExact/
// SchemeInexact (`is_inexact`, numeric operators in env/r7rs/numeric.ts, provenance algebra).
const nan = new AInexact(Number.NaN);
const posInf = new AInexact(Number.POSITIVE_INFINITY);
const negInf = new AInexact(Number.NEGATIVE_INFINITY);

const constants: Record<string, SchemeValue> = {
  "#t": schemeTrue,
  "#f": schemeFalse,
  "#true": schemeTrue,
  "#false": schemeFalse,
  "+inf.0": posInf,
  "-inf.0": negInf,
  "+nan.0": nan,
  "-nan.0": nan,
  ...parsable_contants,
};

// ── Token → value dispatch ──
// Constants first, then string, then the `#`-prefixed family (char), then the numeric tower;
// anything that falls through is a symbol. Order matters — the cheap `Object.hasOwn` and prefix tests
// gate the expensive numeric regexes.
const FOREIGN_HEX_RE = /^[+-]?0x([0-9a-f_]+)$/i;
const FOREIGN_BIN_RE = /^[+-]?0b([01_]+)$/i;
const FOREIGN_OCT_RE = /^[+-]?0o([0-7_]+)$/i;
const FOREIGN_UNDERSCORE_NUM_RE = /^[+-]?\d+(?:_\d+)+(?:\.\d+(?:_\d+)*)?$/;

export function parse_argument(arg: string, strict = false, loc?: SourceLocation): SchemeValue {
  if (arg === "#void" || arg === "#null") {
    strictGate(
      { strict },
      { op: "reader-literal", rule: `\`${arg}' has no R7RS reader syntax — it is a loose-mode-only literal` },
    );
  }
  if (Object.hasOwn(constants, arg)) {
    return constants[arg];
  }
  const lower = arg.toLowerCase();
  if (lower === "+inf.0" || lower === "#i+inf.0") return posInf;
  if (lower === "-inf.0" || lower === "#i-inf.0") return negInf;
  if (lower === "+nan.0" || lower === "-nan.0" || lower === "#i+nan.0" || lower === "#i-nan.0") return nan;
  if (lower === "#e+inf.0" || lower === "#e-inf.0" || lower === "#e+nan.0" || lower === "#e-nan.0") {
    throw new ParseError(`no exact representation for '${arg}'`, loc, "E-NUMERIC-CONSTANT");
  }
  if (/^"[\s\S]*"$/.test(arg)) {
    return parse_string(arg, loc);
  }
  if (arg.startsWith("#\\")) {
    return parse_character(arg, loc);
  }
  if (/[0-9a-f]|[+-]i/i.test(arg)) {
    if (arg.match(int_re)) {
      return parse_integer(arg, 10, loc);
    }
    if (float_re.test(arg)) {
      return parse_float(arg, loc);
    }
    if (arg.match(rational_re)) {
      return parse_rational(arg, 10, loc);
    }
    if (arg.match(complex_re)) {
      return parse_complex(arg);
    }
  }
  if (/^#[iexobd]/i.test(arg)) {
    throw new ParseError(`Invalid numeric constant: ${arg}`, loc, "E-NUMERIC-CONSTANT");
  }
  if (arg.startsWith("#")) {
    if (arg.length > 2 && arg.startsWith("#:") && !arg.startsWith("#::")) {
      return parse_symbol(arg, loc);
    }
    throw new ParseError(`Unknown reader '#' form '${arg}'`, loc, "E-READER-UNKNOWN-SHARP");
  }
  if (!arg.includes("|")) {
    const hexMatch = FOREIGN_HEX_RE.exec(arg);
    if (hexMatch) {
      throw new ParseError(
        `'${arg}' uses C/JS/Python hex syntax — R7RS writes #x${hexMatch[1]!.replaceAll("_", "")} instead.`,
        loc,
        "E-NUMERIC-FOREIGN-LITERAL",
      );
    }
    const binMatch = FOREIGN_BIN_RE.exec(arg);
    if (binMatch) {
      throw new ParseError(
        `'${arg}' uses C/JS/Python binary syntax — R7RS writes #b${binMatch[1]!.replaceAll("_", "")} instead.`,
        loc,
        "E-NUMERIC-FOREIGN-LITERAL",
      );
    }
    const octMatch = FOREIGN_OCT_RE.exec(arg);
    if (octMatch) {
      throw new ParseError(
        `'${arg}' uses JS/Python octal syntax — R7RS writes #o${octMatch[1]!.replaceAll("_", "")} instead.`,
        loc,
        "E-NUMERIC-FOREIGN-LITERAL",
      );
    }
    if (FOREIGN_UNDERSCORE_NUM_RE.test(arg)) {
      throw new ParseError(
        `'${arg}' uses underscore digit separators — write plain digits without underscores (${arg.replaceAll("_", "")}).`,
        loc,
        "E-NUMERIC-FOREIGN-LITERAL",
      );
    }
  }
  return parse_symbol(arg, loc);
}
