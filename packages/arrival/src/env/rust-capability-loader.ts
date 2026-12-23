/**
 * Hydrates `EnvCapability` instances directly from the Rust/Wasm
 * `getCapabilityMetadata(name)` / `listBaseCapabilityNames()` catalog.
 *
 * Replaces the 38 hand-authored TS capability definition files under
 * `env/{r7rs,srfi,polyglot,core,overridable,schema,sugarcoat}` and `base-packs.ts`.
 */

import { z as zod } from "zod";
import { EnvCapability, type SymbolDeclaration } from "../common/capability.js";
import * as sz from "../common/scheme-zod/index.js";
import { withContractFields, type TaglessGuardSymbolDef } from "../common/symbols/_bake.js";
import type { RefPolicy } from "../emit/emit-rule.js";
import { ArityMismatchError, attachOffendingValue, EvalError } from "../errors.js";
import { call_function } from "../eval/call-function.js";
import { type as schemeType } from "../membrane/typecheck.js";
import type { RunContext } from "../run/RunContext.js";
import type { MaybePromise } from "../types/utility.js";
import { maybeThen, settleAll } from "../utils/promises.js";
import { AKernelKeyword } from "../values/AKernelKeyword.js";
import { assertNotClojureAnonFnVector, DoorProcedure, type ACallable } from "../values/primitives/ACallable.js";
import { AExact } from "../values/primitives/AExact.js";
import { AInexact } from "../values/primitives/AInexact.js";
import { ANil } from "../values/primitives/ANil.js";
import { APair } from "../values/primitives/APair.js";
import { AVector } from "../values/primitives/AVector.js";
import { tf } from "../values/tagless-final.js";
import type { SchemeValue } from "../values/types.js";
import { getArrivalWasmSync } from "../wasm-host/engine-loader.js";
import { asReceiver, requireTerm, rustStdlibImpl, to_array } from "./pack-helpers.js";
import { STDLIB_EMIT_RULES } from "./stdlib-emit-rules.js";

/** JSON Schema shape emitted by `crates/arrival-stdlib/src/capability_metadata.json`. */
export interface ArrivalJsonSchema {
  readonly "x-arrival"?: string;
  readonly "x-arrival-optional"?: boolean;
  readonly "x-arrival-pipe"?: boolean;
  readonly "x-arrival-parallelizing"?: boolean;
  readonly "x-arrival-effectful"?: boolean;
  readonly "x-arrival-outOfTime"?: boolean;
  readonly type?: string;
  readonly const?: unknown;
  readonly oneOf?: readonly ArrivalJsonSchema[];
  readonly items?: ArrivalJsonSchema | readonly ArrivalJsonSchema[];
  readonly prefixItems?: readonly ArrivalJsonSchema[];
  readonly additionalProperties?: boolean | Record<string, unknown>;
  readonly propertyNames?: Record<string, unknown>;
  readonly properties?: Readonly<Record<string, ArrivalJsonSchema>>;
  readonly default?: unknown;
}

interface DoorMetadataJson {
  readonly reason: string;
  readonly isSyntax?: boolean;
}

interface NarrowsMetadataJson {
  readonly witness: "null?" | "pair?";
}

interface SymbolMetadataJson {
  readonly name: string;
  readonly arm:
    | "keyword"
    | "native"
    | "rosetta"
    | "define"
    | "define-syntax"
    | "alias"
    | "door"
    | "sequence"
    | "taglessGuard";
  readonly doc?: string;
  readonly effectful?: boolean;
  readonly type?: string;
  readonly input?: ArrivalJsonSchema | readonly ArrivalJsonSchema[];
  readonly inputRest?: ArrivalJsonSchema;
  readonly inputIsArraySchema?: boolean;
  readonly output?: readonly ArrivalJsonSchema[];
  readonly body?: string;
  readonly bareOutSchema?: ArrivalJsonSchema;
  readonly door?: DoorMetadataJson;
  readonly macroAttribute?: "opaque" | "expression" | "binder";
  readonly hygienic?: readonly string[];
  readonly aliasTarget?: string;
  readonly hasEmitRule?: boolean;
  readonly narrows?: NarrowsMetadataJson;
  readonly refPolicy?: RefPolicy;
}

