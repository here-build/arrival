// scheme-env — the SCHEME-AWARE layer over the pure C3 kernel (kernel.ts).
//
// The kernel is env-agnostic: a pack's `apply(env)` may do anything, but the kernel
// itself never touches `env` or knows what scheme is. This module adds the ENV TYPE
// CONTRACT (`SchemeEnv`) a scheme env-build needs on top of that seam, WITHOUT
// modifying the kernel — the surface a pack contributes to, defined here (not
// imported from arrival-scheme) so the dependency only ever points arrival-scheme →
// arrival-scheme-env, never back (no cycle).
//
// The evaluator is INJECTED (`EvalSchemeInto`/`EvalPreludeInto`): arrival-scheme's
// `exec(src,{env})` satisfies it. This module never imports the interpreter, so it
// stays the lower, dependency-free layer the base sandbox can be re-expressed in
// terms of. Capability `symbols`/`prelude` bake through the vocabulary path directly —
// no separate bootstrap-lowering step.

import type { RunContext } from "../run/RunContext.js";
import type { MaybePromise } from "../types/utility.js";

/** The minimal surface a scheme-env pack touches. arrival-scheme's `AmbientRuntime`
 *  satisfies this structurally — packs type against THIS, not the concrete class.
 *
 *  Deliberately NO `set`/`inherit`/`merge` member: the env is hermetic — born (assembled) and
 *  read only from JS, never mutated or extended (docs/environments.md §HERMETIC). This contract is
 *  defined HERE, not imported from arrival-scheme, so the dependency only ever points
 *  arrival-scheme → arrival-scheme-env (no cycle). A pack contributes bindings DECLARATIVELY
 *  (`symbols`/`bootstrap`); binding is the assembly machinery's own act, through
 *  `AmbientRuntime.bind` / `.child` / `.root` (the concrete internals class, never barrel-exported). */
export interface SchemeEnv {
  get(name: string, options?: { throwError?: boolean }): unknown;
  /** Own bound names of THIS scope layer (string keys + symbols), not chained. The
   *  per-layer primitive `allBoundNames` walks; a consumer wanting only own-scope
   *  names (e.g. inspecting a freshly-minted child frame) reads this directly. */
  list(): (string | symbol)[];
  /** Every name bound anywhere up this scope's `__parent__` chain, de-duplicated
   *  (a closer layer's name appears once). Encapsulates the chain-walk so a consumer
   *  reflecting the full vocabulary (the MCP discovery schema) never pokes the
   *  internal `__parent__`/`list` machinery itself. Unsorted — the caller orders. */
  allBoundNames(): (string | symbol)[];
}

/** Evaluate scheme `source` (or optional pre-parsed AST `forms` preserving spans) into `env`.
 *  arrival-scheme's `execInFrame` is the canonical implementation; injected so this package is evaluator-agnostic. */
export type EvalSchemeInto<E = SchemeEnv> = (
  env: E,
  source: string,
  forms?: readonly unknown[],
) => MaybePromise<unknown>;

/** Evaluate PER-RUN PRELUDE `source` into `env`, THREADED WITH THIS RUN'S `runCtx`
 *  (`env/assemble-run.ts`'s `assembleRun`). Distinct from {@link EvalSchemeInto} — which stays
 *  runCtx-less because it also serves `symbol.define`'s Pass-2 bake, a BUILD-time (per-tuple,
 *  shared-across-runs) eval with no run to carry — this callback exists because a prelude's
 *  resource-touching verb (the loader's extension registry, a preludeOnly registration verb)
 *  must spawn/read THIS run's `capabilityResources` bag, not a bystander run's. arrival-scheme's
 *  `exec(source, { env, runCtx, skipBootstrapWait: true })` satisfies it (see
 *  `generator-exec.ts`'s `preludeEvalScheme`). */
export type EvalPreludeInto<E = SchemeEnv> = (env: E, source: string, runCtx: RunContext) => MaybePromise<unknown>;
