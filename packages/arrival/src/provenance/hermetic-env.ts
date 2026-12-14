/**
 * Hermetic assembler for replay: γ applies a wire lambda to recorded ingress
 * under region discipline. Composition of `assembleRun` / `execState` /
 * `LexicalScope` over the self-hosted vocabulary path — not a second env stack.
 *
 *   1. `assembleRun` mints `RunContext` over `basePacks` as the function argument
 *      (tape decides roster). This module never folds `BASE_ROSTER` — callers that
 *      need standard base (`gamma.ts` / `replay.ts` / `replay-walk.ts`) fold it
 *      into `basePacks` at their own call site (`env/base-roster.ts`).
 *   2. Lexical root hangs below `preludeDefinesOf(runCtx)` when present (preserving
 *      capability `.spec.prelude` `(define …)` bindings), else `LexicalScope.fresh()`.
 *   3. PRELUDE — pure top-level defines as source (`buildPreludeSource`), evaluated
 *      via `execState` into `preludeScope` as REAL bindings.
 *   4. Ingress (when passed directly) binds into a FRESH CHILD of `preludeScope`,
 *      never mutating `preludeScope` itself (so prelude closures remain intact).
 *
 * Callers MUST partition with `classifyProgramPrelude` / `assertPreludeEligible`
 * first — a port-reaching define must never enter `prelude` (source smuggling).
 */
import invariant from "tiny-invariant";
import { isAmbientRuntime, type AmbientValue, type ResolvingAmbient } from "../env/AmbientRuntime.js";
import { LexicalScope, type LexicalScopeWithInternals, type SessionScope } from "../eval/LexicalScope.js";
import type { EnvCapability } from "../common/capability.js";
import type { EvalPreludeInto, EvalSchemeInto } from "../common/scheme-env.js";
import { assembleRun, preludeDefinesOf } from "../env/assemble-run.js";
import { execState, execInFrame } from "../eval/generator-exec.js";
import { disposeRunContext } from "../run/run-lifecycle.js";
import type { RunContext, RunEmission } from "../run/RunContext.js";

/** Bake seam for basePack `symbol.define` / `defineSyntax` — `execInFrame`, same
 *  internal path as generator-exec's capability bake (no public-exec bootstrap gate). */
const replayEvalScheme: EvalSchemeInto = (env, source, forms) => {
  invariant(isAmbientRuntime(env), "hermeticEnv: expected a concrete AmbientRuntime");
  return execInFrame((forms as readonly import("../values/types.js").SchemeValue[] | undefined) ?? source, env);
};

/** Bake seam for basePack `.spec.prelude` via assembleRun's per-run pass. */
const replayEvalPrelude: EvalPreludeInto = (env, source, runCtx) => {
  invariant(isAmbientRuntime(env), "hermeticEnv: expected a concrete AmbientRuntime");
  return execInFrame(source, env, runCtx);
};

/** Recorded port/slot payloads a wire's parameters resolve to — already-boxed
 *  `AmbientValue`s (`.bind`'s honest type), not raw JS. */
export type IngressBindings = Readonly<Record<string, AmbientValue>>;

/**
 * Hermetic handle: reusable `RunContext` (tuple-identity for multi-γ reuse) +
 * root scope. `capabilities`/`config` echoed so subsequent `exec` calls repeat
 * the identical assemble-run reuse tuple.
 */
export interface HermeticEnv {
  readonly runCtx: RunContext;
  readonly scope: SessionScope;
  readonly capabilities: readonly EnvCapability[];
  readonly config?: object;
  /**
   * LEASE a hermetic base over the same packs/prelude, distinct from this one and from every
   * other outstanding lease. A run handle executes one call at a time, so a replay closure
   * APPLIED inside a γ (a native procedure running on this base's run) — possibly several at once
   * (`map` callbacks) — must instantiate on a different run each. Pooled: released bases are reused.
   */
  readonly lease: () => Promise<HermeticLease>;
  /** Tear down this hermetic base's `RunContext` and any pooled child leases. */
  readonly dispose: () => Promise<void>;
}

export interface HermeticLease {
  readonly env: HermeticEnv;
  readonly release: () => void;
}

const envByRun = new WeakMap<RunContext, HermeticEnv>();

/** Lease for a call running ON `running` (a run minted by some `hermeticEnv`); `fallback` stands in
 *  for a foreign run. */
export function leaseNestedEnv(fallback: HermeticEnv, running: RunContext): Promise<HermeticLease> {
  return (envByRun.get(running) ?? fallback).lease();
}

export async function hermeticEnv(
  basePacks: readonly EnvCapability[],
  prelude: string,
  ingress: IngressBindings = {},
  config?: object,
  /** A SILENT emission target — carries only the coordinate + closure sites so closure calls open
   *  windows (never writes: the run is silent). Playback replay addresses payloads by them. */
  emission?: RunEmission,
): Promise<HermeticEnv> {
  // Own RunContext (not via execState, which would dispose it at its call's end) —
  // must outlive prelude eval and every later γ against this base.
  const runCtx = await assembleRun({
    capabilities: basePacks,
    config,
    evalScheme: replayEvalScheme,
    evalPrelude: replayEvalPrelude,
    // Hermetic γ: region-silent, value-plane eager stamps (P19 — flags ride the run, not a global).
    silent: true,
    eagerStamps: true,
    emission,
  });
  const defines = preludeDefinesOf(runCtx);
  const preludeScope = (
    defines === undefined
      ? LexicalScope.fresh("provenance-hermetic-replay")
      : LexicalScope.for(defines.child("provenance-hermetic-replay") as ResolvingAmbient)
  ) as LexicalScopeWithInternals<SessionScope>;
  try {
    // Prelude as ordinary top-level into persistent root (header: non-discarded bindings).
    if (prelude.length > 0) {
      await execState(prelude, { capabilities: basePacks, config, scope: preludeScope, runCtx });
    }
  } catch (error) {
    await disposeRunContext(runCtx);
    throw error;
  }
  const ingressEntries = Object.entries(ingress);
  let rootScope: SessionScope = preludeScope;
  if (ingressEntries.length > 0) {
    const ingressScope = preludeScope.child("provenance-hermetic-ingress") as LexicalScopeWithInternals<SessionScope>;
    for (const [name, value] of ingressEntries) ingressScope.env.bind(name, value);
    rootScope = ingressScope;
  }
  const free: HermeticEnv[] = [];
  const allLeased: HermeticEnv[] = [];
  const env: HermeticEnv = {
    runCtx,
    scope: rootScope,
    capabilities: basePacks,
    config,
    lease: async () => {
      let leased = free.pop();
      if (leased === undefined) {
        leased = await hermeticEnv(basePacks, prelude, {}, config, emission);
        allLeased.push(leased);
      }
      let released = false;
      return {
        env: leased,
        release: () => {
          if (released) return;
          released = true;
          free.push(leased);
        },
      };
    },
    dispose: async () => {
      await disposeRunContext(runCtx);
      for (const l of allLeased) await l.dispose();
    },
  };
  envByRun.set(runCtx, env);
  return env;
}
