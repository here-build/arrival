// symbol.rosetta — host fn in JS-land (decoded via contract codecs). Per-tag factory
// re-assembled into `symbol` by `./index.ts`; shared types in `./_bake.js`.
//
// docs/environments.md §SYMBOL-KINDS — `rosetta` row (decode → validate → impl → encode →
// mint); §MEMBRANE-SEAM — bake-side crossing. docs/membrane.md §REGION — region-scope gate.
//
// Z.DYNAMIC-CALLABLE DOOR: a callable in a `z.dynamic` slot after the impl's first await
// (past withRegionScope's sync save/restore) binds a detached scope/CONSTANT_CTX and bypasses
// the effect burst. Ban bare callables at those slots; steer to `z.procedure` (sync marshal
// under live scope). Compile-time: CrossingContract bans ContourOnly (`z.schemeValue`).
// This runtime door guards what types cannot see — a callable VALUE in a legitimate dynamic slot.

import { markCrossingRaise, isCrossingRaise, raiseMessage } from "../../membrane/crossing-raise.js";
import * as z from "../scheme-zod/index.js";
import { ZodError, ZodType } from "zod";
import { AOpaqueHandle } from "../../values/primitives/AOpaqueHandle.js";
import { is_callable_value, is_promise } from "../../values/value-guards.js";
import {
  ARosettaProcedure,
  _installRosettaMembraneApply,
  rosettaDisplayName,
} from "../../values/primitives/ARosettaProcedure.js";
import { AValue, EMPTY_PROVENANCE, pointProvenance, unionProvenance } from "../../values/primitives/AValue.js";
import { ADict, type DictKey } from "../../values/primitives/ADict.js";
import { ASymbol } from "../../values/primitives/ASymbol.js";
import { theVoid } from "../../values/primitives/AVoid.js";
import { attestDeep, freshIfSingleton } from "../../values/attestation.js";
import { jsToScheme, toJS } from "../../membrane/rosetta.js";
import { peelSnapshotValue } from "../../provenance/trace-snapshot.js";
import { scopeId, siteIdOf } from "../../provenance/scope-id.js";
import { currentCallNode, currentClosureCall } from "../../eval/dynamic-call-site.js";
import {
  advanceLogicalStep,
  bindCrossingRaiseRecord,
  bumpRunStampCounter,
  claimCrossingCoordinate,
  claimRunStampId,
  claimUntracedStampId,
  emitCrossingMint,
  mintId,
} from "../../eval/provenance-hooks.js";
import { appendOrdinal, type OrdinalPath } from "../../provenance/store/ids.js";
import { runCacheKey } from "../../run/run-cache.js";
import { penetrateThroughCache } from "../../run/penetration.js";
import { applyResourcePathCqs } from "../../run/resource-paths.js";
import type { ResourcePath } from "../../run/path-algebra.js";
import {
  closeRegionScope,
  openRegionScope,
  withRegionScope,
  withRegionScopeCall,
} from "../../membrane/region-scope.js";
import { decodeKwargsStrict, drainDroppedKwargNotes } from "../kwargs-rejection.js";
import { formatPositionalRejection } from "./positional-rejection.js";
import type { SchemeValue } from "../../values/types.js";
import invariant from "tiny-invariant";
import { type CallCtx } from "../../run/CallCtx.js";
import { applyMembraneClosure } from "../../run/RunContext.js";
import {
  assertContractAxes,
  collectKwargsObject,
  contractMayCarryCallable,
  type CrossingContract,
  type Impl,
  isSingleOutput,
  isSchemaTuple,
  isVoidOutput,
  normalizeInputVector,
  normalizeVector,
  parseNameDoc,
  schemaContainsNamed,
  type RestSpec,
  type RosettaRuntimeOpts,
  type RosettaSymbolDef,
  type VectorSpec,
} from "./_bake.js";
import { R7RSError, WorldFlipError } from "../../errors.js";

const DYNAMIC_SLOT_NAMES: ReadonlySet<string> = new Set(["dynamic"]);

function hasDynSchema(schema: unknown): boolean {
  return schemaContainsNamed(schema, DYNAMIC_SLOT_NAMES);
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return false;
  const proto = Object.getPrototypeOf(value) as object | null;
  return proto === Object.prototype || proto === null;
}

function isBareCallable(value: unknown): boolean {
  return typeof value === "function" || is_callable_value(value);
}

function containsBareCallableDeep(value: unknown, seen = new WeakSet<object>()): boolean {
  if (isBareCallable(value)) return true;
  if (value === null || typeof value !== "object" || seen.has(value)) return false;
  seen.add(value);
  if (Array.isArray(value)) return value.some((el) => containsBareCallableDeep(el, seen));
  if (isPlainRecord(value)) return Object.values(value).some((el) => containsBareCallableDeep(el, seen));
  return false;
}

function containsOpaqueHandleDeep(value: unknown, seen = new WeakSet<object>()): boolean {
  if (value instanceof AOpaqueHandle) return true;
  if (value === null || typeof value !== "object" || seen.has(value)) return false;
  seen.add(value);
  if (Array.isArray(value)) return value.some((el) => containsOpaqueHandleDeep(el, seen));
  if (isPlainRecord(value)) return Object.values(value).some((el) => containsOpaqueHandleDeep(el, seen));
  return false;
}

