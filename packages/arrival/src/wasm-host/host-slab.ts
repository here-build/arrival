import { accessHas, accessKeys, accessMember, NOT_FOUND } from "../membrane/interop-access.js";

const ARRIVAL_OPAQUE_LOOKUP = Symbol.for("arrival/opaque-lookup");
const ARRIVAL_OPAQUE_ELEMENTS = Symbol.for("arrival/opaque-elements");

interface OpaqueLookupProto {
  readonly get?: (key: string) => unknown;
  readonly has?: (key: string) => boolean;
  readonly keys?: () => readonly string[];
}

function opaqueLookupOf(target: unknown): OpaqueLookupProto | undefined {
  if (target === null || typeof target !== "object") return undefined;
  const proto = (target as Record<symbol, unknown>)[ARRIVAL_OPAQUE_LOOKUP];
  return proto !== null && typeof proto === "object" ? (proto as OpaqueLookupProto) : undefined;
}

function opaqueElementsOf(target: unknown): readonly unknown[] | undefined {
  if (target === null || typeof target !== "object") return undefined;
  const fn = (target as Record<symbol, unknown>)[ARRIVAL_OPAQUE_ELEMENTS];
  if (typeof fn !== "function") return undefined;
  const elems = (fn as () => unknown).call(target);
  return Array.isArray(elems) ? elems : undefined;
}

export type HostHandleKind = "object" | "array" | "opaque" | "proc";

export interface HostHandlePayload {
  readonly realmId: number;
  readonly handleId: number;
  readonly originId: number;
  readonly kind: HostHandleKind;
}

export interface HostHandleWire {
  readonly __hostHandle: HostHandlePayload;
}

export function isHostHandleWire(value: unknown): value is HostHandleWire {
  if (typeof value !== "object" || value === null) return false;
  const keys = Object.keys(value);
  if (keys.length !== 1 || keys[0] !== "__hostHandle") return false;
  const inner = (value as { readonly __hostHandle?: unknown }).__hostHandle;
  if (typeof inner !== "object" || inner === null) return false;
  const candidate = inner as Partial<HostHandlePayload>;
  return (
    typeof candidate.realmId === "number" &&
    typeof candidate.handleId === "number" &&
    typeof candidate.originId === "number" &&
    (candidate.kind === "object" ||
      candidate.kind === "array" ||
      candidate.kind === "opaque" ||
      candidate.kind === "proc")
  );
}

/**
 * Per-realm handle slab preserving exact JS object identity (`===`) across the
 * Rust/Wasm boundary and Worker/SharedWorker `MessagePort` boundaries.
 */
export class HostSlab {
  readonly realmId: number;
  readonly entries: unknown[] = [];
  readonly byRef = new WeakMap<object, number>();
  private readonly origins: number[] = [];
  private readonly kinds: HostHandleKind[] = [];
  private nextOriginId = 1;
  private disposed = false;

  constructor(realmId = 1) {
    if (!Number.isInteger(realmId) || realmId < 0 || realmId > 0xff_ff) {
      throw new RangeError(`HostSlab: realmId must be a uint16, got ${String(realmId)}`);
    }
    this.realmId = realmId;
  }

  private assertAlive(): void {
    if (this.disposed) {
      throw new Error(`HostSlab (realm ${this.realmId}) has been disposed`);
    }
  }

  intern(obj: unknown, kind: HostHandleKind = "object"): HostHandlePayload {
    this.assertAlive();
    const isRefType = (typeof obj === "object" && obj !== null) || typeof obj === "function";
    if (isRefType) {
      const existing = this.byRef.get(obj as object);
      if (existing !== undefined) {
        return {
          realmId: this.realmId,
          handleId: existing,
          originId: this.origins[existing]!,
          kind: this.kinds[existing]!,
        };
      }
    }
    const handleId = this.entries.length;
    const originId = this.nextOriginId++;
    this.entries.push(obj);
    this.origins.push(originId);
    this.kinds.push(kind);
    if (isRefType) {
      this.byRef.set(obj as object, handleId);
    }
    return {
      realmId: this.realmId,
      handleId,
      originId,
      kind,
    };
  }

