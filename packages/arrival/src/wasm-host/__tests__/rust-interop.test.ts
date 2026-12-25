import { describe, expect, it } from "vitest";
import { exec } from "../../eval/generator-exec.js";
import { RunDisposedError } from "../../errors.js";
import { EnvCapability } from "../../common/capability.js";
import { CONSTANT_CTX } from "../../run/RunContext.js";
import { AOpaqueHandle } from "../../values/primitives/AOpaqueHandle.js";
import { AExact } from "../../values/primitives/AExact.js";
import { ANil } from "../../values/primitives/ANil.js";
import { APair } from "../../values/primitives/APair.js";
import { deepProvenance } from "../../provenance/deep-provenance.js";
import { connectArrivalWorker } from "../client.js";
import { HostSlab } from "../host-slab.js";
import type { MessagePortLike, SharedWorkerScopeLike } from "../rpc-protocol.js";
import {
  RustExecSession,
  buildSliceWasm,
  collapseMdlWasm,
  getArrivalWasmSync,
  stripBranchTrackSegmentsWasm,
  wireframeToFlowGraphWasm,
  type CrossingLifecycleEventLite,
} from "../index.js";
import { attachArrivalSharedWorker, attachArrivalWorker } from "../worker.js";

/**
 * Simulated MessagePort using `structuredClone` to faithfully enforce Worker
 * serialization boundaries (any leaked function / WeakMap / class instance fails).
 */
function createStructuredCloneMessagePair(): { portA: MessagePortLike; portB: MessagePortLike } {
  const listenersA = new Set<(event: { readonly data: unknown }) => void>();
  const listenersB = new Set<(event: { readonly data: unknown }) => void>();

  const portA: MessagePortLike = {
    postMessage(message: unknown) {
      const cloned = structuredClone(message);
      queueMicrotask(() => {
        for (const l of listenersB) l({ data: cloned });
      });
    },
    addEventListener(_type, listener) {
      listenersA.add(listener);
    },
    removeEventListener(_type, listener) {
      listenersA.delete(listener);
    },
  };

  const portB: MessagePortLike = {
    postMessage(message: unknown) {
      const cloned = structuredClone(message);
      queueMicrotask(() => {
        for (const l of listenersA) l({ data: cloned });
      });
    },
    addEventListener(_type, listener) {
      listenersB.add(listener);
    },
    removeEventListener(_type, listener) {
      listenersB.delete(listener);
    },
  };

  return { portA, portB };
}

const ENTITY_SYM = Symbol("entityTag");
const secretRegistry = new WeakMap<object, string>();

class DomainEntity {
  readonly id: string;
  readonly score: number;
  readonly active: boolean;
  readonly meta: { readonly tier: string; readonly region: string };
  readonly [ENTITY_SYM]: string;
  // Non-cloneable own function property so `structuredClone` fails if it ever escapes HostSlab.
  readonly computeLabel: () => string;

  constructor(
    id: string,
    score: number,
    active: boolean,
    meta: { readonly tier: string; readonly region: string },
    hiddenNote: string,
  ) {
    this.id = id;
    this.score = score;
    this.active = active;
    this.meta = meta;
    this[ENTITY_SYM] = `sym:${id}`;
    this.computeLabel = () => `${id}:${score}`;
    Object.defineProperty(this, "hiddenNote", {
      value: hiddenNote,
      enumerable: false,
      configurable: false,
    });
    secretRegistry.set(this, `secret:${id}`);
  }

  describe(): string {
    return `DomainEntity(${this.id}, score=${this.score}, active=${this.active})`;
  }
}

