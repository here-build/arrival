/**
 * R7RS numeric core — declarative contracts and Compiler `emit:` rules only.
 * Runtime bodies live in Rust/Wasm (`rustStdlibImpl`).
 */

import * as z from "../../common/scheme-zod/index.js";
import dedent from "dedent";
import type { Contract } from "../../common/symbols/_bake.js";
import { EnvCapability } from "../../common/capability.js";
import type { EmitRule } from "../../emit/emit-rule.js";
import { Arrow, Bin, Binding, Call, Lit, Method, Ref, Un, type BinOp, type R } from "../../emit/residual-lite.js";
import { exactly, freshBinding, rustStdlibImpl } from "../pack-helpers.js";

// ── Bitwise — DOORED: here lieth the dragons ─────────────────────────────────────────
// Scheme exact integers are safe-range JS numbers, and JS's native bitwise operators
// (`|` `&` `^` `~` `<<` `>>`) silently coerce their operands to 32 BITS — every result on
// a value wider than 2^31 is silent corruption, precisely the wrong-value class the
// one-number representation exists to abolish. Correct wide bitwise needs the arbitrary-precision ALU that representation
// deliberately gave up. Arrival's domain (LLM orchestration) has produced zero demand for
// bitwise (no in-repo .scm uses it); when a real demand lands, implement via split-limb
// words over safe integers — NEVER via the JS operators. Until then: doors, not dragons.
const BITWISE_DOOR =
  "doored under the one-number representation (safe-integer exacts, no bigints): JS bitwise operators truncate to 32 bits — silent corruption above 2^31; here lieth the dragons. See the Bitwise section note in env/r7rs/numeric.ts";

// ── Declarative contract shapes ──────────────────────────────────────────────────────

function contractOf<
  const I extends readonly z.ZodTypeAny[],
  O extends z.ZodTypeAny,
  Rest extends z.ZodTypeAny | undefined = undefined,
>(input: I, out: O, inputRest?: Rest): Contract<I, readonly [O], Rest> {
  return { input, inputRest, output: [z.pipe(out)], effectful: false };
}

const BIN_NUM_CONTRACT = contractOf([z.schemeNumber, z.schemeNumber], z.schemeNumber);
const UNARY_NUM_CONTRACT = contractOf([z.schemeNumber], z.schemeNumber);
const VARIADIC_NUM_CONTRACT = contractOf([], z.schemeNumber, z.schemeNumber);
const ONE_PLUS_NUM_CONTRACT = contractOf([z.schemeNumber], z.schemeNumber, z.schemeNumber);
const CHAIN_CMP_CONTRACT = contractOf([z.schemeNumber], z.boolean, z.schemeNumber);
const UNARY_NUM_PRED_CONTRACT = contractOf([z.schemeNumber], z.boolean);
const UNARY_INT_PRED_CONTRACT = contractOf([z.integer], z.boolean);
const BIN_LOOSE_NUM_CONTRACT = contractOf([z.looseNumber, z.looseNumber], z.schemeNumber);
const UNARY_TRANSCENDENTAL_CONTRACT = contractOf([z.looseNumber], z.inexact);
const VARIADIC_TRANSCENDENTAL_CONTRACT = contractOf([z.looseNumber], z.inexact, z.looseNumber);

/** Type-predicate contracts — total boolean at runtime; dual type-guard harvest.
 *  Every scheme number (exact AND inexact) decodes to a plain JS `number` — there is
 *  no JS-side type that distinguishes "exact" from "inexact" (that distinction is a
 *  scheme-plane box-class fact, not a JS shape one), so `NUMBER_GUARD`/`EXACT_GUARD`
 *  both narrow to `number`, never `bigint`. */
const NUMBER_GUARD = {
  input: [z.schemeValue],
  output: [z.pipe(z.boolean)],
  effectful: false,
  type: dedent`
          {
            (x: unknown): x is number;
            <T>(x: T): x is Extract<T, number>;
          }
        `,
} as const;
const EXACT_GUARD = NUMBER_GUARD;
const INEXACT_GUARD = NUMBER_GUARD;

const QUOTIENT_REMAINDER_PRODUCT_CONTRACT = {
  input: [z.schemeNumber, z.schemeNumber],
  output: [z.pipe(z.pair)],
  effectful: false,
} as const;