interface CapabilityMetadataJson {
  readonly name: string;
  readonly inBaseRoster: boolean;
  readonly deps: readonly string[];
  readonly configuration?: ArrivalJsonSchema;
  readonly symbols: readonly SymbolMetadataJson[];
}

const SCALAR_SCHEMAS: ReadonlyMap<string, sz.ZodTypeAny> = new Map<string, sz.ZodTypeAny>([
  ["schemeValue", sz.schemeValue],
  ["dynamic", sz.dynamic],
  ["string", sz.string],
  ["schemeNumber", sz.schemeNumber],
  ["number", sz.number],
  ["looseNumber", sz.looseNumber],
  ["exact", sz.exact],
  ["inexact", sz.inexact],
  ["integer", sz.integer],
  ["boolean", sz.boolean],
  ["booleanFalse", sz.booleanFalse],
  ["booleanTrue", sz.booleanTrue],
  ["char", sz.char],
  ["symbol", sz.symbol],
  ["bytevector", sz.bytevector],
  ["error", sz.error],
  ["nil", sz.nil],
]);

/** Hydrate a JSON Schema node emitted by `capability_metadata.json` into a live `scheme-zod` schema. */
export function jsonSchemaToSchemeZod(schema: ArrivalJsonSchema): sz.ZodTypeAny {
  if (!schema || typeof schema !== "object") {
    throw new TypeError(`jsonSchemaToSchemeZod: expected schema object, got ${String(schema)}`);
  }

  let base: sz.ZodTypeAny;
  const tag = schema["x-arrival"];

  if (tag !== undefined) {
    const scalar = SCALAR_SCHEMAS.get(tag);
    if (scalar !== undefined) {
      base = scalar;
    } else {
      switch (tag) {
        case "lambda": {
          const opts: sz.CallableSchemaOptions = {
            ...(schema["x-arrival-parallelizing"] === undefined
              ? {}
              : { parallelizing: schema["x-arrival-parallelizing"] }),
            ...(schema["x-arrival-effectful"] === undefined ? {} : { effectful: schema["x-arrival-effectful"] }),
            ...(schema["x-arrival-outOfTime"] === undefined ? {} : { outOfTime: schema["x-arrival-outOfTime"] }),
          };
          base = sz.lambda(opts);
          break;
        }
        case "listAlike":
          base = sz.listAlike;
          break;
        case "pair":
          base = sz.pair;
          break;
        case "dict":
          base = sz.dict();
          break;
        case "vector": {
          if (schema.items !== undefined) {
            if (Array.isArray(schema.items)) {
              throw new Error(`jsonSchemaToSchemeZod: vector items must be a single schema`);
            }
            base = sz.vector(jsonSchemaToSchemeZod(schema.items as ArrivalJsonSchema));
          } else {
            base = sz.vector();
          }
          break;
        }
        case "array": {
          if (schema.items !== undefined) {
            if (Array.isArray(schema.items)) {
              throw new Error(`jsonSchemaToSchemeZod: array items must be a single schema`);
            }
            base = sz.array(jsonSchemaToSchemeZod(schema.items as ArrivalJsonSchema));
          } else {
            base = sz.array(sz.schemeValue);
          }
          break;
        }
        case "list": {
          const heads = Array.isArray(schema.prefixItems) ? schema.prefixItems.map(jsonSchemaToSchemeZod) : undefined;
          if (Array.isArray(schema.items)) {
            throw new Error(`jsonSchemaToSchemeZod: list items must be a single schema`);
          }
          const elemOrTail = schema.items !== undefined ? jsonSchemaToSchemeZod(schema.items as ArrivalJsonSchema) : undefined;
          if (heads !== undefined && elemOrTail !== undefined) {
            base = sz.list(heads, elemOrTail);
          } else if (heads !== undefined) {
            base = sz.list(heads);
          } else if (elemOrTail !== undefined) {
            base = sz.list(elemOrTail);
          } else {
            base = sz.list();
          }
          break;
        }
        case "cons": {
          if (!Array.isArray(schema.prefixItems) || schema.prefixItems.length !== 2) {
            throw new Error(`jsonSchemaToSchemeZod: cons requires prefixItems of length 2`);
          }
          base = sz.cons(jsonSchemaToSchemeZod(schema.prefixItems[0]!), jsonSchemaToSchemeZod(schema.prefixItems[1]!));
          break;
        }
        case "tuple": {
          if (!Array.isArray(schema.prefixItems) || schema.prefixItems.length === 0) {
            throw new Error(`jsonSchemaToSchemeZod: tuple requires non-empty prefixItems`);
          }
          const heads = schema.prefixItems.map(jsonSchemaToSchemeZod) as [sz.ZodTypeAny, ...sz.ZodTypeAny[]];
          if (schema.items !== undefined) {
            if (Array.isArray(schema.items)) {
              throw new Error(`jsonSchemaToSchemeZod: tuple items must be a single schema`);
            }
            base = sz.tuple(heads, jsonSchemaToSchemeZod(schema.items as ArrivalJsonSchema));
          } else {
            base = sz.tuple(heads);
          }
          break;
        }
        default:
          throw new Error(`jsonSchemaToSchemeZod: unknown x-arrival tag "${tag}"`);
      }
    }
  } else if (Array.isArray(schema.oneOf)) {
    if (schema.oneOf.length < 2) {
      throw new Error(`jsonSchemaToSchemeZod: oneOf requires at least 2 branches, got ${schema.oneOf.length}`);
    }
    const branches = schema.oneOf.map(jsonSchemaToSchemeZod) as [sz.ZodTypeAny, sz.ZodTypeAny, ...sz.ZodTypeAny[]];
    base = sz.union(branches);
  } else {
    throw new Error(`jsonSchemaToSchemeZod: unsupported JSON Schema shape: ${JSON.stringify(schema)}`);
  }

  let result: sz.ZodTypeAny = base;
  if (schema["x-arrival-optional"] === true) {
    result = result.optional();
  }
  if (schema["x-arrival-pipe"] === true) {
    result = sz.pipe(result);
  }
  return result;
}

