/**
 * Shared runtime wrapper for contour (`symbol.native` / `symbol.sequence`) procedures
 * that declare source outputs (default non-piped), void normalization (`output: []`),
 * or effectful execution — generalizing `gensym`'s playback + mint + emission path so
 * non-piped contour primitives never hand-roll provenance boilerplate.
 */
import * as z from "../scheme-zod/index.js";
import type { CallCtx } from "../../run/CallCtx.js";
import type { CallableImpl } from "../../values/primitives/ANativeProcedure.js";
import { AValue, EMPTY_PROVENANCE, pointProvenance, unionProvenance } from "../../values/primitives/AValue.js";
import { ADict, type DictKey } from "../../values/primitives/ADict.js";
import { ASymbol } from "../../values/primitives/ASymbol.js";
import { theVoid } from "../../values/primitives/AVoid.js";
import { is_promise } from "../../values/value-guards.js";
import { hidden_prop } from "../../values/values-repr.js";
import { freshIfSingleton } from "../../values/attestation.js";
import { reStampChild } from "../../values/primitives/deep-restamp.js";
import { jsToScheme } from "../../membrane/rosetta.js";
import { markCrossingRaise, raiseMessage } from "../../membrane/crossing-raise.js";
import { currentCallNode, currentClosureCall } from "../../eval/dynamic-call-site.js";
import {
  advanceLogicalStep,
  bumpRunStampCounter,
  claimRunStampId,
  claimUntracedStampId,
  emitCrossingMint,
  mintId,
} from "../../eval/provenance-hooks.js";
import { peelSnapshotValue } from "../../provenance/trace-snapshot.js";
import { scopeId, siteIdOf } from "../../provenance/scope-id.js";
import { runCacheKey } from "../../run/run-cache.js";
import type { SchemeBounceMarker, SchemeValue } from "../../values/types.js";
import { topLevelSchemas, type SymbolProvenanceMeta } from "./_bake.js";

function isPlainRecord(v: unknown): v is Record<string, unknown> {
  if (typeof v !== "object" || v === null || Array.isArray(v)) return false;
  const proto: unknown = Object.getPrototypeOf(v);
  return proto === Object.prototype || proto === null;
}

function isMultiValueOutput(outSchema: z.ZodTypeAny): boolean {
  const def = z.defOf(outSchema);
  if (def?.type === "tuple") {
    const items = def.items ?? [];
    return items.length > 1 || def.rest != null;
  }
  return def?.type === "array";
}

function isBounceMarker(x: unknown): x is SchemeBounceMarker {
  return typeof x === "object" && x !== null && (x as Partial<SchemeBounceMarker>).__bounce === true;
}

function safeContourArgsHash(op: string, args: readonly SchemeValue[]): string | undefined {
  try {
    const plain = args.map((a) => (a instanceof ASymbol ? String(a.valueOf()) : peelSnapshotValue(a)));
    return runCacheKey(op, plain);
  } catch {
    return undefined;
  }
}

function isSymbolOutput(outSchema: z.ZodTypeAny): boolean {
  const items = topLevelSchemas(outSchema);
  return items !== undefined && items.length === 1 && z.lookupName(items[0]) === "symbol";
}

function stampSourceValue(value: SchemeValue, runCtx: CallCtx["runCtx"], stampId: number): SchemeValue {
  const prov = pointProvenance(stampId);
  if (value instanceof ASymbol) {
    const lit = value[ASymbol.literal];
    const stamped = value.withProvenance(prov);
    if (lit !== undefined) hidden_prop(stamped, "__literal__", lit);
    return stamped;
  }
  if (value instanceof AValue) {
    return reStampChild(freshIfSingleton(value) as SchemeValue, runCtx, prov, new WeakSet());
  }
  return value;
}

function stampOutputByPlan(
  value: SchemeValue,
  plan: z.OutputProvenanceAnalysis,
  multiOut: boolean,
  runCtx: CallCtx["runCtx"],
  stampId: number,
): SchemeValue {
  if (plan.origin === "mixed") {
    if (plan.dictFieldPiped !== undefined && value instanceof ADict) {
      const entries: [DictKey, SchemeValue | Promise<SchemeValue>][] = [];
      for (const key of value.keys()) {
        const rawVal = value.get(key);
        const piped = plan.dictFieldPiped.get(key) === true;
        if (piped) {
          entries.push([new ASymbol(key), rawVal]);
        } else if (is_promise(rawVal)) {
          entries.push([new ASymbol(key), rawVal.then((resolved) => stampSourceValue(resolved, runCtx, stampId))]);
        } else {
          entries.push([new ASymbol(key), stampSourceValue(rawVal, runCtx, stampId)]);
        }
      }
      return new ADict(entries, EMPTY_PROVENANCE);
    }
    if (plan.slotPiped !== undefined && Array.isArray(value)) {
      const slotPipedArr = plan.slotPiped;
      const slotLen = slotPipedArr.length;
      return (value as readonly SchemeValue[]).map((el, i) => {
        const slotPiped = i < slotLen ? slotPipedArr[i] === true : plan.restPiped === true;
        return slotPiped ? el : stampSourceValue(el, runCtx, stampId);
      }) as unknown as SchemeValue;
    }
  }
  if (multiOut && plan.origin === "all-source" && Array.isArray(value)) {
    return (value as readonly SchemeValue[]).map((el) =>
      stampSourceValue(el, runCtx, stampId),
    ) as unknown as SchemeValue;
  }
  return stampSourceValue(value, runCtx, stampId);
}

