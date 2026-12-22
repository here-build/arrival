/**
 * R9 lazy egress proxies — the container exit of the membrane.
 *
 * Design: RULINGS.md R9 + docs/membrane.md §EGRESS. A native container
 * (AVector / APair / ADict) exits as a lazy, observationally-plain-JS proxy instead
 * of an eager deep copy: elements materialize on first read; a tracker guarantees
 * stable identity per projection — where "projection" is an explicit law:
 *
 *   • BARE (serialization — `arrival/toJS()`, no options): identity = (box), forever.
 *     One module-level WeakMap. Elements materialize through their own `arrival/toJS`
 *     (a nested callable stringifies — that IS the serialization contract).
 *   • MEMBRANE (`arrival/toJS(exit)` — rosetta/exec crossings): identity =
 *     (box, mode, SCOPE). Cache lives on the exporting RegionScope
 *     (`RegionScope.egressProxies`), handed via `MembraneExit.cache`, so a later
 *     invocation re-egressing the same box mints proxies bound to ITS scope instead
 *     of resurrecting wrappers pinned to a closed (or DETACHED) one. Elements
 *     materialize through `exit.element` — full recursive membrane crossing.
 *
 * BORROWED carriers (AJSArray/AJSObject) are a THIRD egress class that never routes
 * here: they egress source identity (`return this.source`) — that IS their membrane
 * contract; a proxy or membrane walk would break it.
 *
 * Mechanics:
 * - Target is a REAL `[]` / `{}` doubling as the materialization cache: every trap
 *   answer is a configurable+writable target property, so Proxy invariants are
 *   trivially satisfiable, `Array.isArray(proxy)` is true for the array shape, and
 *   a second read is a plain property hit.
 * - Proxy registers in its cache slot BEFORE any trap can run, so a cyclic
 *   reach-back resolves to the already-registered proxy (no recursion). JSON.stringify
 *   on such a value fails with the same TypeError a genuinely cyclic plain object
 *   produces — observationally plain JS. Invariant holds PER SLOT.
 * - Write family (set / deleteProperty / defineProperty / setPrototypeOf) throws the
 *   same teaching door family as AJSObject's read-only membrane: egressed value is a
 *   projection of an immutable Scheme value, not a mailbox back into it.
 * - Scalars never route here — they unwrap at their own `arrival/toJS`.
 *
 * Leaf module: imports only AValue base and the interop error — never
 * membrane/env/bridge/rosetta. Membrane recursion reaches this file exclusively as the
 * MembraneExit VALUE built by rosetta's egressAValue (type-only import), so a nested
 * callable gets its reverse-membrane host-fn projection without this module importing
 * callableToHostFn.
 */
import { AValue } from "../values/primitives/AValue.js";
import type { EgressMode, MembraneExit } from "../values/types.js";
import { InteropAccessError } from "../errors.js";

/** BARE-law tracker: same box → same proxy, forever. Deterministic (no options, no
 *  scope) — serialization projection only. */
const bareProxies = new WeakMap<AValue, object>();

/**
 * R9 RE-ADMISSION: every egress proxy this module mints — under either identity law —
 * registers here at mint time, proxy → original box. Makes the membrane a genuine
 * bifunctor at the container boundary: `jsToScheme(toJS(box)) === box` (rosetta
 * INBOUND_CLAIMS re-admits via this map instead of re-borrowing as fresh
 * AJSArray/AJSObject). One WeakMap, keyed by the PROXY (not the box) — honest inverse
 * of the bare/membrane slots above.
 */
const PROXY_ORIGIN = new WeakMap<object, AValue>();

/** Inverse of minting: undefined for anything that isn't one of THIS module's proxies. */
export function originalBoxOf(proxy: object): AValue | undefined {
  return PROXY_ORIGIN.get(proxy);
}

/** Element exit. Membrane routes through exit.element (options + pinned scope +
 *  nested-callable wrapping live in rosetta's closure). Bare dispatches the element's
 *  own serialization protocol; raw FFI-passthrough has no protocol and exits as itself. */
function materializeElement(element: unknown, membrane?: MembraneExit): unknown {
  if (membrane !== undefined) return membrane.element(element);
  return element instanceof AValue ? element["arrival/toJS"]() : element;
}

/** egressContainerProxy options — membrane pair (materializer + mode + scope-owned
 *  cache) travels as a unit and cannot drift apart at a call site. */
interface EgressOpts {
  /** Membrane exit — presence switches materialization from bare serialization to
   *  exit.element, and the cache to the exit's scope-owned (box, mode) slots. */
  membrane?: MembraneExit;
}

