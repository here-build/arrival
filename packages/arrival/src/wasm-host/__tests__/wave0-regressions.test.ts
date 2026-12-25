import { describe, expect, it } from "vitest";
import { MessageChannel } from "node:worker_threads";
import { APair } from "../../values/primitives/APair.js";
import { AExact } from "../../values/primitives/AExact.js";
import { ADict } from "../../values/primitives/ADict.js";
import { AString } from "../../values/primitives/AString.js";
import { nil } from "../../values/primitives/ANil.js";
import { attestDeep, isAttested } from "../../values/attestation.js";
import { canonicalJson } from "../../run/run-cache.js";
import { EnvCapability } from "../../index.js";
import { exec, execState } from "../../eval/generator-exec.js";
import { RunContext } from "../../run/RunContext.js";
import { ReplayDivergenceError } from "../../errors.js";
import { markInteropPrivate } from "../../membrane/interop-access.js";
import { isEngineRpcRequest, isHostReverseRpcRequest, type MessagePortLike } from "../rpc-protocol.js";
import { encodeValueForWasm } from "../session.js";
import { HostSlab } from "../host-slab.js";
import { attachArrivalWorker } from "../worker.js";
import { connectArrivalWorker } from "../client.js";
import { ValueExtension } from "../value-extension.js";

function asPortLike(port: import("node:worker_threads").MessagePort): MessagePortLike {
  return {
    postMessage: (msg) => port.postMessage(msg),
    addEventListener: (_type, listener) => {
      const wrapped = (data: unknown) => listener({ data });
      (listener as unknown as { __wrapped?: (d: unknown) => void }).__wrapped = wrapped;
      port.on("message", wrapped);
    },
    removeEventListener: (_type, listener) => {
      const wrapped = (listener as unknown as { __wrapped?: (d: unknown) => void }).__wrapped;
      if (wrapped) port.off("message", wrapped);
    },
  };
}

