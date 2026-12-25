// wire-safe.ts — the choke classifier between the discovery plane and an isolated run.
//
// A value is "wire-safe" iff it is pure serializable DATA: numbers, strings, booleans, nil,
// bytevectors, and acyclic lists/dicts of wire-safe values. NEVER a lambda/closure, continuation, raw
// symbol, port, bigint, cycle, array expando, Symbol key, R9 egress proxy, or a ResultHandle. This is
// enforced at the two choke crossings:
//   • require/call ARGS going INTO a run  (so `(why)`, a handle, or a closure can't be smuggled in)
//   • require/eval|call RESULTS coming OUT (so a run can't hand back a live closure or egress proxy)
//
// It is the SAME law a deployed `/fn` function needs (its I/O must cross an HTTP/JSON boundary) —
// one classifier, two enforcers.

import { originalBoxOf } from "@here.build/arrival/host-internals";
import { AValue } from "@here.build/arrival/reflect-internals";

import { is_result_handle } from "./result-handle.js";

interface WireUnsafeHit {
  readonly path: string;
  readonly value: unknown;
  readonly reason: string;
}

function isCanonicalIndex(key: string, length: number): boolean {
  const n = Number(key);
  return Number.isInteger(n) && n >= 0 && n < length && String(n) === key;
}

function formatPropPath(base: string, key: string): string {
  return base.length > 0 ? `${base}.${key}` : key;
}

function findWireUnsafe(
  value: unknown,
  path: string,
  ancestors: Set<object>,
  verified: Set<object>,
): WireUnsafeHit | undefined {
  if (value === null || value === undefined) return undefined;
  switch (typeof value) {
    case "undefined":
    case "string":
    case "boolean":
      return undefined;
    case "number":
      if (!Number.isFinite(value)) {
        return { path, value, reason: `a non-finite number (${String(value)})` };
      }
      return undefined;
    case "bigint":
      return { path, value, reason: "a bigint" };
    case "function":
      return { path, value, reason: "a closure/function" };
    case "symbol":
      return { path, value, reason: "a symbol" };
    case "object":
      break;
  }

  if (is_result_handle(value)) return { path, value, reason: "a provenance handle" };
  if (originalBoxOf(value) !== undefined) {
    return { path, value, reason: "a live membrane egress proxy" };
  }

  if (value instanceof Uint8Array) {
    const syms = Object.getOwnPropertySymbols(value);
    if (syms.length > 0) {
      const sym = syms[0]!;
      return { path: `${path}[${String(sym)}]`, value: sym, reason: "a symbol-keyed property on Uint8Array" };
    }
    for (const k of Object.getOwnPropertyNames(value)) {
      const desc = Object.getOwnPropertyDescriptor(value, k);
      if (desc !== undefined && (desc.get !== undefined || desc.set !== undefined)) {
        return {
          path: formatPropPath(path, k),
          value: undefined,
          reason: `an accessor property (${JSON.stringify(k)}) on Uint8Array`,
        };
      }
      if (!isCanonicalIndex(k, value.length)) {
        return {
          path: formatPropPath(path, k),
          value: (value as unknown as Record<string, unknown>)[k],
          reason: "an expando property on Uint8Array",
        };
      }
    }
    return undefined;
  }

  if (ancestors.has(value)) return { path, value, reason: "a cyclic reference" };
  if (verified.has(value)) return undefined;

  if (Array.isArray(value)) {
    const syms = Object.getOwnPropertySymbols(value);
    if (syms.length > 0) {
      const sym = syms[0]!;
      return { path: `${path}[${String(sym)}]`, value: sym, reason: "a symbol key on an array" };
    }
    for (const k of Object.getOwnPropertyNames(value)) {
      if (k === "length") continue;
      const desc = Object.getOwnPropertyDescriptor(value, k);
      if (desc !== undefined && (desc.get !== undefined || desc.set !== undefined)) {
        return {
          path: formatPropPath(path, k),
          value: undefined,
          reason: `an accessor property (${JSON.stringify(k)}) on an array`,
        };
      }
      if (!isCanonicalIndex(k, value.length)) {
        return {
          path: formatPropPath(path, k),
          value: (value as unknown as Record<string, unknown>)[k],
          reason: `an array expando property (${JSON.stringify(k)})`,
        };
      }
    }
    ancestors.add(value);
    try {
      const arr = value as unknown[];
      for (let i = 0; i < arr.length; i++) {
        const hit = findWireUnsafe(arr[i], `${path}[${i}]`, ancestors, verified);
        if (hit !== undefined) return hit;
      }
    } finally {
      ancestors.delete(value);
    }
    verified.add(value);
    return undefined;
  }

  const proto: unknown = Object.getPrototypeOf(value);
  if (proto === Object.prototype || proto === null) {
    const syms = Object.getOwnPropertySymbols(value);
    if (syms.length > 0) {
      const sym = syms[0]!;
      return { path: `${path}[${String(sym)}]`, value: sym, reason: "a symbol key on an object" };
    }
    ancestors.add(value);
    try {
      for (const k of Object.getOwnPropertyNames(value)) {
        const desc = Object.getOwnPropertyDescriptor(value, k);
        if (desc !== undefined && (desc.get !== undefined || desc.set !== undefined)) {
          return {
            path: formatPropPath(path, k),
            value: undefined,
            reason: `an accessor property (${JSON.stringify(k)})`,
          };
        }
        const hit = findWireUnsafe((value as Record<string, unknown>)[k], formatPropPath(path, k), ancestors, verified);
        if (hit !== undefined) return hit;
      }
    } finally {
      ancestors.delete(value);
    }
    verified.add(value);
    return undefined;
  }

  return { path, value, reason: describeKind(value) };
}