/** exact-integer-sqrt → (s . r); one non-neg exact integer input. */
const EXACT_ISQRT_PRODUCT_CONTRACT = {
  input: [z.schemeNumber],
  output: [z.pipe(z.pair)],
  effectful: false,
} as const;

const ONE_ARG_NUM_OUTPUT_CONTRACT = {
  input: [z.schemeNumber],
  output: [z.pipe(z.schemeNumber)],
  effectful: false,
} as const;

/** `rationalize` — two scheme numbers in, one out. */
const TWO_ARG_NUM_OUTPUT_CONTRACT = {
  input: [z.schemeNumber, z.schemeNumber],
  output: [z.pipe(z.schemeNumber)],
  effectful: false,
} as const;

/** `inexact`/`exact->inexact` — output `z.inexact` (narrower than the generic
 *  scheme-number union). */
const INEXACT_CONTRACT = {
  input: [z.schemeNumber],
  output: [z.pipe(z.inexact)],
  effectful: false,
} as const;

/** `exact`/`inexact->exact` — output `z.exact` (narrower than the generic
 *  scheme-number union). */
const EXACT_CONTRACT = {
  input: [z.schemeNumber],
  output: [z.pipe(z.exact)],
  effectful: false,
} as const;

/** `number->string` — returns a boxed AString carrying operand provenance. */
const NUMBER_TO_STRING_CONTRACT = {
  input: [z.schemeNumber, z.schemeNumber.optional()],
  output: [z.pipe(z.string)],
  effectful: false,
} as const;

// ════════════════════════════════════════════════════════════════════════════
// Contract.emit — + / - / * / / quotient / modulo / = / comparisons / zero?
// Residual-lite constructors from emit/. Law W (sync-shaped, never mint Await).
//
// + - * / quotient modulo = are unconditional (no argFacts branch): §7 one-number
// law fixes the algorithm per symbol. Comparisons and zero? are fact-gated (Law A).
// ════════════════════════════════════════════════════════════════════════════

// ── §7 one-number: + - * / — left folds, zero ctx reads ─────────────────────────────
// One JS number payload; left folds print flat (`a + b + c`).
const foldBin = (op: BinOp, args: readonly R[]): R => args.reduce((acc, a) => Bin(op, acc, a));

const plusEmitRule: EmitRule<R> = {
  // (+) → 0 (the additive identity); (+ x) → x itself — no operator node emitted.
  call: (args) => (args.length === 0 ? Lit(0) : foldBin("+", args)),
};

const timesEmitRule: EmitRule<R> = {
  call: (args) => (args.length === 0 ? Lit(1) : foldBin("*", args)),
};

const minusEmitRule: EmitRule<R> = {
  // R7RS `-` wants ≥ 1 argument; unary is negation.
  call: (args, ctx) =>
    args.length === 0
      ? ctx.door("`-` wants at least 1 argument")
      : args.length === 1
        ? Un("-", args[0]!)
        : foldBin("-", args),
};

const divideEmitRule: EmitRule<R> = {
  // `/` is plain JS division (§7 — the interpreter's exact-rational richness is
  // interpreter-plane; the artifact divides). Unary is the R7RS reciprocal: (/ x) → 1 / x.
  call: (args, ctx) =>
    args.length === 0
      ? ctx.door("`/` wants at least 1 argument")
      : args.length === 1
        ? Bin("/", Lit(1), args[0]!)
        : foldBin("/", args),
};

const quotientEmitRule: EmitRule<R> = {
  call: (args, ctx) => {
    const [a, b] = exactly(ctx, "quotient", args, 2);
    // Global Math via minted Binding — walker's frame pre-seeds Math/Error/Promise
    // so a user binding named Math disambiguates instead of shadowing.
    return Method(Ref(Binding("Math")), "trunc", [Bin("/", a!, b!)]);
  },
};