describe("Wave 0 (0.14.7) TypeScript regressions", () => {
  it("APair.prototype.to_array handles 20,000-element lists iteratively without stack overflow", () => {
    let list: APair<AExact, any> | typeof nil = nil;
    for (let i = 19_999; i >= 0; i--) {
      list = new APair(new AExact(i), list);
    }
    const arr = (list as APair<AExact, any>).to_array(false);
    expect(arr.length).toBe(20_000);
    expect((arr[0] as AExact).valueOf()).toBe(0);
    expect((arr[19_999] as AExact).valueOf()).toBe(19_999);
  });

  it("canonicalJson throws TypeError on cyclic objects while allowing shared acyclic DAGs", () => {
    const shared = { x: 1 };
    expect(canonicalJson([shared, shared])).toBe('[{"x":1},{"x":1}]');

    const cyclic: Record<string, unknown> = { a: 1 };
    cyclic.self = cyclic;
    expect(() => canonicalJson(cyclic)).toThrow(TypeError);
  });

  it("attestDeep traverses ADict values", () => {
    const leaf = new AString("secret");
    const d = new ADict([[new AString("k"), leaf]]);
    attestDeep(d);
    expect(isAttested(d)).toBe(true);
    expect(isAttested(leaf)).toBe(true);
  });

  it("RPC type guards validate args array and readField key", () => {
    expect(isEngineRpcRequest({ kind: "arrival-engine-rpc:req", id: 1, method: "ping", args: [] })).toBe(true);
    expect(isEngineRpcRequest({ kind: "arrival-engine-rpc:req", id: 1, method: "ping", args: "bad" })).toBe(false);
    expect(
      isHostReverseRpcRequest({
        kind: "arrival-engine-rpc:host-req",
        id: 1,
        sessionId: "s-1",
        op: "hostCall",
        capName: "c",
        fnName: "f",
        args: [],
      }),
    ).toBe(true);
    expect(
      isHostReverseRpcRequest({
        kind: "arrival-engine-rpc:host-req",
        id: 1,
        sessionId: "s-1",
        op: "hostCall",
        capName: "c",
        fnName: "f",
        args: null,
      }),
    ).toBe(false);
    expect(
      isHostReverseRpcRequest({
        kind: "arrival-engine-rpc:host-req",
        id: 1,
        sessionId: "s-1",
        op: "readField",
        realmId: 1,
        handleId: 0,
        key: "x",
      }),
    ).toBe(true);
    expect(
      isHostReverseRpcRequest({
        kind: "arrival-engine-rpc:host-req",
        id: 1,
        sessionId: "s-1",
        op: "readField",
        realmId: 1,
        handleId: 0,
      }),
    ).toBe(false);
  });

  it("encodes non-finite floats and -0 as { __float } markers in encodeValueForWasm", () => {
    const slab = new HostSlab(1);
    const exts = new Map();
    expect(encodeValueForWasm(Number.NaN, slab, exts, false).value).toEqual({ __float: "NaN" });
    expect(encodeValueForWasm(Number.POSITIVE_INFINITY, slab, exts, false).value).toEqual({ __float: "Infinity" });
    expect(encodeValueForWasm(Number.NEGATIVE_INFINITY, slab, exts, false).value).toEqual({ __float: "-Infinity" });
    expect(encodeValueForWasm(-0, slab, exts, false).value).toEqual({ __float: "-0" });
    expect(encodeValueForWasm(0, slab, exts, false).value).toBe(0);
    slab.dispose();
  });

  it("ReplayDivergenceError is uncatchable by Scheme guard", async () => {
    const cap = EnvCapability.define("test/replay-err", {
      symbols: (symbol, z) => ({
        diverge: symbol.rosetta`diverge: throws ReplayDivergenceError`({ input: [], output: [z.dynamic] }, function () {
          throw new ReplayDivergenceError({ op: "diverge", track: [0], reason: "args-mismatch" });
        }),
      }),
    });
    await expect(exec(`(guard (e (else "caught")) (diverge))`, { capabilities: [cap] })).rejects.toThrow(
      ReplayDivergenceError,
    );
  });

  it("ValueExtension materialization receives unwrapped BaseVal and preserves provenance/attestation", async () => {
    class TaggedStr extends AString {
      constructor(
        raw: string,
        readonly tag: string,
      ) {
        super(raw);
      }
    }
    const ext = ValueExtension.define<string, string, TaggedStr>("test/tagged-str", {
      base: AString,
      facade: TaggedStr,
    });
    const cap = EnvCapability.define("test/ext-cap", {
      symbols: (symbol, z) => ({
        mintTagged: symbol.rosetta`mintTagged: mints tagged string`({ input: [], output: [z.dynamic] }, function () {
          return ext.mint("hello", "v1");
        }),
      }),
    });
    const state = await execState(`(mintTagged)`, {
      capabilities: [cap],
      extensions: [ext],
      eagerStamps: true,
    });
    const val = state.values[0] as TaggedStr;
    expect(val).toBeInstanceOf(TaggedStr);
    expect(val.__string__).toBe("hello");
    expect(val.tag).toBe("v1");
  });

  it("Worker client enforces private interop objects, masks Error.stack, and cleans up on dispose()", async () => {
    const { port1, port2 } = new MessageChannel();
    const detach = attachArrivalWorker(asPortLike(port1));
    const client = connectArrivalWorker(asPortLike(port2));

    class PrivateSecret {
      readonly token = "top-secret";
    }
    markInteropPrivate(PrivateSecret);
    const secret = new PrivateSecret();
    const errObj = new Error("boom");
    const cap = EnvCapability.define("test/worker-sec", {
      symbols: (symbol, z) => ({
        getSecret: symbol.rosetta`getSecret: returns private object`({ input: [], output: [z.dynamic] }, function () {
          return secret;
        }),
        getErr: symbol.rosetta`getErr: returns Error`({ input: [], output: [z.dynamic] }, function () {
          return errObj;
        }),
      }),
    });

    try {
      const session = await client.createSession({ capabilities: [cap] });
      await expect(session.exec(`(:token (getSecret))`)).rejects.toThrow(/cannot access field on opaque handle/i);
      const stackRes = await session.exec(`(:stack (getErr))`);
      expect(stackRes[0]).toEqual([]);
    } finally {
      client.dispose();
      // Give the disconnect message a tick to be processed by the worker port.
      await new Promise((r) => setTimeout(r, 20));
      detach();
      port1.close();
      port2.close();
    }
  });

  it("O1 projection pushdown skips unprojected getters, joins plain dicts, and preserves membraneClosure + @arrival.private", async () => {
    let heavyBlobReads = 0;
    const rows = Array.from({ length: 100 }, (_, i) => {
      const obj: Record<string, unknown> = {
        id: i,
        active: i % 2 === 0,
        tenant: `t${i % 5}`,
      };
      Object.defineProperty(obj, "heavyBlob", {
        enumerable: false,
        get() {
          heavyBlobReads++;
          return "HUGE";
        },
      });
      return obj;
    });
    const orgs = Array.from({ length: 5 }, (_, i) => ({
      tenant: `t${i}`,
      orgName: `Org-${i}`,
    }));

    class SecretRow {
      readonly active = true;
    }
    markInteropPrivate(SecretRow);
    const secretRow = new SecretRow();

    let closureCalls = 0;
    const runCtx = new RunContext({
      membraneClosure: (work) => {
        closureCalls++;
        return work();
      },
    });

    const cap = EnvCapability.define("test/o1-pushdown", {
      symbols: (symbol, z) => ({
        getRows: symbol.rosetta`getRows: returns 100 plain dict rows`({ input: [], output: [z.dynamic] }, function () {
          return rows;
        }),
        getOrgs: symbol.rosetta`getOrgs: returns 5 org rows`({ input: [], output: [z.dynamic] }, function () {
          return orgs;
        }),
        getSecretRows: symbol.rosetta`getSecretRows: returns private rows`(
          { input: [], output: [z.dynamic] },
          function () {
            return [secretRow, secretRow];
          },
        ),
      }),
    });

    const res = await exec(
      `(let* ((active (filter (lambda (r) (:active r)) (getRows)))
              (joined (join-by active (getOrgs) :tenant)))
         (list (length active) (length joined) (:orgName (vector-ref joined 0)) (:id (vector-ref joined 0))))`,
      { capabilities: [cap], runCtx },
    );
    expect(heavyBlobReads).toBe(0);
    expect(closureCalls).toBeGreaterThan(0);
    expect(res[0]).toEqual([50, 50, "Org-0", 0]);

    await expect(
      exec(`(filter (lambda (r) (:active r)) (getSecretRows))`, { capabilities: [cap], runCtx }),
    ).rejects.toThrow(/opaque handle/i);
  });
});