  internWire(obj: unknown, kind: HostHandleKind = "object"): HostHandleWire {
    return { __hostHandle: this.intern(obj, kind) };
  }

  has(handleId: number): boolean {
    return !this.disposed && Number.isInteger(handleId) && handleId >= 0 && handleId < this.entries.length;
  }

  resolve(handleId: number): unknown {
    this.assertAlive();
    if (!Number.isInteger(handleId) || handleId < 0 || handleId >= this.entries.length) {
      throw new RangeError(`HostSlab (realm ${this.realmId}): invalid handleId ${String(handleId)}`);
    }
    return this.entries[handleId];
  }

  readField(handleId: number, key: string): unknown {
    const target = this.resolve(handleId);
    const lookup = opaqueLookupOf(target);
    if (key === "\0__keys__") {
      if (lookup?.keys) return [...lookup.keys()];
      const keys = accessKeys(target);
      return target instanceof Error ? keys.filter((k) => k !== "stack") : keys;
    }
    if (key === "\0__length__") {
      if (Array.isArray(target)) return target.length;
      const elems = opaqueElementsOf(target);
      if (elems !== undefined) return elems.length;
      throw new TypeError("length: expected proper list or collection");
    }
    if (key === "\0__car__") {
      const elems = Array.isArray(target) ? target : opaqueElementsOf(target);
      if (elems === undefined) throw new TypeError("car: expected pair or collection");
      if (elems.length === 0) throw new TypeError("car: cannot take car of empty collection");
      return elems[0];
    }
    if (key === "\0__cdr__") {
      const elems = Array.isArray(target) ? target : opaqueElementsOf(target);
      if (elems === undefined) throw new TypeError("cdr: expected pair or collection");
      if (elems.length === 0) throw new TypeError("cdr: cannot take cdr of empty collection");
      return elems.slice(1);
    }
    if (key.startsWith("\0__elements__:")) {
      const op = key.slice("\0__elements__:".length);
      const elems = Array.isArray(target) ? target : opaqueElementsOf(target);
      if (elems === undefined) throw new TypeError(`${op}: expected proper list or collection`);
      return elems;
    }
    if (key.startsWith("\0__has__:")) {
      const prop = key.slice("\0__has__:".length);
      if (lookup?.has) return Boolean(lookup.has(prop));
      const elems = Array.isArray(target) ? target : opaqueElementsOf(target);
      if (elems !== undefined && /^\d+$/.test(prop)) {
        const idx = Number(prop);
        return Number.isSafeInteger(idx) && idx >= 0 && idx < elems.length;
      }
      if (Array.isArray(target)) {
        return false;
      }
      if (target instanceof Error && prop === "stack") {
        return false;
      }
      return accessHas(target, prop);
    }
    if (key.startsWith("\0__elem__:")) {
      const rawIdx = key.slice("\0__elem__:".length);
      const arr = Array.isArray(target) ? target : opaqueElementsOf(target);
      if (!arr || !/^\d+$/.test(rawIdx)) return undefined;
      const idx = Number(rawIdx);
      return Number.isSafeInteger(idx) && idx >= 0 && idx < arr.length ? arr[idx] : undefined;
    }
    if (key.startsWith("\0__vref__:")) {
      const rawIdx = key.slice("\0__vref__:".length);
      const arr = Array.isArray(target) ? target : opaqueElementsOf(target);
      const len = arr ? arr.length : 0;
      const idx = /^\d+$/.test(rawIdx) ? Number(rawIdx) : -1;
      if (!arr || !Number.isSafeInteger(idx) || idx < 0 || idx >= arr.length) {
        throw new RangeError(`vector-ref: index ${rawIdx} out of range for a vector of length ${len}`);
      }
      return arr[idx];
    }
    if (lookup?.get) {
      return lookup.get(key);
    }
    const result = accessMember(target, key);
    return result === NOT_FOUND ? undefined : result;
  }

  get size(): number {
    return this.entries.length;
  }

  dispose(): void {
    this.entries.length = 0;
    this.origins.length = 0;
    this.kinds.length = 0;
    this.disposed = true;
  }
}
