// uneval.ts — the `{result, meta, uneval}` container + the selector-eval step.
//
// By design (no new entity): a run yields a container whose `uneval` is NOT special
// trickery — `uneval("(car result)")` evaluates the selector hermetically (`silent: true,
// eagerStamps: true`, zero `EvalTrace`) with `result` bound in an isolated child frame, then
// reverse-slices from `(forms, Σ)` (or legacy test `EvalTrace`) by the effective value's
// provenance into a re-runnable Scheme program that re-derives exactly it.

import {
  deepProvenance,
  execState,
  parse,
  parseSync,
  toJS,
  type EnvCapability,
  type LexicalScope,
  type SchemeValue,
} from "@here.build/arrival";
import {
  FrozenMints,
  ReplayScopeError,
  buildSlice,
  buildSliceFromForms,
  buildWireframe,
  defaultWireframeBuildOptions,
  defineNameOf,
  referencedSymbols,
  replayGraphEgress,
  replayProgramWithPlayback,
  scopeId,
  topLevelBindingNames,
  writeForm,
  type EvalTrace,
  type OrdinalPath,
  type RegionId,
  type SigmaMintEntry,
  type SigmaStore,
  type Slice,
  type WireframeBuildOptions,
  type WireframeProgram,
} from "@here.build/arrival/provenance";
import { ASymbol, AVector } from "@here.build/arrival/reflect-internals";

import { resolveOutputForm } from "./output-form.js";

/** Same fusion as arrival `LexicalScopeWithInternals` (on `/host-internals` after rebuild). */
type UnevalWritableScope = LexicalScope & { readonly env: { bind(name: string, value: SchemeValue): void } };

/** One reverse-chain answer: the effective value the selector produced, the origin reads it
 *  traces to, and a re-runnable Scheme program that re-derives it. */
export interface Uneval {
  /** The effective value the selector picked out (peeled to plain JS). */
  value: unknown;
  /** The origin-IDs the value traces to — the provenance-point invocations (the evidence reads /
   *  marked derivations). Empty if the selector produced a non-provenanced value. */
  provenance: number[];
  /** A re-runnable Scheme program re-deriving the value: the SLICE — only the top-level forms the
   *  effective value depends on (the backward dependence cone), followed by the selector that
   *  picks it out. Unrelated forms are pruned; referenced literal defines are kept. */
  program: string;
  /** The dynamic point-cone — the provenance-point ids the value depends on (the evidence reads
   *  / derivations). The per-leaf→read join key; also a UI source-highlight seed. */
  points: number[];
  /** `scopeId` of each kept form (stable source-location keys, for UI highlighting). */
  scopeIds: string[];
}

export interface UnevalContainer {
  /** The program's output value (peeled to plain JS). */
  result: unknown;
  meta: { forms: number };
  /** Evaluate a selector ("(car result)", "(:PID (car result))") hermetically and
   *  reverse-slice by the effective value's provenance. */
  uneval: (selector: string) => Promise<Uneval>;
}

export interface BuildUnevalFromSigmaOptions {
  readonly scope: LexicalScope;
  readonly result: unknown;
  readonly sigma: SigmaStore;
  readonly regionId: RegionId;
  readonly wireframe?: WireframeProgram;
  readonly wireframeOptions?: WireframeBuildOptions;
  readonly rootCoord?: OrdinalPath;
  readonly basePacks?: readonly EnvCapability[];
  readonly config?: object;
  readonly eagerStamps?: boolean;
  readonly source: string;
  readonly forms: readonly SchemeValue[];
}

/** Legacy / test-only P15 oracle options backed by an `EvalTrace`. */
export interface BuildUnevalFromTraceOptions {
  readonly scope: LexicalScope;
  readonly result: unknown;
  readonly trace: EvalTrace;
  readonly source: string;
  readonly forms: readonly unknown[];
}