const moduloEmitRule: EmitRule<R> = {
  call: (args, ctx) => {
    const [a, n] = exactly(ctx, "modulo", args, 2);
    // JS `%` is a REMAINDER (sign-of-dividend); floor-modulo corrects it by `+ n` only when
    // r is nonzero and its sign differs from n's. The textbook `((a % n) + n) % n` computes
    // `r + n` first, which leaves the safe-integer range for n near 2^53 (a=2^53-2,
    // n=2^53-1 → wrong); here `r + n` happens only in the sign-differs case, where
    // |r + n| < |n|, so it is exact. Residual-lite has no conditional or comma node, so the
    // value-select is `(differs && r + n) || r` — sound because r + n is nonzero there
    // (|r| < |n|). `a` and `n` are each evaluated exactly ONCE (call-site operands may carry
    // effects): both bind as IIFE params, the remainder as a nested one.
    const pa = freshBinding(ctx, "a");
    const pn = freshBinding(ctx, "n");
    const pr = freshBinding(ctx, "r");
    const [ra, rn, rr] = [Ref(pa), Ref(pn), Ref(pr)];
    const differs = Bin("&&", Bin("!==", rr, Lit(0)), Bin("!==", Bin("<", rr, Lit(0)), Bin("<", rn, Lit(0))));
    const select = Bin("||", Bin("&&", differs, Bin("+", rr, rn)), rr);
    const inner = Arrow([pa, pn], Call(Arrow([pr], select), [Bin("%", ra, rn)]));
    return Call(inner, [a!, n!]);
  },
};

const numEqEmitRule: EmitRule<R> = {
  call: (args) => {
    // R7RS: a 0/1-ary comparison is vacuously true (degenerate — a lowered operand
    // residual is discarded here; sound for the pure slice corpus).
    if (args.length < 2) return Lit(true);
    if (args.length === 2) return Bin("===", args[0]!, args[1]!);
    // n-ary: a === b && b === c — middle operands appear twice; §2.2 licenses pure
    // double-evaluation (a perf note, not a correctness bug; temps are effect-
    // discipline, not mutation-discipline). `(= 1 1.0)` → `1 === 1.0` → true, natively
    // correct under the one-number representation (Appendix B).
    let chain: R = Bin("===", args[0]!, args[1]!);
    for (let i = 2; i < args.length; i++) chain = Bin("&&", chain, Bin("===", args[i - 1]!, args[i]!));
    return chain;
  },
};

// ── §7 fact-gated: < <= > >= — Law A, argFacts-gated (unlike =/+/-/*//) ──────────────
// `=` is unconditional: looseCompare("=", numEqOp) has no FL-Ord fallback; nil is
// ===-comparable under §7. Relationals use wrapOrd — also dispatches non-numeric Ord
// (strings/chars/DateTime via tf(lte)) and nilOrderCompare (nil-as-bottom), neither
// of which JS's raw < <= > >= replicate. UNPROVEN operand may be nil or non-numeric
// Ord → bare JS operator wrong. ONLY when EVERY operand proves numeric (∀-over-union,
// nil-excluding) is the raw JS op the scheme numeric comparison. Else full runtime.
function compareEmitRule(sym: "<" | ">" | "<=" | ">="): EmitRule<R> {
  return {
    call: (args, ctx) => {
      // R7RS: 0/1-ary comparison is vacuously true.
      if (args.length < 2) return Lit(true);
      // ALL-OR-NOTHING over the whole call (middle ops appear twice — no split chain).
      const allNumeric = args.every((_, i) => ctx.argFacts[i]?.numeric === true);
      if (!allNumeric) return Call(ctx.runtime(sym), args);
      if (args.length === 2) return Bin(sym, args[0]!, args[1]!);
      let chain: R = Bin(sym, args[0]!, args[1]!);
      for (let i = 2; i < args.length; i++) chain = Bin("&&", chain, Bin(sym, args[i - 1]!, args[i]!));
      return chain;
    },
  };
}

const ltEmitRule = compareEmitRule("<");
const gtEmitRule = compareEmitRule(">");
const lteEmitRule = compareEmitRule("<=");
const gteEmitRule = compareEmitRule(">=");

// ── §7 fact-gated: zero? ────────────────────────────────────────────────────────────
// Same gate: unproven may be non-numeric (x === 0 is the wrong question) → shim's
// coerceNumeric+door. Proven numeric → `x === 0`.
const zeroEmitRule: EmitRule<R> = {
  call: (args, ctx) => {
    const [n] = exactly(ctx, "zero?", args, 1);
    return ctx.argFacts[0]?.numeric === true ? Bin("===", n!, Lit(0)) : Call(ctx.runtime("zero?"), [n!]);
  },
};

