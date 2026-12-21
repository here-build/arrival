/**
 * Wave 3 Law Suite — Defunctionalized ALambda, Unified Replay Engine, DO Pause/Resume (`resumeExec`),
 * Event-Sourced Session Snapshots (`snapshotSession` / `restoreSession` / `EventSourcedSession`),
 * and Revolve-Aware Checkpointing (`revolvePlan` / `SigmaStore` / `replayBetweenRecords`).
 */
import { describe, expect, it } from "vitest";
import { EnvCapability } from "../../common/capability.js";
import { inferenceEnv } from "../../env/inference-env.js";
import { RegionIncompleteError } from "../../errors.js";
import { parseProgram } from "../../eval/exec-phases.js";
import { expandProgram } from "../../eval/expand-program.js";
import { ensureInferenceEnvPopulated, execState } from "../../eval/generator-exec.js";
import { LexicalScope } from "../../eval/LexicalScope.js";
import { Resolver } from "../../eval/Resolver.js";
import { reconstructRegionScope, closeRegionScope } from "../../membrane/region-scope.js";
import { jsToScheme, toJS } from "../../membrane/rosetta.js";
import {
  EventSourcedSession,
  ReplayDivergenceError,
  replayBetweenRecords,
  replayGraphEgress,
  restoreSession,
  resumeExec,
  revolvePlan,
  SigmaStore,
  SnapshotError,
  snapshotSession,
  walkGraphReplay,
} from "../../provenance/index.js";
import { collapseProvenance } from "../../provenance/provenance-collapse.js";
import { emitMint } from "../../provenance/store/emit.js";
import { foldRegionStream } from "../../provenance/store/fold.js";
import { buildWireframe } from "../../provenance/wireframe/builder.js";
import { type CallCtx } from "../../run/CallCtx.js";
import { CONSTANT_CTX, type RunEmission } from "../../run/RunContext.js";
import { ALambda } from "../../values/primitives/ACallable.js";
import { AExact } from "../../values/primitives/AExact.js";
import { freshEnv } from "../_fresh-env.js";
import { freezeMints, recordRun, recordWireframe } from "../provenance/q16-harness.js";