// ── Live sequence dispatchers (8 stdlib `symbol.sequence` verbs) ──────────────────────

const listToArray = to_array("list->array");

function multiListMap(fn: ACallable, lists: readonly SchemeValue[], runCtx: RunContext): MaybePromise<SchemeValue> {
  if (lists.some((list) => list instanceof ANil)) return lists.find((list) => list instanceof ANil) as ANil;
  const arrays = lists.map((l) => listToArray(l));
  const len = Math.min(...arrays.map((a) => a.length));
  const results: MaybePromise<SchemeValue>[] = [];
  for (let i = 0; i < len; i++) {
    results.push(
      call_function(
        fn,
        arrays.map((a) => a[i]!),
        { runCtx },
      ),
    );
  }
  return maybeThen(settleAll(results), (resolved) => APair.fromArray(runCtx, resolved));
}

function parseTakeDropArgs(op: "take" | "drop", args: readonly SchemeValue[]) {
  if (args.length !== 2) {
    throw new ArityMismatchError(op, ["xs", "n"], false, args.length);
  }
  const [xs, n] = args;
  if (
    (xs instanceof AExact || xs instanceof AInexact || typeof xs === "number") &&
    (n instanceof APair || n instanceof ANil || n instanceof AVector || Array.isArray(n))
  ) {
    const countStr = typeof xs === "number" ? String(xs) : String(xs.valueOf());
    const code = op === "take" ? "E-TAKE-ARG-ORDER" : "E-DROP-ARG-ORDER";
    throw new EvalError(
      `\`${op}' expects the collection FIRST and count SECOND (SRFI-1 order, opposite of Clojure) — write (${op} xs ${countStr}), not (${op} ${countStr} xs).`,
      { code },
    );
  }
  const m = requireTerm(xs, op);
  if (!(n instanceof AExact || n instanceof AInexact)) {
    throw attachOffendingValue(new TypeError(`${op}: count must be a non-negative integer, got ${schemeType(n)}`), n);
  }
  const k = Number(n.valueOf());
  if ((n instanceof AExact && n.denom !== 1) || !Number.isInteger(k) || k < 0) {
    throw attachOffendingValue(new RangeError(`${op}: count must be a non-negative integer, got ${String(n)}`), n);
  }
  return { xs, m, k };
}

type SequenceDispatchImpl = (args: readonly SchemeValue[], runCtx: RunContext) => MaybePromise<SchemeValue>;

