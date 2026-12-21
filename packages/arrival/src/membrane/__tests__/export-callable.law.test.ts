/**
 * LAW — callables exported across `exec()` retain their originating `RunContext`.
 *
 * A Scheme lambda, procedure, or container holding a callable exported through `exec()`
 * runs under an open export `RegionScope` bound to that run's `RunContext`, so late
 * JS→Scheme invocations preserve capability `configuration`, `resources`, `cache`,
 * `signal`, and `membraneClosure`. Explicit disposal via `disposeRunContext` tears down
 * the run and rejects subsequent calls with `RunDisposedError`, while region-bound
 * `z.procedure()` callbacks inside symbols continue to enforce `RegionEscapeError`.
 */
import { describe, expect, it } from "vitest";
import { z } from "zod";

import { EnvCapability } from "../../common/capability.js";
import { port, type Resource } from "../../common/resources.js";
import * as sz from "../../common/scheme-zod/index.js";
import * as symbol from "../../common/symbols/index.js";
import { RegionEscapeError, RunDisposedError } from "../../errors.js";
import { exec, execState } from "../../eval/generator-exec.js";
import type { CallCtx } from "../../run/CallCtx.js";
import { MemoryRunCache } from "../../run/run-cache.js";
import { disposeRunContext } from "../../run/run-lifecycle.js";
import { CONSTANT_CTX } from "../../run/RunContext.js";
import { ALambda } from "../../values/primitives/ACallable.js";
import { toJS } from "../rosetta.js";

function prefixCapability() {
  return EnvCapability.define("law/export-configuration", {
    configuration: { prefix: z.string() },
    symbols: (symbol, sz) => ({
      "repro/prefix": symbol.rosetta`repro/prefix: read this run's configuration`(
        { input: [], output: [sz.string] },
        function (this: { configuration: { prefix: string } }) {
          return this.configuration.prefix;
        },
      ),
    }),
  });
}

