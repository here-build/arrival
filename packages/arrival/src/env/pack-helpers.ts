// Shared env-layer helpers for capability packs.
import type { EmitCtx } from "../emit/emit-rule.js";
import type { Binding, R } from "../emit/residual-lite.js";

/** Placeholder JS impl for native/rosetta/sequence stdlib procedures whose runtime body lives in Rust/Wasm. */
export function rustStdlibImpl(name: string): (..._args: unknown[]) => never {
  return () => {
    throw new Error(`"${name}" is a Rust/Wasm stdlib procedure and has no legacy JS runtime body.`);
  };
}

// ── Emit-rule helpers (shared by the lists / numeric / equality / srfi-1 rules) ──

/** Fixed-arity refusal: wrong arity is a static defect → `ctx.door`, not a walker
 *  crash on `undefined`. */
export function exactly<T>(ctx: EmitCtx<R>, sym: string, args: readonly T[], n: number): readonly T[] {
  if (args.length !== n) ctx.door(`\`${sym}\` wants exactly ${n} argument${n === 1 ? "" : "s"}, got ${args.length}`);
  return args;
}

/** `EmitCtx.fresh` is typed `unknown` in arrival core (residual algebra stays in the
 *  compiler package); cast once to Binding — no rule touches `fresh` raw. */
export function freshBinding(ctx: EmitCtx<R>, hint: string): Binding {
  return ctx.fresh(hint) as Binding;
}

/** Argument fact proves an array representation (list / pair / non-empty list). */
export const provesArray = (f: { list?: true; pair?: true; nonEmptyList?: true } | undefined): boolean =>
  f?.list === true || f?.pair === true || f?.nonEmptyList === true;