function playbackContourValue(
  plainValue: unknown,
  plan: z.OutputProvenanceAnalysis,
  multiOut: boolean,
  runCtx: CallCtx["runCtx"],
  inputProv: ReadonlySet<number>,
  stampProv: ReadonlySet<number>,
): SchemeValue {
  if (plan.origin === "all-pipe") {
    if (multiOut && Array.isArray(plainValue)) {
      return plainValue.map((el) => freshIfSingleton(jsToScheme(runCtx, el, {}, inputProv))) as unknown as SchemeValue;
    }
    return freshIfSingleton(jsToScheme(runCtx, plainValue, {}, inputProv)) as SchemeValue;
  }
  if (plan.origin === "mixed") {
    if (plan.dictFieldPiped !== undefined && isPlainRecord(plainValue)) {
      const entries: [DictKey, SchemeValue][] = [];
      for (const [key, rawVal] of Object.entries(plainValue)) {
        const prov = plan.dictFieldPiped.get(key) === true ? inputProv : stampProv;
        entries.push([new ASymbol(key), freshIfSingleton(jsToScheme(runCtx, rawVal, {}, prov)) as SchemeValue]);
      }
      return new ADict(entries, EMPTY_PROVENANCE);
    }
    if (plan.slotPiped !== undefined && Array.isArray(plainValue)) {
      const slotPipedArr = plan.slotPiped;
      const slotLen = slotPipedArr.length;
      return plainValue.map((el, i) => {
        const slotPiped = i < slotLen ? slotPipedArr[i] === true : plan.restPiped === true;
        const prov = slotPiped ? inputProv : stampProv;
        return freshIfSingleton(jsToScheme(runCtx, el, {}, prov)) as SchemeValue;
      }) as unknown as SchemeValue;
    }
  }
  if (multiOut && Array.isArray(plainValue)) {
    return plainValue.map((el) => freshIfSingleton(jsToScheme(runCtx, el, {}, stampProv))) as unknown as SchemeValue;
  }
  return freshIfSingleton(jsToScheme(runCtx, plainValue, {}, stampProv)) as SchemeValue;
}

/** Wrap a contour `CallableImpl` when needed for `voidOut`, source mint/playback, or effect emission.
 *  Pure non-void pipes (`!effectful && outputOrigin === "all-pipe"`) return `rawImpl` untouched. */
