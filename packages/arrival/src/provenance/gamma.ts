/**
 * γ = `hermeticApply(wire, ingress)`: apply the wire lambda to recorded ingress
 * in a hermetic env on a SILENT run (doors/discipline on, stream emission
 * off). Routes through `RustExecSession.hermeticApplyWire` by default when
 * Wasm is ready, `ARRIVAL_ENGINE !== "ts"`, and inputs are Wasm-compatible;
 * otherwise runs through the TS `hermeticEnv` composition:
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
import { ABool } from "../values/primitives/ABool.js";
import { AExact } from "../values/primitives/AExact.js";
import { AInexact } from "../values/primitives/AInexact.js";
import { nil } from "../values/primitives/ANil.js";
import { AString } from "../values/primitives/AString.js";
import { AValue, mergeProvenance } from "../values/primitives/AValue.js";
import { AVector } from "../values/primitives/AVector.js";
import { toJS } from "../membrane/rosetta.js";
import { isArrivalWasmReady } from "../wasm-host/engine-loader.js";
import type { RustExecSession } from "../wasm-host/session.js";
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

const WASM_INCOMPATIBLE = Symbol("wasm-incompatible");
const LAMBDA_SOURCE_RE = /^\s*\(\s*lambda\b/;

const hermeticSessionCache: { promise: Promise<RustExecSession> | null } = { promise: null };

async function getHermeticRustSession(): Promise<RustExecSession> {
  if (hermeticSessionCache.promise === null) {
    hermeticSessionCache.promise = (async () => {
      const { RustExecSession: Session } = await import("../wasm-host/session.js");
      return Session.create();
    })().catch((err) => {
      hermeticSessionCache.promise = null;
      throw err;
    });
  }
  return hermeticSessionCache.promise;
}

function encodeHermeticIngressValue(value: unknown, provAcc: Set<number>): unknown {
  if (value instanceof AValue && value.provenance.size > 0) {
    for (const id of value.provenance) provAcc.add(id);
  }
  if (value === nil || value === null) return null;
  if (value instanceof AExact) {
    return value.denom === 1 && Number.isSafeInteger(value.num) ? value.num : WASM_INCOMPATIBLE;
  }
  if (value instanceof AInexact) {
    return Number.isFinite(value.real) && !Number.isInteger(value.real) ? value.real : WASM_INCOMPATIBLE;
  }
  if (value instanceof ABool) return value.valueOf();
  if (value instanceof AString) return value.valueOf();
  if (value instanceof AVector) {
    if (value.evalElements) return WASM_INCOMPATIBLE;
    const out: unknown[] = [];
    for (const item of value.__vector__) {
      const enc = encodeHermeticIngressValue(item, provAcc);
      if (enc === WASM_INCOMPATIBLE) return WASM_INCOMPATIBLE;
      out.push(enc);
    }
    return out;
  }
  if (typeof value === "boolean" || typeof value === "string") return value;
  if (typeof value === "number") {
    if (!Number.isFinite(value)) return WASM_INCOMPATIBLE;
    return Number.isInteger(value) ? (Number.isSafeInteger(value) ? value : WASM_INCOMPATIBLE) : value;
  }
  return WASM_INCOMPATIBLE;
}

function tryPrepareWasmApply(
  opts: HermeticApplyOptions,
): { readonly ingress: Record<string, unknown>; readonly prov: Set<number> } | null {
  if (typeof process !== "undefined" && process.env?.ARRIVAL_ENGINE === "ts") return null;
  if (!isArrivalWasmReady()) return null;
  const { wire, ingress, basePacks, config } = opts;
  if (basePacks.length > 0 || config !== undefined) return null;
  if (wire.params.length >= 2 && !LAMBDA_SOURCE_RE.test(wire.source)) return null;

  const encoded: Record<string, unknown> = {};
  const prov = new Set<number>();
  for (const name of wire.params) {
    const val = encodeHermeticIngressValue(ingress[name], prov);
    if (val === WASM_INCOMPATIBLE) return null;
    encoded[name] = val;
  }
  return { ingress: encoded, prov };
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

  const wasmPlan = tryPrepareWasmApply(opts);
  if (wasmPlan !== null) {
    const session = await getHermeticRustSession();
    const wireOpts = prelude.length > 0 ? { boxedResults: true, prelude } : { boxedResults: true };
    const boxed = (await session.hermeticApplyWire(wire.source, wasmPlan.ingress, wireOpts)) as SchemeValue;
    const stamped =
      wasmPlan.prov.size > 0 && boxed instanceof AValue
        ? boxed.withProvenance(mergeProvenance(boxed.provenance, wasmPlan.prov))
        : boxed;
    return toJS(stamped);
  }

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
