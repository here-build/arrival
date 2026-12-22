import { accessHas, accessKeys, accessMember, NOT_FOUND } from "../membrane/interop-access.js";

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
    if (key === "\0__keys__") {
      const keys = accessKeys(target);
      return target instanceof Error ? keys.filter((k) => k !== "stack") : keys;
    }
    if (key === "\0__length__") {
      return Array.isArray(target) ? target.length : 0;
    }
    if (key.startsWith("\0__has__:")) {
      const prop = key.slice("\0__has__:".length);
      if (Array.isArray(target)) {
        if (!/^\d+$/.test(prop)) return false;
        const idx = Number(prop);
        return Number.isSafeInteger(idx) && idx >= 0 && idx < target.length;
      }
      if (target instanceof Error && prop === "stack") {
        return false;
      }
      return accessHas(target, prop);
    }
    if (key.startsWith("\0__elem__:")) {
      const rawIdx = key.slice("\0__elem__:".length);
      if (!Array.isArray(target) || !/^\d+$/.test(rawIdx)) return undefined;
      const idx = Number(rawIdx);
      return Number.isSafeInteger(idx) && idx >= 0 && idx < target.length ? target[idx] : undefined;
    }
    if (key.startsWith("\0__vref__:")) {
      const rawIdx = key.slice("\0__vref__:".length);
      const len = Array.isArray(target) ? target.length : 0;
      const idx = /^\d+$/.test(rawIdx) ? Number(rawIdx) : -1;
      if (!Array.isArray(target) || !Number.isSafeInteger(idx) || idx < 0 || idx >= target.length) {
        throw new RangeError(`vector-ref: index ${rawIdx} out of range for a vector of length ${len}`);
      }
      return target[idx];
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