/** Merge two slices over the same trace, preserving chronological top-level form and point order. */
function mergeTraceSlices(trace: EvalTrace, base: Slice, extra: Slice): Slice {
  if (extra.formNodes.length === 0) return base;
  const formId = new Map<unknown, number>();
  for (const inv of trace.invocationLog) {
    let root = inv;
    while (root.parent !== null) root = root.parent;
    const prev = formId.get(root.node);
    if (prev === undefined || root.id < prev) formId.set(root.node, root.id);
  }
  const kept = new Set<unknown>(base.formNodes);
  for (const node of extra.formNodes) kept.add(node);
  const ordered = [...kept].toSorted((a, b) => (formId.get(a) ?? 0) - (formId.get(b) ?? 0));
  const wantedPoints = new Set<number>(base.points);
  for (const id of extra.points) wantedPoints.add(id);
  const points: number[] = [];
  for (const inv of trace.invocationLog) {
    if (wantedPoints.has(inv.id)) points.push(inv.id);
  }
  return {
    program: ordered.map((n) => writeForm(n)).join("\n"),
    points,
    scopeIds: ordered.map((n) => scopeId(n)),
    formNodes: ordered,
  };
}

/** Merge two Σ slices over `forms`, preserving chronological source and point order. */
function mergeFormSlices(
  forms: readonly unknown[],
  mints: readonly SigmaMintEntry[],
  base: Slice,
  extra: Slice,
): Slice {
  if (extra.formNodes.length === 0) return base;
  const formOrder = new Map<unknown, number>();
  for (let i = 0; i < forms.length; i++) formOrder.set(forms[i], i);
  const kept = new Set<unknown>(base.formNodes);
  for (const node of extra.formNodes) kept.add(node);
  const ordered = [...kept].toSorted((a, b) => (formOrder.get(a) ?? 0) - (formOrder.get(b) ?? 0));
  const wantedPoints = new Set<number>(base.points);
  for (const id of extra.points) wantedPoints.add(id);
  const points: number[] = [];
  const seenPoints = new Set<number>();
  for (const m of mints) {
    for (const id of m.payload.stampIds) {
      if (wantedPoints.has(id) && !seenPoints.has(id)) {
        seenPoints.add(id);
        points.push(id);
      }
    }
  }
  return {
    program: ordered.map((n) => writeForm(n)).join("\n"),
    points,
    scopeIds: ordered.map((n) => scopeId(n)),
    formNodes: ordered,
  };
}

function collectSelectorFreeSymbols(sel: readonly unknown[]): string[] {
  const localNames = new Set<string>(["result"]);
  for (const f of sel) {
    for (const name of topLevelBindingNames(f)) localNames.add(name);
  }
  const freeSyms: string[] = [];
  const seenSyms = new Set<string>();
  for (const f of sel) {
    for (const sym of referencedSymbols(f)) {
      if (!localNames.has(sym) && !seenSyms.has(sym)) {
        seenSyms.add(sym);
        freeSyms.push(sym);
      }
    }
  }
  return freeSyms;
}

async function resolveStampedResultFromSigma(
  opts: BuildUnevalFromSigmaOptions,
  effectiveForms: readonly SchemeValue[],
  mints: readonly SigmaMintEntry[],
): Promise<unknown> {
  if (opts.eagerStamps === true && deepProvenance(opts.result).size > 0) return opts.result;
  if (mints.length === 0) return opts.result;

  const mintOps = mints.map((m) => m.record.op).filter((op): op is string => op !== undefined);
  const wfOpts =
    opts.wireframeOptions ??
    (await defaultWireframeBuildOptions({
      mintOps,
      ...(opts.basePacks === undefined ? {} : { basePacks: opts.basePacks }),
      ...(opts.config === undefined ? {} : { config: opts.config }),
    }));
  const program = opts.wireframe ?? buildWireframe(effectiveForms, wfOpts);
  const frozen = new FrozenMints();
  for (const { record, payload, track } of mints) {
    if (record.op === undefined) continue;
    frozen.push(record.op, payload, track, record.site, record.siteId);
  }
  frozen.declareProgram(program);

  try {
    const replayed = await replayGraphEgress({
      program,
      frozen,
      ...(opts.basePacks === undefined ? {} : { basePacks: opts.basePacks }),
      ...(opts.config === undefined ? {} : { config: opts.config }),
    });
    return replayed.boxed;
  } catch (error) {
    // Closures/higher-order calls fall outside static Wireframe segments (`ReplayScopeError`); fall back to dynamic playback.
    if (!(error instanceof ReplayScopeError)) throw error;
    const playback = await opts.sigma.toPlayback(opts.regionId, opts.rootCoord);
    const replayed = await replayProgramWithPlayback({
      source: opts.source,
      playback,
      wireframe: wfOpts,
      ...(opts.rootCoord === undefined ? {} : { root: opts.rootCoord }),
      ...(opts.basePacks === undefined ? {} : { basePacks: opts.basePacks }),
      ...(opts.config === undefined ? {} : { config: opts.config }),
    });
    return replayed.boxed;
  }
}