describe("JS ↔ Rust/Wasm pass-by-reference interop (HostSlab)", () => {
  describe("1. Strict === identity round-trip across Scheme data structures & HOFs", () => {
    it("preserves === identity, prototype, methods, Symbol props, and WeakMap membership through Scheme HOFs", async () => {
      const e1 = new DomainEntity("e1", 90, true, { tier: "gold", region: "eu" }, "note-1");
      const e2 = new DomainEntity("e2", 30, false, { tier: "bronze", region: "us" }, "note-2");
      const e3 = new DomainEntity("e3", 75, true, { tier: "silver", region: "ap" }, "note-3");
      const plain = { kind: "plain", active: true, score: 50 };
      const mapObj = new Map<string, number>([["x", 1]]);
      const setObj = new Set<string>(["a", "b"]);
      const dateObj = new Date("2026-01-01T00:00:00.000Z");
      const bytesObj = new Uint8Array([1, 2, 3, 4]);
      const fnObj = (n: number) => n + 100;

      const cap = EnvCapability.define("interop/all-kinds", {
        symbols: (symbol, z) => ({
          "get-entities": symbol.rosetta`get-entities: returns class instances`(
            { input: [], output: [z.dynamic] },
            function () {
              return [e1, e2, e3];
            },
          ),
          "get-plain": symbol.rosetta`get-plain: returns plain object`({ input: [], output: [z.dynamic] }, function () {
            return plain;
          }),
          "get-map": symbol.rosetta`get-map: returns Map`({ input: [], output: [z.dynamic] }, function () {
            return mapObj;
          }),
          "get-set": symbol.rosetta`get-set: returns Set`({ input: [], output: [z.dynamic] }, function () {
            return setObj;
          }),
          "get-date": symbol.rosetta`get-date: returns Date`({ input: [], output: [z.dynamic] }, function () {
            return dateObj;
          }),
          "get-bytes": symbol.rosetta`get-bytes: returns Uint8Array`({ input: [], output: [z.dynamic] }, function () {
            return bytesObj;
          }),
          "get-fn": symbol.rosetta`get-fn: returns JS function`({ input: [], output: [z.dynamic] }, function () {
            return fnObj;
          }),
        }),
      });

      const session = await RustExecSession.create({ capabilities: [cap] });
      try {
        const [result] = (await session.exec(`
          (let* ((xs (vector->list (get-entities)))
                 (active (filter (lambda (x) (:active x)) xs))
                 (mapped (map (lambda (x) x) active))
                 (rev (reverse mapped))
                 (picked (car (cdr rev)))
                 (recons (cons (car rev) (list (list-ref xs 1) picked)))
                 (choose (case-lambda
                           ((a) a)
                           ((a b) (list a b))))
                 (p (get-plain))
                 (m (get-map))
                 (s (get-set))
                 (d (get-date))
                 (bv (get-bytes))
                 (f (get-fn)))
            (list
              (choose p)
              (choose m s)
              d
              bv
              f
              recons))
        `)) as [[unknown, [unknown, unknown], unknown, unknown, unknown, unknown[]]];

        const [outPlain, [outMap, outSet], outDate, outBytes, outFn, outRecons] = result;
        expect(outPlain).toBe(plain);
        expect(outMap).toBe(mapObj);
        expect(outSet).toBe(setObj);
        expect(outDate).toBe(dateObj);
        expect(outBytes).toBe(bytesObj);
        expect(outFn).toBe(fnObj);
        expect((outFn as (n: number) => number)(7)).toBe(107);

        expect(outRecons).toHaveLength(3);
        expect(outRecons[0]).toBe(e3);
        expect(outRecons[1]).toBe(e2);
        expect(outRecons[2]).toBe(e1);

        const winner = outRecons[2] as DomainEntity;
        expect(winner).toBeInstanceOf(DomainEntity);
        expect(winner.describe()).toBe("DomainEntity(e1, score=90, active=true)");
        expect(winner.computeLabel()).toBe("e1:90");
        expect(winner[ENTITY_SYM]).toBe("sym:e1");
        expect(secretRegistry.get(winner)).toBe("secret:e1");
        expect((winner as unknown as { hiddenNote: string }).hiddenNote).toBe("note-1");
      } finally {
        session.dispose();
      }
    });

    it("preserves opaque host handle identity for non-plain objects returned from symbol.native", async () => {
      const mapObj = new Map<string, string>([["k", "v"]]);
      const dateObj = new Date("2026-06-15T12:00:00.000Z");

      const nativeCap = EnvCapability.define("interop/native-opaque", {
        symbols: (symbol, z) => ({
          "native-map": symbol.native`native-map: returns Map via native contract`(
            { input: [], output: [z.schemeValue] },
            function () {
              return AOpaqueHandle.for(CONSTANT_CTX, mapObj);
            },
          ),
          "native-date": symbol.native`native-date: returns Date via native contract`(
            { input: [], output: [z.schemeValue] },
            function () {
              return AOpaqueHandle.for(CONSTANT_CTX, dateObj);
            },
          ),
        }),
      });

      const session = await RustExecSession.create({ capabilities: [nativeCap] });
      try {
        const [pair] = (await session.exec("(list (native-map) (native-date))")) as [[unknown, unknown]];
        expect(pair[0]).toBe(mapObj);
        expect(pair[1]).toBe(dateObj);
      } finally {
        session.dispose();
      }
    });
  });

  describe("2. JS -> Scheme -> JS pass-by-reference between two capabilities", () => {
    it("passes live DomainEntity references from capA through Scheme into capB with intact identity and WeakMap tag", async () => {
      const alpha = new DomainEntity("alpha", 15, false, { tier: "bronze", region: "us" }, "h-alpha");
      const beta = new DomainEntity("beta", 95, true, { tier: "gold", region: "eu" }, "h-beta");
      const gamma = new DomainEntity("gamma", 60, true, { tier: "silver", region: "ap" }, "h-gamma");

      let receivedByB: unknown;

      const capA = EnvCapability.define("interop/cap-a", {
        symbols: (symbol, z) => ({
          "cap-a": symbol.rosetta`cap-a: emit live entities`({ input: [], output: [z.dynamic] }, async function () {
            await Promise.resolve();
            return [alpha, beta, gamma];
          }),
        }),
      });

      const capB = EnvCapability.define("interop/cap-b", {
        symbols: (symbol, z) => ({
          "cap-b": symbol.rosetta`cap-b: verify live entity identity`(
            { input: [z.dynamic], output: [z.dynamic] },
            function (arg: unknown) {
              receivedByB = arg;
              expect(arg).toBe(beta);
              expect(arg).toBeInstanceOf(DomainEntity);
              expect(secretRegistry.get(arg as object)).toBe("secret:beta");
              expect((arg as DomainEntity).describe()).toBe("DomainEntity(beta, score=95, active=true)");
              return arg;
            },
          ),
        }),
      });

      const session = await RustExecSession.create({ capabilities: [capA, capB] });
      try {
        const [out] = (await session.exec(`
          (->> (cap-a)
               vector->list
               (filter (lambda (x) (and (:active x) (>= (:score x) 80))))
               car
               cap-b)
        `)) as [unknown];

        expect(receivedByB).toBe(beta);
        expect(out).toBe(beta);
      } finally {
        session.dispose();
      }
    });
  });

  describe("3. Field projection (:key / nested :a :b) without cloning or stripping", () => {
    it("reads nested fields during filtering and returns the untouched original JS object", async () => {
      const winner = new DomainEntity("win", 99, true, { tier: "platinum", region: "eu" }, "untouched-hidden");
      const runnerUp = new DomainEntity("run", 80, true, { tier: "silver", region: "eu" }, "hidden-2");
      const inactive = new DomainEntity("off", 100, false, { tier: "platinum", region: "eu" }, "hidden-3");

      const cap = EnvCapability.define("interop/projection", {
        symbols: (symbol, z) => ({
          "list-candidates": symbol.rosetta`list-candidates: return candidates`(
            { input: [], output: [z.dynamic] },
            function () {
              return [inactive, runnerUp, winner];
            },
          ),
        }),
      });

      const session = await RustExecSession.create({ capabilities: [cap] });
      try {
        const [res] = (await session.exec(`
          (let* ((selected (->> (list-candidates)
                                vector->list
                                (filter (lambda (it)
                                          (and (:active it)
                                               (>= (:score it) 90)
                                               (string=? (:tier (:meta it)) "platinum"))))
                                car))
                 (missing (:nonexistent selected)))
            (list selected missing))
        `)) as [[unknown, unknown]];

        const [selected, missing] = res;
        expect(selected).toBe(winner);
        expect(missing).toEqual([]);
        expect((selected as DomainEntity).meta).toBe(winner.meta);
        expect((selected as DomainEntity)[ENTITY_SYM]).toBe("sym:win");
        expect((selected as unknown as { hiddenNote: string }).hiddenNote).toBe("untouched-hidden");
        expect((selected as DomainEntity).describe()).toBe("DomainEntity(win, score=99, active=true)");
      } finally {
        session.dispose();
      }
    });
  });

  describe("4. Live reference semantics (external mutation visible on subsequent reads)", () => {
    it("mutates the live HostSlab target and exposes updated fields on a fresh handle view", async () => {
      const liveObj = { count: 1, tag: "mutable" };

      const capA = EnvCapability.define("interop/live-a", {
        symbols: (symbol, z) => ({
          "get-live": symbol.rosetta`get-live: return mutable object`({ input: [], output: [z.dynamic] }, function () {
            return liveObj;
          }),
        }),
      });

      const capB = EnvCapability.define("interop/live-b", {
        symbols: (symbol, z) => ({
          "mutate-live": symbol.rosetta`mutate-live: mutate count to 42`(
            { input: [z.dynamic], output: [z.dynamic] },
            function (target: unknown) {
              expect(target).toBe(liveObj);
              (target as { count: number }).count = 42;
              return target;
            },
          ),
        }),
      });

      const session = await RustExecSession.create({ capabilities: [capA, capB] });
      try {
        // NOTE: Within a single Scheme binding (same arena OriginId), Rust's OriginReadCache
        // intentionally memoizes field reads to match TS AJSObject.rawReadCaches
        // (see crates/arrival-eval/tests/eval_suite.rs). Re-observing via the returned/re-fetched
        // handle reads the live mutated JS object (never frozen or copied).
        const [out] = (await session.exec(`
          (let* ((obj (get-live))
                 (before (:count obj))
                 (updated (mutate-live obj))
                 (same-binding-after (:count obj))
                 (fresh-handle-after (:count updated))
                 (refetched-after (:count (get-live))))
            (list before same-binding-after fresh-handle-after refetched-after obj updated))
        `)) as [[number, number, number, number, unknown, unknown]];

        expect(liveObj.count).toBe(42);
        expect(out[0]).toBe(1);
        expect(out[1]).toBe(1); // OriginReadCache memoized per arena OriginId
        expect(out[2]).toBe(42); // Live HostSlab dereference via returned handle
        expect(out[3]).toBe(42); // Live HostSlab dereference via re-fetched handle
        expect(out[4]).toBe(liveObj);
        expect(out[5]).toBe(liveObj);
      } finally {
        session.dispose();
      }
    });
  });

  describe("5. Nested Scheme containers holding JS references", () => {
    it("preserves === on every embedded and duplicated JS reference inside dicts, nested lists, and vectors", async () => {
      const a = new DomainEntity("a", 10, true, { tier: "gold", region: "eu" }, "ha");
      const b = new DomainEntity("b", 20, true, { tier: "silver", region: "us" }, "hb");

      const cap = EnvCapability.define("interop/containers", {
        symbols: (symbol, z) => ({
          "get-a": symbol.rosetta`get-a`({ input: [], output: [z.dynamic] }, function () {
            return a;
          }),
          "get-b": symbol.rosetta`get-b`({ input: [], output: [z.dynamic] }, function () {
            return b;
          }),
        }),
      });

      const session = await RustExecSession.create({ capabilities: [cap] });
      try {
        const [result] = (await session.exec(`
          (let ((a (get-a))
                (b (get-b)))
            (list
              {:primary a :secondary b :all (list a b) :nested {:dup a}}
              (list (list a) (list b a))
              (vector a b a)))
        `)) as [
          [
            { primary: unknown; secondary: unknown; all: unknown[]; nested: { dup: unknown } },
            [[unknown], [unknown, unknown]],
            unknown[],
          ],
        ];

        const [dictOut, nestedListOut, vecOut] = result;
        expect(dictOut.primary).toBe(a);
        expect(dictOut.secondary).toBe(b);
        expect(dictOut.all[0]).toBe(a);
        expect(dictOut.all[1]).toBe(b);
        expect(dictOut.nested.dup).toBe(a);

        expect(nestedListOut[0][0]).toBe(a);
        expect(nestedListOut[1][0]).toBe(b);
        expect(nestedListOut[1][1]).toBe(a);

        expect(vecOut[0]).toBe(a);
        expect(vecOut[1]).toBe(b);
        expect(vecOut[2]).toBe(a);
      } finally {
        session.dispose();
      }
    });
  });

  describe("6. Scheme-side identity (eq? / equal?) on host handles", () => {
    it("treats same JS object handle as eq?/equal? and distinct structurally identical objects as non-eq?/non-equal?", async () => {
      const shared = { id: 1 };
      const clone1 = { id: 1 };
      const clone2 = { id: 1 };

      const cap = EnvCapability.define("interop/identity", {
        symbols: (symbol, z) => ({
          "get-shared-1": symbol.rosetta`get-shared-1`({ input: [], output: [z.dynamic] }, function () {
            return shared;
          }),
          "get-shared-2": symbol.rosetta`get-shared-2`({ input: [], output: [z.dynamic] }, function () {
            return shared;
          }),
          "get-clone-1": symbol.rosetta`get-clone-1`({ input: [], output: [z.dynamic] }, function () {
            return clone1;
          }),
          "get-clone-2": symbol.rosetta`get-clone-2`({ input: [], output: [z.dynamic] }, function () {
            return clone2;
          }),
        }),
      });

      const session = await RustExecSession.create({ capabilities: [cap] });
      try {
        const [flags] = (await session.exec(`
          (let* ((s1 (get-shared-1))
                 (s1-alias s1)
                 (s2 (get-shared-2))
                 (c1 (get-clone-1))
                 (c2 (get-clone-2)))
            (list
              (eq? s1 s1-alias)
              (eq? s1 s2)
              (equal? s1 s2)
              (eqv? s1 s2)
              (eq? c1 c2)
              (equal? c1 c2)
              (eq? s1 c1)
              (equal? s1 c1)))
        `)) as [boolean[]];

        expect(flags).toEqual([true, true, true, true, false, false, false, false]);
        expect(session.slab.intern(clone1).handleId).not.toBe(session.slab.intern(clone2).handleId);
        expect(session.slab.intern(shared).handleId).toBe(session.slab.intern(shared).handleId);
      } finally {
        session.dispose();
      }
    });
  });

  describe("7. Async capability interleaving & error/guard recovery with live handles", () => {
    it("recovers with strict === fallbackObj inside guard when an async capability rejects", async () => {
      const liveObj = new DomainEntity("live", 50, true, { tier: "gold", region: "eu" }, "live-note");
      const fallbackObj = new DomainEntity("fallback", 0, false, { tier: "none", region: "none" }, "fb-note");
      const seenBeforeThrow: unknown[] = [];

      const cap = EnvCapability.define("interop/async-guard", {
        symbols: (symbol, z) => ({
          "get-live": symbol.rosetta`get-live`({ input: [], output: [z.dynamic] }, async function () {
            await Promise.resolve();
            return liveObj;
          }),
          "get-fallback": symbol.rosetta`get-fallback`({ input: [], output: [z.dynamic] }, async function () {
            await Promise.resolve();
            return fallbackObj;
          }),
          "boom-with": symbol.rosetta`boom-with`(
            { input: [z.dynamic], output: [z.dynamic] },
            async function (arg: unknown) {
              seenBeforeThrow.push(arg);
              await Promise.resolve();
              throw new Error("async boom");
            },
          ),
        }),
      });

      const session = await RustExecSession.create({ capabilities: [cap] });
      try {
        const [out] = (await session.exec(`
          (let ((live (get-live))
                (fb (get-fallback)))
            (list
              (guard (e (else fb))
                (boom-with live))
              (try
                (boom-with live)
                (catch (e) live))
              (guard (e (else fb))
                (:__proto__ live))))
        `)) as [[unknown, unknown, unknown]];

        expect(seenBeforeThrow).toHaveLength(2);
        expect(seenBeforeThrow[0]).toBe(liveObj);
        expect(seenBeforeThrow[1]).toBe(liveObj);
        expect(out[0]).toBe(fallbackObj);
        expect(out[1]).toBe(liveObj);
        expect(out[2]).toBe(fallbackObj);
      } finally {
        session.dispose();
      }
    });
  });

  describe("8. Dedicated Worker & SharedWorker pass-by-reference", () => {
    it("preserves === on non-cloneable main-thread class instances over Dedicated Worker RPC (structuredClone)", async () => {
      const e1 = new DomainEntity("w1", 95, true, { tier: "gold", region: "eu" }, "worker-hidden-1");
      const e2 = new DomainEntity("w2", 20, false, { tier: "bronze", region: "us" }, "worker-hidden-2");
      // Sanity check: confirm the object really cannot survive structuredClone directly.
      expect(() => structuredClone(e1)).toThrow();

      let capBArg: unknown;

      const capA = EnvCapability.define("worker/cap-a", {
        symbols: (symbol, z) => ({
          "fetch-worker-entities": symbol.rosetta`fetch-worker-entities`(
            { input: [], output: [z.dynamic] },
            async function () {
              await Promise.resolve();
              return [e1, e2];
            },
          ),
        }),
      });

      const capB = EnvCapability.define("worker/cap-b", {
        symbols: (symbol, z) => ({
          "verify-worker-entity": symbol.rosetta`verify-worker-entity`(
            { input: [z.dynamic], output: [z.dynamic] },
            function (arg: unknown) {
              capBArg = arg;
              expect(arg).toBe(e1);
              expect(arg).toBeInstanceOf(DomainEntity);
              expect(secretRegistry.get(arg as object)).toBe("secret:w1");
              return arg;
            },
          ),
        }),
      });

      const { portA: mainPort, portB: workerPort } = createStructuredCloneMessagePair();
      const detach = attachArrivalWorker(workerPort, { workerRealmId: 2 });
      const client = connectArrivalWorker(mainPort);
      try {
        const session = await client.createSession({
          realmId: 1,
          capabilities: [capA, capB],
        });
        try {
          const [out] = (await session.exec(`
            (->> (fetch-worker-entities)
                 vector->list
                 (filter (lambda (x) (:active x)))
                 car
                 verify-worker-entity)
          `)) as [unknown];

          expect(capBArg).toBe(e1);
          expect(out).toBe(e1);
        } finally {
          await session.dispose();
        }
      } finally {
        client.dispose();
        detach();
      }
    });

    it("keeps independent HostSlab spaces with zero handle collisions across SharedWorker clients", async () => {
      const connectListeners: Array<(event: { readonly ports: readonly MessagePortLike[] }) => void> = [];
      const scope: SharedWorkerScopeLike = {
        addEventListener(_type, listener) {
          connectListeners.push(listener);
        },
      };
      attachArrivalSharedWorker(scope, { workerRealmId: 3 });

      const connectClient = () => {
        const { portA, portB } = createStructuredCloneMessagePair();
        for (const listener of connectListeners) {
          listener({ ports: [portB] });
        }
        return connectArrivalWorker(portA);
      };

      const obj1 = new DomainEntity("shared-1", 100, true, { tier: "gold", region: "eu" }, "s1");
      const obj2 = new DomainEntity("shared-2", 200, true, { tier: "platinum", region: "us" }, "s2");

      const makeCap = (name: string, obj: DomainEntity) =>
        EnvCapability.define(name, {
          symbols: (symbol, z) => ({
            "get-obj": symbol.rosetta`get-obj`({ input: [], output: [z.dynamic] }, function () {
              return obj;
            }),
            "echo-obj": symbol.rosetta`echo-obj`({ input: [z.dynamic], output: [z.dynamic] }, function (x: unknown) {
              expect(x).toBe(obj);
              return x;
            }),
          }),
        });

      const client1 = connectClient();
      const client2 = connectClient();
      try {
        const s1 = await client1.createSession({ realmId: 10, capabilities: [makeCap("sw/c1", obj1)] });
        const s2 = await client2.createSession({ realmId: 20, capabilities: [makeCap("sw/c2", obj2)] });
        try {
          const [r1, r2] = await Promise.all([
            s1.exec("(let ((o (get-obj))) (list (:score o) (echo-obj o)))"),
            s2.exec("(let ((o (get-obj))) (list (:score o) (echo-obj o)))"),
          ]);

          const [pair1] = r1 as [[number, unknown]];
          const [pair2] = r2 as [[number, unknown]];

          // Both clients intern their first object at handleId 0 without colliding.
          expect(s1.slab.intern(obj1).handleId).toBe(0);
          expect(s2.slab.intern(obj2).handleId).toBe(0);
          expect(pair1[0]).toBe(100);
          expect(pair1[1]).toBe(obj1);
          expect(pair2[0]).toBe(200);
          expect(pair2[1]).toBe(obj2);
        } finally {
          await s1.dispose();
          await s2.dispose();
        }
      } finally {
        client1.dispose();
        client2.dispose();
      }
    });
  });

  describe("9. Multi-call session reuse & HostSlab disposal", () => {
    it("preserves === across sequential exec() turns and isolates disposal per session", async () => {
      const entity = new DomainEntity("persist", 77, true, { tier: "gold", region: "eu" }, "persist-note");
      const otherEntity = new DomainEntity("other", 88, true, { tier: "silver", region: "us" }, "other-note");
      let verifiedByOther: unknown;

      const makeCap = (name: string, target: DomainEntity, onVerify?: (v: unknown) => void) =>
        EnvCapability.define(name, {
          symbols: (symbol, z) => ({
            "get-target": symbol.rosetta`get-target`({ input: [], output: [z.dynamic] }, function () {
              return target;
            }),
            "check-target": symbol.rosetta`check-target`(
              { input: [z.dynamic], output: [z.dynamic] },
              function (v: unknown) {
                onVerify?.(v);
                return v;
              },
            ),
          }),
        });

      const s1 = await RustExecSession.create({
        realmId: 41,
        capabilities: [makeCap("reuse/s1", entity)],
      });
      const s2 = await RustExecSession.create({
        realmId: 42,
        capabilities: [
          makeCap("reuse/s2", otherEntity, (v) => {
            verifiedByOther = v;
          }),
        ],
      });

      try {
        await s1.exec("(define saved (get-target))");
        const [score] = (await s1.exec("(:score saved)")) as [number];
        const [roundTripped] = (await s1.exec("(check-target saved)")) as [unknown];
        expect(score).toBe(77);
        expect(roundTripped).toBe(entity);

        await s2.exec("(define saved (get-target))");

        // Disposing s1 must invalidate s1 and its slab without affecting s2.
        s1.dispose();
        await expect(s1.exec("saved")).rejects.toThrow(/disposed/i);
        expect(() => s1.slab.resolve(0)).toThrow(/disposed/i);
        expect(s1.slab.has(0)).toBe(false);

        const [otherOut] = (await s2.exec("(check-target saved)")) as [unknown];
        expect(verifiedByOther).toBe(otherEntity);
        expect(otherOut).toBe(otherEntity);
      } finally {
        s1.dispose();
        s2.dispose();
      }
    });

    it("enforces HostSlab deduplication and rejects operations after dispose()", () => {
      const slab = new HostSlab(7);
      const obj = { label: "x" };
      const h1 = slab.intern(obj, "object");
      const h2 = slab.intern(obj, "object");
      expect(h1).toEqual(h2);
      expect(slab.size).toBe(1);
      expect(slab.has(h1.handleId)).toBe(true);
      expect(slab.resolve(h1.handleId)).toBe(obj);
      expect(slab.readField(h1.handleId, "label")).toBe("x");

      slab.dispose();
      expect(slab.has(h1.handleId)).toBe(false);
      expect(() => slab.intern(obj)).toThrow(/disposed/i);
      expect(() => slab.resolve(h1.handleId)).toThrow(/disposed/i);
      expect(() => slab.readField(h1.handleId, "label")).toThrow(/disposed/i);
    });
  });

  describe("HostProc — calling JS callbacks passed by reference", () => {
    it("invokes sync and async JS callbacks directly with (procedure? cb) -> #t and zero hostFnId collision", async () => {
      const syncAdd = (a: number, b: number) => a + b;
      const asyncMul = async (a: number, b: number) => {
        await Promise.resolve();
        return a * b;
      };

      const cap = EnvCapability.define("hostproc/direct", {
        symbols: (symbol, z) => ({
          "get-sync-add": symbol.rosetta`get-sync-add`({ input: [], output: [z.dynamic] }, function () {
            return syncAdd;
          }),
          "get-async-mul": symbol.rosetta`get-async-mul`({ input: [], output: [z.dynamic] }, function () {
            return asyncMul;
          }),
          "cap-sentinel": symbol.rosetta`cap-sentinel`({ input: [], output: [z.number] }, function () {
            return 999;
          }),
        }),
      });

      const session = await RustExecSession.create({ capabilities: [cap] });
      try {
        // Ensure callbacks are interned at handleIds overlapping capability hostFnIds (1, 2, 3).
        const [res] = (await session.exec(`
          (let ((add (get-sync-add))
                (mul (get-async-mul)))
            (list (procedure? add)
                  (procedure? mul)
                  (add 10 20)
                  (mul 6 7)
                  (cap-sentinel)))
        `)) as [[boolean, boolean, number, number, number]];

        expect(res).toEqual([true, true, 30, 42, 999]);
      } finally {
        session.dispose();
      }
    });

    it("supports filter, map, apply, for-each, fold, and fold-right with JS callbacks preserving === identity", async () => {
      const e1 = new DomainEntity("hp1", 90, true, { tier: "gold", region: "eu" }, "n1");
      const e2 = new DomainEntity("hp2", 30, false, { tier: "bronze", region: "us" }, "n2");
      const e3 = new DomainEntity("hp3", 75, true, { tier: "silver", region: "ap" }, "n3");

      const seenPred: unknown[] = [];
      const seenMap: unknown[] = [];
      const seenVisit: unknown[] = [];
      const seenApply: unknown[] = [];

      const pred = (x: unknown) => {
        seenPred.push(x);
        return x instanceof DomainEntity && x.active;
      };
      const transform = (x: unknown) => {
        seenMap.push(x);
        expect(x).toBeInstanceOf(DomainEntity);
        return x;
      };
      const visit = (x: unknown) => {
        seenVisit.push(x);
      };
      const combine = (a: unknown, b: unknown) => {
        seenApply.push(a, b);
        expect(a).toBe(e1);
        expect(b).toBe(e3);
        return [a, b];
      };
      // SRFI-1 `fold` calls `(kons elem acc)`.
      const sumScore = (x: DomainEntity, acc: number) => acc + x.score;
      const rightTag = (x: DomainEntity, acc: string[]) => [x.id, ...acc];

      const cap = EnvCapability.define("hostproc/hofs", {
        symbols: (symbol, z) => ({
          "get-items": symbol.rosetta`get-items`({ input: [], output: [z.dynamic] }, function () {
            return [e1, e2, e3];
          }),
          "get-pred": symbol.rosetta`get-pred`({ input: [], output: [z.dynamic] }, function () {
            return pred;
          }),
          "get-transform": symbol.rosetta`get-transform`({ input: [], output: [z.dynamic] }, function () {
            return transform;
          }),
          "get-visit": symbol.rosetta`get-visit`({ input: [], output: [z.dynamic] }, function () {
            return visit;
          }),
          "get-combine": symbol.rosetta`get-combine`({ input: [], output: [z.dynamic] }, function () {
            return combine;
          }),
          "get-sum": symbol.rosetta`get-sum`({ input: [], output: [z.dynamic] }, function () {
            return sumScore;
          }),
          "get-right": symbol.rosetta`get-right`({ input: [], output: [z.dynamic] }, function () {
            return rightTag;
          }),
        }),
      });

      const session = await RustExecSession.create({ capabilities: [cap] });
      try {
        const [out] = (await session.exec(`
          (let* ((items (vector->list (get-items)))
                 (kept (filter (get-pred) items))
                 (mapped (map (get-transform) kept))
                 (applied (apply (get-combine) mapped))
                 (folded (fold (get-sum) 0 kept))
                 (rfolded (fold-right (get-right) '() kept)))
            (for-each (get-visit) mapped)
            (list mapped applied folded rfolded))
        `)) as [[unknown[], unknown[], number, string[]]];

        const [mapped, applied, folded, rfolded] = out;
        expect(seenPred).toHaveLength(3);
        expect(seenPred[0]).toBe(e1);
        expect(seenPred[1]).toBe(e2);
        expect(seenPred[2]).toBe(e3);

        expect(seenMap).toHaveLength(2);
        expect(seenMap[0]).toBe(e1);
        expect(seenMap[1]).toBe(e3);

        expect(seenVisit).toHaveLength(2);
        expect(seenVisit[0]).toBe(e1);
        expect(seenVisit[1]).toBe(e3);

        expect(seenApply).toHaveLength(2);
        expect(seenApply[0]).toBe(e1);
        expect(seenApply[1]).toBe(e3);

        expect(mapped[0]).toBe(e1);
        expect(mapped[1]).toBe(e3);
        expect(applied[0]).toBe(e1);
        expect(applied[1]).toBe(e3);
        expect(folded).toBe(165);
        expect(rfolded).toEqual(["hp1", "hp3"]);
      } finally {
        session.dispose();
      }
    });

    it("supports higher-order curried JS callbacks returning another JS callback", async () => {
      const makeAdder = (n: number) => (x: number) => n + x;
      const cap = EnvCapability.define("hostproc/curried", {
        symbols: (symbol, z) => ({
          "make-adder": symbol.rosetta`make-adder`({ input: [z.number], output: [z.dynamic] }, makeAdder),
          "get-make-adder": symbol.rosetta`get-make-adder`({ input: [], output: [z.dynamic] }, function () {
            return makeAdder;
          }),
        }),
      });

      const session = await RustExecSession.create({ capabilities: [cap] });
      try {
        const [[direct, viaProc]] = (await session.exec(`
          (list
            ((make-adder 10) 5)
            (((get-make-adder) 20) 7))
        `)) as [[number, number]];
        expect(direct).toBe(15);
        expect(viaProc).toBe(27);
      } finally {
        session.dispose();
      }
    });

    it("catches sync throws and async rejections from JS callbacks with guard and try/catch", async () => {
      const syncFail = () => {
        const err = new Error("sync boom") as Error & { code: string };
        err.code = "E-SYNC-BOOM";
        throw err;
      };
      const asyncFail = async () => {
        await Promise.resolve();
        const err = new Error("async boom") as Error & { code: string };
        err.code = "E-ASYNC-BOOM";
        throw err;
      };

      const cap = EnvCapability.define("hostproc/errors", {
        symbols: (symbol, z) => ({
          "get-sync-fail": symbol.rosetta`get-sync-fail`({ input: [], output: [z.dynamic] }, function () {
            return syncFail;
          }),
          "get-async-fail": symbol.rosetta`get-async-fail`({ input: [], output: [z.dynamic] }, function () {
            return asyncFail;
          }),
        }),
      });

      const session = await RustExecSession.create({ capabilities: [cap] });
      try {
        const [out] = (await session.exec(`
          (list
            (guard (e (else (:code e))) ((get-sync-fail)))
            (guard (e (else (:code e))) ((get-async-fail)))
            (try ((get-sync-fail)) (catch (e) (:message e)))
            (try ((get-async-fail)) (catch (e) (:message e))))
        `)) as [[string, string, string, string]];

        expect(out).toEqual(["E-SYNC-BOOM", "E-ASYNC-BOOM", "sync boom", "async boom"]);
      } finally {
        session.dispose();
      }
    });

    it("invokes non-cloneable main-thread JS closures over Dedicated Worker and SharedWorker RPC preserving ===", async () => {
      const runScenario = async (
        makeConnection: () => { client: ReturnType<typeof connectArrivalWorker>; cleanup: () => void },
        workerRealmId: number,
        clientRealmId: number,
      ) => {
        const e1 = new DomainEntity("wc1", 95, true, { tier: "gold", region: "eu" }, "wh1");
        const e2 = new DomainEntity("wc2", 20, false, { tier: "bronze", region: "us" }, "wh2");
        const e3 = new DomainEntity("wc3", 80, true, { tier: "silver", region: "ap" }, "wh3");

        const log: string[] = [];
        let callCount = 0;
        const pred = (x: unknown) => {
          callCount += 1;
          expect(x).toBeInstanceOf(DomainEntity);
          const ent = x as DomainEntity;
          expect(ent === e1 || ent === e2 || ent === e3).toBe(true);
          log.push(`pred:${ent.id}`);
          return ent.active;
        };
        const mapper = async (x: unknown) => {
          await Promise.resolve();
          expect(x).toBeInstanceOf(DomainEntity);
          const ent = x as DomainEntity;
          expect(ent === e1 || ent === e3).toBe(true);
          log.push(`map:${ent.id}`);
          return ent;
        };
        // Sanity check: confirm closures cannot cross structuredClone directly.
        expect(() => structuredClone(pred)).toThrow();
        expect(() => structuredClone(mapper)).toThrow();

        const cap = EnvCapability.define(`worker/hostproc-${workerRealmId}-${clientRealmId}`, {
          symbols: (symbol, z) => ({
            "get-entities": symbol.rosetta`get-entities`({ input: [], output: [z.dynamic] }, function () {
              return [e1, e2, e3];
            }),
            "get-pred": symbol.rosetta`get-pred`({ input: [], output: [z.dynamic] }, function () {
              return pred;
            }),
            "get-mapper": symbol.rosetta`get-mapper`({ input: [], output: [z.dynamic] }, function () {
              return mapper;
            }),
          }),
        });

        const { client, cleanup } = makeConnection();
        try {
          const session = await client.createSession({ realmId: clientRealmId, capabilities: [cap] });
          try {
            const [res] = (await session.exec(`
              (let ((xs (vector->list (get-entities)))
                    (p (get-pred))
                    (m (get-mapper)))
                (list (procedure? p) (map m (filter p xs))))
            `)) as [[boolean, unknown[]]];

            expect(res[0]).toBe(true);
            expect(res[1]).toHaveLength(2);
            expect(res[1][0]).toBe(e1);
            expect(res[1][1]).toBe(e3);
            expect(callCount).toBe(3);
            expect(log).toEqual(["pred:wc1", "pred:wc2", "pred:wc3", "map:wc1", "map:wc3"]);
          } finally {
            await session.dispose();
          }
        } finally {
          cleanup();
        }
      };

      // 1. Dedicated Worker
      await runScenario(
        () => {
          const { portA, portB } = createStructuredCloneMessagePair();
          const detach = attachArrivalWorker(portB, { workerRealmId: 2 });
          const client = connectArrivalWorker(portA);
          return {
            client,
            cleanup: () => {
              client.dispose();
              detach();
            },
          };
        },
        2,
        1,
      );

      // 2. SharedWorker
      const connectListeners: Array<(event: { readonly ports: readonly MessagePortLike[] }) => void> = [];
      const scope: SharedWorkerScopeLike = {
        addEventListener(_type, listener) {
          connectListeners.push(listener);
        },
      };
      attachArrivalSharedWorker(scope, { workerRealmId: 3 });

      await runScenario(
        () => {
          const { portA, portB } = createStructuredCloneMessagePair();
          for (const l of connectListeners) l({ ports: [portB] });
          const client = connectArrivalWorker(portA);
          return {
            client,
            cleanup: () => {
              client.dispose();
            },
          };
        },
        3,
        10,
      );
    });
  });

  describe("null? loose vs strict divergence on borrowed JS arrays", () => {
    it("treats empty JS [] as null? in loose mode, rejects it in strict mode, and keeps #()/#f disjoint", async () => {
      const cap = EnvCapability.define("interop/borrowed-array-null", {
        symbols: (symbol, z) => ({
          "empty-js-array": symbol.rosetta`empty-js-array: returns []`({ input: [], output: [z.dynamic] }, function () {
            return [];
          }),
          "nonempty-js-array": symbol.rosetta`nonempty-js-array: returns [1]`(
            { input: [], output: [z.dynamic] },
            function () {
              return [1];
            },
          ),
        }),
      });

      const session = await RustExecSession.create({ capabilities: [cap] });
      try {
        // Loose mode (default): empty borrowed JS array answers #t to null?.
        expect(await session.exec("(null? (empty-js-array))")).toEqual([true]);
        expect(await session.exec("(null? (empty-js-array))", { strict: false })).toEqual([true]);
        expect(await session.exec("(null? (nonempty-js-array))", { strict: false })).toEqual([false]);
        expect(await session.exec("(null? #())", { strict: false })).toEqual([false]);
        expect(await session.exec("(null? (vector))", { strict: false })).toEqual([false]);
        expect(await session.exec("(null? '())", { strict: false })).toEqual([true]);

        // Strict mode: empty borrowed JS array throws mentioning vector; native #() and [1] stay #f.
        await expect(session.exec("(null? (empty-js-array))", { strict: true })).rejects.toThrow(/vector/i);
        expect(await session.exec("(null? (nonempty-js-array))", { strict: true })).toEqual([false]);
        expect(await session.exec("(null? #())", { strict: true })).toEqual([false]);
        expect(await session.exec("(null? (vector))", { strict: true })).toEqual([false]);
        expect(await session.exec("(null? '())", { strict: true })).toEqual([true]);
      } finally {
        session.dispose();
      }
    });
  });

  describe("Exported Scheme callables — calling Scheme lambdas from JS", () => {
    it("calls exported Scheme lambdas and lexical closures directly from JS", async () => {
      const session = await RustExecSession.create();
      try {
        const [add] = (await session.exec("(lambda (x y) (+ x y))")) as [(...args: unknown[]) => Promise<unknown>];
        const [add10] = (await session.exec("(let ((k 10)) (lambda (x) (+ x k)))")) as [
          (...args: unknown[]) => Promise<unknown>,
        ];
        const [named] = (await session.exec("(define (inc x) (+ x 1)) inc")) as [
          (...args: unknown[]) => Promise<unknown>,
        ];

        expect(typeof add).toBe("function");
        expect(typeof add10).toBe("function");
        expect(named.name).toBe("inc");
        expect(await add(19, 23)).toBe(42);
        expect(await add10(5)).toBe(15);
        expect(await named(41)).toBe(42);
      } finally {
        session.dispose();
      }
    });

    it("passes live JS DomainEntity by reference into exported Scheme lambda preserving ===", async () => {
      const entity = new DomainEntity("sc-1", 88, true, { tier: "gold", region: "eu" }, "sc-note");
      const session = await RustExecSession.create();
      try {
        const [inspect] = (await session.exec("(lambda (e) (list (:score e) e))")) as [
          (e: unknown) => Promise<[number, unknown]>,
        ];
        const [score, returned] = await inspect(entity);
        expect(score).toBe(88);
        expect(returned).toBe(entity);
        expect(returned).toBeInstanceOf(DomainEntity);
        expect(secretRegistry.get(returned as object)).toBe("secret:sc-1");
      } finally {
        session.dispose();
      }
    });

    it("supports re-entrant JS <-> Scheme <-> JS calls including nested async TS capabilities", async () => {
      const cap = EnvCapability.define("scheme-callable/reentrant", {
        symbols: (symbol, z) => ({
          "js-apply-twice": symbol.rosetta`js-apply-twice`(
            { input: [z.dynamic, z.number], output: [z.dynamic] },
            async function (cb: unknown, init: number) {
              const fn = cb as (x: number) => Promise<number>;
              const first = await fn(init);
              return fn(first);
            },
          ),
          "async-add-one": symbol.rosetta`async-add-one`(
            { input: [z.number], output: [z.number] },
            async function (n: number) {
              await Promise.resolve();
              return n + 1;
            },
          ),
        }),
      });

      const session = await RustExecSession.create({ capabilities: [cap] });
      try {
        const [simple] = (await session.exec("(js-apply-twice (lambda (x) (* x 2)) 5)")) as [number];
        expect(simple).toBe(20);

        const [nested] = (await session.exec("(+ 100 (js-apply-twice (lambda (x) (* 2 (async-add-one x))) 3))")) as [
          number,
        ];
        // step 1: 2 * (3 + 1) = 8; step 2: 2 * (8 + 1) = 18; outer: 100 + 18 = 118.
        expect(nested).toBe(118);
      } finally {
        session.dispose();
      }
    });

    it("re-admits exported Scheme lambdas back into Scheme without double-wrapping", async () => {
      const cap = EnvCapability.define("scheme-callable/readmit", {
        symbols: (symbol, z) => ({
          "echo-fn": symbol.rosetta`echo-fn`({ input: [z.dynamic], output: [z.dynamic] }, function (cb: unknown) {
            expect(typeof cb).toBe("function");
            return cb;
          }),
          "call-proc": symbol.rosetta`call-proc`(
            { input: [z.procedure(z.number, z.number), z.number], output: [z.number] },
            async function (fn, n) {
              return Number(await fn(n));
            },
          ),
        }),
      });

      const session = await RustExecSession.create({ capabilities: [cap] });
      try {
        const [dbl] = (await session.exec("(lambda (x) (* x 2))")) as [(...args: unknown[]) => Promise<unknown>];
        const [applyFn] = (await session.exec("(lambda (f x) (f x))")) as [(...args: unknown[]) => Promise<unknown>];
        expect(await applyFn(dbl, 21)).toBe(42);

        const [viaEcho] = (await session.exec(
          "(let ((f (echo-fn (lambda (x) (+ x 7))))) (list (procedure? f) (f 35)))",
        )) as [[boolean, number]];
        expect(viaEcho).toEqual([true, 42]);

        const [viaTypedProc] = (await session.exec("(call-proc (lambda (x) (* x 3)) 14)")) as [number];
        expect(viaTypedProc).toBe(42);
      } finally {
        session.dispose();
      }
    });

    it("rejects calling an exported Scheme lambda with RunDisposedError after session disposal", async () => {
      const session = await RustExecSession.create();
      const [inc] = (await session.exec("(lambda (x) (+ x 1))")) as [(x: number) => Promise<number>];
      expect(await inc(1)).toBe(2);
      session.dispose();
      await expect(inc(1)).rejects.toThrow(RunDisposedError);
    });

    it("calls exported Scheme callables over Dedicated Worker and SharedWorker RPC preserving ===", async () => {
      const runWorkerScenario = async (
        makeConnection: () => { client: ReturnType<typeof connectArrivalWorker>; cleanup: () => void },
        workerRealmId: number,
        clientRealmId: number,
      ) => {
        const entity = new DomainEntity("wc-sc", 91, true, { tier: "platinum", region: "eu" }, "wc-sc-note");
        expect(() => structuredClone(entity)).toThrow();

        const cap = EnvCapability.define(`worker/sc-${workerRealmId}-${clientRealmId}`, {
          symbols: (symbol, z) => ({
            "js-apply-twice": symbol.rosetta`js-apply-twice`(
              { input: [z.dynamic, z.number], output: [z.dynamic] },
              async function (cb: unknown, init: number) {
                const fn = cb as (x: number) => Promise<number>;
                return fn(await fn(init));
              },
            ),
            "async-bump": symbol.rosetta`async-bump`(
              { input: [z.number], output: [z.number] },
              async function (n: number) {
                await Promise.resolve();
                return n + 1;
              },
            ),
          }),
        });

        const { client, cleanup } = makeConnection();
        try {
          const session = await client.createSession({ realmId: clientRealmId, capabilities: [cap] });
          try {
            const [inspect] = (await session.exec("(lambda (e) (list (:score e) e))")) as [
              (e: unknown) => Promise<[number, unknown]>,
            ];
            const [score, returned] = await inspect(entity);
            expect(score).toBe(91);
            expect(returned).toBe(entity);
            expect(returned).toBeInstanceOf(DomainEntity);
            expect(secretRegistry.get(returned as object)).toBe("secret:wc-sc");

            // Re-admission over MessagePort without double-wrapping.
            const [dbl] = (await session.exec("(lambda (x) (* x 2))")) as [(...args: unknown[]) => Promise<unknown>];
            const [applyFn] = (await session.exec("(lambda (f x) (f x))")) as [
              (...args: unknown[]) => Promise<unknown>,
            ];
            expect(await applyFn(dbl, 21)).toBe(42);

            // Re-entrant JS <-> Scheme <-> JS across Worker MessagePort.
            const [reentrant] = (await session.exec(
              "(+ 100 (js-apply-twice (lambda (x) (* 2 (async-bump x))) 3))",
            )) as [number];
            expect(reentrant).toBe(118);

            await session.dispose();
            await expect(dbl(5)).rejects.toThrow(RunDisposedError);
          } finally {
            await session.dispose();
          }
        } finally {
          cleanup();
        }
      };

      // Dedicated Worker
      await runWorkerScenario(
        () => {
          const { portA, portB } = createStructuredCloneMessagePair();
          const detach = attachArrivalWorker(portB, { workerRealmId: 2 });
          const client = connectArrivalWorker(portA);
          return {
            client,
            cleanup: () => {
              client.dispose();
              detach();
            },
          };
        },
        2,
        1,
      );

      // SharedWorker
      const connectListeners: Array<(event: { readonly ports: readonly MessagePortLike[] }) => void> = [];
      const scope: SharedWorkerScopeLike = {
        addEventListener(_type, listener) {
          connectListeners.push(listener);
        },
      };
      attachArrivalSharedWorker(scope, { workerRealmId: 3 });

      await runWorkerScenario(
        () => {
          const { portA, portB } = createStructuredCloneMessagePair();
          for (const l of connectListeners) l({ ports: [portB] });
          const client = connectArrivalWorker(portA);
          return {
            client,
            cleanup: () => {
              client.dispose();
            },
          };
        },
        3,
        10,
      );
    });
  });

  describe("Phase A — execInFrame, onCrossing, and provenance Wasm analysis APIs", () => {
    it("supports execInFrame standalone and re-entrantly inside a suspended host call", async () => {
      let sessionRef: RustExecSession | undefined;
      const loaderCap = EnvCapability.define("interop/mod-loader", {
        symbols: (symbol, z) => ({
          "require-mod": symbol.rosetta`require-mod`(
            { input: [z.string], output: [z.boolean] },
            async function (modName: string) {
              if (modName === "lib.scm") {
                await sessionRef!.execInFrame("(define helper (lambda (x) (+ x 10)))");
                return true;
              }
              throw new Error(`unknown module: ${modName}`);
            },
          ),
        }),
      });

      const session = await RustExecSession.create({ capabilities: [loaderCap] });
      sessionRef = session;
      try {
        // Standalone spill of macro + define.
        await session.execInFrame("(define-syntax-rule (bump x) (+ x 1)) (define (base x) (* x 2))");
        expect(await session.exec("(bump (base 5))")).toEqual([11]);

        // Re-entrant spill during suspended require-mod yield.
        expect(await session.exec('(begin (require-mod "lib.scm") (helper 5))')).toEqual([15]);
        // Spilled binding persists into subsequent turns.
        expect(await session.exec("(helper 20)")).toEqual([30]);
      } finally {
        session.dispose();
      }
    });

    it("emits onCrossing start -> resolve and start -> reject lifecycle events", async () => {
      const events: CrossingLifecycleEventLite[] = [];
      const cap = EnvCapability.define("interop/crossing-obs", {
        symbols: (symbol, z) => ({
          "ok-op": symbol.rosetta`ok-op`({ input: [z.number], output: [z.number] }, async function (n: number) {
            await Promise.resolve();
            return n + 1;
          }),
          "fail-op": symbol.rosetta`fail-op`({ input: [], output: [z.number] }, async function () {
            await Promise.resolve();
            throw new Error("crossing failed");
          }),
        }),
      });

      const session = await RustExecSession.create({
        capabilities: [cap],
        onCrossing: (ev) => events.push(ev),
      });
      try {
        expect(await session.exec("(ok-op 41)")).toEqual([42]);
        expect(await session.exec("(guard (e (else 'caught)) (fail-op))")).toEqual(["caught"]);

        expect(events).toHaveLength(4);
        expect(events[0]).toMatchObject({ kind: "start", op: "ok-op", capName: "interop/crossing-obs" });
        expect(events[1]).toMatchObject({ kind: "resolve", op: "ok-op", capName: "interop/crossing-obs" });
        expect(typeof events[1]!.durationMs).toBe("number");
        expect(events[2]).toMatchObject({ kind: "start", op: "fail-op", capName: "interop/crossing-obs" });
        expect(events[3]).toMatchObject({ kind: "reject", op: "fail-op", capName: "interop/crossing-obs" });
        expect(typeof events[3]!.durationMs).toBe("number");
      } finally {
        session.dispose();
      }
    });

    it("exposes buildSliceWasm, stripBranchTrackSegmentsWasm, collapseMdlWasm, and wireframeToFlowGraphWasm", async () => {
      const cap = EnvCapability.define("interop/wf-cap", {
        symbols: (symbol, z) => ({
          "fetch-item": symbol.rosetta`fetch-item`({ input: [z.string], output: [z.number] }, function () {
            return 7;
          }),
        }),
      });
      const session = await RustExecSession.create({ capabilities: [cap] });
      try {
        const slice = buildSliceWasm(`
          (define unused 999)
          (define (inc x) (+ x 1))
          (define (double x) (* (inc x) 2))
          (double 4)
        `);
        expect(slice.keptDefines).toContain("inc");
        expect(slice.keptDefines).toContain("double");
        expect(slice.keptDefines).not.toContain("unused");
        expect(slice.source).toContain("(double 4)");

        expect(stripBranchTrackSegmentsWasm("[0,2,-1,1,3]")).toBe("[0,3]");
        expect(stripBranchTrackSegmentsWasm([0, 2, -1, 1, 3])).toEqual([0, 3]);

        const collapsed = collapseMdlWasm(
          [
            {
              id: "loop-1",
              boxType: "loop",
              n: 10,
              localBits: 16,
              boundaryPorts: 1,
              distinctShapes: 1,
            },
          ],
          1,
        );
        expect(collapsed.totalBits).toBeLessThanOrEqual(collapsed.rawBits);
        expect(collapsed.decisions["loop-1"]).toBe("collapsed");

        expect(await session.exec('(fetch-item "k")', { regionId: "reg-wf" })).toEqual([7]);
        const sigmaJson = session.exportSigmaJson();
        const baseManifest = getArrivalWasmSync()!.baseRosterManifest() as {
          id: string;
          symbols: Record<string, unknown>;
          keywords: string[];
          hasImpureResolver: boolean;
        };
        const manifest = {
          ...baseManifest,
          symbols: {
            ...baseManifest.symbols,
            "fetch-item": {
              name: "fetch-item",
              callable: true,
              isAsync: true,
              hasEmitRule: false,
              narrows: false,
              cacheClass: "request",
              refPolicy: "shim",
              provenance: {
                effectful: false,
                outputOrigin: "all-source",
                sink: false,
              },
            },
          },
        };
        const fg = wireframeToFlowGraphWasm('(fetch-item "k")', manifest, sigmaJson);
        expect(fg.nodes.length).toBeGreaterThan(0);
        const fetchNode = fg.nodes.find((n) => n.op === "fetch-item");
        expect(fetchNode).toBeDefined();
        expect(fetchNode!.mintCount).toBe(1);
        expect(fetchNode!.status).toBe("executed");
      } finally {
        session.dispose();
      }
    });
  });

  describe("Provenance Replay Wasm APIs — hermeticApplyWire, resumeExec, stamped replayFromSigma", () => {
    it("evaluates pure wires hermetically and rejects host calls with E-HERMETIC-YIELD", async () => {
      let calls = 0;
      const cap = EnvCapability.define("interop/hermetic-cap", {
        symbols: (symbol, z) => ({
          "secret-fetch": symbol.rosetta`secret-fetch`({ input: [], output: [z.number] }, function () {
            calls += 1;
            return 999;
          }),
        }),
      });

      const session = await RustExecSession.create({ capabilities: [cap] });
      try {
        const res = await session.hermeticApplyWire("(lambda (x y) (+ (* x 2) y))", { x: 10, y: 5 });
        expect(res).toBe(25);

        const boxed = await session.hermeticApplyWire(
          "(lambda (b a) (- a b))",
          { a: 10, b: 3 },
          { boxedResults: true },
        );
        expect(boxed).toBeInstanceOf(AExact);
        expect((boxed as AExact).num).toBe(7);

        await expect(session.hermeticApplyWire("(lambda (x) (+ x (secret-fetch)))", { x: 1 })).rejects.toThrow(
          /E-HERMETIC-YIELD/,
        );
        expect(calls).toBe(0);
      } finally {
        session.dispose();
      }
    });

    it("drives resumeExec from playback hit -> live miss -> full zero-invocation replayFromSigma", async () => {
      let firstCalls = 0;
      let secondCalls = 0;
      const cap = EnvCapability.define("interop/resume-cap", {
        symbols: (symbol, z) => ({
          "fetch-first": symbol.rosetta`fetch-first`({ input: [z.string], output: [z.number] }, function (k: string) {
            firstCalls += 1;
            return k === "a" ? 10 : -1;
          }),
          "fetch-second": symbol.rosetta`fetch-second`({ input: [z.string], output: [z.number] }, function (k: string) {
            secondCalls += 1;
            return k === "b" ? 20 : -1;
          }),
        }),
      });

      const session = await RustExecSession.create({ capabilities: [cap] });
      try {
        // Turn 1: record first crossing into SigmaStore.
        const t1 = await session.exec('(fetch-first "a")', { regionId: "reg-p1" });
        expect(t1).toEqual([10]);
        expect(firstCalls).toBe(1);
        expect(secondCalls).toBe(0);

        // Turn 2: extended program hits fetch-first from Sigma and calls fetch-second live once.
        const extended = '(list (fetch-first "a") (fetch-second "b"))';
        const t2 = await session.resumeExec(extended, "reg-p1");
        expect(t2.values).toEqual([[10, 20]]);
        expect(t2.replayedCount).toBe(1);
        expect(t2.liveCount).toBe(1);
        expect(firstCalls).toBe(1);
        expect(secondCalls).toBe(1);

        // Turn 3: strict replayFromSigma replays both crossings with 0 JS invocations.
        const t3 = session.replayFromSigma(extended, "reg-p1");
        expect(t3.values).toEqual([[10, 20]]);
        expect(t3.replayedCount).toBe(2);
        expect(t3.liveCount).toBe(0);
        expect(firstCalls).toBe(1);
        expect(secondCalls).toBe(1);
      } finally {
        session.dispose();
      }
    });

    it("preserves provenance stamps through SigmaStore on replayFromSigma with boxedResults + includeProv", async () => {
      const cap = EnvCapability.define("interop/stamped-replay", {
        symbols: (symbol, z) => ({
          "mint-val": symbol.native`mint-val`({ input: [z.schemeValue], output: [z.schemeValue] }, function (arg) {
            const n = arg instanceof AExact ? arg.num : Number(arg);
            return new AExact(n, 1, new Set([n === 10 ? 101 : 202]));
          }),
        }),
      });

      const session = await RustExecSession.create({ capabilities: [cap] });
      try {
        const pairProgram = "(list (mint-val 10) (mint-val 20))";
        const resumed = await session.resumeExec(pairProgram, "reg-stamps", {
          boxedResults: true,
          includeProv: true,
        });
        expect(resumed.replayedCount).toBe(0);
        expect(resumed.liveCount).toBe(2);
        expect(resumed.values[0]).toBeInstanceOf(APair);
        expect([...deepProvenance(resumed.values[0])].sort((a, b) => a - b)).toEqual([101, 202]);

        // Round-trip through JSON hibernation snapshot and replay strictly with boxedResults + includeProv.
        const sigmaJson = session.exportSigmaJson();
        const fresh = await RustExecSession.create({ capabilities: [cap] });
        try {
          fresh.importSigmaJson(sigmaJson);
          const replayed = fresh.replayFromSigma(pairProgram, "reg-stamps", {
            boxedResults: true,
            includeProv: true,
          });
          expect(replayed.replayedCount).toBe(2);
          expect(replayed.liveCount).toBe(0);
          expect(replayed.values[0]).toBeInstanceOf(APair);
          const pair = replayed.values[0] as APair<AExact, APair<AExact, ANil>>;
          expect(pair.car).toBeInstanceOf(AExact);
          expect(pair.car.num).toBe(10);
          expect([...pair.car.provenance]).toEqual([101]);
          expect(pair.cdr.car).toBeInstanceOf(AExact);
          expect(pair.cdr.car.num).toBe(20);
          expect([...pair.cdr.car.provenance]).toEqual([202]);
          expect([...deepProvenance(replayed.values[0])].sort((a, b) => a - b)).toEqual([101, 202]);

          // Derived arithmetic propagates merged stamp cone across replay.
          const sumReplayed = fresh.replayFromSigma("(+ (mint-val 10) (mint-val 20))", "reg-stamps", {
            boxedResults: true,
            includeProv: true,
          });
          expect(sumReplayed.replayedCount).toBe(2);
          expect(sumReplayed.liveCount).toBe(0);
          expect(sumReplayed.values[0]).toBeInstanceOf(AExact);
          expect((sumReplayed.values[0] as AExact).num).toBe(30);
          expect([...deepProvenance(sumReplayed.values[0])].sort((a, b) => a - b)).toEqual([101, 202]);
        } finally {
          fresh.dispose();
        }
      } finally {
        session.dispose();
      }
    });

    it("get-in traverses foreign/membrane AJSObject and AJSArray values via @/@?", async () => {
      const payload = {
        user: {
          name: "Ada",
          active: false,
          tags: [
            { id: 1, label: "core" },
            { id: 2, label: "rust" },
          ],
        },
      };
      const cap = EnvCapability.define("interop/get-in-foreign", {
        symbols: (symbol, z) => ({
          "get-payload": symbol.rosetta`get-payload: return foreign JSON object`(
            { input: [], output: [z.dynamic] },
            function () {
              return payload;
            },
          ),
        }),
      });

      const [res] = await exec(
        `(let ((d (get-payload)))
           (list
             (get-in d '(:user :name))
             (get-in d '(:user :active) :fallback)
             (get-in d '(:user :tags 1 :label))
             (get-in d '(:user :missing :deep))
             (get-in d '(:user :missing :deep) :fallback)
             (get-in d #(:user :name))))`,
        { capabilities: [cap] },
      );

      expect(res).toEqual(["Ada", false, "rust", [], ":fallback", "Ada"]);
    });

    it("dict? returns #t for AJSObject and #f for AJSArray and opaque handles", async () => {
      const plainObj = { a: 1 };
      const plainArr = [1, 2, 3];
      const opaquePtr = { secret: true };
      const cap = EnvCapability.define("interop/dict-predicate-foreign", {
        symbols: (symbol, z) => ({
          "get-obj": symbol.rosetta`get-obj`({ input: [], output: [z.dynamic] }, function () {
            return plainObj;
          }),
          "get-arr": symbol.rosetta`get-arr`({ input: [], output: [z.dynamic] }, function () {
            return plainArr;
          }),
          "get-opaque": symbol.native`get-opaque`({ input: [], output: [z.schemeValue] }, function () {
            return AOpaqueHandle.for(CONSTANT_CTX, opaquePtr);
          }),
        }),
      });

      const [res] = await exec(
        `(list
           (dict? (dict :a 1))
           (dict? (get-obj))
           (dict? (get-arr))
           (dict? (get-opaque)))`,
        { capabilities: [cap] },
      );

      expect(res).toEqual([true, true, false, false]);
    });

    it("string-contains? passes staticValidation: on and executes in Rust/Wasm", async () => {
      const [res] = await exec(
        `(let ((has-a? (lambda (x) (string-contains? x "a"))))
           (list (has-a? "banana") (has-a? "xyz")))`,
        { staticValidation: "on" },
      );
      expect(res).toEqual([true, false]);
    });

    it("vector->list accepts nil in loose mode and rejects nil in strict mode", async () => {
      const [looseRes] = await exec(`(vector->list '())`, { strict: false });
      expect(looseRes).toEqual([]);
      await expect(exec(`(vector->list '())`, { strict: true })).rejects.toThrow(/expected vector/);
    });
  });
});
