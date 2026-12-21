import { ABool } from "../values/primitives/ABool.js";
import { ADict } from "../values/primitives/ADict.js";
import { AExact } from "../values/primitives/AExact.js";
import { AInexact } from "../values/primitives/AInexact.js";
import { AString } from "../values/primitives/AString.js";
import { AVector } from "../values/primitives/AVector.js";

export type ValueExtensionBaseKind = "string" | "bool" | "exact" | "inexact" | "dict" | "vector";

export type ValueExtensionBaseCtor =
  | typeof AString
  | typeof ABool
  | typeof AExact
  | typeof AInexact
  | typeof ADict
  | typeof AVector;

export type ValueExtensionPropagation =
  | "drop-on-derive"
  | "probabilistic-bool"
  | {
      readonly kind: "algebraic";
      readonly unary?: (op: string, meta: unknown) => unknown;
      readonly binary?: (op: string, left: unknown, right: unknown) => unknown;
    };

export interface SigmaCodec<Meta = unknown> {
  encode(meta: Meta): unknown;
  decode(raw: unknown): Meta;
}

export interface ValueExtensionFacadeCtor<BaseVal = unknown, Meta = unknown, Facade = unknown> {
  new (baseValue: BaseVal, meta: Meta): Facade;
}

export interface ValueExtensionSpec<BaseVal = unknown, Meta = unknown, Facade = unknown> {
  readonly base: ValueExtensionBaseKind | ValueExtensionBaseCtor;
  readonly facade: ValueExtensionFacadeCtor<BaseVal, Meta, Facade>;
  readonly propagation?: ValueExtensionPropagation;
  readonly sigmaCodec?: SigmaCodec<Meta>;
}

export interface MintedValueExtension<BaseVal = unknown, Meta = unknown> {
  readonly __arrivalExt: {
    readonly tag: string;
    readonly baseValue: BaseVal;
    readonly meta: Meta;
  };
}

export interface WasmValueExtensionSpec {
  readonly name: string;
  readonly baseType: ValueExtensionBaseKind;
  readonly propagation: "drop-on-derive" | "probabilistic-bool";
}

export interface WireExtendedValue {
  readonly value: unknown;
  readonly ext: {
    readonly tag?: number;
    readonly typeName: string;
    readonly payload: unknown;
  };
}

export interface DefinedValueExtension<BaseVal = unknown, Meta = unknown, Facade = unknown> {
  readonly name: string;
  readonly baseType: ValueExtensionBaseKind;
  readonly Facade: ValueExtensionFacadeCtor<BaseVal, Meta, Facade>;
  readonly propagation: ValueExtensionPropagation;
  readonly sigmaCodec: SigmaCodec<Meta>;
  mint(baseValue: BaseVal, meta: Meta): MintedValueExtension<BaseVal, Meta>;
  materialize(baseValue: unknown, rawPayload: unknown): Facade;
  toWasmSpec(): WasmValueExtensionSpec;
}

const DEFAULT_SIGMA_CODEC: SigmaCodec<unknown> = {
  encode: (meta) => meta,
  decode: (raw) => raw,
};

interface FacadeRecord {
  readonly ext: DefinedValueExtension<any, any, any>;
  readonly baseValue: unknown;
  readonly meta: unknown;
}

const FACADE_RECORDS = new WeakMap<object, FacadeRecord>();

function resolveBaseKind(base: ValueExtensionBaseKind | ValueExtensionBaseCtor): ValueExtensionBaseKind {
  if (typeof base === "string") return base;
  if (base === AString) return "string";
  if (base === ABool) return "bool";
  if (base === AExact) return "exact";
  if (base === AInexact) return "inexact";
  if (base === ADict) return "dict";
  if (base === AVector) return "vector";
  throw new TypeError(`ValueExtension.define: unsupported base type constructor`);
}

function toWasmPropagation(propagation: ValueExtensionPropagation): "drop-on-derive" | "probabilistic-bool" {
  if (propagation === "probabilistic-bool") return "probabilistic-bool";
  return "drop-on-derive";
}

export function isMintedValueExtension(value: unknown): value is MintedValueExtension {
  if (typeof value !== "object" || value === null) return false;
  if (!("__arrivalExt" in value)) return false;
  const inner = (value as { readonly __arrivalExt?: unknown }).__arrivalExt;
  return (
    typeof inner === "object" &&
    inner !== null &&
    typeof (inner as { readonly tag?: unknown }).tag === "string" &&
    "baseValue" in inner
  );
}

export function isWireExtendedValue(value: unknown): value is WireExtendedValue {
  if (typeof value !== "object" || value === null) return false;
  const keys = Object.keys(value);
  if (keys.length !== 2) return false;
  if (!("value" in value) || !("ext" in value)) return false;
  const ext = (value as { readonly ext?: unknown }).ext;
  return (
    typeof ext === "object" && ext !== null && typeof (ext as { readonly typeName?: unknown }).typeName === "string"
  );
}

export function getFacadeRecord(value: unknown): FacadeRecord | undefined {
  if (typeof value !== "object" || value === null) return undefined;
  return FACADE_RECORDS.get(value);
}

/**
 * Define a first-class Scheme value extension backed by a custom subclass of
 * `AString`, `ABool`, `AExact`, `AInexact`, `ADict`, or `AVector`.
 */
export const ValueExtension = {
  define<BaseVal = unknown, Meta = unknown, Facade = unknown>(
    name: string,
    spec: ValueExtensionSpec<BaseVal, Meta, Facade>,
  ): DefinedValueExtension<BaseVal, Meta, Facade> {
    if (typeof name !== "string" || name.length === 0) {
      throw new TypeError("ValueExtension.define: name must be a non-empty string");
    }
    const baseType = resolveBaseKind(spec.base);
    const propagation = spec.propagation ?? "drop-on-derive";
    const sigmaCodec = (spec.sigmaCodec ?? DEFAULT_SIGMA_CODEC) as SigmaCodec<Meta>;
    const Facade = spec.facade;

    const ext: DefinedValueExtension<BaseVal, Meta, Facade> = {
      name,
      baseType,
      Facade,
      propagation,
      sigmaCodec,
      mint(baseValue: BaseVal, meta: Meta): MintedValueExtension<BaseVal, Meta> {
        return {
          __arrivalExt: {
            tag: name,
            baseValue,
            meta,
          },
        };
      },
      materialize(baseValue: unknown, rawPayload: unknown): Facade {
        const meta = sigmaCodec.decode(rawPayload);
        const instance = new Facade(baseValue as BaseVal, meta);
        if (typeof instance === "object" && instance !== null) {
          FACADE_RECORDS.set(instance, { ext, baseValue, meta });
        }
        return instance;
      },
      toWasmSpec(): WasmValueExtensionSpec {
        return {
          name,
          baseType,
          propagation: toWasmPropagation(propagation),
        };
      },
    };
    return ext;
  },
};