/** Build `{result, meta, uneval}` from a `Σ` or traced run; selectors evaluate with `silent: true, eagerStamps: true`. */
export function buildUneval(opts: BuildUnevalFromSigmaOptions | BuildUnevalFromTraceOptions): UnevalContainer {
  const { scope, result, source, forms } = opts;
  const trace = "trace" in opts ? opts.trace : undefined;
  const { node: outputForm, terminalText } = resolveOutputForm(trace, forms, source);
  const outputName = outputForm === undefined ? null : defineNameOf(outputForm);
  const resultExpr = outputForm === undefined ? (terminalText ?? "result") : (outputName ?? writeForm(outputForm));

  let effectiveFormsCache: readonly SchemeValue[] | undefined =
    forms.length > 0 ? (forms as readonly SchemeValue[]) : undefined;
  let cachedSigmaStamped: Promise<unknown> | undefined;

  const getEffectiveForms = (): readonly SchemeValue[] => {
    if (effectiveFormsCache !== undefined) return effectiveFormsCache;
    effectiveFormsCache = source.trim().length > 0 ? parseSync(source) : [];
    return effectiveFormsCache;
  };

  /** One scheme→JS exit; void / absent values stay `undefined` (no soft peel of plain JS). */
  const peel = (v: unknown): unknown => (v === undefined ? undefined : toJS(v as SchemeValue));

  return {
    result: peel(result),
    meta: { forms: forms.length },
    uneval: async (selector: string): Promise<Uneval> => {
      const sel = await parse(selector);
      if (sel.length === 0) throw new Error(`uneval: selector "${selector}" parsed to zero forms`);

      const mints = "sigma" in opts ? await opts.sigma.readMintsByCoordinate(opts.regionId, opts.rootCoord) : undefined;
      let boundResult = result;
      if ("sigma" in opts && mints !== undefined) {
        const effForms = getEffectiveForms();
        cachedSigmaStamped ??= resolveStampedResultFromSigma(opts, effForms, mints);
        boundResult = await cachedSigmaStamped;
      }

      // Bind `result` in an isolated child frame (`silent: true, eagerStamps: true`) so caller scope stays untouched and primitives carry stamps.
      const selectorScope = scope.child("uneval-selector") as UnevalWritableScope;
      selectorScope.env.bind("result", boundResult as never);
      const state = await execState(selector, {
        scope: selectorScope,
        silent: true,
        eagerStamps: true,
      });
      let v: unknown = state.values.at(-1);
      if (v != null && typeof (v as { then?: unknown }).then === "function") v = await (v as Promise<unknown>);
      const provenance = [...deepProvenance(v)];

      const freeSyms = collectSelectorFreeSymbols(sel);
      let slice: Slice;
      if ("sigma" in opts && mints !== undefined) {
        const effForms = getEffectiveForms();
        const anchorOutput = outputForm ?? effForms.at(-1);
        slice = buildSliceFromForms({ forms: effForms, outputNode: anchorOutput, mints });
        if (freeSyms.length > 0) {
          const selAnchor = new AVector(freeSyms.map((s) => new ASymbol(s)));
          selAnchor.evalElements = true;
          slice = mergeFormSlices(
            effForms,
            mints,
            slice,
            buildSliceFromForms({ forms: effForms, outputNode: selAnchor, mints }),
          );
        }
      } else {
        slice = buildSlice(trace!, outputForm);
        if (freeSyms.length > 0) {
          const selAnchor = new AVector(freeSyms.map((s) => new ASymbol(s)));
          selAnchor.evalElements = true;
          slice = mergeTraceSlices(trace!, slice, buildSlice(trace!, selAnchor));
        }
      }

      const selBody = sel.map((f) => writeForm(f)).join(" ");
      const tail = `(let ((result ${resultExpr})) ${selBody})`;
      const program = slice.program ? `${slice.program}\n${tail}` : tail;
      return {
        value: peel(v),
        provenance,
        program,
        points: slice.points,
        scopeIds: slice.scopeIds,
      };
    },
  };
}
