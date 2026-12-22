/**
 * Live compiler `EmitRule` definitions for the 22 stdlib symbols that carry
 * residual-lite lowering rules. Keyed by Scheme symbol name.
 *
 *   • numeric (12): `+`, `-`, `*`, `/`, `quotient`, `modulo`, `=`, `<`, `>`, `<=`, `>=`, `zero?`
 *   • lists    (5): `map`, `cons`, `length`, `apply`, `list-ref`
 *   • equality (4): `equal?`, `not`, `pair?`, `null?`
 *   • srfi-1   (1): `filter`
 */

import type { EmitRule } from "../emit/emit-rule.js";
import {
  ArrayLit,
  Arrow,
  Bin,
  Binding,
  Call,
  Index,
  Lit,
  Member,
  Method,
  Ref,
  Spread,
  Un,
  type BinOp,
  type R,
} from "../emit/residual-lite.js";
import { exactly, freshBinding, provesArray } from "./pack-helpers.js";

// ── §7 one-number: + - * / — left folds, zero ctx reads ─────────────────────────────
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
    // r is nonzero and its sign differs from n's.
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
    if (args.length < 2) return Lit(true);
    if (args.length === 2) return Bin("===", args[0]!, args[1]!);
    let chain: R = Bin("===", args[0]!, args[1]!);
    for (let i = 2; i < args.length; i++) chain = Bin("&&", chain, Bin("===", args[i - 1]!, args[i]!));
    return chain;
  },
};