describe("LAW — exported callables from exec preserve RunContext", () => {
  it("reproduction: control and exported lambda both read capability configuration", async () => {
    const cap = prefixCapability();
    const options = { capabilities: [cap], config: { prefix: "hello:" } };

    const direct = await exec('(string-append (repro/prefix) "world")', options);
    expect(direct.at(-1)).toBe("hello:world");

    const values = await exec("(lambda (name) (string-append (repro/prefix) name))", options);
    const fn = values.at(-1) as (name: string) => Promise<string>;
    expect(typeof fn).toBe("function");
    expect(await fn("world")).toBe("hello:world");
  });

  it("isolates configuration across two exported lambdas (interleaved and concurrent)", async () => {
    const cap = prefixCapability();
    const [fnA] = (await exec("(lambda (name) (string-append (repro/prefix) name))", {
      capabilities: [cap],
      config: { prefix: "A:" },
    })) as [(name: string) => Promise<string>];
    const [fnB] = (await exec("(lambda (name) (string-append (repro/prefix) name))", {
      capabilities: [cap],
      config: { prefix: "B:" },
    })) as [(name: string) => Promise<string>];

    expect(await fnA("one")).toBe("A:one");
    expect(await fnB("two")).toBe("B:two");
    expect(await fnA("three")).toBe("A:three");
    expect(await fnB("four")).toBe("B:four");

    const [a, b, a2, b2] = await Promise.all([fnA("p1"), fnB("p2"), fnA("p3"), fnB("p4")]);
    expect([a, b, a2, b2]).toEqual(["A:p1", "B:p2", "A:p3", "B:p4"]);
  });

  it("supports repeated calls with different JS arguments (primitives, objects, arrays)", async () => {
    const cap = prefixCapability();
    const [fn] = (await exec(
      `(lambda (item count tags)
         (dict :label (string-append (repro/prefix) (:name item))
               :count (+ count 1)
               :firstTag (vector-ref tags 0)))`,
      { capabilities: [cap], config: { prefix: "doc:" } },
    )) as [(item: { name: string }, count: number, tags: string[]) => Promise<Record<string, unknown>>];

    const first = await fn({ name: "alpha" }, 1, ["t1", "t2"]);
    expect({ ...first }).toEqual({ label: "doc:alpha", count: 2, firstTag: "t1" });

    const second = await fn({ name: "beta" }, 41, ["t9"]);
    expect({ ...second }).toEqual({ label: "doc:beta", count: 42, firstTag: "t9" });
  });

  it("preserves configuration and resources across async await inside capability impls", async () => {
    const counts = { acquired: 0, disposed: 0 };
    const spyRes: Resource<{ tag: string }> = {
      kind: "law/export-async-resource",
      async acquire() {
        counts.acquired += 1;
        return port({ tag: "res" }, () => {
          counts.disposed += 1;
        });
      },
    };
    const cap = new EnvCapability("law/export-async-cap", {
      configuration: { prefix: z.string() },
      resources: { store: spyRes },
      symbols: {
        "async/join": symbol.rosetta`async/join: read config and resource across await`(
          { input: [sz.string], output: [sz.string] },
          async function (this: CallCtx, suffix: string) {
            const bag = this.resources as { store: { get(): Promise<{ tag: string }> } };
            await Promise.resolve();
            const item = await bag.store.get();
            await new Promise((resolve) => setTimeout(resolve, 1));
            const cfg = this.configuration as { prefix: string };
            return `${cfg.prefix}${item.tag}:${suffix}`;
          },
        ),
      },
    });

    const [fn] = (await exec('(lambda (s) (string-append (async/join s) "|" (async/join "end")))', {
      capabilities: [cap],
      config: { prefix: "ok:" },
    })) as [(s: string) => Promise<string>];

    expect(await fn("one")).toBe("ok:res:one|ok:res:end");
    expect(await fn("two")).toBe("ok:res:two|ok:res:end");
    expect(counts.acquired).toBe(1);
    expect(counts.disposed).toBe(0);
  });

  it("preserves RunContext for nested/indirect callable exports (dict, list, vector, curried, direct symbol)", async () => {
    const cap = prefixCapability();

    const [exportedDict] = (await exec(
      `(dict :parse (lambda (s) (string-append (repro/prefix) s))
             :make (lambda (a) (lambda (b) (string-append (repro/prefix) a ":" b))))`,
      { capabilities: [cap], config: { prefix: "D:" } },
    )) as [{ parse: (s: string) => Promise<string>; make: (a: string) => Promise<(b: string) => Promise<string>> }];

    expect(await exportedDict.parse("v")).toBe("D:v");
    const curried = await exportedDict.make("x");
    expect(await curried("y")).toBe("D:x:y");

    const [exportedList] = (await exec(`(list (lambda (s) (string-append (repro/prefix) s)))`, {
      capabilities: [cap],
      config: { prefix: "L:" },
    })) as [[(s: string) => Promise<string>]];
    expect(await exportedList[0]("v")).toBe("L:v");

    const [exportedVector] = (await exec(`[(lambda (s) (string-append (repro/prefix) s))]`, {
      capabilities: [cap],
      config: { prefix: "V:" },
    })) as [[(s: string) => Promise<string>]];
    expect(await exportedVector[0]("v")).toBe("V:v");

    const [vecWithClosure] = (await exec(`(vector (lambda (s) (string-append (repro/prefix) s)))`, {
      capabilities: [cap],
      config: { prefix: "V:" },
    })) as [[(s: string) => Promise<string>]];
    expect(await vecWithClosure[0]("v")).toBe("V:v");

    const [directSymbol] = (await exec(`repro/prefix`, {
      capabilities: [cap],
      config: { prefix: "S:" },
    })) as [() => Promise<string>];
    expect(await directSymbol()).toBe("S:");
  });

  it("preserves run channels: RunCache (record/replay), membraneClosure, AbortSignal, and resource disposal on non-callable/error", async () => {
    let viewCalls = 0;
    const counts = { acquired: 0, disposed: 0 };
    const spyRes: Resource<{ ok: string }> = {
      kind: "law/export-channels-res",
      async acquire() {
        counts.acquired += 1;
        return port({ ok: "yes" }, () => {
          counts.disposed += 1;
        });
      },
    };
    const cap = new EnvCapability("law/export-channels", {
      configuration: { tag: z.string() },
      resources: { r: spyRes },
      symbols: {
        "view/fetch": symbol.rosetta`view/fetch: cacheable view verb`(
          { input: [sz.string], output: [sz.string], cacheClass: "view" },
          async function (this: CallCtx, key: string) {
            viewCalls += 1;
            const bag = this.resources as { r: { get(): Promise<{ ok: string }> } };
            const item = await bag.r.get();
            const cfg = this.configuration as { tag: string };
            return `${cfg.tag}:${item.ok}:${key}`;
          },
        ),
        "wait/forever": symbol.rosetta`wait/forever: hangs until aborted`(
          { input: [], output: [sz.string] },
          function () {
            return new Promise<string>(() => {});
          },
        ),
      },
    });

    // 1. Non-callable exec still disposes immediately
    await exec(`(view/fetch "init")`, { capabilities: [cap], config: { tag: "T" } });
    expect(counts.acquired).toBe(1);
    expect(counts.disposed).toBe(1);

    // 2. Output contract rejection on callable-returning exec still disposes self-minted runCtx
    await expect(
      exec(`(view/fetch "init") (lambda (x) x)`, {
        capabilities: [cap],
        config: { tag: "T" },
        output: z.string(),
      }),
    ).rejects.toThrow();
    expect(counts.acquired).toBe(2);
    expect(counts.disposed).toBe(2);

    // 3. Record cache + membraneClosure + AbortSignal on exported lambda
    const recordCache = new MemoryRunCache("record");
    let closureHits = 0;
    const membraneClosure = <T>(work: () => T): T => {
      closureHits += 1;
      return work();
    };
    const controller = new AbortController();
    const [recordedFn] = (await exec(`(lambda (k) (view/fetch k))`, {
      capabilities: [cap],
      config: { tag: "REC" },
      cache: recordCache,
      membraneClosure,
      signal: controller.signal,
    })) as [(k: string) => Promise<string>];

    const hitsBefore = closureHits;
    expect(await recordedFn("doc-1")).toBe("REC:yes:doc-1");
    expect(closureHits).toBeGreaterThan(hitsBefore);
    expect(viewCalls).toBe(3);
    expect(recordCache.entries.size).toBe(1);

    // Replay cache answers without re-firing impl
    const replayCache = new MemoryRunCache("replay", recordCache.entries);
    const [replayFn] = (await exec(`(lambda (k) (view/fetch k))`, {
      capabilities: [cap],
      config: { tag: "REC" },
      cache: replayCache,
    })) as [(k: string) => Promise<string>];
    const viewsBeforeReplay = viewCalls;
    expect(await replayFn("doc-1")).toBe("REC:yes:doc-1");
    expect(viewCalls).toBe(viewsBeforeReplay);

    // Signal abort cancels an in-flight exported lambda call
    const [hangingFn] = (await exec(`(lambda () (wait/forever))`, {
      capabilities: [cap],
      config: { tag: "HANG" },
      signal: controller.signal,
    })) as [() => Promise<string>];
    const inFlight = hangingFn();
    controller.abort(new Error("export-abort-signal"));
    await expect(inFlight).rejects.toThrow("export-abort-signal");
  });

  it("keeps region-bound callback discipline intact: z.procedure() escape still throws RegionEscapeError", async () => {
    let captured: ((x: unknown) => Promise<unknown>) | undefined;
    const cap = EnvCapability.define("law/export-region-check", {
      configuration: { prefix: z.string() },
      symbols: (symbol, sz) => ({
        "capture/cb": symbol.rosetta`capture/cb: capture callback`(
          { input: [sz.procedure()], output: [] },
          function (cb: (...args: unknown[]) => unknown) {
            captured = cb as (x: unknown) => Promise<unknown>;
            return undefined;
          },
        ),
        "read/prefix": symbol.rosetta`read/prefix: config`(
          { input: [], output: [sz.string] },
          function (this: { configuration: { prefix: string } }) {
            return this.configuration.prefix;
          },
        ),
      }),
    });

    await exec(`(capture/cb (lambda (x) (string-append (read/prefix) x)))`, {
      capabilities: [cap],
      config: { prefix: "R:" },
    });
    expect(typeof captured).toBe("function");
    await expect(captured!("x")).rejects.toThrow(RegionEscapeError);

    // Even when invoked from inside an exported lambda, capturing a z.procedure() still closes at symbol return
    const [outer] = (await exec(`(lambda () (capture/cb (lambda (x) x)) "done")`, {
      capabilities: [cap],
      config: { prefix: "R:" },
    })) as [() => Promise<string>];
    expect(await outer()).toBe("done");
    await expect(captured!("y")).rejects.toThrow(RegionEscapeError);
  });

  it("explicit disposal via disposeRunContext rejects subsequent calls with RunDisposedError (with and without resources)", async () => {
    const capNoRes = prefixCapability();
    const stateNoRes = await execState(`(lambda (s) (string-append (repro/prefix) s))`, {
      capabilities: [capNoRes],
      config: { prefix: "X:" },
    });
    const [fnNoRes] = await exec(`(lambda (s) (string-append (repro/prefix) s))`, {
      capabilities: [capNoRes],
      config: { prefix: "X:" },
      runCtx: stateNoRes.runCtx,
    });
    const callableNoRes = fnNoRes as (s: string) => Promise<string>;
    expect(await callableNoRes("1")).toBe("X:1");
    await disposeRunContext(stateNoRes.runCtx);
    await expect(callableNoRes("2")).rejects.toThrow(RunDisposedError);

    // With resources as well
    const counts = { disposed: 0 };
    const capWithRes = new EnvCapability("law/export-dispose-res", {
      configuration: { prefix: z.string() },
      resources: {
        r: {
          kind: "law/export-dispose-spy",
          async acquire() {
            return port({ ok: true }, () => {
              counts.disposed += 1;
            });
          },
        },
      },
      symbols: {
        "use/res": symbol.rosetta`use/res: touch res and read config`(
          { input: [sz.string], output: [sz.string] },
          async function (this: CallCtx, s: string) {
            const bag = this.resources as { r: { get(): Promise<{ ok: boolean }> } };
            await bag.r.get();
            return `${(this.configuration as { prefix: string }).prefix}${s}`;
          },
        ),
      },
    });

    const stateWithRes = await execState(`#t`, { capabilities: [capWithRes], config: { prefix: "Y:" } });
    const [fnWithRes] = (await exec(`(lambda (s) (use/res s))`, {
      capabilities: [capWithRes],
      config: { prefix: "Y:" },
      runCtx: stateWithRes.runCtx,
    })) as [(s: string) => Promise<string>];
    expect(await fnWithRes("a")).toBe("Y:a");
    expect(counts.disposed).toBe(0);

    await disposeRunContext(stateWithRes.runCtx);
    expect(counts.disposed).toBe(1);
    await expect(fnWithRes("b")).rejects.toThrow(RunDisposedError);

    // CONSTANT_CTX remains immune to disposeRunContext so detached toJS stays open
    // Exercises live TS ALambda reverse-membrane export.
    const prev = process.env.ARRIVAL_ENGINE;
    process.env.ARRIVAL_ENGINE = "ts";
    try {
      await disposeRunContext(CONSTANT_CTX);
      const { values } = await execState(`(lambda (x) (+ x 1))`);
      const lam = values.at(-1) as ALambda;
      const detachedFn = toJS(lam) as (x: number) => Promise<number>;
      expect(await detachedFn(41)).toBe(42);
    } finally {
      if (prev === undefined) delete process.env.ARRIVAL_ENGINE;
      else process.env.ARRIVAL_ENGINE = prev;
    }
  });
});