/** Recursively decide whether a peeled JS value may cross the choke. */
export function isWireSafe(value: unknown): boolean {
  return findWireUnsafe(value, "", new Set(), new Set()) === undefined;
}

/**
 * Strip R9 `egressContainerProxy` wrappers by copying proxies into plain JS containers
 * (acyclic and cyclic graphs are preserved without re-entering a child run's box table).
 * Plain graphs without proxies are returned by identity.
 */
export function detachEgressProxies(value: unknown): unknown {
  const cloned = new Map<object, unknown>();
  const visiting = new Set<object>();

  const walk = (node: unknown): unknown => {
    if (node === null || node === undefined || typeof node !== "object") return node;
    if (node instanceof Uint8Array || node instanceof AValue || is_result_handle(node)) return node;

    const cached = cloned.get(node);
    if (cached !== undefined) return cached;
    if (visiting.has(node)) return node;

    const isProxy = originalBoxOf(node) !== undefined;
    const isArr = Array.isArray(node);
    const proto: unknown = Object.getPrototypeOf(node);
    if (!isProxy && !isArr && proto !== Object.prototype && proto !== null) {
      return node;
    }

    if (isProxy) {
      if (isArr) {
        const copy: unknown[] = [];
        cloned.set(node, copy);
        for (const key of Object.getOwnPropertyNames(node)) {
          if (key === "length") continue;
          Object.defineProperty(copy, key, {
            value: walk((node as unknown as Record<string, unknown>)[key]),
            writable: true,
            enumerable: true,
            configurable: true,
          });
        }
        copy.length = (node as unknown[]).length;
        for (const sym of Object.getOwnPropertySymbols(node)) {
          Object.defineProperty(copy, sym, {
            value: walk((node as unknown as Record<symbol, unknown>)[sym]),
            writable: true,
            enumerable: true,
            configurable: true,
          });
        }
        return copy;
      }
      const copy: Record<PropertyKey, unknown> = {};
      cloned.set(node, copy);
      for (const key of Object.getOwnPropertyNames(node)) {
        Object.defineProperty(copy, key, {
          value: walk((node as Record<string, unknown>)[key]),
          writable: true,
          enumerable: true,
          configurable: true,
        });
      }
      for (const sym of Object.getOwnPropertySymbols(node)) {
        Object.defineProperty(copy, sym, {
          value: walk((node as Record<symbol, unknown>)[sym]),
          writable: true,
          enumerable: true,
          configurable: true,
        });
      }
      return copy;
    }

    visiting.add(node);
    try {
      if (isArr) {
        const arr = node as unknown[];
        let changed = false;
        const nextElems: unknown[] = [];
        for (const orig of arr) {
          const detached = walk(orig);
          if (!Object.is(detached, orig)) changed = true;
          nextElems.push(detached);
        }
        if (!changed) return node;
        const copy = [...nextElems];
        for (const key of Object.getOwnPropertyNames(node)) {
          if (key === "length" || isCanonicalIndex(key, arr.length)) continue;
          const desc = Object.getOwnPropertyDescriptor(node, key);
          Object.defineProperty(copy, key, {
            value: walk((node as unknown as Record<string, unknown>)[key]),
            writable: desc?.writable ?? true,
            enumerable: desc?.enumerable ?? false,
            configurable: desc?.configurable ?? true,
          });
        }
        for (const sym of Object.getOwnPropertySymbols(node)) {
          const desc = Object.getOwnPropertyDescriptor(node, sym);
          Object.defineProperty(copy, sym, {
            value: walk((node as unknown as Record<symbol, unknown>)[sym]),
            writable: desc?.writable ?? true,
            enumerable: desc?.enumerable ?? true,
            configurable: desc?.configurable ?? true,
          });
        }
        cloned.set(node, copy);
        return copy;
      }

      const names = Object.getOwnPropertyNames(node);
      const syms = Object.getOwnPropertySymbols(node);
      let changed = false;
      const nextProps: Array<[PropertyKey, unknown, PropertyDescriptor | undefined]> = [];
      for (const key of names) {
        const orig = (node as Record<string, unknown>)[key];
        const detached = walk(orig);
        if (!Object.is(detached, orig)) changed = true;
        nextProps.push([key, detached, Object.getOwnPropertyDescriptor(node, key)]);
      }
      for (const sym of syms) {
        const orig = (node as Record<symbol, unknown>)[sym];
        const detached = walk(orig);
        if (!Object.is(detached, orig)) changed = true;
        nextProps.push([sym, detached, Object.getOwnPropertyDescriptor(node, sym)]);
      }
      if (!changed) return node;
      const copy: Record<PropertyKey, unknown> =
        proto === null ? (Object.create(null) as Record<PropertyKey, unknown>) : {};
      for (const [k, v, desc] of nextProps) {
        Object.defineProperty(copy, k, {
          value: v,
          writable: desc?.writable ?? true,
          enumerable: desc?.enumerable ?? true,
          configurable: desc?.configurable ?? true,
        });
      }
      cloned.set(node, copy);
      return copy;
    } finally {
      visiting.delete(node);
    }
  };

  return walk(value);
}

