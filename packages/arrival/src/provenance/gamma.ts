/**
 * γ = `hermeticApply(wire, ingress)`: apply the wire lambda to recorded ingress
 * in a hermetic env on a SILENT run (doors/discipline on, stream emission
 * off). Named composition, not new machinery:
 *
 *   1. `hermeticEnv` — base packs + program prelude on fresh `RunContext`/`LexicalScope`;
 *   2. ingress bound in a per-wire child scope (ONLY `wire.params`, never polluting prelude);
 *   3. textual application `` `(${wire.source} ${params…})` `` using R7RS bar-quoted param
 *      names, followed by `base.dispose()` on exit.
 *
 * Wire-locality (checked at emission by `unevalWire`) guarantees
 * `FV(body) ⊆ params ∪ prelude ∪ hermetic-base`. This runner relies on that
 * closure; it does not re-verify it.
 */
import { formatBarSymbol } from "@here.build/arrival-syntax";
import invariant from "tiny-invariant";
import { exec, execState, parseSync } from "../eval/generator-exec.js";
import type { ParsedProgram } from "../eval/exec-phases.js";
import type { EnvCapability } from "../common/capability.js";
import { BASE_ROSTER } from "../env/base-roster.js";
import type { SchemeValue } from "../values/types.js";
import { hermeticEnv, type HermeticEnv, type IngressBindings } from "./hermetic-env.js";
import type { LexicalScopeWithInternals } from "../eval/LexicalScope.js";
import { IngressBindingError } from "../errors.js";
import { contentHash } from "./store/hash.js";
import type { EmittedWire } from "./wireframe/types.js";

/** Wire + name-keyed ingress (never positional — params are `unevalWire` port/slot
 *  names) + hermetic static layers. `basePacks`/`prelude` required, never defaulted:
 *  a forgotten prelude replays against the wrong static layer. */
export interface HermeticApplyOptions {
  readonly wire: EmittedWire;
  readonly ingress: IngressBindings;
  readonly basePacks: readonly EnvCapability[];
  readonly prelude: string;
  readonly config?: object;
}

/**
 * γ on a silent hermetic run. Returns peeled egress (`exec` → plain JS) for comparison
 * with recorded mint payloads (`apply(wire, recorded ingress) === recorded egress`).
 *
 * Missing ingress for a declared param is a caller bug — fails here via
 * `IngressBindingError`, not as an opaque unbound-variable deep in `exec`.
 */
export async function hermeticApply(opts: HermeticApplyOptions): Promise<unknown> {
  const { wire, ingress, basePacks, prelude, config } = opts;
  assertIngressCovers(wire, ingress);
  // Standard-base fold is THIS call site's job — `hermeticEnv` never hardcodes
  // `BASE_ROSTER` (see that module). Live ambient always inherited full base.
  const base = await hermeticEnv([...basePacks, ...BASE_ROSTER], prelude, {}, config);
  try {
    const wireScope = base.scope.child(`gamma-wire-${wire.span}`) as LexicalScopeWithInternals<typeof base.scope>;
    for (const name of wire.params) wireScope.env.bind(name, ingress[name]!);
    const [egress] = await exec(wireApplication(wire), {
      capabilities: base.capabilities,
      config: base.config,
      scope: wireScope,
      runCtx: base.runCtx,
      program: getCachedWireAst(wire),
    });
    return egress;
  } finally {
    await base.dispose();
  }
}

// ── Boxed γ face (replay walks many wires against one prebuilt base) ─────────
// `hermeticApply` peels for value equality. Laws that need provenance stamps use
// `applyWireInEnv`: same apply idiom, boxed `SchemeValue`, caller owns silent
// region + one hermetic base, per-wire child-scope ingress.

function assertIngressCovers(wire: EmittedWire, ingress: IngressBindings): void {
  for (const name of wire.params) {
    if (!Object.hasOwn(ingress, name)) throw new IngressBindingError(wire.span, name);
  }
}

function wireApplication(wire: EmittedWire): string {
  return wire.params.length > 0 ? `(${wire.source} ${wire.params.map(formatBarSymbol).join(" ")})` : `(${wire.source})`;
}

const MAX_WIRE_AST_CACHE = 4096;
const WIRE_AST_CACHE = new Map<string, ParsedProgram>();

/** Content digest for the closed wire application `(wire.source ...wire.params)`. */
function wireLensHash(wire: EmittedWire): string {
  return contentHash("lens-v1", wireApplication(wire));
}

/** Cached parsed AST for `wireApplication(wire)` keyed by `wireLensHash(wire)` (bounded LRU). */
function getCachedWireAst(wire: EmittedWire): ParsedProgram {
  const key = wireLensHash(wire);
  const hit = WIRE_AST_CACHE.get(key);
  if (hit !== undefined) {
    WIRE_AST_CACHE.delete(key);
    WIRE_AST_CACHE.set(key, hit);
    return hit;
  }
  const program: ParsedProgram = { forms: parseSync(wireApplication(wire)), strict: false };
  if (WIRE_AST_CACHE.size >= MAX_WIRE_AST_CACHE) {
    const oldest = WIRE_AST_CACHE.keys().next().value;
    if (oldest !== undefined) WIRE_AST_CACHE.delete(oldest);
  }
  WIRE_AST_CACHE.set(key, program);
  return program;
}

/**
 * γ against a prebuilt hermetic base; returns BOXED egress (provenance intact).
 * Caller owns the base (empty ingress), minted silent by `hermeticEnv`.
 * Each call binds ONLY this wire's declared `params` in a FRESH child of `base.scope`.
 * Reuses `runCtx` + the same capabilities/config tuple `hermeticEnv` minted.
 */
export async function applyWireInEnv(
  base: HermeticEnv,
  wire: EmittedWire,
  ingress: IngressBindings,
): Promise<SchemeValue> {
  assertIngressCovers(wire, ingress);
  const wireScope = base.scope.child(`gamma-wire-${wire.span}`) as LexicalScopeWithInternals<typeof base.scope>;
  for (const name of wire.params) wireScope.env.bind(name, ingress[name]!);
  const state = await execState(wireApplication(wire), {
    capabilities: base.capabilities,
    config: base.config,
    scope: wireScope,
    runCtx: base.runCtx,
    program: getCachedWireAst(wire),
  });
  const boxed = state.values.at(-1);
  invariant(boxed !== undefined, "applyWireInEnv: a wire application evaluates exactly one form — exec returned none");
  return boxed;
}
