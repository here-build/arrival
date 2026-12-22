/**
 * sigma-progress — trace-free `(Plan, SigmaStore)` live/post-run progress projector.
 *
 * Replaces `ExecutionCapture` (`EvalTrace` subclass) and `ProgressProjector` in production UI
 * (`ExecutionGraph`): subscribes to `RunEmission.onCrossing` lifecycle events for live O(Δ) MobX
 * reactivity, and hydrates post-run directly from `SigmaStore.readMintsByCoordinate` (`syncFromSigma`)
 * with zero per-reduction `EvalTrace` allocations.
 */
import {
  type ClosureSite,
  type CrossingLifecycleEvent,
  type OrdinalPath,
  type RecordCoordinate,
  type RecordId,
  type RegionId,
  type RunEmission,
  type SigmaMintEntry,
  type SigmaStore,
} from "@here.build/arrival/provenance";
import { stripBranchTrackSegmentsWasm } from "@here.build/arrival/wasm-host";
import { action, observable } from "mobx";

import type { CapturedOperand } from "./capture.js";
import type { FrameKind, Plan, PlanFrame, PlanKey, PlanStep } from "./plan.js";
import {
  foldStates,
  type BodyLike,
  type FrameInstanceLike,
  type InstanceLike,
  type LiveState,
  type ProgressCounters,
  type ProgressLike,
  type RunOutcome,
  type StepInstanceLike,
  type StepValues,
} from "./progress.js";

export interface SigmaCrossingRecord {
  readonly id: RecordId;
  readonly seq: number;
  readonly op: string;
  readonly site?: string;
  readonly siteId?: string;
  readonly rootSite?: string;
  readonly state: "running" | "resolved" | "rejected";
  readonly args?: readonly unknown[];
  readonly hasOutput: boolean;
  readonly output?: unknown;
  readonly error?: unknown;
  readonly cached?: boolean;
  readonly handled?: boolean;
}

function recordKeyOf(id: RecordId, op: string): string {
  return `${id.ordinalPath.join(".")}\0${op}`;
}

export interface SigmaCaptureOptions {
  readonly rootCoord?: OrdinalPath;
  readonly symbols?: Iterable<string>;
}

/**
 * MobX-reactive crossing capture backed by `SigmaStore`.
 * Bridges live `RunEmission.onCrossing` lifecycle transitions with durable `syncFromSigma` hydration.
 */
export class SigmaExecutionCapture {
  readonly sigma: SigmaStore;
  readonly regionId: RegionId;
  readonly rootCoord: OrdinalPath;
  readonly symbols: ReadonlySet<string>;
  readonly #revision = observable.box(0);
  readonly #records = new Map<string, SigmaCrossingRecord>();
  #seqCounter = 0;

  constructor(sigma: SigmaStore, regionId: RegionId, opts: SigmaCaptureOptions = {}) {
    this.sigma = sigma;
    this.regionId = regionId;
    this.rootCoord = opts.rootCoord ?? [0];
    this.symbols = new Set(opts.symbols);
  }

  // Coarse revision signal avoids deep MobX proxying across record payloads while waking observers on transitions/sync.
  get revision(): number {
    return this.#revision.get();
  }

  emission(coordinate: RecordCoordinate, closureSites?: ReadonlyMap<object, ClosureSite>): RunEmission {
    return this.sigma.emissionFor(this.regionId, coordinate, {
      ...(closureSites === undefined ? {} : { closureSites }),
      onCrossing: this.#onCrossing,
    });
  }