export class WireUnsafeError extends Error {
  constructor(
    public readonly where: string,
    public readonly value: unknown,
    reason?: string,
  ) {
    const kind = reason ?? describeKind(value);
    const loc = where || "root";
    super(
      `wire-unsafe value at ${loc}: ${kind} cannot cross the run/discovery boundary. ` +
        `Only acyclic plain data may cross — numbers, strings, booleans, nil, bytevectors, and lists/dicts of those. ` +
        `Closures, symbols, bigints, ports, cycles, egress proxies, and provenance handles stay on their own plane.`,
    );
    this.name = "WireUnsafeError";
  }
}

/** Throw a teaching door if `value` may not cross the choke. */
export function assertWireSafe(value: unknown, where = "root"): void {
  const hit = findWireUnsafe(value, where, new Set(), new Set());
  if (hit !== undefined) throw new WireUnsafeError(hit.path, hit.value, hit.reason);
}

function describeKind(value: unknown): string {
  if (typeof value === "bigint") return "a bigint";
  if (typeof value === "function") return "a closure/function";
  if (typeof value === "symbol") return "a symbol";
  if (is_result_handle(value)) return "a provenance handle";
  if (typeof value === "object" && value !== null) {
    if (originalBoxOf(value) !== undefined) return "a live membrane egress proxy";
    const proto: unknown = Object.getPrototypeOf(value);
    const ctorName =
      proto !== null && typeof proto === "object"
        ? (proto as { constructor?: { name?: unknown } }).constructor?.name
        : undefined;
    return `a live ${typeof ctorName === "string" && ctorName.length > 0 ? ctorName : "null-proto object"}`;
  }
  return typeof value;
}