function unwrapOpaqueDeep(value: unknown, seen = new WeakMap<object, unknown>()): unknown {
  if (!containsOpaqueHandleDeep(value)) return value;
  if (value instanceof AOpaqueHandle) return value.instance;
  if (value === null || typeof value !== "object") return value;
  if (seen.has(value)) return seen.get(value);
  if (Array.isArray(value)) {
    const out: unknown[] = [];
    seen.set(value, out);
    for (const el of value) out.push(unwrapOpaqueDeep(el, seen));
    return out;
  }
  if (isPlainRecord(value)) {
    const out: Record<string, unknown> =
      Object.getPrototypeOf(value) === null ? (Object.create(null) as Record<string, unknown>) : {};
    seen.set(value, out);
    for (const [k, v] of Object.entries(value)) out[k] = unwrapOpaqueDeep(v, seen);
    return out;
  }
  return value;
}

function checkAtSchema(value: unknown, schema: unknown, seen = new WeakSet<object>()): boolean {
  if (!schema || typeof schema !== "object") return false;
  if (z.lookupName(schema) === "dynamic") return containsBareCallableDeep(value);

  const def = z.defOf(schema);
  if (!def) return false;
  if (def.out !== undefined) return checkAtSchema(value, def.out, seen);
  if (def.innerType !== undefined) return value !== undefined && checkAtSchema(value, def.innerType, seen);

  if (def.options !== undefined) return checkAtUnion(value, def.options, seen);
  if (Array.isArray(value)) return checkAtArrayOrTuple(value, def, seen);
  if (isPlainRecord(value)) return checkAtObjectOrRecord(value, def, seen);
  return false;
}

function checkAtUnion(value: unknown, options: readonly unknown[], seen: WeakSet<object>): boolean {
  // Decoded `z.procedure()` produces a host wrapper function on the same union value; do not mistake it for a bare `z.dynamic` callable.
  if (typeof value === "function" && options.some((o) => z.lookupName(o) === "procedure")) return false;
  return options.some((opt) => hasDynSchema(opt) && checkAtSchema(value, opt, seen));
}

function checkAtArrayOrTuple(value: readonly unknown[], def: z.ZodDefView, seen: WeakSet<object>): boolean {
  if (seen.has(value)) return false;
  seen.add(value);
  if (def.element !== undefined && hasDynSchema(def.element)) {
    return value.some((el) => checkAtSchema(el, def.element, seen));
  }
  const items = def.items;
  if (items !== undefined) {
    return value.some((el, i) => {
      const sub = i < items.length ? items[i] : def.rest;
      return sub !== undefined && hasDynSchema(sub) && checkAtSchema(el, sub, seen);
    });
  }
  return false;
}

function checkAtObjectOrRecord(value: Record<string, unknown>, def: z.ZodDefView, seen: WeakSet<object>): boolean {
  if (seen.has(value)) return false;
  seen.add(value);
  if (def.shape !== undefined) {
    return Object.entries(def.shape).some(
      ([k, sub]) => Object.hasOwn(value, k) && hasDynSchema(sub) && checkAtSchema(value[k], sub, seen),
    );
  }
  if (def.valueType !== undefined && hasDynSchema(def.valueType)) {
    return Object.values(value).some((v) => checkAtSchema(v, def.valueType, seen));
  }
  return false;
}

function unwrapAtSchema(value: unknown, schema: unknown, seen = new WeakMap<object, unknown>()): unknown {
  if (!schema || typeof schema !== "object") return value;
  if (z.lookupName(schema) === "dynamic") return unwrapOpaqueDeep(value);

  const def = z.defOf(schema);
  if (!def) return value;
  if (def.out !== undefined) return unwrapAtSchema(value, def.out, seen);
  if (def.innerType !== undefined) return value === undefined ? value : unwrapAtSchema(value, def.innerType, seen);

  if (def.options !== undefined) {
    for (const opt of def.options) {
      if (!hasDynSchema(opt)) continue;
      const next = unwrapAtSchema(value, opt, seen);
      if (next !== value) return next;
    }
    return value;
  }
  if (Array.isArray(value)) return unwrapAtArrayOrTuple(value, def, seen);
  if (isPlainRecord(value)) return unwrapAtObjectOrRecord(value, def, seen);
  return value;
}

function unwrapAtArrayOrTuple(value: readonly unknown[], def: z.ZodDefView, seen: WeakMap<object, unknown>): unknown {
  if (seen.has(value)) return seen.get(value);
  const { element, items, rest } = def;
  if (element === undefined && items === undefined) return value;
  const subOf = (i: number): unknown =>
    element === undefined ? (items !== undefined && i < items.length ? items[i] : rest) : element;
  const out = value.map((el, i) => {
    const sub = subOf(i);
    return sub !== undefined && hasDynSchema(sub) ? unwrapAtSchema(el, sub, seen) : el;
  });
  return out.some((el, i) => el !== value[i]) ? out : value;
}