  readonly #onCrossing = action((event: CrossingLifecycleEvent): void => {
    const key = recordKeyOf(event.id, event.op);
    const existing = this.#records.get(key);
    const seq = existing?.seq ?? ++this.#seqCounter;
    switch (event.phase) {
      case "start":
        this.#records.set(key, {
          id: event.id,
          seq,
          op: event.op,
          ...(event.site === undefined ? {} : { site: event.site }),
          ...(event.siteId === undefined ? {} : { siteId: event.siteId }),
          ...(event.rootSite === undefined ? {} : { rootSite: event.rootSite }),
          state: "running",
          ...(event.args === undefined ? {} : { args: event.args }),
          hasOutput: false,
        });
        break;
      case "resolve":
        this.#records.set(key, {
          id: event.id,
          seq,
          op: event.op,
          ...(event.site === undefined ? {} : { site: event.site }),
          ...(event.siteId === undefined ? {} : { siteId: event.siteId }),
          ...(event.rootSite === undefined ? {} : { rootSite: event.rootSite }),
          state: "resolved",
          ...(existing?.args === undefined ? {} : { args: existing.args }),
          hasOutput: true,
          output: event.value,
          ...(event.cached === true ? { cached: true } : {}),
        });
        break;
      case "reject":
        this.#records.set(key, {
          id: event.id,
          seq,
          op: event.op,
          ...(event.site === undefined ? {} : { site: event.site }),
          ...(event.siteId === undefined ? {} : { siteId: event.siteId }),
          ...(event.rootSite === undefined ? {} : { rootSite: event.rootSite }),
          state: "rejected",
          ...(existing?.args === undefined ? {} : { args: existing.args }),
          hasOutput: false,
          error: event.error,
        });
        break;
    }
    this.#revision.set(this.#revision.get() + 1);
  });

  readonly #applySynced = action((mints: readonly SigmaMintEntry[]): void => {
    for (const { record, payload } of mints) {
      if (record.op === undefined) continue;
      const key = recordKeyOf(record.id, record.op);
      const existing = this.#records.get(key);
      if (record.seq > this.#seqCounter) this.#seqCounter = record.seq;
      const isRejected = payload.raised === true;
      const handled = isRejected && this.sigma.isRaisedHandled(this.regionId, record.id);
      this.#records.set(key, {
        id: record.id,
        seq: existing?.seq ?? record.seq,
        op: record.op,
        ...(record.site === undefined ? {} : { site: record.site }),
        ...(record.siteId === undefined ? {} : { siteId: record.siteId }),
        ...(record.rootSite === undefined ? {} : { rootSite: record.rootSite }),
        state: isRejected ? "rejected" : "resolved",
        ...(existing?.args === undefined ? {} : { args: existing.args }),
        hasOutput: !isRejected,
        ...(isRejected ? { error: payload.value } : { output: payload.value }),
        ...(existing?.cached === true ? { cached: true } : {}),
        ...(handled ? { handled: true } : {}),
      });
    }
    this.#revision.set(this.#revision.get() + 1);
  });

  /** Hydrate settled crossing records directly from durable `SigmaStore` coordinate history. */
  async syncFromSigma(rootCoord: OrdinalPath = this.rootCoord): Promise<this> {
    const mints = await this.sigma.readMintsByCoordinate(this.regionId, rootCoord);
    this.#applySynced(mints);
    return this;
  }

  /** Snapshot all observed crossing records in deterministic sequence order. */
  records(): readonly SigmaCrossingRecord[] {
    return [...this.#records.values()].toSorted((a, b) => a.seq - b.seq);
  }
}

export interface SigmaProgressOptions {
  readonly symbols?: Iterable<string>;
  readonly outcome?: RunOutcome;
  readonly signal?: AbortSignal;
}

interface MutableBody extends BodyLike {
  readonly owner: MutableFrame;
  ordinal: number;
  readonly callPath: string;
  readonly byKey: Map<PlanKey, InstanceLike[]>;
  readonly items: InstanceLike[];
  readonly unplanned: StepInstanceLike[];
  readonly tail: boolean | undefined;
}

interface MutableFrame extends FrameInstanceLike {
  readonly kind: "frame";
  readonly key: PlanKey;
  readonly plan: PlanFrame;
  readonly template: PlanFrame;
  readonly span: string;
  readonly frame: FrameKind | "root";
  readonly seq: number | undefined;
  readonly depth: number;
  readonly parent: MutableBody | null;
  ordinal: number;
  readonly bodies: MutableBody[];
  unattributed: MutableBody | undefined;
  takenArm: number | "undecided" | undefined;
}

interface IndexedPlanStep {
  readonly step: PlanStep;
  /** Enclosing frames from outermost child of `plan.root` to immediate parent frame. */
  readonly ancestors: readonly PlanFrame[];
}