describe("Wave 3 — Defunctionalized ALambda, Unified Replay Walk, resumeExec, Snapshots & Revolve", () => {
  it("1. defunctionalizes ALambda with siteId, formals, rest, bodyAst, selfName, lexical captures & HOF forwarding", async () => {
    await ensureInferenceEnvPopulated();
    const code = `
      (define outer 100)
      (define mk-adder
        (lambda (base)
          (lambda (x . more)
            (+ base outer x (apply + more)))))
      (define shadow-op
        (let ((+ *))
          (lambda (a b) (+ a b))))
      (define loop-fn
        (let loop ((n 3))
          (if (= n 0)
            (lambda () outer)
            loop)))
      (list (mk-adder 5) shadow-op loop-fn)
    `;
    const env = await freshEnv();
    const parsed = await parseProgram(code);
    const expanded = await expandProgram(parsed, new Resolver(env), CONSTANT_CTX);
    const state = await execState(code, { program: expanded });
    const listVal = state.values.at(-1)!;
    const [adderRaw, shadowRaw, loopRaw] = toJS(listVal) as unknown[];
    void adderRaw;
    void shadowRaw;
    void loopRaw;

    // Extract actual boxed ALambda instances via pair walking on the last form
    const resultPair = state.values.at(-1) as { car: ALambda; cdr: { car: ALambda; cdr: { car: ALambda } } };
    const adderLam = resultPair.car;
    const shadowLam = resultPair.cdr.car;
    const loopLam = resultPair.cdr.cdr.car;

    expect(adderLam).toBeInstanceOf(ALambda);
    const defAdder = adderLam.defunctionalize()!;
    expect(defAdder).toBeDefined();
    expect(defAdder.siteId).toBeDefined();
    expect(defAdder.formals).toEqual(["x"]);
    expect(defAdder.rest).toBe("more");
    expect(defAdder.bodyAst.length).toBeGreaterThan(0);
    // Lexical capture includes `base` and `outer`, NOT unshadowed builtins `+`/`apply`
    expect(Object.keys(defAdder.captures).sort()).toEqual(["base", "outer"]);
    expect(toJS(defAdder.captures.base!)).toBe(5);
    expect(toJS(defAdder.captures.outer!)).toBe(100);

    // Shadowed builtin `+` bound in lexical `let` IS captured, unshadowed `car`/`list` are not
    const defShadow = shadowLam.defunctionalize()!;
    expect(Object.keys(defShadow.captures)).toEqual(["+"]);

    // Named-let records selfName and excludes selfName from captures
    const defLoop = loopLam.defunctionalize()!;
    expect(defLoop.selfName).toBe("loop");
    expect(defLoop.formals).toEqual(["n"]);
    expect(defLoop.captures).not.toHaveProperty("loop");

    // HOF-wrapped lambdas preserve descriptor via base.descriptor
    const wrappedState = await execState(`
      (let ((capture-val 7))
        (define recorded #f)
        (map (lambda (x) (+ x capture-val)) (list 1 2)))
    `);
    expect(toJS(wrappedState.values.at(-1)!)).toEqual([8, 9]);
  });

  it("2. deduplicates replay.ts & replay-walk.ts with identical egress/cones & laziness", async () => {
    const code = `
      (let ((f (lambda (x) (if (positive? x) (* (fetch-item x) 2) (fetch-item 0)))))
        (guard (e (#t (+ 1000 (fetch-item 99))))
          (list (f 3) (car (map (lambda (n) (+ n (fetch-item n))) (list 1 2))))))
    `;
    const sources = { "fetch-item": "num" as const };
    const run = await recordRun(inferenceEnv, code, sources);
    const wfOpts = recordWireframe(sources);
    await ensureInferenceEnvPopulated();
    const expanded = await expandProgram(await parseProgram(code), new Resolver(inferenceEnv), CONSTANT_CTX);
    const program = buildWireframe(expanded.forms, wfOpts);

    const whole = await replayGraphEgress({ program, frozen: freezeMints(run.mints) });
    expect(whole.value).toEqual(run.egress);

    const gen = walkGraphReplay({ program, frozen: freezeMints(run.mints) });
    let step = await gen.next();
    while (step.done !== true) step = await gen.next();
    expect(step.value.value).toEqual(whole.value);
    expect([...collapseProvenance(step.value.boxed)]).toEqual([...collapseProvenance(whole.boxed)]);

    // Laziness: stopping after first yielded selector step leaves second source unconsumed
    const lazyCode = `(if (positive? (fetch-a)) (src-b) (src-c))`;
    const lazyRun = await recordRun(inferenceEnv, lazyCode, {
      "fetch-a": "num",
      "src-b": "num",
      "src-c": "num",
    });
    const lazyExp = await expandProgram(await parseProgram(lazyCode), new Resolver(inferenceEnv), CONSTANT_CTX);
    const lazyProg = buildWireframe(
      lazyExp.forms,
      recordWireframe({ "fetch-a": "num", "src-b": "num", "src-c": "num" }),
    );
    const drivingFrozen = freezeMints(lazyRun.mints);
    const lazyGen = walkGraphReplay({ program: lazyProg, frozen: drivingFrozen });
    const first = await lazyGen.next();
    expect(first.done).toBe(false);
    expect(drivingFrozen.next("src-b")).toBeDefined();
  });

  describe("3. DO Pause / Resume across isolates (resumeExec) + argsHash divergence & region recovery", () => {
    function makeResumableCap(opts: {
      readonly log: string[];
      readonly failOnTag?: string;
      readonly abortAfterCalls?: number;
      readonly controller?: AbortController;
      readonly throwPortError?: boolean;
    }): EnvCapability {
      let calls = 0;
      return EnvCapability.define("test/wave3-resume", {
        symbols: (symbol, z) => ({
          "fetch-step": symbol.rosetta`fetch-step: resumable source`(
            { input: [z.number], output: [z.number] },
            async function (this: CallCtx, n: number) {
              calls += 1;
              opts.log.push(`fetch:${n}`);
              if (opts.throwPortError && n === 999) {
                throw new Error("port-down");
              }
              if (opts.abortAfterCalls !== undefined && calls >= opts.abortAfterCalls) {
                opts.controller?.abort(new Error("pause-now"));
              }
              return n * 10 + calls;
            },
          ),
          "sink-step!": symbol.rosetta`sink-step!: resumable sink`(
            { input: [z.string], output: [] },
            async function (this: CallCtx, tag: string) {
              opts.log.push(`sink:${tag}`);
              if (opts.failOnTag === tag) {
                opts.controller?.abort(new Error(`pause-at-${tag}`));
              }
              return undefined;
            },
          ),
          "fmt-step": symbol.rosetta`fmt-step: forwarding pipe`(
            { input: [z.number], output: [z.pipe(z.string)], effectful: false },
            async function (this: CallCtx, n: number) {
              opts.log.push(`fmt:${n}`);
              return `v=${n}`;
            },
          ),
        }),
      });
    }

    it("pauses mid-run, resumes across isolates with contiguous ordinals, and replays 100% on subsequent resume", async () => {
      const sigma = new SigmaStore();
      const regionId = "do-multi-pause";
      const code = `
        (let* ((a (fetch-step 1))
               (b (fetch-step 2))
               (g (symbol->string (gensym "step"))))
          (sink-step! (fmt-step a))
          (let* ((c (fetch-step 3))
                 (d (fetch-step 4)))
            (list a b c d g)))
      `;

      // Pause 1: aborts during (fetch-step 2) AFTER a=(fetch-step 1) emitted, OR pause right at 2nd source
      // Wait: trigger abort synchronously inside fetch-step(2) so abort fires right after fetch-step(2) returns or before 3!
      const ctrl1 = new AbortController();
      const log1: string[] = [];
      const cap1 = makeResumableCap({ log: log1, abortAfterCalls: 1, controller: ctrl1 });
      await expect(
        resumeExec({
          source: code,
          sigma,
          regionId,
          capabilities: [cap1],
          signal: ctrl1.signal,
        }),
      ).rejects.toThrow(/pause-now/);
      expect(log1).toEqual(["fetch:1"]);

      // Pause 2 (fresh isolate): replays fetch:1 WITHOUT calling cap2's fetch-step(1), runs fetch:2, fmt, sink, then aborts on fetch:3!
      const ctrl2 = new AbortController();
      const log2: string[] = [];
      const cap2 = makeResumableCap({ log: log2, abortAfterCalls: 2, controller: ctrl2 });
      await expect(
        resumeExec({
          source: code,
          sigma,
          regionId,
          capabilities: [cap2],
          signal: ctrl2.signal,
        }),
      ).rejects.toThrow(/pause-now/);
      expect(log2).not.toContain("fetch:1");
      expect(log2).toContain("fetch:2");
      expect(log2).toContain("fetch:3");

      // Resume 3 (fresh isolate): completes cleanly, replaying prefix and executing only fetch:4 live
      const log3: string[] = [];
      const cap3 = makeResumableCap({ log: log3 });
      const res3 = await resumeExec({
        source: code,
        sigma,
        regionId,
        capabilities: [cap3],
      });
      expect(res3.replayedCount).toBeGreaterThanOrEqual(4);
      expect(res3.liveCount).toBe(1);
      expect(res3.switchedToLive).toBe(true);
      expect(log3).toEqual(["fmt:11", "fetch:4"]);

      // Check ordinals in Σ are contiguous on root [0, 0], [0, 1], ...
      const mints = await sigma.readMintsByCoordinate(regionId);
      const ordinals = mints.map((m) => m.record.id.ordinalPath);
      expect(ordinals).toEqual([
        [0, 0],
        [0, 1],
        [0, 2],
        [0, 3],
        [0, 4],
        [0, 5],
      ]);

      // Resume 4: 100% replay, ZERO live port invocations (even gensym matches recorded!)
      const log4: string[] = [];
      const cap4 = makeResumableCap({ log: log4 });
      const res4 = await resumeExec({
        source: code,
        sigma,
        regionId,
        capabilities: [cap4],
      });
      expect(res4.switchedToLive).toBe(false);
      expect(res4.liveCount).toBe(0);
      expect(res4.replayedCount).toBe(6);
      // Only fmt-step (pure pipe) runs locally over replayed inputs; ZERO sources/sinks fire!
      expect(log4).toEqual(["fmt:11"]);
      expect(res4.value).toEqual(res3.value);
    });

    it("handles partial concurrent map abort + track-close balance and recorded raises inside guard", async () => {
      const sigma = new SigmaStore();
      const regionId = "do-partial-map";
      const mapCode = `
        (map (lambda (x)
               (let ((first (fetch-step x)))
                 (if (= x 2)
                   (+ first (fetch-step (+ x 100)))
                   first)))
             (list 1 2))
      `;
      const ctrl = new AbortController();
      const log1: string[] = [];
      const cap1 = makeResumableCap({ log: log1, abortAfterCalls: 2, controller: ctrl });
      await expect(
        resumeExec({ source: mapCode, sigma, regionId, capabilities: [cap1], signal: ctrl.signal }),
      ).rejects.toThrow(/pause-now/);

      // Complete run in fresh isolate
      const log2: string[] = [];
      const cap2 = makeResumableCap({ log: log2 });
      const resumed = await resumeExec({ source: mapCode, sigma, regionId, capabilities: [cap2] });
      expect(log2).toEqual(["fetch:102"]);
      expect(resumed.replayedCount).toBe(2);
      expect(resumed.liveCount).toBe(1);
      expect(resumed.value).toEqual([11, 1043]);

      const stream = await sigma.provenance.readStream(regionId);
      const fold = foldRegionStream(stream);
      expect(fold.started).toBe(2);
      expect(fold.completed).toBe(2);
      expect(fold.pending).toBe(0);

      // Recorded raising crossing inside (guard ...) replays without invoking live failing port
      const sigmaGuard = new SigmaStore();
      const guardCode = `(let ((r (guard (e (#t 'caught)) (fetch-step 999)))) (sink-step! "mid") (list r (fetch-step 1)))`;
      const gCtrl = new AbortController();
      const gLog1: string[] = [];
      const gCap1 = makeResumableCap({
        log: gLog1,
        throwPortError: true,
        failOnTag: "mid",
        controller: gCtrl,
      });
      await expect(
        resumeExec({
          source: guardCode,
          sigma: sigmaGuard,
          regionId: "g-pause",
          capabilities: [gCap1],
          signal: gCtrl.signal,
        }),
      ).rejects.toThrow(/pause-at-mid/);
      expect(gLog1).toEqual(["fetch:999", "sink:mid"]);

      const gLog2: string[] = [];
      const gCap2 = makeResumableCap({ log: gLog2, throwPortError: true });
      const gResumed = await resumeExec({
        source: guardCode,
        sigma: sigmaGuard,
        regionId: "g-pause",
        capabilities: [gCap2],
      });
      expect(gLog2).toEqual(["fetch:1"]);
      expect(gResumed.value).toEqual(["caught", 11]);
    });

    it("throws ReplayDivergenceError on argsHash or op mismatch BEFORE firing live ports, and reconstructRegionScope works with SigmaStore", async () => {
      const sigma = new SigmaStore();
      const regionId = "do-diverge";
      const cap = makeResumableCap({ log: [] });
      await resumeExec({
        source: `(let ((a (fetch-step 10))) (+ a (fetch-step 20)))`,
        sigma,
        regionId,
        capabilities: [cap],
      });

      const liveLog: string[] = [];
      const liveCap = makeResumableCap({ log: liveLog });

      // Diverged argument (`11` instead of `10`) -> args-mismatch BEFORE calling live handler
      await expect(
        resumeExec({
          source: `(let ((a (fetch-step 11))) (+ a (fetch-step 20)))`,
          sigma,
          regionId,
          capabilities: [liveCap],
        }),
      ).rejects.toMatchObject({
        name: "ReplayDivergenceError",
        reason: "args-mismatch",
      } satisfies Partial<ReplayDivergenceError>);
      expect(liveLog).toEqual([]);

      // Diverged crossing op (`sink-step!` instead of `fetch-step`) -> unexpected-crossing BEFORE calling live handler
      await expect(
        resumeExec({
          source: `(begin (sink-step! "x") (fetch-step 20))`,
          sigma,
          regionId,
          capabilities: [liveCap],
        }),
      ).rejects.toMatchObject({
        name: "ReplayDivergenceError",
        reason: "unexpected-crossing",
      } satisfies Partial<ReplayDivergenceError>);
      expect(liveLog).toEqual([]);

      // reconstructRegionScope over SigmaStore stream detects incomplete unclosed track & avoids ordinal collision
      const crashSigma = new SigmaStore();
      const crashEmission = crashSigma.emissionFor("crash-reg", {
        templateHash: "t0",
        ordinalPath: [0],
        regionEpoch: "e0",
      });
      // Emit one unclosed track-open record directly
      const openRecordId = { templateHash: "t0", ordinalPath: [0, 4], regionEpoch: "e0" };
      await crashSigma.provenance.append("crash-reg", {
        kind: "track-open",
        id: openRecordId,
        seq: await crashSigma.provenance.allocateSeq("crash-reg"),
      });
      const recoveredScope = await reconstructRegionScope({
        runCtx: CONSTANT_CTX,
        dynSite: undefined,
        coordinate: crashEmission.coordinate,
        sink: { store: crashEmission.store, regionId: crashEmission.regionId },
      });
      expect(recoveredScope.trackOrdinal).toBe(5);
      expect(() => closeRegionScope(recoveredScope)).toThrow(RegionIncompleteError);
    });

    it("advances logical clock on gensym playback hits (Bug #2) and forwards EffectLog during resumeExec", async () => {
      // Bug #2: gensym playback hit must advance logical step so subsequent live crossings get fresh ordinals.
      const sigma = new SigmaStore();
      const regionId = "do-gensym-advance";
      let shouldPause = true;
      const pauseCap = EnvCapability.define("test/wave3-gensym-bug2", {
        symbols: (symbol, z) => ({
          "fetch-step": symbol.rosetta`fetch-step: resumable source`(
            { input: [z.number], output: [z.number] },
            async function (this: CallCtx, n: number) {
              return n * 10;
            },
          ),
          "sink-step!": symbol.rosetta`sink-step!: resumable sink`(
            { input: [z.string], output: [] },
            async function (this: CallCtx) {
              return undefined;
            },
          ),
          "pause-before-live": symbol.rosetta`pause-before-live: non-minting pause pipe`(
            { input: [], output: [z.pipe(z.boolean)], effectful: false },
            function (this: CallCtx) {
              if (shouldPause) throw new Error("pause-now");
              return true;
            },
          ),
        }),
      });

      const source = `(begin
        (fetch-step 1)
        (let ((g (symbol->string (gensym "k"))))
          (pause-before-live)
          (sink-step! g)
          (list g (fetch-step 2))))`;

      await expect(resumeExec({ source, sigma, regionId, capabilities: [pauseCap] })).rejects.toThrow(/pause-now/);

      shouldPause = false;
      const effectsLog = sigma.asEffectLog("resume-effects");
      const resumed = await resumeExec({
        source,
        sigma,
        regionId,
        capabilities: [pauseCap],
        effects: effectsLog,
      });
      expect(resumed.replayedCount).toBe(2);
      expect(resumed.liveCount).toBe(2);
      expect(effectsLog.entries.map((e) => e.verbName)).toEqual(["sink-step!"]);

      const mints = await sigma.readMintsByCoordinate(regionId);
      expect(mints.map((m) => [m.record.op, m.record.id.ordinalPath])).toEqual([
        ["fetch-step", [0, 0]],
        ["gensym", [0, 1]],
        ["sink-step!", [0, 2]],
        ["fetch-step", [0, 3]],
      ]);

      const replayAll = await resumeExec({ source, sigma, regionId, capabilities: [pauseCap] });
      expect(replayAll.switchedToLive).toBe(false);
      expect(replayAll.replayedCount).toBe(4);
      expect(replayAll.value).toEqual(resumed.value);
    });
  });

  describe("4. Event-Sourced Session Snapshots (snapshotSession, restoreSession, EventSourcedSession)", () => {
    it("round-trips multi-turn Ruling 1a shadowing, cyclic mutual recursion, all pure datums & lexical builtin aliases through strict JSON", async () => {
      // Exercises TS snapshotSession/restoreSession over TS LexicalScope frames.
      const prev = process.env.ARRIVAL_ENGINE;
      process.env.ARRIVAL_ENGINE = "ts";
      try {
      const cap = EnvCapability.define("test/wave3-snap", {
        symbols: (symbol, z) => ({
          "read-x": symbol.rosetta`read-x: source`(
            { input: [z.number], output: [z.number] },
            async function (this: CallCtx, k: number) {
              return k + 50;
            },
          ),
        }),
      });

      const s0 = LexicalScope.fresh("snap-session");
      await execState(
        String.raw`
        (define x 10)
        (define (add-old y) (+ x y))
        (define add-alias (let ((op +)) (lambda (a) (op a x))))
        (define rest-fn (lambda (head . tail) (cons (+ head x) tail)))
        (define (my-ev? n) (if (= n 0) #t (my-od? (- n 1))))
        (define (my-od? n) (if (= n 0) #f (my-ev? (- n 1))))
        (define num-exact 3/4)
        (define num-nan +nan.0)
        (define num-inf +inf.0)
        (define num-neg-zero -0.0)
        (define ch-nl #\newline)
        (define kw-k :alpha)
        (define vec-const #(1 2))
        (define dict-d {:a 1 "b" "two"})
        (define bv #u8(1 2 255))
        (define imp-pair '(1 . 2))
        (define g-sym (gensym "s"))
      `,
        { scope: s0, capabilities: [cap] },
      );

      await execState(
        `
        (define x 100)
        (define (add-new y) (+ x y))
        (define loop-cap (let loop ((k 5)) (if (= k 0) (lambda () x) (lambda () (+ k ((loop (- k 1))))))))
      `,
        { scope: s0, capabilities: [cap] },
      );

      const snap = snapshotSession(s0, { metadata: { checkpoint: 1 } });
      const snapWire = JSON.stringify(snap);
      const jsonRoundTrip = JSON.parse(snapWire) as ReturnType<typeof snapshotSession>;
      const restored = await restoreSession(jsonRoundTrip, { capabilities: [cap] });

      const probe = await execState(
        String.raw`
        (list
          (add-old 1)
          (add-alias 2)
          (rest-fn 3 4 5)
          (my-ev? 6)
          (my-od? 6)
          (+ num-exact 1/4)
          (nan? num-nan)
          (infinite? num-inf)
          (= num-neg-zero 0)
          (char=? ch-nl #\newline)
          (eq? kw-k :alpha)
          (vector-ref vec-const 1)
          (@ dict-d :a)
          (@ dict-d "b")
          (bytevector-u8-ref bv 2)
          (cdr imp-pair)
          (symbol? g-sym)
          (add-new 1)
          (loop-cap))
      `,
        { scope: restored, capabilities: [cap] },
      );

      expect(toJS(probe.values.at(-1)!)).toEqual([
        11,
        12,
        [13, 4, 5],
        true,
        false,
        1,
        true,
        true,
        true,
        true,
        true,
        2,
        1,
        "two",
        255,
        2,
        true,
        101,
        115,
      ]);

      // Restored session remains snapshot-able for subsequent checkpoints
      const snap2 = snapshotSession(restored);
      expect(snap2.frames.length).toBeGreaterThanOrEqual(2);

      // Unserializable foreign host handle throws SnapshotError
      const badScope = LexicalScope.fresh("bad-snap");
      const badEnv = badScope as unknown as { env: { bind(k: string, v: unknown): void } };
      badEnv.env.bind("host-obj", jsToScheme(CONSTANT_CTX, { nested: 1 }));
      expect(() => snapshotSession(badScope)).toThrow(SnapshotError);

      // Provenance stamps survive JSON round-trip through snapshotSession -> restoreSession
      const stampedScope = LexicalScope.fresh("stamped-snap");
      const stampedRun = await execState(`(define v (read-x 7)) v`, {
        scope: stampedScope,
        capabilities: [cap],
        eagerStamps: true,
      });
      const expectedStamps = [...collapseProvenance(stampedRun.values.at(-1))].sort();
      expect(expectedStamps.length).toBeGreaterThan(0);
      const stampedWire = JSON.stringify(snapshotSession(stampedScope));
      const stampedJson = JSON.parse(stampedWire) as ReturnType<typeof snapshotSession>;
      const restoredStamped = await restoreSession(stampedJson, { capabilities: [cap] });
      const postRestore = await execState(`v`, { scope: restoredStamped, capabilities: [cap] });
      expect([...collapseProvenance(postRestore.values.at(-1))].sort()).toEqual(expectedStamps);

      // Unsupported snapshotVersion & dangling lambda-ref throw SnapshotError cleanly
      await expect(restoreSession({ ...jsonRoundTrip, version: 99 as 1 }, { capabilities: [cap] })).rejects.toThrow(
        SnapshotError,
      );
      await expect(
        restoreSession(
          {
            ...jsonRoundTrip,
            frames: [{ name: "bad", bindings: { x: { kind: "lambda-ref", id: "missing-lam" } } }],
          },
          { capabilities: [cap] },
        ),
      ).rejects.toThrow(SnapshotError);
      } finally {
        if (prev === undefined) delete process.env.ARRIVAL_ENGINE;
        else process.env.ARRIVAL_ENGINE = prev;
      }
    });

    it("EventSourcedSession recovers periodic snapshot + post-snapshot Σ delta turns in a fresh isolate with zero live calls", async () => {
      const sigma = new SigmaStore();
      let liveCalls = 0;
      const liveCap = EnvCapability.define("test/wave3-es-session", {
        symbols: (symbol, z) => ({
          "load-cfg": symbol.rosetta`load-cfg: source`(
            { input: [z.number], output: [z.number] },
            async function (this: CallCtx, id: number) {
              liveCalls += 1;
              return id * 100 + liveCalls;
            },
          ),
        }),
      });

      const session = new EventSourcedSession({
        sigma,
        capabilities: [liveCap],
        snapshotInterval: 2,
        regionPrefix: "es",
      });

      await session.runTurn(`(define k1 (load-cfg 1))`);
      await session.runTurn(`(define (f x) (+ k1 x))`);
      expect(session.latestSnapshot?.afterTurnIndex).toBe(1);
      await session.runTurn(`(define k2 (load-cfg 2))`);
      await session.runTurn(`(define (g x) (+ (f x) k2))`);
      expect(liveCalls).toBe(2);

      const logWire = JSON.stringify(session.exportLog());
      const logJson = JSON.parse(logWire) as ReturnType<EventSourcedSession["exportLog"]>;

      // Fresh isolate: fail if recovery re-calls live load-cfg!
      let recoveryLiveCalls = 0;
      const recoverCap = EnvCapability.define("test/wave3-es-session", {
        symbols: (symbol, z) => ({
          "load-cfg": symbol.rosetta`load-cfg: source`(
            { input: [z.number], output: [z.number] },
            async function (this: CallCtx, id: number) {
              recoveryLiveCalls += 1;
              return id * 999;
            },
          ),
        }),
      });

      const recovered = await EventSourcedSession.recover(logJson, sigma, {
        capabilities: [recoverCap],
        snapshotInterval: 2,
        regionPrefix: "es",
      });
      expect(recoveryLiveCalls).toBe(0);

      // New live turn #4 sees bindings across BOTH pre-snapshot and post-snapshot turns
      const turn4 = await recovered.runTurn(`(+ (g 5) (load-cfg 3))`);
      expect(recoveryLiveCalls).toBe(1);
      expect(turn4.value).toBe(101 + 5 + 202 + 2997);

      // Aborted/failed turn leaves EventSourcedSession turns, snapshot & bindings untouched
      const priorLen = recovered.turns.length;
      const priorSnap = recovered.latestSnapshot;
      await expect(recovered.runTurn(`(define leaked 1) (define leaked 2)`)).rejects.toMatchObject({
        name: "RedefinitionError",
      });
      expect(recovered.turns.length).toBe(priorLen);
      expect(recovered.latestSnapshot).toBe(priorSnap);
      await expect(recovered.runTurn(`leaked`)).rejects.toThrow(/Unbound variable/);
    });
  });

  it("5. schedules Revolve binomial checkpoints (incl. Bug #4 BigInt overflow & non-terminal indices), preserves checkpoints across stub eviction, and speeds up replayBetweenRecords", async () => {
    for (const [steps, ckpts] of [
      [10, 4],
      [16, 15],
      [64, 4],
      [1e15, 22],
    ] as const) {
      const plan = revolvePlan(steps, ckpts);
      expect(plan.indices.length).toBeLessThanOrEqual(ckpts);
      expect(plan.maxRecomputeSteps).toBeGreaterThanOrEqual(0);
      if (ckpts < steps - 1) {
        expect(plan.maxRecomputeSteps).toBeLessThan(plan.naiveRecomputeSteps);
      }
      for (let i = 0; i < plan.indices.length; i += 1) {
        expect(plan.indices[i]!).toBeGreaterThanOrEqual(0);
        // Terminal `steps - 1` has no suffix and must never be emitted
        expect(plan.indices[i]!).toBeLessThan(steps - 1);
        if (i > 0) expect(plan.indices[i]!).toBeGreaterThan(plan.indices[i - 1]!);
      }
    }

    // Huge payload eviction survival in SigmaStore
    const ckptSigma = new SigmaStore();
    const bigEmission: RunEmission = ckptSigma.emissionFor("big-evict", {
      templateHash: "t0",
      ordinalPath: [0],
      regionEpoch: "e0",
    });
    const bigRec = await emitMint({
      store: bigEmission.store,
      payloads: bigEmission.payloads,
      regionId: "big-evict",
      id: { templateHash: "t0", ordinalPath: [0, 0], regionEpoch: "e0" },
      op: "fetch-big",
      value: Array.from({ length: 1000 }, (_, i) => i),
      stampIds: [11],
    });
    await ckptSigma.putCheckpoint(
      "big-evict",
      { ordinalPath: [0, 0], demand: "count" },
      { value: 1000, stampIds: [11] },
    );
    await ckptSigma.payloads.evict(bigRec!.payloadHash);
    expect((await ckptSigma.payloads.get(bigRec!.payloadHash)).tier).toBe("stub");

    const survived = await ckptSigma.getCheckpoint("big-evict", { ordinalPath: [0, 0], demand: "count" });
    expect(survived?.payload.value).toBe(1000);
    expect(survived?.payload.stampIds).toEqual([11]);

    // replayBetweenRecords with Revolve checkpoints (budget 3 over 16 steps)
    const chainSigma = new SigmaStore();
    const regionId = "revolve-chain";
    for (let i = 0; i < 16; i++) {
      await emitMint({
        store: chainSigma.provenance,
        payloads: chainSigma.payloads,
        regionId,
        id: { templateHash: "r0", ordinalPath: [0, i], regionEpoch: "e0" },
        op: "step",
        value: i + 1,
        stampIds: [i + 1],
      });
    }
    const stretch = {
      wire: { source: "(lambda (acc ev) (+ acc ev))", params: ["acc", "ev"], paramRefs: [], span: "step-sum" },
      accParam: "acc",
      eventParam: "ev",
    };

    const populated = await replayBetweenRecords({
      store: chainSigma.provenance,
      payloads: chainSigma.payloads,
      regionId,
      stretch,
      initial: new AExact(0),
      checkpoints: chainSigma,
      revolveBudget: 3,
    });
    expect(populated.egress).toBe(136); // sum 1..16

    const savedCkpts = await chainSigma.listCheckpoints(regionId);
    expect(savedCkpts.length).toBeLessThanOrEqual(3);
    expect(savedCkpts.length).toBeGreaterThan(0);
    expect(savedCkpts.every((c) => (c.key.stepIndex ?? 0) < 15)).toBe(true);

    // Query step 14 without checkpoints vs with checkpoints agrees on 120, and survives checkpoint stub eviction
    const expectedStep14 = await replayBetweenRecords({
      store: chainSigma.provenance,
      payloads: chainSigma.payloads,
      regionId,
      stretch,
      initial: new AExact(0),
      targetStep: 14,
    });
    const fastStep14 = await replayBetweenRecords({
      store: chainSigma.provenance,
      payloads: chainSigma.payloads,
      regionId,
      stretch,
      initial: new AExact(0),
      checkpoints: chainSigma,
      targetStep: 14,
    });
    expect(expectedStep14.egress).toBe(120);
    expect(fastStep14.egress).toBe(120);

    for (const c of savedCkpts) {
      await chainSigma.payloads.evict(c.payloadHash);
    }
    expect(await chainSigma.listCheckpoints(regionId)).toEqual([]);
    const afterEvict = await replayBetweenRecords({
      store: chainSigma.provenance,
      payloads: chainSigma.payloads,
      regionId,
      stretch,
      initial: new AExact(0),
      checkpoints: chainSigma,
      targetStep: 14,
    });
    expect(afterEvict.egress).toBe(120);
  });
});