function unwrapAtObjectOrRecord(
  value: Record<string, unknown>,
  def: z.ZodDefView,
  seen: WeakMap<object, unknown>,
): unknown {
  if (seen.has(value)) return seen.get(value);
  if (def.shape !== undefined) {
    let changed = false;
    const out: Record<string, unknown> = { ...value };
    for (const [k, sub] of Object.entries(def.shape)) {
      if (!Object.hasOwn(value, k) || !hasDynSchema(sub)) continue;
      const next = unwrapAtSchema(value[k], sub, seen);
      if (next !== value[k]) {
        out[k] = next;
        changed = true;
      }
    }
    return changed ? out : value;
  }
  if (def.valueType !== undefined && hasDynSchema(def.valueType)) {
    let changed = false;
    const out: Record<string, unknown> = { ...value };
    for (const [k, v] of Object.entries(value)) {
      const next = unwrapAtSchema(v, def.valueType, seen);
      if (next !== v) {
        out[k] = next;
        changed = true;
      }
    }
    return changed ? out : value;
  }
  return value;
}

function dynamicCallableDoorMessage(symbolName: string, position: string): string {
  return (
    `${symbolName}: a callable argument crossed a z.dynamic slot (${position}) — declare this parameter ` +
    `z.procedure so its host-fn wrapper is minted at decode, synchronously, under the live region scope. ` +
    `A callable marshaled from a z.dynamic slot after an await binds a detached scope and can bypass the ` +
    `effect burst.`
  );
}

/** Bake-time: which top-level `inSchema` slots carry `z.dynamic` (top-level or nested in
 *  containers/unions/optionals). Stores exact sub-schemas so sibling `z.procedure` arms are untouched. */
type DynamicSlotPositions =
  | { readonly kind: "kwargs"; readonly keys: readonly (readonly [string, z.ZodTypeAny])[] }
  | { readonly kind: "all-positional"; readonly schema: z.ZodTypeAny }
  | {
      readonly kind: "indices";
      readonly entries: ReadonlyMap<number, z.ZodTypeAny>;
      readonly restFrom?: number;
      readonly restSchema?: z.ZodTypeAny;
    };

function dynamicSlotPositions(
  inSchema: z.ZodTypeAny,
  kwargsShape: Record<string, z.ZodTypeAny> | undefined,
): DynamicSlotPositions | undefined {
  if (kwargsShape) {
    const keys = Object.entries(kwargsShape).filter(([, slot]) => hasDynSchema(slot));
    return keys.length === 0 ? undefined : { kind: "kwargs", keys };
  }
  const def = z.defOf(inSchema);
  if (def?.type === "array" && def.element) {
    return hasDynSchema(def.element) ? { kind: "all-positional", schema: def.element } : undefined;
  }
  if (def?.type === "tuple") {
    const items = def.items ?? [];
    const entries = new Map<number, z.ZodTypeAny>();
    items.forEach((item, i) => {
      if (hasDynSchema(item)) entries.set(i, item);
    });
    const restSchema = def.rest != null && hasDynSchema(def.rest) ? def.rest : undefined;
    const restFrom = restSchema === undefined ? undefined : items.length;
    return entries.size === 0 && restFrom === undefined
      ? undefined
      : { kind: "indices", entries, restFrom, restSchema };
  }
  return hasDynSchema(inSchema) ? { kind: "all-positional", schema: inSchema } : undefined;
}

function buildDynamicSlotCheck(
  symbolName: string,
  positions: DynamicSlotPositions | undefined,
): ((decodedArgs: readonly unknown[]) => void) | undefined {
  if (positions === undefined) return undefined;
  switch (positions.kind) {
    case "kwargs":
      return (decodedArgs) => {
        const obj = decodedArgs[0] as Record<string, unknown>;
        invariant(
          positions.keys.every(([key, sub]) => !checkAtSchema(obj[key], sub)),
          () => {
            const bad = positions.keys.filter(([k, sub]) => checkAtSchema(obj[k], sub)).map(([k]) => k);
            const position =
              bad.length === 1
                ? `keyword argument :${bad[0]}`
                : `keyword arguments ${bad.map((k) => `:${k}`).join(", ")}`;
            return dynamicCallableDoorMessage(symbolName, position);
          },
        );
      };
    case "all-positional":
      return (decodedArgs) => {
        invariant(
          decodedArgs.every((a) => !checkAtSchema(a, positions.schema)),
          () => {
            const bad = decodedArgs.flatMap((a, i) => (checkAtSchema(a, positions.schema) ? [i + 1] : []));
            const position = bad.length === 1 ? `argument ${bad[0]}` : `arguments ${bad.join(", ")}`;
            return dynamicCallableDoorMessage(symbolName, position);
          },
        );
      };
    case "indices": {
      const schemaFor = (i: number): z.ZodTypeAny | undefined =>
        positions.entries.get(i) ??
        (positions.restFrom !== undefined && i >= positions.restFrom ? positions.restSchema : undefined);
      return (decodedArgs) => {
        invariant(
          decodedArgs.every((a, i) => {
            const sub = schemaFor(i);
            return sub === undefined || !checkAtSchema(a, sub);
          }),
          () => {
            const bad = decodedArgs.flatMap((a, i) => {
              const sub = schemaFor(i);
              return sub !== undefined && checkAtSchema(a, sub) ? [i + 1] : [];
            });
            const position = bad.length === 1 ? `argument ${bad[0]}` : `arguments ${bad.join(", ")}`;
            return dynamicCallableDoorMessage(symbolName, position);
          },
        );
      };
    }
  }
}