export default EnvCapability.define("scheme/numeric", {
  symbols: (symbol) => ({
    // ── Arithmetic ──────────────────────────────────────────────────────────────
    "+": symbol.native`+: variadic sum (0 with no args)`(
      { ...VARIADIC_NUM_CONTRACT, emit: plusEmitRule },
      rustStdlibImpl("+"),
    ),
    "-": symbol.native`-: difference; unary negates`(
      { ...ONE_PLUS_NUM_CONTRACT, emit: minusEmitRule },
      rustStdlibImpl("-"),
    ),
    "*": symbol.native`*: variadic product (1 with no args)`(
      { ...VARIADIC_NUM_CONTRACT, emit: timesEmitRule },
      rustStdlibImpl("*"),
    ),
    "/": symbol.native`/: division; unary is reciprocal`(
      { ...ONE_PLUS_NUM_CONTRACT, emit: divideEmitRule },
      rustStdlibImpl("/"),
    ),
    quotient: symbol.native`quotient: integer quotient truncated toward zero`(
      { ...BIN_NUM_CONTRACT, emit: quotientEmitRule },
      rustStdlibImpl("quotient"),
    ),
    remainder: symbol.native`remainder: remainder of truncating division`(
      BIN_NUM_CONTRACT,
      rustStdlibImpl("remainder"),
    ),
    modulo: symbol.native`modulo: modulo (sign of divisor)`(
      { ...BIN_NUM_CONTRACT, emit: moduloEmitRule },
      rustStdlibImpl("modulo"),
    ),
    "floor-quotient": symbol.native`floor-quotient: quotient toward negative infinity`(
      BIN_NUM_CONTRACT,
      rustStdlibImpl("floor-quotient"),
    ),
    "floor-remainder": symbol.native`floor-remainder: remainder of floor division`(
      BIN_NUM_CONTRACT,
      rustStdlibImpl("floor-remainder"),
    ),
    "truncate-quotient": symbol.native`truncate-quotient: quotient truncated toward zero`(
      BIN_NUM_CONTRACT,
      rustStdlibImpl("truncate-quotient"),
    ),
    "truncate-remainder": symbol.native`truncate-remainder: remainder of truncating division`(
      BIN_NUM_CONTRACT,
      rustStdlibImpl("truncate-remainder"),
    ),
    numerator: symbol.native`numerator: numerator of a rational`(UNARY_NUM_CONTRACT, rustStdlibImpl("numerator")),
    denominator: symbol.native`denominator: denominator of a rational`(
      UNARY_NUM_CONTRACT,
      rustStdlibImpl("denominator"),
    ),
    square: symbol.native`square: n * n`(UNARY_NUM_CONTRACT, rustStdlibImpl("square")),
    "exact-integer-sqrt": symbol.native`exact-integer-sqrt: (s . r) with s² ≤ n < (s+1)² and n = s² + r`(
      EXACT_ISQRT_PRODUCT_CONTRACT,
      rustStdlibImpl("exact-integer-sqrt"),
    ),
    rationalize: symbol.native`rationalize: simplest rational within e of x`(
      TWO_ARG_NUM_OUTPUT_CONTRACT,
      rustStdlibImpl("rationalize"),
    ),
    "make-rectangular": symbol.native`make-rectangular: DOORED (complex unsupported)`(
      BIN_LOOSE_NUM_CONTRACT,
      rustStdlibImpl("make-rectangular"),
    ),
    "make-polar": symbol.native`make-polar: DOORED (complex unsupported)`(
      BIN_LOOSE_NUM_CONTRACT,
      rustStdlibImpl("make-polar"),
    ),
    "real-part": symbol.native`real-part: DOORED (complex unsupported)`(
      UNARY_NUM_CONTRACT,
      rustStdlibImpl("real-part"),
    ),
    "imag-part": symbol.native`imag-part: DOORED (complex unsupported)`(
      UNARY_NUM_CONTRACT,
      rustStdlibImpl("imag-part"),
    ),
    magnitude: symbol.native`magnitude: DOORED (complex unsupported)`(UNARY_NUM_CONTRACT, rustStdlibImpl("magnitude")),
    angle: symbol.native`angle: DOORED (complex unsupported)`(UNARY_NUM_CONTRACT, rustStdlibImpl("angle")),
    abs: symbol.native`abs: absolute value`(UNARY_NUM_CONTRACT, rustStdlibImpl("abs")),
    gcd: symbol.native`gcd: greatest common divisor (non-negative)`(VARIADIC_NUM_CONTRACT, rustStdlibImpl("gcd")),
    lcm: symbol.native`lcm: least common multiple (non-negative)`(VARIADIC_NUM_CONTRACT, rustStdlibImpl("lcm")),
    expt: symbol.native`expt: exponentiation`(BIN_NUM_CONTRACT, rustStdlibImpl("expt")),
    max: symbol.native`max: maximum (inexactness contagious)`(ONE_PLUS_NUM_CONTRACT, rustStdlibImpl("max")),
    min: symbol.native`min: minimum (inexactness contagious)`(ONE_PLUS_NUM_CONTRACT, rustStdlibImpl("min")),

    // ── Comparison (numeric core + FL-Ord fallback + nil-tolerant overlay) ────────
    "=": symbol.native`=: numeric equality (nil-tolerant)`(
      { ...CHAIN_CMP_CONTRACT, emit: numEqEmitRule },
      rustStdlibImpl("="),
    ),
    "<": symbol.native`<: strictly increasing (FL-Ord fallback, nil-tolerant)`(
      { ...CHAIN_CMP_CONTRACT, emit: ltEmitRule },
      rustStdlibImpl("<"),
    ),
    ">": symbol.native`>: strictly decreasing`({ ...CHAIN_CMP_CONTRACT, emit: gtEmitRule }, rustStdlibImpl(">")),
    "<=": symbol.native`<=: non-decreasing`({ ...CHAIN_CMP_CONTRACT, emit: lteEmitRule }, rustStdlibImpl("<=")),
    ">=": symbol.native`>=: non-increasing`({ ...CHAIN_CMP_CONTRACT, emit: gteEmitRule }, rustStdlibImpl(">=")),

    // ── Sign / parity predicates (throwing — coerce then test) ───────────────────
    "zero?": symbol.native`zero?: #t iff n is zero`(
      { ...UNARY_NUM_PRED_CONTRACT, emit: zeroEmitRule },
      rustStdlibImpl("zero?"),
    ),
    "positive?": symbol.native`positive?: #t iff n > 0`(UNARY_NUM_PRED_CONTRACT, rustStdlibImpl("positive?")),
    "negative?": symbol.native`negative?: #t iff n < 0`(UNARY_NUM_PRED_CONTRACT, rustStdlibImpl("negative?")),
    "odd?": symbol.native`odd?: #t iff n is odd`(UNARY_INT_PRED_CONTRACT, rustStdlibImpl("odd?")),
    "even?": symbol.native`even?: #t iff n is even`(UNARY_INT_PRED_CONTRACT, rustStdlibImpl("even?")),

    // ── R7RS tower-type predicates (total — a non-number is #f, not an error) ─────
    "complex?": symbol.native`complex?: always #f (complex tower omitted)`(NUMBER_GUARD, rustStdlibImpl("complex?")),
    "real?": symbol.native`real?: #t for any number (reals-only tower)`(NUMBER_GUARD, rustStdlibImpl("real?")),
    "rational?": symbol.native`rational?: #t for finite reals`(NUMBER_GUARD, rustStdlibImpl("rational?")),
    "integer?": symbol.native`integer?: #t for integer values (exact or inexact)`(
      NUMBER_GUARD,
      rustStdlibImpl("integer?"),
    ),
    "exact?": symbol.native`exact?: #t for exact numbers`(EXACT_GUARD, rustStdlibImpl("exact?")),
    "inexact?": symbol.native`inexact?: #t for inexact numbers`(INEXACT_GUARD, rustStdlibImpl("inexact?")),
    "exact-integer?": symbol.native`exact-integer?: #t for exact integers`(
      EXACT_GUARD,
      rustStdlibImpl("exact-integer?"),
    ),
    "finite?": symbol.native`finite?: #t for finite numbers`(NUMBER_GUARD, rustStdlibImpl("finite?")),
    "infinite?": symbol.native`infinite?: #t for ±infinity`(INEXACT_GUARD, rustStdlibImpl("infinite?")),
    "nan?": symbol.native`nan?: #t for NaN`(INEXACT_GUARD, rustStdlibImpl("nan?")),

    // ── Rounding ─────────────────────────────────────────────────────────────────
    floor: symbol.native`floor: largest integer ≤ n`(UNARY_NUM_CONTRACT, rustStdlibImpl("floor")),
    ceiling: symbol.native`ceiling: smallest integer ≥ n`(UNARY_NUM_CONTRACT, rustStdlibImpl("ceiling")),
    truncate: symbol.native`truncate: integer toward zero`(UNARY_NUM_CONTRACT, rustStdlibImpl("truncate")),
    round: symbol.native`round: nearest integer, ties to even`(UNARY_NUM_CONTRACT, rustStdlibImpl("round")),

    // ── Transcendentals ──────────────────────────────────────────────────────────
    sqrt: symbol.native`sqrt: square root (exact for perfect squares)`(UNARY_NUM_CONTRACT, rustStdlibImpl("sqrt")),
    exp: symbol.native`exp: e raised to n`(UNARY_TRANSCENDENTAL_CONTRACT, rustStdlibImpl("exp")),
    log: symbol.native`log: natural log, or log base`(VARIADIC_TRANSCENDENTAL_CONTRACT, rustStdlibImpl("log")),
    sin: symbol.native`sin: sine (radians)`(UNARY_TRANSCENDENTAL_CONTRACT, rustStdlibImpl("sin")),
    cos: symbol.native`cos: cosine (radians)`(UNARY_TRANSCENDENTAL_CONTRACT, rustStdlibImpl("cos")),
    tan: symbol.native`tan: tangent (radians)`(UNARY_TRANSCENDENTAL_CONTRACT, rustStdlibImpl("tan")),
    asin: symbol.native`asin: arc sine`(UNARY_TRANSCENDENTAL_CONTRACT, rustStdlibImpl("asin")),
    acos: symbol.native`acos: arc cosine`(UNARY_TRANSCENDENTAL_CONTRACT, rustStdlibImpl("acos")),
    atan: symbol.native`atan: arc tangent, or atan2`(VARIADIC_TRANSCENDENTAL_CONTRACT, rustStdlibImpl("atan")),

    // ── Bitwise — DOORED (see the dragons note above) ─────────────────────────────
    "bitwise-and": symbol.notImplemented`bitwise-and: ${BITWISE_DOOR}`,
    "bitwise-ior": symbol.notImplemented`bitwise-ior: ${BITWISE_DOOR}`,
    "bitwise-xor": symbol.notImplemented`bitwise-xor: ${BITWISE_DOOR}`,
    "bitwise-not": symbol.notImplemented`bitwise-not: ${BITWISE_DOOR}`,
    "arithmetic-shift": symbol.notImplemented`arithmetic-shift: ${BITWISE_DOOR}`,

    // ── Inline misc ops ──────────────────────────────────────────────────────────
    "floor/": symbol.native`floor/: floor quotient and remainder as pair (q . r)`(
      QUOTIENT_REMAINDER_PRODUCT_CONTRACT,
      rustStdlibImpl("floor/"),
    ),
    "truncate/": symbol.native`truncate/: truncate quotient and remainder as pair (q . r)`(
      QUOTIENT_REMAINDER_PRODUCT_CONTRACT,
      rustStdlibImpl("truncate/"),
    ),
    "number?": symbol.native`number?: #t for any number`(NUMBER_GUARD, rustStdlibImpl("number?")),
    "1+": symbol.native`1+: increment by one`(ONE_ARG_NUM_OUTPUT_CONTRACT, rustStdlibImpl("1+")),
    "1-": symbol.native`1-: decrement by one`(ONE_ARG_NUM_OUTPUT_CONTRACT, rustStdlibImpl("1-")),
    inexact: symbol.native`inexact: exact→inexact conversion`(INEXACT_CONTRACT, rustStdlibImpl("inexact")),
    exact: symbol.native`exact: inexact→exact conversion`(EXACT_CONTRACT, rustStdlibImpl("exact")),
    "exact->inexact": symbol.native`exact->inexact: R5RS spelling of inexact`(
      INEXACT_CONTRACT,
      rustStdlibImpl("exact->inexact"),
    ),
    "inexact->exact": symbol.native`inexact->exact: R5RS spelling of exact`(
      EXACT_CONTRACT,
      rustStdlibImpl("inexact->exact"),
    ),
    "number->string": symbol.native`number->string: format a number in a radix`(
      NUMBER_TO_STRING_CONTRACT,
      rustStdlibImpl("number->string"),
    ),
  }),
});