const STDLIB_SEQUENCE_IMPLS: ReadonlyMap<string, SequenceDispatchImpl> = new Map<string, SequenceDispatchImpl>([
  [
    "map",
    (args, runCtx) => {
      const [fn, ...lists] = args;
      assertNotClojureAnonFnVector(fn);
      if (lists.length === 1) {
        const seq = lists[0]!;
        const m = asReceiver(seq)?.[tf("map")];
        if (m === undefined) {
          throw attachOffendingValue(
            new TypeError(`map: the ${typeof seq} operand does not support map (no ${tf("map")}).`),
            seq,
          );
        }
        return m.call(seq, fn, runCtx);
      }
      return multiListMap(fn as ACallable, lists, runCtx);
    },
  ],
  [
    "filter",
    (args, runCtx) => {
      const [pred, seq] = args;
      assertNotClojureAnonFnVector(pred);
      const m = requireTerm(seq, "filter");
      return m.call(seq, pred as ACallable, runCtx);
    },
  ],
  [
    "reduce",
    (args, runCtx) => {
      if (args.length < 3) {
        throw new ArityMismatchError("reduce", ["fn", "initial", "seq"], false, args.length);
      }
      const [fn, initial, seq] = args;
      const m = requireTerm(seq, "reduce");
      return m.call(seq, fn as ACallable, initial!, runCtx);
    },
  ],
  [
    "take-while",
    (args, runCtx) => {
      const [pred, seq] = args;
      const m = requireTerm(seq, "take-while");
      return m.call(seq, pred as ACallable, runCtx);
    },
  ],
  [
    "drop-while",
    (args, runCtx) => {
      const [pred, seq] = args;
      const m = requireTerm(seq, "drop-while");
      return m.call(seq, pred as ACallable, runCtx);
    },
  ],
  [
    "take",
    (args, runCtx) => {
      const { xs, m, k } = parseTakeDropArgs("take", args);
      return m.call(xs, k, runCtx);
    },
  ],
  [
    "drop",
    (args, runCtx) => {
      const { xs, m, k } = parseTakeDropArgs("drop", args);
      return m.call(xs, k, runCtx);
    },
  ],
  [
    "sort",
    (args, runCtx) => {
      const [seq, comparator] = args;
      const m = requireTerm(seq, "sort");
      return m.call(seq, comparator as ACallable | undefined, runCtx);
    },
  ],
]);

// ── Metadata → EnvCapability hydration ────────────────────────────────────────────────

function makeTpl(name: string, doc?: string): TemplateStringsArray {
  if (name.includes(": ")) {
    throw new Error(`rust-capability-loader: symbol name "${name}" contains ": " and cannot use template syntax`);
  }
  const raw = doc === undefined ? name : `${name}: ${doc}`;
  const arr = [raw] as unknown as TemplateStringsArray & { raw: readonly string[] };
  Object.defineProperty(arr, "raw", { value: [raw] });
  return arr;
}

function hydrateConfiguration(schema: ArrivalJsonSchema | undefined): Record<string, zod.ZodType> | undefined {
  if (schema === undefined || schema === null) return undefined;
  if (schema.type !== "object" || !schema.properties || typeof schema.properties !== "object") {
    throw new Error(`rust-capability-loader: unsupported configuration schema: ${JSON.stringify(schema)}`);
  }
  const out: Record<string, zod.ZodType> = {};
  for (const [key, prop] of Object.entries(schema.properties)) {
    if (
      prop.type === "object" &&
      prop.additionalProperties !== false &&
      (prop.propertyNames === undefined || prop.propertyNames.type === "string")
    ) {
      let rec: zod.ZodType = zod.record(zod.string(), zod.unknown());
      if (prop.default !== undefined) {
        rec = rec.default(prop.default);
      }
      out[key] = rec;
    } else {
      throw new Error(
        `rust-capability-loader: unsupported configuration property "${key}": ${JSON.stringify(prop)}`,
      );
    }
  }
  return out;
}