/** Host-ward unwrap for `z.dynamic` slots (incl. nested containers): decode is identity, so
 *  AOpaqueHandle would cross undecoded. Other slot kinds unwrap at their own codec. */
function buildOpaqueHandleUnwrap(
  positions: DynamicSlotPositions | undefined,
): ((decodedArgs: readonly unknown[]) => readonly unknown[]) | undefined {
  if (positions === undefined) return undefined;
  switch (positions.kind) {
    case "kwargs": {
      const { keys } = positions;
      return (decodedArgs) => {
        const obj = decodedArgs[0] as Record<string, unknown>;
        const next: Record<string, unknown> = { ...obj };
        for (const [key, sub] of keys) next[key] = unwrapAtSchema(obj[key], sub);
        return [next];
      };
    }
    case "all-positional":
      return (decodedArgs) => decodedArgs.map((a) => unwrapAtSchema(a, positions.schema));
    case "indices": {
      const schemaFor = (i: number): z.ZodTypeAny | undefined =>
        positions.entries.get(i) ??
        (positions.restFrom !== undefined && i >= positions.restFrom ? positions.restSchema : undefined);
      return (decodedArgs) =>
        decodedArgs.map((a, i) => {
          const sub = schemaFor(i);
          return sub === undefined ? a : unwrapAtSchema(a, sub);
        });
    }
  }
}

/** WORLD-FLIP DOOR (ruling 2026-08-13): a rosetta impl's return is a JS-world value — an
 *  AValue there (bare, or nested in the plain arrays/objects jsToScheme recurses) would ride
 *  the owned-artifact pass-through and skip the membrane's mint. Crash explicitly instead.
 *  Runs BEFORE z.encode so coded slots teach the same cure as escape slots. */
function assertNoWorldFlip(symbolName: string, value: unknown, seen?: WeakSet<object>): void {
  if (value instanceof AValue) throw new WorldFlipError(symbolName, value.constructor.name);
  if (value === null || typeof value !== "object") return;
  const marked = seen ?? new WeakSet<object>();
  if (marked.has(value)) return;
  marked.add(value);
  if (Array.isArray(value)) {
    for (const element of value) assertNoWorldFlip(symbolName, element, marked);
    return;
  }
  // Plain objects only — a class instance crosses as an opaque handle and stays opaque.
  const proto = Object.getPrototypeOf(value) as object | null;
  if (proto === Object.prototype || proto === null) {
    for (const element of Object.values(value)) assertNoWorldFlip(symbolName, element, marked);
  }
}

/** Rosetta host fn in JS-land. Returns bare ARosettaProcedure.
 *  Slot bans on CrossingContract (`_bake.ts` §1.7). */
export function rosetta(tpl: TemplateStringsArray, ...sub: (string | number)[]) {
  const { name, doc } = parseNameDoc(tpl, sub);
  return <const I extends VectorSpec, const O extends VectorSpec, const Rest extends RestSpec = undefined>(
    contract: CrossingContract<I, O, Rest>,
    impl: Impl<I, O, Rest>,
    opts: RosettaRuntimeOpts = {},
  ): ARosettaProcedure => {
    const inSchema = normalizeInputVector(contract.input, contract.inputRest);
    const outSchema = normalizeVector(contract.output);
    const singleOut = isSingleOutput(contract.output);
    const voidOut = isVoidOutput(contract.output);
    const outputSlots = isSchemaTuple(contract.output) ? contract.output : undefined;
    // `dynamic` OUTPUT = no-transform escape hatch: skip z.encode so raw JS returns survive
    // (jsToScheme boxes after). `instance(Ctor)` is a real codec with its own encode — not here.
    const escapeSlots: readonly boolean[] = outputSlots
      ? outputSlots.map((slot) => z.lookupName(slot) === "dynamic")
      : [];
    const effectful = contract.effectful ?? true;
    const cacheClass = contract.cacheClass;
    // Path producers (CQS) — rosetta-only; stored on membrane for the apply chokepoint.
    const queries = contract.queries;
    const effects = contract.effects;
    const provenanceMeta = assertContractAxes(name, "rosetta", {
      inSchema,
      outSchema,
      effectful,
      cacheClass,
      queries,
      effects,
    });
    const outputPlan = z.analyzeOutputProvenance(outSchema);
    const forwards =
      !effectful && (provenanceMeta.outputOrigin === "all-pipe" || provenanceMeta.outputOrigin === "void");
    // Erase DecodedArgsWithRest → unknown[] once (same boundary as native's AnyFn).
    const rawImpl = impl as (...args: unknown[]) => unknown;

    // Region-scope gate: true only when input may hand the impl a live callable.
    const carriesCallable = contractMayCarryCallable(inSchema);

    const bakedInputRest: RestSpec = contract.inputRest;
    const kwargsShape =
      bakedInputRest !== undefined && !(bakedInputRest instanceof ZodType) ? bakedInputRest : undefined;

    const dynSlots = dynamicSlotPositions(inSchema, kwargsShape);
    const checkDynamicSlots = buildDynamicSlotCheck(name, dynSlots);
    const unwrapOpaqueHandles = buildOpaqueHandleUnwrap(dynSlots);

    return new ARosettaProcedure({
      name,
      arity: { min: 0, max: null },
      contract: {
        kind: "rosetta",
        name,
        doc,
        in: inSchema,
        out: outSchema,
        impl,
        effectful,
        provenanceMeta,
        cacheClass,
        queries,
        effects,
        type: contract.type,
        preludeOnly: contract.preludeOnly,
        requiresConfig: contract.requiresConfig,
        emit: contract.emit,
        narrows: contract.narrows,
        refPolicy: contract.refPolicy,
        metadata: opts.metadata,
      } satisfies RosettaSymbolDef,
      provenanceMeta,
      cacheClass,
      membrane: {
        inSchema,
        outSchema,
        hostImpl: rawImpl as (this: CallCtx, ...args: unknown[]) => unknown,
        carriesCallable,
        kwargsShape,
        checkDynamicSlots,
        unwrapOpaqueHandles,
        singleOut,
        voidOut,
        outOfTime: provenanceMeta.outOfTime,
        escapeSlots,
        forwards,
        sink: provenanceMeta.sink,
        outputPlan,
        outputSlots,
        queries,
        effects,
      },
    });
  };
}