export function wrapContourImpl(opts: {
  readonly op: string;
  readonly outSchema: z.ZodTypeAny;
  readonly provenanceMeta: SymbolProvenanceMeta;
  readonly voidOut: boolean;
  readonly rawImpl: CallableImpl;
}): CallableImpl {
  const { op, outSchema, provenanceMeta, voidOut, rawImpl } = opts;
  const outputPlan = z.analyzeOutputProvenance(outSchema);
  const multiOut = isMultiValueOutput(outSchema);
  const mintsSource = provenanceMeta.outputOrigin === "all-source" || provenanceMeta.outputOrigin === "mixed";
  const needsSourceOrEmit = provenanceMeta.effectful || mintsSource;

  if (!needsSourceOrEmit) {
    if (!voidOut) return rawImpl;
    return (args, callCtx) => {
      const res = rawImpl(args, callCtx);
      if (is_promise(res)) return res.then(() => theVoid);
      if (isBounceMarker(res)) return res;
      return theVoid;
    };
  }

  const symbolOut = isSymbolOutput(outSchema);

  return (args, callCtx) => {
    const runCtx = callCtx.runCtx;
    const inv = callCtx.invocation?.currentInvocation;
    const invId = inv !== undefined && typeof inv.id === "number" ? inv.id : undefined;
    const activeWindow = callCtx.closureCall ?? currentClosureCall(runCtx);
    const callNode = currentCallNode(runCtx);
    const site = callNode === undefined ? undefined : scopeId(callNode);
    const siteId = siteIdOf(callNode);
    const rootSite = runCtx.observation.rootSite;
    const inputProvenance = unionProvenance(args.filter((a): a is Extract<SchemeValue, AValue> => a instanceof AValue));

    if (runCtx.playback !== undefined) {
      const pb = runCtx.playback;
      const track = (activeWindow?.coordinate.ordinalPath ?? pb.root).slice(pb.root.length);
      const argsHash = safeContourArgsHash(op, args);
      const lookedUp = pb.consume({ op, track, site, siteId, argsHash });
      if (lookedUp.hit) {
        advanceLogicalStep(runCtx, activeWindow);
        bumpRunStampCounter(runCtx, lookedUp.payload.stampIds);
        if (inv && invId !== undefined) {
          if (typeof inv.markProvenancePoint === "function") inv.markProvenancePoint();
          else inv.isProvenancePoint = true;
        }
        if (lookedUp.payload.raised === true) {
          throw markCrossingRaise(new Error(String(lookedUp.payload.value)));
        }
        if (voidOut) return theVoid;
        const prov = new Set(lookedUp.payload.stampIds);
        if (symbolOut) {
          const rawStr = String(lookedUp.payload.value);
          const symProv = outputPlan.origin === "all-pipe" ? inputProvenance : prov;
          return rawStr.startsWith("#:")
            ? new ASymbol(Symbol(rawStr), symProv)
            : new ASymbol(rawStr).withProvenance(symProv);
        }
        return playbackContourValue(lookedUp.payload.value, outputPlan, multiOut, runCtx, inputProvenance, prov);
      }
    }

    const emission = runCtx.silent ? undefined : runCtx.emission;
    const argsHash = emission === undefined ? undefined : safeContourArgsHash(op, args);
    const startedId = emission === undefined ? undefined : mintId(emission, activeWindow, runCtx);
    if (emission !== undefined && startedId !== undefined) {
      const plainArgs = args.map((a) => (a instanceof ASymbol ? String(a.valueOf()) : peelSnapshotValue(a)));
      emission.onCrossing?.({
        phase: "start",
        id: startedId,
        op,
        ...(site === undefined ? {} : { site }),
        ...(siteId === undefined ? {} : { siteId }),
        ...(rootSite === undefined ? {} : { rootSite }),
        args: plainArgs,
      });
    }

    const ownsInv =
      inv !== undefined &&
      invId !== undefined &&
      (callNode === undefined ||
        (inv as { node?: unknown }).node === undefined ||
        (inv as { node?: unknown }).node === callNode);

    const finalize = (rawResult: SchemeValue): SchemeValue => {
      let out: SchemeValue = voidOut ? theVoid : rawResult;
      if (emission !== undefined || (mintsSource && (invId !== undefined || runCtx.eagerStamps))) {
        if (inv !== undefined && invId !== undefined) {
          if (typeof inv.markProvenancePoint === "function") inv.markProvenancePoint();
          else inv.isProvenancePoint = true;
          bumpRunStampCounter(runCtx, [invId]);
        }
        let stampId: number;
        if (invId === undefined) {
          stampId = claimRunStampId(runCtx);
        } else if (ownsInv) {
          stampId = invId;
        } else {
          stampId = claimUntracedStampId(runCtx);
        }
        if (mintsSource && !voidOut) {
          out = stampOutputByPlan(out, outputPlan, multiOut, runCtx, stampId);
        }
        if (emission !== undefined && startedId !== undefined) {
          const peeled = out instanceof ASymbol ? out.toString() : peelSnapshotValue(out);
          const stampIds = [stampId];
          emitCrossingMint({
            runCtx,
            id: startedId,
            op,
            ...(site === undefined ? {} : { site }),
            ...(siteId === undefined ? {} : { siteId }),
            ...(rootSite === undefined ? {} : { rootSite }),
            ...(argsHash === undefined ? {} : { argsHash }),
            value: peeled,
            stampIds,
          });
          emission.onCrossing?.({
            phase: "resolve",
            id: startedId,
            op,
            ...(site === undefined ? {} : { site }),
            ...(siteId === undefined ? {} : { siteId }),
            ...(rootSite === undefined ? {} : { rootSite }),
            value: peeled,
            stampIds,
          });
        }
      }
      return out;
    };

    const onReject = (error: unknown): never => {
      markCrossingRaise(error);
      if (inv !== undefined && invId !== undefined) {
        if (typeof inv.markProvenancePoint === "function") inv.markProvenancePoint();
        else inv.isProvenancePoint = true;
      }
      if (emission !== undefined && startedId !== undefined) {
        emitCrossingMint({
          runCtx,
          id: startedId,
          op,
          ...(site === undefined ? {} : { site }),
          ...(siteId === undefined ? {} : { siteId }),
          ...(rootSite === undefined ? {} : { rootSite }),
          ...(argsHash === undefined ? {} : { argsHash }),
          value: raiseMessage(error),
          stampIds: [],
          raised: true,
        });
        emission.onCrossing?.({
          phase: "reject",
          id: startedId,
          op,
          ...(site === undefined ? {} : { site }),
          ...(siteId === undefined ? {} : { siteId }),
          ...(rootSite === undefined ? {} : { rootSite }),
          error,
        });
      }
      throw error;
    };

    try {
      const res = rawImpl(args, callCtx);
      if (is_promise(res)) {
        return res.then(finalize, onReject);
      }
      if (isBounceMarker(res)) return res;
      return finalize(res);
    } catch (error) {
      return onReject(error);
    }
  };
}