function hydrateContract(sym: SymbolMetadataJson): Record<string, unknown> {
  const input = Array.isArray(sym.input)
    ? sym.input.map(jsonSchemaToSchemeZod)
    : sym.input !== undefined && sym.input !== null
      ? jsonSchemaToSchemeZod(sym.input as ArrivalJsonSchema)
      : [];
  const output = (sym.output ?? []).map(jsonSchemaToSchemeZod);
  const contract: Record<string, unknown> = {
    input,
    output,
    effectful: sym.effectful ?? false,
  };
  if (sym.inputRest !== undefined && sym.inputRest !== null) {
    contract.inputRest = jsonSchemaToSchemeZod(sym.inputRest);
  }
  if (sym.type !== undefined && sym.type !== null) {
    contract.type = sym.type;
  }
  if (sym.hasEmitRule) {
    const rule = STDLIB_EMIT_RULES.get(sym.name);
    if (!rule) {
      throw new Error(`rust-capability-loader: missing EmitRule for "${sym.name}"`);
    }
    contract.emit = rule;
  }
  if (sym.narrows !== undefined && sym.narrows !== null) {
    contract.narrows = sym.narrows;
  }
  if (sym.refPolicy !== undefined && sym.refPolicy !== null) {
    contract.refPolicy = sym.refPolicy;
  }
  return contract;
}

// Memoized by capability name (const Maps — satisfies concurrent-runs law).
const capabilityCache = new Map<string, EnvCapability>();
const hydratedCache = new Map<string, EnvCapability>();

function requireWasmApi() {
  const wasm = getArrivalWasmSync();
  if (!wasm) {
    throw new Error(
      "Arrival Wasm module is not initialized; call initArrivalWasm() before loading Rust capability metadata.",
    );
  }
  return wasm;
}

function hydrateRustCapability(name: string): EnvCapability {
  const cached = hydratedCache.get(name);
  if (cached !== undefined) return cached;

  const wasm = requireWasmApi();
  const meta = wasm.getCapabilityMetadata(name) as CapabilityMetadataJson | undefined | null;
  if (!meta) {
    throw new Error(`rust-capability-loader: unknown core capability "${name}"`);
  }

  const deps = meta.deps.map(loadRustCapability);
  const configuration = hydrateConfiguration(meta.configuration);

  const cap = EnvCapability.define(meta.name, {
    ...(configuration === undefined ? {} : { configuration }),
    ...(deps.length === 0 ? {} : { deps }),
    symbols: (symbol) => {
      const out: Record<string, SymbolDeclaration> = {};
      for (const sym of meta.symbols) {
        switch (sym.arm) {
          case "keyword":
            out[sym.name] = new AKernelKeyword(sym.name, sym.doc ?? undefined);
            break;
          case "door": {
            if (!sym.door) {
              throw new Error(`rust-capability-loader: door symbol "${sym.name}" missing door metadata`);
            }
            const door = new DoorProcedure({ kind: "door", name: sym.name, reason: sym.door.reason });
            out[sym.name] = sym.door.isSyntax ? door.asSyntax() : door;
            break;
          }
          case "alias": {
            if (!sym.aliasTarget) {
              throw new Error(`rust-capability-loader: alias symbol "${sym.name}" missing aliasTarget`);
            }
            out[sym.name] = symbol.alias`${sym.aliasTarget}`;
            break;
          }
          case "native":
            out[sym.name] = symbol.native(makeTpl(sym.name, sym.doc ?? undefined))(
              hydrateContract(sym) as never,
              rustStdlibImpl(sym.name) as never,
            );
            break;
          case "rosetta":
            out[sym.name] = symbol.rosetta(makeTpl(sym.name, sym.doc ?? undefined))(
              hydrateContract(sym) as never,
              rustStdlibImpl(sym.name) as never,
            );
            break;
          case "sequence": {
            const impl = STDLIB_SEQUENCE_IMPLS.get(sym.name);
            if (!impl) {
              throw new Error(`rust-capability-loader: missing sequence dispatcher for "${sym.name}"`);
            }
            out[sym.name] = symbol.sequence(makeTpl(sym.name, sym.doc ?? undefined))(
              hydrateContract(sym) as never,
              impl as never,
            );
            break;
          }
          case "taglessGuard": {
            const base = symbol.taglessGuard(makeTpl(sym.name, sym.doc ?? undefined));
            const extra: {
              type?: TaglessGuardSymbolDef["type"];
              emit?: TaglessGuardSymbolDef["emit"];
              narrows?: TaglessGuardSymbolDef["narrows"];
              refPolicy?: TaglessGuardSymbolDef["refPolicy"];
            } = {};
            if (sym.type !== undefined && sym.type !== null) extra.type = sym.type;
            if (sym.hasEmitRule) {
              const rule = STDLIB_EMIT_RULES.get(sym.name);
              if (!rule) {
                throw new Error(`rust-capability-loader: missing EmitRule for taglessGuard "${sym.name}"`);
              }
              extra.emit = rule;
            }
            if (sym.narrows !== undefined && sym.narrows !== null) extra.narrows = sym.narrows;
            if (sym.refPolicy !== undefined && sym.refPolicy !== null) extra.refPolicy = sym.refPolicy;
            out[sym.name] = Object.keys(extra).length > 0 ? withContractFields(base, extra) : base;
            break;
          }
          case "define": {
            if (sym.body === undefined || sym.body === null) {
              throw new Error(`rust-capability-loader: define symbol "${sym.name}" missing body`);
            }
            if (sym.bareOutSchema !== undefined && sym.bareOutSchema !== null) {
              out[sym.name] = symbol.define(makeTpl(sym.name, sym.doc ?? undefined))(
                jsonSchemaToSchemeZod(sym.bareOutSchema) as never,
                sym.body,
              );
            } else {
              out[sym.name] = symbol.define(makeTpl(sym.name, sym.doc ?? undefined))(
                hydrateContract(sym) as never,
                sym.body,
              );
            }
            break;
          }
          case "define-syntax": {
            if (sym.body === undefined || sym.body === null) {
              throw new Error(`rust-capability-loader: define-syntax symbol "${sym.name}" missing body`);
            }
            out[sym.name] = symbol.defineSyntax(makeTpl(sym.name, sym.doc ?? undefined))(sym.body, {
              ...(sym.macroAttribute === undefined || sym.macroAttribute === null
                ? {}
                : { macroAttribute: sym.macroAttribute }),
              ...(sym.hygienic === undefined || sym.hygienic === null ? {} : { hygienic: sym.hygienic }),
            });
            break;
          }
          default:
            throw new Error(
              `rust-capability-loader: unknown symbol arm "${String((sym as { arm?: unknown }).arm)}" for "${sym.name}"`,
            );
        }
      }
      return out;
    },
  });

  hydratedCache.set(name, cap);
  return cap;
}