function safeArgsHash(op: string, decodedArgs: readonly unknown[]): string | undefined {
  try {
    return runCacheKey(op, decodedArgs);
  } catch {
    return undefined;
  }
}

function isOpaqueSnapshotScalar(value: object): boolean {
  return (
    value instanceof Uint8Array ||
    value instanceof ArrayBuffer ||
    ArrayBuffer.isView(value) ||
    value instanceof Error ||
    value instanceof Date ||
    value instanceof RegExp
  );
}

function snapshotRawOf(value: unknown): unknown {
  if (value instanceof AValue || value instanceof R7RSError) {
    try {
      return toJS(value as SchemeValue);
    } catch {
      return value;
    }
  }
  if (Array.isArray(value)) {
    return value.map((el) => snapshotRawOf(el));
  }
  return value;
}

function hasSnapshotPromise(value: unknown, seen = new WeakSet<object>()): boolean {
  if (is_promise(value)) return true;
  if (value === null || typeof value !== "object" || isOpaqueSnapshotScalar(value)) return false;
  if (seen.has(value)) return false;
  seen.add(value);
  if (Array.isArray(value)) {
    return value.some((el) => hasSnapshotPromise(el, seen));
  }
  if (isPlainRecord(value)) {
    const rec = value as Record<string, unknown>;
    return Object.keys(rec).some((k) => hasSnapshotPromise(rec[k], seen));
  }
  return false;
}

async function awaitResolveSnapshotPromises(value: unknown, seen = new Map<object, unknown>()): Promise<unknown> {
  if (is_promise(value)) {
    return awaitResolveSnapshotPromises(snapshotRawOf(await value), seen);
  }
  if (value === null || typeof value !== "object" || isOpaqueSnapshotScalar(value)) return value;
  if (value instanceof AValue || value instanceof R7RSError) {
    return awaitResolveSnapshotPromises(snapshotRawOf(value), seen);
  }
  if (seen.has(value)) return seen.get(value);
  if (Array.isArray(value)) {
    const out: unknown[] = [];
    seen.set(value, out);
    const resolved = await Promise.all(value.map((el) => awaitResolveSnapshotPromises(el, seen)));
    out.push(...resolved);
    return out;
  }
  if (isPlainRecord(value)) {
    const rec = value as Record<string, unknown>;
    const out: Record<string, unknown> = {};
    seen.set(value, out);
    await Promise.all(
      Object.keys(rec).map(async (key) => {
        out[key] = await awaitResolveSnapshotPromises(rec[key], seen);
      }),
    );
    return out;
  }
  return value;
}

// Membrane apply body installed onto ARosettaProcedure. Lives here so ARosettaProcedure.ts
// stays out of the ACallable ↔ scheme-zod ↔ membrane cycle.