interface PlanStepIndex {
  readonly bySpan: Map<string, IndexedPlanStep[]>;
  readonly byNormalizedSpan: Map<string, IndexedPlanStep[]>;
  readonly byCallbackHost: Map<string, IndexedPlanStep[]>;
  readonly byNormalizedCallbackHost: Map<string, IndexedPlanStep[]>;
  readonly byAncestorHost: Map<string, IndexedPlanStep[]>;
  readonly byNormalizedAncestorHost: Map<string, IndexedPlanStep[]>;
  readonly bySymbol: Map<string, IndexedPlanStep[]>;
}

const SPAN_WITH_SOURCE_RE = /^([^@]+)@.+:(\d+:\d+(?:#.*)?)$/;
const LINE_COL_SUFFIX_RE = /^(.+):\d+:\d+$/;
const ARG_SUFFIX_RE = /#arg\d+$/;

function stripSourcePrefix(span: string): string {
  const match = SPAN_WITH_SOURCE_RE.exec(span);
  return match ? `${match[1]}@${match[2]}` : span;
}

function stripArgSuffix(span: string): string {
  return span.replace(ARG_SUFFIX_RE, "");
}

function capDefineName(site: string): string | undefined {
  const at = site.indexOf("@");
  if (at === -1) return undefined;
  const afterAt = site.slice(at + 1);
  const hash = afterAt.lastIndexOf("#");
  if (hash === -1) return undefined;
  return LINE_COL_SUFFIX_RE.exec(afterAt.slice(hash + 1))?.[1];
}

function pushIndexed(map: Map<string, IndexedPlanStep[]>, key: string, entry: IndexedPlanStep): void {
  const list = map.get(key) ?? [];
  list.push(entry);
  map.set(key, list);
}

function indexPlanSteps(root: PlanFrame): PlanStepIndex {
  const bySpan = new Map<string, IndexedPlanStep[]>();
  const byNormalizedSpan = new Map<string, IndexedPlanStep[]>();
  const byCallbackHost = new Map<string, IndexedPlanStep[]>();
  const byNormalizedCallbackHost = new Map<string, IndexedPlanStep[]>();
  const byAncestorHost = new Map<string, IndexedPlanStep[]>();
  const byNormalizedAncestorHost = new Map<string, IndexedPlanStep[]>();
  const bySymbol = new Map<string, IndexedPlanStep[]>();
  const walk = (frame: PlanFrame, ancestors: readonly PlanFrame[]): void => {
    for (const child of frame.children) {
      if (child.kind === "step") {
        const entry: IndexedPlanStep = { step: child, ancestors };
        pushIndexed(bySpan, child.span, entry);
        pushIndexed(byNormalizedSpan, stripSourcePrefix(child.span), entry);
        if (child.via === "callback" || ARG_SUFFIX_RE.test(child.span)) {
          const hostSpan = stripArgSuffix(child.span);
          pushIndexed(byCallbackHost, `${hostSpan}\0${child.symbol}`, entry);
          pushIndexed(byNormalizedCallbackHost, `${stripSourcePrefix(hostSpan)}\0${child.symbol}`, entry);
        }
        for (const anc of ancestors) {
          pushIndexed(byAncestorHost, `${anc.span}\0${child.symbol}`, entry);
          pushIndexed(byNormalizedAncestorHost, `${stripSourcePrefix(anc.span)}\0${child.symbol}`, entry);
        }
        pushIndexed(bySymbol, child.symbol, entry);
      } else {
        walk(child, [...ancestors, child]);
      }
    }
  };
  walk(root, []);
  return {
    bySpan,
    byNormalizedSpan,
    byCallbackHost,
    byNormalizedCallbackHost,
    byAncestorHost,
    byNormalizedAncestorHost,
    bySymbol,
  };
}

function isAbortLike(error: unknown, signal: AbortSignal | undefined): boolean {
  const reason = signal?.reason;
  for (
    let e = error, depth = 0;
    e !== null && e !== undefined && depth < 4;
    e = (e as { cause?: unknown }).cause, depth++
  ) {
    if (reason !== undefined && e === reason) return true;
    if ((e as { name?: unknown }).name === "AbortError") return true;
    if (typeof e !== "object") break;
  }
  return false;
}

function stepOperandList(plan: PlanStep | undefined, args: readonly unknown[] | undefined): CapturedOperand[] {
  if (args === undefined) return [];
  if (
    plan !== undefined &&
    args.length === 1 &&
    plan.args.some((a) => a.slot.startsWith(":")) &&
    typeof args[0] === "object" &&
    args[0] !== null
  ) {
    const kwBag = args[0] as Record<string, unknown>;
    const out: CapturedOperand[] = [];
    for (const a of plan.args) {
      if (a.slot.startsWith(":")) {
        const key = a.slot.slice(1);
        out.push({ form: { kind: "symbol", __name__: a.slot }, hasValue: false });
        out.push({
          form: a.source,
          hasValue: Object.hasOwn(kwBag, key),
          ...(Object.hasOwn(kwBag, key) ? { value: kwBag[key] } : {}),
        });
      }
    }
    return out;
  }
  return args.map((val, i) => ({
    form: plan?.args[i]?.source ?? "",
    hasValue: true,
    value: val,
  }));
}

/**
 * Trace-free `ProgressLike` projector mapping `(Plan, SigmaExecutionCapture)` onto the
 * `toRenderGraph` instance tree without ever creating an `EvalTrace`.
 */
export class SigmaProgressProjector implements ProgressLike {
  readonly plan: Plan;
  readonly capture: SigmaExecutionCapture;
  outcome: RunOutcome;
  root!: MutableFrame;
  counters!: ProgressCounters;
  readonly notes: readonly string[] = [];

  readonly #signal: AbortSignal | undefined;
  readonly #designated: ReadonlySet<string>;
  readonly #stepIndex: PlanStepIndex;
  readonly #recordByStep = new WeakMap<StepInstanceLike, SigmaCrossingRecord>();

  constructor(plan: Plan, capture: SigmaExecutionCapture, options: SigmaProgressOptions = {}) {
    this.plan = plan;
    this.capture = capture;
    this.outcome = options.outcome ?? "running";
    this.#signal = options.signal;
    const symbols = new Set(options.symbols ?? capture.symbols);
    const collect = (f: PlanFrame): void => {
      for (const c of f.children) {
        if (c.symbol !== undefined) symbols.add(c.symbol);
        if (c.kind === "frame") collect(c);
      }
    };
    collect(plan.root);
    this.#designated = symbols;
    this.#stepIndex = indexPlanSteps(plan.root);
    this.update();
  }

  settle(outcome: RunOutcome): this {
    return this.update(outcome);
  }

  update(outcome?: RunOutcome): this {
    if (outcome !== undefined) this.outcome = outcome;
    this.counters = { invocations: 0, unplacedInvocations: 0, unplanned: 0, unattributed: 0, pendingAttribution: 0 };

    const rootFrame: MutableFrame = {
      kind: "frame",
      key: this.plan.root.key,
      plan: this.plan.root,
      template: this.plan.root,
      span: this.plan.root.span,
      frame: "root",
      seq: undefined,
      depth: 0,
      parent: null,
      ordinal: 0,
      bodies: [],
      unattributed: undefined,
      takenArm: undefined,
    };
    const rootBody: MutableBody = {
      owner: rootFrame,
      ordinal: 0,
      callPath: "",
      byKey: new Map(),
      items: [],
      unplanned: [],
      tail: undefined,
    };
    rootFrame.bodies.push(rootBody);
    this.root = rootFrame;

    const parTrackBodies = new WeakMap<MutableFrame, Map<string, MutableBody>>();
    const loopStepCounts = new WeakMap<MutableFrame, Map<PlanKey, number>>();
    const spanCursor = new Map<string, number>();

    const getOrCreateFrame = (parentBody: MutableBody, planFrame: PlanFrame, seq: number): MutableFrame => {
      const existing = parentBody.byKey.get(planFrame.key)?.at(-1);
      if (existing?.kind === "frame") return existing as MutableFrame;
      const frameInst: MutableFrame = {
        kind: "frame",
        key: planFrame.key,
        plan: planFrame,
        template: planFrame,
        span: planFrame.span,
        frame: planFrame.frame,
        seq,
        depth: 0,
        parent: parentBody,
        ordinal: 0,
        bodies: [],
        unattributed: undefined,
        takenArm: undefined,
      };
      const arr = parentBody.byKey.get(planFrame.key) ?? [];
      frameInst.ordinal = arr.length;
      arr.push(frameInst);
      parentBody.byKey.set(planFrame.key, arr);
      parentBody.items.push(frameInst);
      return frameInst;
    };

    const getSingleBody = (frameInst: MutableFrame): MutableBody => {
      let body = frameInst.bodies[0];
      if (body === undefined) {
        body = {
          owner: frameInst,
          ordinal: 0,
          callPath: frameInst.template.path,
          byKey: new Map(),
          items: [],
          unplanned: [],
          tail: undefined,
        };
        frameInst.bodies.push(body);
      }
      return body;
    };

    const pickIndexedStep = (candidates: readonly IndexedPlanStep[], rec: SigmaCrossingRecord): IndexedPlanStep => {
      if (candidates.length === 1) return candidates[0]!;
      if (rec.rootSite !== undefined) {
        const rootMatch = candidates.find(
          (c) => c.step.span === rec.rootSite || c.ancestors.some((a) => a.span === rec.rootSite),
        );
        if (rootMatch !== undefined) return rootMatch;
        const normRoot = stripSourcePrefix(rec.rootSite);
        const normMatch = candidates.find(
          (c) =>
            stripSourcePrefix(c.step.span) === normRoot ||
            c.ancestors.some((a) => stripSourcePrefix(a.span) === normRoot),
        );
        if (normMatch !== undefined) return normMatch;
      }
      const idx = spanCursor.get(rec.site ?? rec.op) ?? 0;
      spanCursor.set(rec.site ?? rec.op, idx + 1);
      return candidates[idx % candidates.length]!;
    };

    const findCandidates = (rec: SigmaCrossingRecord): readonly IndexedPlanStep[] | undefined => {
      if (rec.site !== undefined) {
        const exact = this.#stepIndex.bySpan.get(rec.site);
        if (exact !== undefined && exact.length > 0) return exact;

        const defineName = capDefineName(rec.site);
        if (defineName !== undefined) {
          if (rec.rootSite !== undefined) {
            const byRoot =
              this.#stepIndex.bySpan.get(rec.rootSite) ??
              this.#stepIndex.byNormalizedSpan.get(stripSourcePrefix(rec.rootSite));
            if (byRoot !== undefined && byRoot.length > 0) return byRoot;
          }
          const byDefineSymbol = this.#stepIndex.bySymbol.get(defineName);
          if (byDefineSymbol !== undefined && byDefineSymbol.length > 0) return byDefineSymbol;
        }

        const normalized = this.#stepIndex.byNormalizedSpan.get(stripSourcePrefix(rec.site));
        if (normalized !== undefined && normalized.length > 0) return normalized;

        const cbHost = this.#stepIndex.byCallbackHost.get(`${rec.site}\0${rec.op}`);
        if (cbHost !== undefined && cbHost.length > 0) return cbHost;

        const normCbHost = this.#stepIndex.byNormalizedCallbackHost.get(`${stripSourcePrefix(rec.site)}\0${rec.op}`);
        if (normCbHost !== undefined && normCbHost.length > 0) return normCbHost;

        const ancHost = this.#stepIndex.byAncestorHost.get(`${rec.site}\0${rec.op}`);
        if (ancHost !== undefined && ancHost.length > 0) return ancHost;

        const normAncHost = this.#stepIndex.byNormalizedAncestorHost.get(`${stripSourcePrefix(rec.site)}\0${rec.op}`);
        if (normAncHost !== undefined && normAncHost.length > 0) return normAncHost;
      }

      if (rec.rootSite !== undefined) {
        const byRoot =
          this.#stepIndex.bySpan.get(rec.rootSite) ??
          this.#stepIndex.byNormalizedSpan.get(stripSourcePrefix(rec.rootSite));
        if (byRoot !== undefined && byRoot.length > 0) return byRoot;

        const byRootAnc =
          this.#stepIndex.byAncestorHost.get(`${rec.rootSite}\0${rec.op}`) ??
          this.#stepIndex.byNormalizedAncestorHost.get(`${stripSourcePrefix(rec.rootSite)}\0${rec.op}`);
        if (byRootAnc !== undefined && byRootAnc.length > 0) return byRootAnc;
      }

      return undefined;
    };

    const resolveBodyFor = (
      ancestors: readonly PlanFrame[],
      targetStep: PlanStep,
      rec: SigmaCrossingRecord,
    ): MutableBody => {
      const rootCoordLen = this.capture.rootCoord.length;
      const relRaw = rec.id.ordinalPath.slice(rootCoordLen, -1);
      // Strip P18 `[forkOrd, -1, branchIdx]` 3-int segments via Rust/Wasm so `trackCursor += 2` only walks `[rootOrd, k]` closure tracks.
      const relTrack = stripBranchTrackSegmentsWasm(relRaw);
      const branchTracks: string[] = [];
      for (let j = 0; j + 2 < relRaw.length; j++) {
        if (relRaw[j + 1] === -1) {
          branchTracks.push(`b:${relRaw[j]}.${relRaw[j + 2]}`);
          j += 2;
        }
      }
      const parFrameCount = ancestors.filter((a) => a.frame === "par" || a.frame === "callback").length;
      const alignedBranchTracks =
        parFrameCount > 0 && branchTracks.length > parFrameCount
          ? branchTracks.slice(-parFrameCount)
          : branchTracks;
      let currentBody = rootBody;
      let trackCursor = 0;
      let branchCursor = 0;

      for (let i = 0; i < ancestors.length; i++) {
        const anc = ancestors[i]!;
        const frameInst = getOrCreateFrame(currentBody, anc, rec.seq);
        if (anc.frame === "branch") {
          const nextFrame = ancestors[i + 1];
          if (nextFrame !== undefined) {
            const armIdx = anc.children.indexOf(nextFrame);
            if (armIdx !== -1) frameInst.takenArm = armIdx;
          }
          currentBody = getSingleBody(frameInst);
        } else if (anc.frame === "par" || anc.frame === "callback") {
          let tracksMap = parTrackBodies.get(frameInst);
          if (tracksMap === undefined) {
            tracksMap = new Map();
            parTrackBodies.set(frameInst, tracksMap);
          }
          const trackKey =
            trackCursor + 1 < relTrack.length
              ? `${relTrack[trackCursor]}.${relTrack[trackCursor + 1]}`
              : branchCursor < alignedBranchTracks.length
                ? alignedBranchTracks[branchCursor++]!
                : `occ:${tracksMap.size}`;
          trackCursor += 2;
          let trackBody = tracksMap.get(trackKey);
          if (trackBody === undefined) {
            trackBody = {
              owner: frameInst,
              ordinal: frameInst.bodies.length,
              callPath: frameInst.template.path,
              byKey: new Map(),
              items: [],
              unplanned: [],
              tail: undefined,
            };
            frameInst.bodies.push(trackBody);
            tracksMap.set(trackKey, trackBody);
          }
          currentBody = trackBody;
        } else if (anc.frame === "loop") {
          let counts = loopStepCounts.get(frameInst);
          if (counts === undefined) {
            counts = new Map();
            loopStepCounts.set(frameInst, counts);
          }
          const iterIdx = counts.get(targetStep.key) ?? 0;
          counts.set(targetStep.key, iterIdx + 1);
          while (frameInst.bodies.length <= iterIdx) {
            frameInst.bodies.push({
              owner: frameInst,
              ordinal: frameInst.bodies.length,
              callPath: frameInst.template.path,
              byKey: new Map(),
              items: [],
              unplanned: [],
              tail: undefined,
            });
          }
          currentBody = frameInst.bodies[iterIdx]!;
        } else {
          currentBody = getSingleBody(frameInst);
        }
      }
      return currentBody;
    };

    for (const rec of this.capture.records()) {
      this.counters.invocations++;
      const candidates = findCandidates(rec);
      if (candidates !== undefined && candidates.length > 0) {
        const picked = pickIndexedStep(candidates, rec);
        const body = resolveBodyFor(picked.ancestors, picked.step, rec);
        const arr = body.byKey.get(picked.step.key) ?? [];
        const stepInst: StepInstanceLike = {
          kind: "step",
          key: picked.step.key,
          plan: picked.step,
          span: picked.step.span,
          symbol: picked.step.symbol,
          seq: rec.seq,
          unplanned: false,
          parent: body,
          ordinal: arr.length,
        };
        this.#recordByStep.set(stepInst, rec);
        arr.push(stepInst);
        body.byKey.set(picked.step.key, arr);
        body.items.push(stepInst);
      } else if (this.#designated.has(rec.op)) {
        this.counters.unplanned++;
        const stepInst: StepInstanceLike = {
          kind: "step",
          key: undefined,
          plan: undefined,
          span: rec.site ?? `${rec.op}@0:0`,
          symbol: rec.op,
          seq: rec.seq,
          unplanned: true,
          parent: rootBody,
          ordinal: rootBody.unplanned.length,
        };
        this.#recordByStep.set(stepInst, rec);
        rootBody.unplanned.push(stepInst);
        rootBody.items.push(stepInst);
      }
    }

    return this;
  }

  #effectiveRecord(rec: SigmaCrossingRecord): LiveState {
    if (rec.state === "rejected") {
      return this.outcome === "cancelled" && isAbortLike(rec.error, this.#signal) ? "cancelled" : "rejected";
    }
    if (rec.state === "running") {
      return this.outcome === "running" ? "running" : "cancelled";
    }
    return "resolved";
  }

  #allRejectedHandledInFrame(frame: FrameInstanceLike): boolean {
    for (const body of frame.bodies) {
      for (const item of body.items) {
        if (item.kind === "step") {
          const rec = this.#recordByStep.get(item);
          if (rec !== undefined && this.#effectiveRecord(rec) === "rejected" && rec.handled !== true) {
            return false;
          }
        } else if (!this.#allRejectedHandledInFrame(item)) {
          return false;
        }
      }
    }
    return true;
  }

  stateOf(x: InstanceLike | BodyLike): LiveState {
    if (!("kind" in x)) {
      const owner = x.owner;
      const isTrack = (owner.frame === "par" || owner.frame === "callback") && x.ordinal >= 0;
      const states = x.items.map((item) => this.stateOf(item));
      if (!isTrack) return foldStates(states, this.isSettled(x));
      const missing = owner.template.children.filter(
        (c) => !x.byKey.get(c.key)?.length && !(c.kind === "step" && c.via !== undefined),
      ).length;
      if (states.includes("running")) return "running";
      if (states.includes("pending") || (missing > 0 && !this.isSettled(x))) {
        return states.some((s) => s !== "pending" && s !== "skipped") ? "running" : "pending";
      }
      if (states.includes("rejected")) return "rejected";
      if (states.includes("cancelled")) return "cancelled";
      return states.length > 0 || missing > 0 ? "resolved" : "pending";
    }
    if (x.kind === "step") {
      const rec = this.#recordByStep.get(x);
      return rec === undefined ? "pending" : this.#effectiveRecord(rec);
    }
    const branch = x.frame === "arm" ? x.parent?.owner : undefined;
    if (typeof branch?.takenArm === "number" && branch.template.children[branch.takenArm] !== x.plan) {
      return "skipped";
    }
    if (x.bodies.length === 0) return this.isSettled(x) ? "resolved" : "pending";
    const folded = foldStates(
      x.bodies.map((b) => this.stateOf(b)),
      this.isSettled(x),
    );
    if (
      folded === "rejected" &&
      x.frame === "seq" &&
      (x.plan.label === "guard" || x.plan.label === "try") &&
      (this.outcome === "resolved" || this.#allRejectedHandledInFrame(x))
    ) {
      return "resolved";
    }
    return folded;
  }

  isSettled(x: BodyLike | FrameInstanceLike): boolean {
    if (!("kind" in x)) {
      const owner = x.owner;
      const next = owner.frame === "loop" && x.ordinal >= 0 ? owner.bodies[x.ordinal + 1] : undefined;
      if (next !== undefined) return true;
      return this.isSettled(owner);
    }
    if (x.parent !== null) return this.isSettled(x.parent);
    return this.outcome !== "running";
  }

  valuesOf(step: StepInstanceLike): StepValues {
    const rec = this.#recordByStep.get(step);
    if (rec === undefined) return { inputs: [], hasOutput: false };
    const inputs = stepOperandList(step.plan, rec.args);
    if (rec.state === "rejected") return { inputs, hasOutput: false, error: rec.error };
    if (rec.state === "resolved" && rec.hasOutput) return { inputs, hasOutput: true, output: rec.output };
    return { inputs, hasOutput: false };
  }
}