function writeDoor(kind: "assign" | "mutate", key: string | symbol | undefined): never {
  const verb =
    kind === "assign"
      ? "Cannot assign to an egressed container — writes are banned in the pure-dataflow sandbox"
      : "Cannot restructure an egressed container — mutations are banned in the pure-dataflow sandbox";
  throw new InteropAccessError(
    `${verb}; the value that crossed toJS is a read-only projection of an immutable Scheme value. Build the changed value on the Scheme side and egress that.`,
    typeof key === "symbol" ? key : String(key ?? "<prototype>"),
    "write-banned",
  );
}

/** One cache slot under whichever identity law governs this egress. */
interface ProxySlot {
  get(): object | undefined;
  set(proxy: object): void;
}

function membraneSlot(cache: WeakMap<AValue, Map<EgressMode, object>>, box: AValue, mode: EgressMode): ProxySlot {
  return {
    get: () => cache.get(box)?.get(mode),
    set: (proxy) => {
      let byMode = cache.get(box);
      if (byMode === undefined) {
        byMode = new Map();
        cache.set(box, byMode);
      }
      byMode.set(mode, proxy);
    },
  };
}

function boxSlot(cache: WeakMap<AValue, object>, box: AValue): ProxySlot {
  return {
    get: () => cache.get(box),
    set: (proxy) => cache.set(box, proxy),
  };
}

/**
 * Build (or return the already-built) lazy egress proxy for `box`, under the identity
 * law its options select (preamble): membrane ⇒ (box, mode, scope); bare ⇒ (box) forever.
 *
 * Identity is guaranteed HERE, at the single chokepoint every container's
 * `arrival/toJS(exit?)` calls — membrane.toJS needs no separate pre-check.
 */
export function egressContainerProxy(
  box: AValue,
  shape: "array" | "object",
  reader: { keys(): readonly string[]; read(key: string): unknown },
  opts?: EgressOpts,
): object {
  const membrane = opts?.membrane;
  const slot =
    membrane === undefined
      ? boxSlot(bareProxies, box)
      : membraneSlot(membrane.cache, box, membrane.modeKey);

  const cached = slot.get();
  if (cached) return cached;

  const names = reader.keys();
  const nameSet = new Set<string>(names);
  const target: Record<PropertyKey, unknown> = shape === "array" ? [] : Object.create(Object.prototype);
  if (Array.isArray(target)) target.length = names.length; // length preset — reads never materialize the spine

  /** Materialize one element onto the target if it's ours and not yet there. */
  const ensure = (key: PropertyKey): void => {
    if (typeof key !== "string" || !nameSet.has(key)) return;
    if (Object.prototype.hasOwnProperty.call(target, key)) return;
    // defineProperty, not assignment: a `"__proto__"` entry must land as an OWN data prop, not hit the
    // Object.prototype setter (flags match plain assignment: writable/enumerable/configurable).
    Object.defineProperty(target, key, {
      value: materializeElement(reader.read(key), membrane),
      writable: true,
      enumerable: true,
      configurable: true,
    });
  };

  const proxy = new Proxy(target, {
    get(t, key, receiver) {
      ensure(key);
      return Reflect.get(t, key, receiver);
    },
    has(t, key) {
      return (typeof key === "string" && nameSet.has(key)) || Reflect.has(t, key);
    },
    ownKeys(t) {
      // Every element key (materialized or not), then whatever else lives on the target
      // ("length" for array shape). Reporting a not-yet-materialized key is legal
      // (target is extensible); gOPD below backs it on demand.
      const extras = Reflect.ownKeys(t).filter((k) => typeof k !== "string" || !nameSet.has(k));
      return [...names, ...extras];
    },
    getOwnPropertyDescriptor(t, key) {
      ensure(key);
      return Reflect.getOwnPropertyDescriptor(t, key);
    },
    set(_t, key) {
      writeDoor("assign", key);
    },
    deleteProperty(_t, key) {
      writeDoor("mutate", key);
    },
    defineProperty(_t, key) {
      writeDoor("mutate", key);
    },
    setPrototypeOf() {
      writeDoor("mutate", undefined);
    },
  });

  // Register BEFORE returning — traps only fire on reads after return, so a cyclic
  // reach-back during later materialization finds this slot already occupied.
  slot.set(proxy);
  // R9 re-admission: every law registers the same proxy → box provenance.
  PROXY_ORIGIN.set(proxy, box);
  return proxy;
}