/** Load and memoize a core `EnvCapability` hydrated from Rust/Wasm `getCapabilityMetadata(name)`. */
export function loadRustCapability(name: string): EnvCapability {
  const hydrated = hydrateRustCapability(name);
  const existing = capabilityCache.get(name);
  if (existing !== undefined) return existing;
  capabilityCache.set(name, hydrated);
  return hydrated;
}

/** Return a lazy `EnvCapability` proxy that defers Wasm metadata hydration until first
 *  property access (beyond `.name` / `instanceof`), so module evaluation in browsers
 *  never touches Wasm before `await initArrivalWasm()`. */
export function lazyRustCapability(name: string): EnvCapability {
  const existing = capabilityCache.get(name);
  if (existing !== undefined) return existing;

  const shell = new EnvCapability(name, {});
  const proxy = new Proxy(shell, {
    get(_target, prop) {
      if (prop === "name") return name;
      const real = hydrateRustCapability(name);
      const value = Reflect.get(real, prop, real);
      return typeof value === "function" ? value.bind(real) : value;
    },
    has(_target, prop) {
      if (prop === "name") return true;
      return Reflect.has(hydrateRustCapability(name), prop);
    },
    ownKeys() {
      return Reflect.ownKeys(hydrateRustCapability(name));
    },
    getOwnPropertyDescriptor(_target, prop) {
      return Reflect.getOwnPropertyDescriptor(hydrateRustCapability(name), prop);
    },
    getPrototypeOf() {
      return EnvCapability.prototype;
    },
  });

  capabilityCache.set(name, proxy);
  return proxy;
}

/** Load the full `BASE_ROSTER` in C3 linearization order from Rust/Wasm `listBaseCapabilityNames()`. */
export function loadBaseRoster(): readonly EnvCapability[] {
  const wasm = requireWasmApi();
  const names = wasm.listBaseCapabilityNames() as readonly string[];
  return names.map(loadRustCapability);
}
