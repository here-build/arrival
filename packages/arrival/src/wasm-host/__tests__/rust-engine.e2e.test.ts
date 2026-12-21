import { describe, expect, it } from "vitest";
import { EnvCapability } from "../../common/capability.js";
import { ABool } from "../../values/primitives/ABool.js";
import { AString } from "../../values/primitives/AString.js";
import { connectArrivalWorker } from "../client.js";
import { getArrivalWasmSync, initArrivalWasm, isArrivalWasmReady } from "../engine-loader.js";
import { HostSlab } from "../host-slab.js";
import type { MessagePortLike, SharedWorkerScopeLike } from "../rpc-protocol.js";
import { RustExecSession } from "../session.js";
import { ValueExtension } from "../value-extension.js";
import { attachArrivalSharedWorker, attachArrivalWorker } from "../worker.js";

function createMessagePair(): { portA: MessagePortLike; portB: MessagePortLike } {
  const listenersA = new Set<(event: { readonly data: unknown }) => void>();
  const listenersB = new Set<(event: { readonly data: unknown }) => void>();

  const portA: MessagePortLike = {
    postMessage(message: unknown) {
      queueMicrotask(() => {
        for (const l of listenersB) l({ data: message });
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
      queueMicrotask(() => {
        for (const l of listenersA) l({ data: message });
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

interface JevBoolMeta {
  readonly p: number;
  readonly confidence: number;
  readonly alternatives: readonly string[];
  readonly negated?: boolean;
}

class JevBoolBox extends ABool {
  readonly meta: JevBoolMeta;

  constructor(value: boolean, meta: JevBoolMeta) {
    super(value);
    this.meta = meta;
  }

  get p(): number {
    return this.meta.p;
  }

  get confidence(): number {
    return this.meta.confidence;
  }

  get alternatives(): readonly string[] {
    return this.meta.alternatives;
  }

  get negated(): boolean {
    return Boolean(this.meta.negated);
  }
}

const JevBool = ValueExtension.define<boolean, JevBoolMeta, JevBoolBox>("jev/boolean@1", {
  base: ABool,
  facade: JevBoolBox,
  propagation: "probabilistic-bool",
  sigmaCodec: {
    encode: (meta) => ({ ...meta, alternatives: [...meta.alternatives] }),
    decode: (raw) => raw as JevBoolMeta,
  },
});

interface FilePathMeta {
  readonly root: string;
  readonly verified: boolean;
}

class FilePathBox extends AString {
  readonly meta: FilePathMeta;

  constructor(value: string, meta: FilePathMeta) {
    super(value);
    this.meta = meta;
  }

  get root(): string {
    return this.meta.root;
  }

  get verified(): boolean {
    return this.meta.verified;
  }
}

const FilePath = ValueExtension.define<string, FilePathMeta, FilePathBox>("harness/file-path@1", {
  base: AString,
  facade: FilePathBox,
  propagation: "drop-on-derive",
});

describe("Rust/Wasm Engine Host E2E", () => {
  it("auto-initializes synchronously on Node >=22 and runs polyglot + exact arithmetic", async () => {
    expect(getArrivalWasmSync()).not.toBeNull();
    expect(isArrivalWasmReady()).toBe(true);
    await initArrivalWasm();

    const session = new RustExecSession();
    try {
      const polyglot = await session.exec(
        '(->> {:versions (list {:state "draft"} {:state "live"})} :versions last :state)',
      );
      expect(polyglot).toEqual(["live"]);

      const exact = await session.exec("(+ (/ 1 3) (/ 2 3))");
      expect(exact).toEqual([1]);
    } finally {
      session.dispose();
    }
  });

  it("bridges async TS EnvCapability.define and preserves === identity via HostSlab", async () => {
    const itemA = { id: "a", active: true, score: 91 };
    const itemB = { id: "b", active: false, score: 12 };
    const itemC = { id: "c", active: true, score: 77 };

    const itemsCap = EnvCapability.define("test/items", {
      symbols: (symbol, z) => ({
        "fetch-items": symbol.rosetta`fetch-items: return live JS item objects`(
          {
            input: [],
            output: [z.dynamic],
          },
          async function () {
            await Promise.resolve();
            return [itemA, itemB, itemC];
          },
        ),
      }),
    });

    const session = await RustExecSession.create({
      capabilities: [itemsCap],
    });
    try {
      const [filtered] = (await session.exec("(filter (lambda (it) (:active it)) (vector->list (fetch-items)))")) as [
        unknown[],
      ];

      expect(Array.isArray(filtered)).toBe(true);
      expect(filtered).toHaveLength(2);
      expect(filtered[0]).toBe(itemA);
      expect(filtered[1]).toBe(itemC);

      // Verify HostSlab enforces interop boundary rules on blocked properties.
      const slab = new HostSlab(9);
      const h = slab.intern(itemA, "object");
      expect(slab.readField(h.handleId, "score")).toBe(91);
      expect(() => slab.readField(h.handleId, "__proto__")).toThrow(/blocked/i);
      expect(() => slab.readField(h.handleId, "constructor")).toThrow(/blocked/i);
      slab.dispose();
    } finally {
      session.dispose();
    }
  });

  it("supports ValueExtension JevBool propagation, instanceof facade, and Sigma hibernation replay", async () => {
    let liveJudgeCalls = 0;

    const jevCap = EnvCapability.define("test/jev", {
      symbols: (symbol, z) => ({
        "judge-ready": symbol.rosetta`judge-ready: probabilistic boolean judgment`(
          {
            input: [],
            output: [z.dynamic],
          },
          async function () {
            liveJudgeCalls += 1;
            await Promise.resolve();
            return JevBool.mint(true, {
              p: 0.85,
              confidence: 0.85,
              alternatives: ["yes", "defer"],
            });
          },
        ),
      }),
    });

    const program = '(let ((vote (judge-ready))) (list (if vote "ship" "hold") (not vote)))';
    const live = await RustExecSession.create({
      capabilities: [jevCap],
      extensions: [JevBool],
    });
    let sigmaJson: string;
    try {
      const [result] = (await live.execState(program, {
        regionId: "jev-region-1",
      })) as [[string, JevBoolBox]];

      expect(liveJudgeCalls).toBe(1);
      expect(result[0]).toBe("ship");
      const negated = result[1];
      expect(negated).toBeInstanceOf(ABool);
      expect(negated).toBeInstanceOf(JevBool.Facade);
      expect(negated.value).toBe(false);
      expect(negated.negated).toBe(true);
      expect(negated.p).toBeCloseTo(0.15, 6);
      expect(negated.alternatives).toEqual(["yes", "defer"]);

      sigmaJson = live.exportSigmaJson();
    } finally {
      live.dispose();
    }

    // Reconstruct in a brand-new session without re-calling the live TS capability.
    const replayed = await RustExecSession.create({
      capabilities: [jevCap],
      extensions: [JevBool],
    });
    try {
      replayed.importSigmaJson(sigmaJson);
      const outcome = replayed.replayFromSigma(program, "jev-region-1");
      expect(liveJudgeCalls).toBe(1);
      expect(outcome.replayedCount).toBe(1);
      expect(outcome.liveCount).toBe(0);
      expect(outcome.extDegraded).toBe(false);

      const [replayedPair] = outcome.values as [[string, JevBoolBox]];
      expect(replayedPair[0]).toBe("ship");
      const replayedNeg = replayedPair[1];
      expect(replayedNeg).toBeInstanceOf(ABool);
      expect(replayedNeg).toBeInstanceOf(JevBool.Facade);
      expect(replayedNeg.value).toBe(false);
      expect(replayedNeg.negated).toBe(true);
      expect(replayedNeg.p).toBeCloseTo(0.15, 6);
      expect(replayedNeg.alternatives).toEqual(["yes", "defer"]);
    } finally {
      replayed.dispose();
    }
  });

  it("supports DropOnDerive ValueExtension replacing monkey-patched file-path subclasses", async () => {
    const fsCap = EnvCapability.define("test/fs", {
      symbols: (symbol, z) => ({
        "workspace-root": symbol.rosetta`workspace-root: returns tagged FilePath`(
          {
            input: [],
            output: [z.dynamic],
          },
          function () {
            return FilePath.mint("/workspace", { root: "/workspace", verified: true });
          },
        ),
      }),
    });

    const session = await RustExecSession.create({
      capabilities: [fsCap],
      extensions: [FilePath],
    });
    try {
      const [out] = (await session.execState(
        '(let ((p (workspace-root))) (list p (string-append p "/src/index.ts")))',
      )) as [[FilePathBox, string]];

      expect(out[0]).toBeInstanceOf(AString);
      expect(out[0]).toBeInstanceOf(FilePath.Facade);
      expect(out[0].valueOf()).toBe("/workspace");
      expect(out[0].verified).toBe(true);
      // Derived string drops the FilePath extension automatically.
      expect(out[1]).toBe("/workspace/src/index.ts");
    } finally {
      session.dispose();
    }
  });

  it("runs over Dedicated Worker RPC with main-thread-bridged async capability and === object identity", async () => {
    const mainObj = { id: "host-42", label: "from-main" };
    let hostCalls = 0;

    const mainCap = EnvCapability.define("test/main-bridge", {
      symbols: (symbol, z) => ({
        "lookup-host": symbol.rosetta`lookup-host: runs on main thread`(
          {
            input: [z.string],
            output: [z.dynamic],
          },
          async function (tag: string) {
            hostCalls += 1;
            await Promise.resolve();
            if (tag === "obj") return mainObj;
            return `main:${tag}`;
          },
        ),
      }),
    });

    const { portA: mainPort, portB: workerPort } = createMessagePair();
    const detach = attachArrivalWorker(workerPort, { workerRealmId: 2 });
    const client = connectArrivalWorker(mainPort);
    try {
      const ping = await client.ping();
      expect(ping.ready).toBe(true);

      const session = await client.createSession({
        realmId: 1,
        capabilities: [mainCap],
      });
      try {
        const [result] = (await session.exec('(let ((o (lookup-host "obj"))) (list (lookup-host (:label o)) o))')) as [
          [string, unknown],
        ];

        expect(hostCalls).toBe(2);
        expect(result[0]).toBe("main:from-main");
        expect(result[1]).toBe(mainObj);
      } finally {
        await session.dispose();
      }
    } finally {
      client.dispose();
      detach();
    }
  });

  it("runs over SharedWorker RPC with multiple connected clients", async () => {
    const connectListeners: Array<(event: { readonly ports: readonly MessagePortLike[] }) => void> = [];
    const scope: SharedWorkerScopeLike = {
      addEventListener(_type, listener) {
        connectListeners.push(listener);
      },
    };
    attachArrivalSharedWorker(scope, { workerRealmId: 3 });

    const connectClient = () => {
      const { portA, portB } = createMessagePair();
      for (const listener of connectListeners) {
        listener({ ports: [portB] });
      }
      return connectArrivalWorker(portA);
    };

    const client1 = connectClient();
    const client2 = connectClient();
    try {
      const s1 = await client1.createSession({ realmId: 10 });
      const s2 = await client2.createSession({ realmId: 11 });
      try {
        await s1.exec("(define x 100)");
        await s2.exec("(define x 200)");
        const r1 = await s1.exec("(+ x 1)");
        const r2 = await s2.exec("(+ x 2)");
        expect(r1).toEqual([101]);
        expect(r2).toEqual([202]);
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