// ── §7 fact-gated: < <= > >= — Law A, argFacts-gated ────────────────────────────────
function compareEmitRule(sym: "<" | ">" | "<=" | ">="): EmitRule<R> {
  return {
    call: (args, ctx) => {
      if (args.length < 2) return Lit(true);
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
const zeroEmitRule: EmitRule<R> = {
  call: (args, ctx) => {
    const [n] = exactly(ctx, "zero?", args, 1);
    return ctx.argFacts[0]?.numeric === true ? Bin("===", n!, Lit(0)) : Call(ctx.runtime("zero?"), [n!]);
  },
};

// ── Lists: cons / map / apply / length / list-ref ───────────────────────────────────
const provesScalar = (f: { stringy?: true; numeric?: true; boolean?: true } | undefined): boolean =>
  f?.stringy === true || f?.numeric === true || f?.boolean === true;

const consEmitRule: EmitRule<R> = {
  call: (args, ctx) => {
    const [x, xs] = exactly(ctx, "cons", args, 2);
    const tail = ctx.argFacts[1];
    if (provesArray(tail)) return ArrayLit([x!, Spread(xs!)]);
    if (provesScalar(tail)) return ArrayLit([x!, xs!]);
    return Call(ctx.runtime("cons"), [x!, xs!]);
  },
};

const mapEmitRule: EmitRule<R> = {
  call: (args, ctx) => {
    if (args.length < 2)
      ctx.door(
        `\`map\` wants a function and at least one list, got ${args.length} argument${args.length === 1 ? "" : "s"}`,
      );
    const [f, ...lists] = args;
    if (lists.length === 1) return Method(lists[0]!, "map", [f!]);
    const el = freshBinding(ctx, "item");
    const idx = freshBinding(ctx, "i");
    const rest = lists.slice(1).map((l) => Index(l, Ref(idx)));
    return Method(lists[0]!, "map", [Arrow([el, idx], Call(f!, [Ref(el), ...rest]))]);
  },
};

const FOLD_OPS: Readonly<Record<string, { readonly op: BinOp; readonly identity: number }>> = {
  "+": { op: "+", identity: 0 },
  "*": { op: "*", identity: 1 },
};

const applyEmitRule: EmitRule<R> = {
  call: (args, ctx) => {
    if (args.length < 2) ctx.door("`apply` wants a function and a trailing argument list");
    const f = args[0]!;
    const last = args.at(-1)!;
    if (args.length === 2 && f.t === "RuntimeRef") {
      const fold = FOLD_OPS[f.symbol];
      if (fold !== undefined) {
        const acc = freshBinding(ctx, "acc");
        const item = freshBinding(ctx, "item");
        return Method(last, "reduce", [Arrow([acc, item], Bin(fold.op, Ref(acc), Ref(item))), Lit(fold.identity)]);
      }
    }
    return Call(f, [...args.slice(1, -1), Spread(last)]);
  },
};

const lengthEmitRule: EmitRule<R> = {
  call: (args, ctx) => {
    const [xs] = exactly(ctx, "length", args, 1);
    return provesArray(ctx.argFacts[0]) ? Member(xs!, "length") : Call(ctx.runtime("length"), [xs!]);
  },
};

const listRefEmitRule: EmitRule<R> = {
  call: (args, ctx) => {
    const [xs, k] = exactly(ctx, "list-ref", args, 2);
    return provesArray(ctx.argFacts[0]) ? Index(xs!, k!) : Call(ctx.runtime("list-ref"), [xs!, k!]);
  },
};

// ── Equality: not / null? / pair? / equal? ──────────────────────────────────────────
const notEmitRule: EmitRule<R> = {
  call: (args, ctx) => {
    const [c] = exactly(ctx, "not", args, 1);
    return ctx.config.register === "read" || ctx.argFacts[0]?.boolean === true
      ? Un("!", c!)
      : Bin("===", c!, Lit(false));
  },
};

const nullQEmitRule: EmitRule<R> = {
  call: (args, ctx) => {
    const [xs] = exactly(ctx, "null?", args, 1);
    return provesArray(ctx.argFacts[0]) ? Bin("===", Member(xs!, "length"), Lit(0)) : Call(ctx.runtime("null?"), [xs!]);
  },
};

const pairQEmitRule: EmitRule<R> = {
  call: (args, ctx) => {
    const [xs] = exactly(ctx, "pair?", args, 1);
    return provesArray(ctx.argFacts[0]) ? Bin(">", Member(xs!, "length"), Lit(0)) : Call(ctx.runtime("pair?"), [xs!]);
  },
};

const provesPrimitive = (f: { numeric?: true; stringy?: true; boolean?: true } | undefined): boolean =>
  f?.numeric === true || f?.stringy === true || f?.boolean === true;

const equalQEmitRule: EmitRule<R> = {
  call: (args, ctx) => {
    const [a, b] = exactly(ctx, "equal?", args, 2);
    return provesPrimitive(ctx.argFacts[0]) || provesPrimitive(ctx.argFacts[1])
      ? Bin("===", a!, b!)
      : Call(ctx.runtime("equal?"), [a!, b!]);
  },
};

// ── SRFI-1: filter ──────────────────────────────────────────────────────────────────
const filterEmitRule: EmitRule<R> = {
  call: (args, ctx) => {
    const [pred, xs] = exactly(ctx, "filter", args, 2);
    if (ctx.config.register === "read" || ctx.argFacts[0]?.boolean === true) {
      return Method(xs!, "filter", [pred!]);
    }
    const x = freshBinding(ctx, "x");
    return Method(xs!, "filter", [Arrow([x], Bin("!==", Call(pred!, [Ref(x)]), Lit(false)))]);
  },
};

export const STDLIB_EMIT_RULES: ReadonlyMap<string, EmitRule<R>> = new Map<string, EmitRule<R>>([
  // numeric (12)
  ["+", plusEmitRule],
  ["-", minusEmitRule],
  ["*", timesEmitRule],
  ["/", divideEmitRule],
  ["quotient", quotientEmitRule],
  ["modulo", moduloEmitRule],
  ["=", numEqEmitRule],
  ["<", ltEmitRule],
  [">", gtEmitRule],
  ["<=", lteEmitRule],
  [">=", gteEmitRule],
  ["zero?", zeroEmitRule],
  // lists (5)
  ["map", mapEmitRule],
  ["cons", consEmitRule],
  ["length", lengthEmitRule],
  ["apply", applyEmitRule],
  ["list-ref", listRefEmitRule],
  // equality (4)
  ["equal?", equalQEmitRule],
  ["not", notEmitRule],
  ["pair?", pairQEmitRule],
  ["null?", nullQEmitRule],
  // srfi-1 (1)
  ["filter", filterEmitRule],
]);