_installRosettaMembraneApply(async (proc, m, args, callCtx) => {
  const name = typeof proc.name === "string" ? proc.name : rosettaDisplayName(proc.name);

  const inputAValues = args.filter((a): a is Extract<SchemeValue, AValue> => a instanceof AValue);
  const inputProvenance = unionProvenance(inputAValues);
  const inv = callCtx.invocation.currentInvocation;

  const scope = m.carriesCallable
    ? openRegionScope({ runCtx: callCtx.runCtx, dynSite: inv, outOfTime: m.outOfTime })
    : undefined;
  const emission = callCtx.runCtx.emission;
  const emitActive = emission !== undefined && !callCtx.runCtx.silent && !m.forwards;
  const activeWindow = callCtx.closureCall ?? currentClosureCall(callCtx.runCtx);
  const callNode = currentCallNode(callCtx.runCtx);
  const site = callNode === undefined ? undefined : scopeId(callNode);
  const siteId = siteIdOf(callNode);
  const rootSite = callCtx.runCtx.observation.rootSite;
  let argsHash: string | undefined;
  let startedId: ReturnType<typeof mintId> | undefined;
  let wasCached = false;

  let result: unknown;
  try {
    const decode = (): readonly unknown[] => {
      if (m.kwargsShape) {
        const decoded = decodeKwargsStrict(name, m.kwargsShape, collectKwargsObject(args));
        const dropped = drainDroppedKwargNotes(decoded);
        if (dropped !== undefined) {
          const sink = callCtx.runCtx.notes;
          for (const line of dropped) sink?.push(`${name}: ${line}`);
        }
        return [decoded];
      }
      try {
        return z.decode(m.inSchema, args) as readonly unknown[];
      } catch (error) {
        if (error instanceof ZodError) throw new Error(formatPositionalRejection(name, error, args, m.inSchema));
        throw error;
      }
    };
    let decodedArgs: readonly unknown[] = scope ? withRegionScope(scope, decode) : decode();
    if (m.unwrapOpaqueHandles) decodedArgs = m.unwrapOpaqueHandles(decodedArgs);
    m.checkDynamicSlots?.(decodedArgs);

    const pathQueryFn = m.queries;
    const pathEffectFn = m.effects;
    let producedQueries: readonly ResourcePath[] = [];
    let producedEffects: readonly ResourcePath[] = [];

    // Checked synchronously before mintId/host execution; playback hit still advances the logical clock so live underflow stays monotonic.
    if (callCtx.runCtx.playback !== undefined && !m.forwards) {
      const pb = callCtx.runCtx.playback;
      const track = (activeWindow?.coordinate.ordinalPath ?? pb.root).slice(pb.root.length);
      argsHash = safeArgsHash(name, decodedArgs);
      const lookedUp = pb.consume({ op: name, track, site, siteId, argsHash });
      if (lookedUp.hit) {
        const step = advanceLogicalStep(callCtx.runCtx, activeWindow);
        const replayCoord: OrdinalPath =
          activeWindow === undefined
            ? appendOrdinal(callCtx.runCtx.emission?.coordinate.ordinalPath ?? [0], step)
            : appendOrdinal(activeWindow.coordinate.ordinalPath, step);
        if (pathQueryFn !== undefined || pathEffectFn !== undefined) {
          const produced = applyResourcePathCqs({
            verbName: name,
            decodedArgs,
            queries: pathQueryFn,
            effects: pathEffectFn,
            log: callCtx.runCtx.resourcePaths,
            strictCQSstrings: callCtx.runCtx.strictCQSstrings,
            coordinate: replayCoord,
          });
          producedEffects = produced.effects;
        }
        if (inv && typeof inv.id === "number") {
          if (typeof inv.markProvenancePoint === "function") inv.markProvenancePoint();
          else inv.isProvenancePoint = true;
        }
        if (lookedUp.payload.raised === true) {
          throw markCrossingRaise(new Error(String(lookedUp.payload.value)));
        }
        bumpRunStampCounter(callCtx.runCtx, lookedUp.payload.stampIds);
        if (m.sink && callCtx.runCtx.effects !== undefined && callCtx.runCtx.cache?.mode !== "replay") {
          callCtx.runCtx.effects.enqueue({
            verbName: name,
            decodedArgs,
            ...(callCtx.runCtx.reads === undefined
              ? {}
              : { enqueuedAtReadClock: callCtx.runCtx.reads.tracker.log.length }),
            rawArgs: args,
            ...(producedEffects.length > 0 ? { resourcePaths: producedEffects } : {}),
            coordinate: replayCoord,
          });
        }
        if (m.sink || m.voidOut) return theVoid;
        const prov = new Set(lookedUp.payload.stampIds);
        const plan = m.outputPlan;
        const pipedAll = plan.origin === "all-pipe";
        if (m.singleOut) {
          if (plan.origin === "mixed" && plan.dictFieldPiped !== undefined && isPlainRecord(lookedUp.payload.value)) {
            const entries: [DictKey, SchemeValue][] = [];
            for (const [key, rawVal] of Object.entries(lookedUp.payload.value)) {
              const fieldPiped = plan.dictFieldPiped.get(key) === true;
              const fieldProv = fieldPiped ? inputProvenance : prov;
              const boxed = freshIfSingleton(jsToScheme(callCtx.runCtx, rawVal, {}, fieldProv));
              entries.push([new ASymbol(key), fieldPiped ? boxed : attestDeep(boxed)]);
            }
            return new ADict(entries, EMPTY_PROVENANCE);
          }
          const resultProv = pipedAll ? inputProvenance : prov;
          const boxed = freshIfSingleton(jsToScheme(callCtx.runCtx, lookedUp.payload.value, {}, resultProv));
          return pipedAll ? boxed : attestDeep(boxed);
        }
        const rawList = Array.isArray(lookedUp.payload.value) ? lookedUp.payload.value : [lookedUp.payload.value];
        const mixedTuple = plan.origin === "mixed" && plan.slotPiped !== undefined ? plan : undefined;
        const slotLen = mixedTuple?.slotPiped.length ?? 0;
        return rawList.map((el, i) => {
          const slotPiped =
            pipedAll ||
            (mixedTuple !== undefined &&
              (i < slotLen ? mixedTuple.slotPiped[i] === true : mixedTuple.restPiped === true));
          const slotProv = slotPiped ? inputProvenance : prov;
          const boxed = freshIfSingleton(jsToScheme(callCtx.runCtx, el, {}, slotProv));
          return slotPiped ? boxed : attestDeep(boxed);
        }) as unknown as SchemeValue;
      }
    }

    // Claim coordinate synchronously once before any `await` so P18 branch completion order cannot permute ordinal IDs.
    let crossingCoord: OrdinalPath | undefined;
    if (emitActive) {
      argsHash ??= safeArgsHash(name, decodedArgs);
      startedId = mintId(emission, activeWindow, callCtx.runCtx);
      crossingCoord = startedId.ordinalPath;
    } else if (
      callCtx.runCtx.resourcePaths !== undefined ||
      callCtx.runCtx.effects !== undefined ||
      callCtx.runCtx.reads !== undefined
    ) {
      crossingCoord = claimCrossingCoordinate(callCtx.runCtx, activeWindow);
    }

    // Run CQS conflict checks BEFORE `onCrossing("start")` so a rejected crossing never leaves an orphaned start event on Σ.
    if (pathQueryFn !== undefined || pathEffectFn !== undefined) {
      const produced = applyResourcePathCqs({
        verbName: name,
        decodedArgs,
        queries: pathQueryFn,
        effects: pathEffectFn,
        log: callCtx.runCtx.resourcePaths,
        strictCQSstrings: callCtx.runCtx.strictCQSstrings,
        coordinate: crossingCoord,
      });
      producedQueries = produced.queries;
      producedEffects = produced.effects;
    }

    if (emitActive && startedId !== undefined) {
      emission.onCrossing?.({
        phase: "start",
        id: startedId,
        op: name,
        ...(site === undefined ? {} : { site }),
        ...(siteId === undefined ? {} : { siteId }),
        ...(rootSite === undefined ? {} : { rootSite }),
        args: decodedArgs,
      });
    }

    const runCache = callCtx.runCtx.cache;
    const burstLog = callCtx.runCtx.effects;
    const runReads = callCtx.runCtx.reads;
    const hostCallCtx: CallCtx =
      crossingCoord === undefined ? callCtx : { ...callCtx, crossingCoordinate: crossingCoord };
    const fire = async (): Promise<unknown> => {
      try {
        return await applyMembraneClosure(callCtx.runCtx, () =>
          scope
            ? withRegionScopeCall(scope, () => m.hostImpl.call(hostCallCtx, ...decodedArgs))
            : m.hostImpl.call(hostCallCtx, ...decodedArgs),
        );
      } catch (error) {
        // A host impl that THROWS is a crossing that raised — recorded by the emission hook.
        throw markCrossingRaise(error);
      }
    };
    // Fast-path: no cache, no effect-log, and no path-derived storage work → bare fire.
    // Path Q/E with armed cache/effects must enter penetrateThroughCache (I6–I8).
    const needsPathStorage =
      (producedEffects.length > 0 && burstLog !== undefined) || (producedQueries.length > 0 && runCache !== undefined);
    try {
      result =
        runCache === undefined && burstLog === undefined && !needsPathStorage
          ? await fire()
          : await penetrateThroughCache(
              runCache,
              {
                symbolName: name,
                cacheClass: proc.cacheClass,
                sink: m.sink,
                rawArgs: args,
                pathQueries: producedQueries,
                pathEffects: producedEffects,
                ...(crossingCoord === undefined ? {} : { coordinate: crossingCoord }),
                onServed: () => {
                  wasCached = true;
                  if (inv && typeof inv.id === "number") inv.cached = true;
                },
              },
              decodedArgs,
              fire,
              burstLog,
              runReads?.tracker,
            );
    } catch (error) {
      if (isCrossingRaise(error) && inv && typeof inv.id === "number") {
        if (typeof inv.markProvenancePoint === "function") inv.markProvenancePoint();
        else inv.isProvenancePoint = true;
      }
      if (emitActive && startedId !== undefined) {
        if (isCrossingRaise(error)) {
          emitCrossingMint({
            runCtx: callCtx.runCtx,
            id: startedId,
            op: name,
            site,
            siteId,
            rootSite,
            argsHash,
            value: raiseMessage(error),
            stampIds: [],
            raised: true,
          });
          bindCrossingRaiseRecord(error, startedId);
        }
        emission.onCrossing?.({
          phase: "reject",
          id: startedId,
          op: name,
          ...(site === undefined ? {} : { site }),
          ...(siteId === undefined ? {} : { siteId }),
          ...(rootSite === undefined ? {} : { rootSite }),
          error,
        });
      }
      throw error;
    }
  } finally {
    if (scope) closeRegionScope(scope);
  }

  // World-flip door: the impl's return must be plain JS — boxing belongs to the membrane below.
  assertNoWorldFlip(name, result);

  let sourceProvenance = inputProvenance;
  let stampId: number | undefined;
  if (!m.forwards) {
    const hasInvId = inv !== undefined && typeof inv.id === "number";
    const ownsInv =
      hasInvId &&
      (callNode === undefined ||
        (inv as { node?: unknown }).node === undefined ||
        (inv as { node?: unknown }).node === callNode);
    if (ownsInv && hasInvId) {
      if (typeof inv.markProvenancePoint === "function") inv.markProvenancePoint();
      else inv.isProvenancePoint = true;
      stampId = inv.id;
      bumpRunStampCounter(callCtx.runCtx, [stampId]);
      sourceProvenance = pointProvenance(stampId);
    } else if (emitActive || callCtx.runCtx.eagerStamps || hasInvId) {
      if (hasInvId) {
        if (typeof inv.markProvenancePoint === "function") inv.markProvenancePoint();
        else inv.isProvenancePoint = true;
        bumpRunStampCounter(callCtx.runCtx, [inv.id]);
      }
      stampId = hasInvId ? claimUntracedStampId(callCtx.runCtx) : claimRunStampId(callCtx.runCtx);
      sourceProvenance = pointProvenance(stampId);
    }
  }

  let finalOut: SchemeValue;
  const plan = m.outputPlan;
  if (m.voidOut) {
    finalOut = theVoid;
  } else if (m.singleOut) {
    const encoded = m.escapeSlots[0]
      ? result
      : (z.withMarshalCtx(callCtx.runCtx, () => z.encode(m.outSchema, [result])) as unknown[])[0];
    if (plan.origin === "mixed" && plan.dictFieldPiped !== undefined && encoded instanceof ADict) {
      const entries: [DictKey, SchemeValue][] = [];
      for (const key of encoded.keys()) {
        const fieldPiped = plan.dictFieldPiped.get(key) === true;
        const prov = fieldPiped ? inputProvenance : sourceProvenance;
        const rawVal = encoded.get(key);
        const boxed = freshIfSingleton(jsToScheme(callCtx.runCtx, rawVal, {}, prov));
        entries.push([new ASymbol(key), fieldPiped ? boxed : attestDeep(boxed)]);
      }
      finalOut = new ADict(entries, EMPTY_PROVENANCE);
    } else {
      const piped = plan.origin === "all-pipe";
      const resultProv = piped ? inputProvenance : sourceProvenance;
      const boxed = jsToScheme(callCtx.runCtx, encoded, {}, resultProv);
      finalOut = piped ? boxed : attestDeep(freshIfSingleton(boxed));
    }
  } else {
    invariant(Array.isArray(result), `${name}: multi-value rosetta impl must return an array`);
    const resultVector: readonly unknown[] = result;
    const outputSlots = m.outputSlots;
    const encoded = z.withMarshalCtx(callCtx.runCtx, () =>
      m.escapeSlots.some(Boolean) && outputSlots
        ? resultVector.map((v, i) => {
            const slot = outputSlots[i];
            return m.escapeSlots[i] || slot === undefined ? v : z.encode(normalizeVector([slot]), [v])[0];
          })
        : z.encode(m.outSchema, resultVector),
    ) as unknown[];
    const mixedTuple = plan.origin === "mixed" && plan.slotPiped !== undefined ? plan : undefined;
    const slotLen = mixedTuple?.slotPiped.length ?? 0;
    finalOut = encoded.map((v, i) => {
      const slotPiped =
        plan.origin === "all-pipe" ||
        (mixedTuple !== undefined && (i < slotLen ? mixedTuple.slotPiped[i] === true : mixedTuple.restPiped === true));
      const slotProv = slotPiped ? inputProvenance : sourceProvenance;
      const boxed = jsToScheme(callCtx.runCtx, v, {}, slotProv);
      return slotPiped ? boxed : attestDeep(freshIfSingleton(boxed));
    }) as unknown as SchemeValue;
  }

  if (emitActive && startedId !== undefined) {
    let peeledValue: unknown;
    const rawSnapshot = snapshotRawOf(finalOut);
    if (hasSnapshotPromise(rawSnapshot)) {
      try {
        peeledValue = peelSnapshotValue(await awaitResolveSnapshotPromises(rawSnapshot));
      } catch (error) {
        emission.onCrossing?.({
          phase: "reject",
          id: startedId,
          op: name,
          ...(site === undefined ? {} : { site }),
          ...(siteId === undefined ? {} : { siteId }),
          ...(rootSite === undefined ? {} : { rootSite }),
          error,
        });
        throw error;
      }
    } else {
      peeledValue = peelSnapshotValue(finalOut);
    }
    const stampIds = stampId === undefined ? [] : [stampId];
    emitCrossingMint({
      runCtx: callCtx.runCtx,
      id: startedId,
      op: name,
      site,
      siteId,
      rootSite,
      argsHash,
      value: peeledValue,
      stampIds,
    });
    emission.onCrossing?.({
      phase: "resolve",
      id: startedId,
      op: name,
      ...(site === undefined ? {} : { site }),
      ...(siteId === undefined ? {} : { siteId }),
      ...(rootSite === undefined ? {} : { rootSite }),
      value: peeledValue,
      stampIds,
      ...(wasCached ? { cached: true } : {}),
    });
  }
  return finalOut;
});
