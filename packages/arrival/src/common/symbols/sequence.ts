// symbol.sequence — ctx-aware contour op: impl gets scheme args + RunContext.
// Per-tag factory; shared types in ./_bake.js. docs/environments.md §SYMBOL-KINDS.

import { ANativeProcedure } from "../../values/primitives/ANativeProcedure.js";
import { buildSlotAdopter } from "../../membrane/adopt-spine.js";
import { type SchemeValue } from "../../values/types.js";
import type { CallCtx } from "../../run/CallCtx.js";
import {
  assertContractAxes,
  type ContourContract,
  type DecodedArgsWithRest,
  isVoidOutput,
  normalizeInputVector,
  normalizeVector,
  parseNameDoc,
  type MetadataRecord,
  type RestSpec,
  type SequenceImpl,
  type SequenceSymbolDef,
  type VectorSpec,
} from "./_bake.js";
import { assertNoResourcePathProducers } from "../../run/resource-paths.js";
import { wrapContourImpl } from "./native-source.js";

/** Ctx-aware host op. Slot bans on ContourContract (`_bake.ts` §1.7). */
export function sequence(tpl: TemplateStringsArray, ...sub: unknown[]) {
  const { name, doc } = parseNameDoc(tpl, sub);
  return <const I extends VectorSpec, const O extends VectorSpec, const Rest extends RestSpec = undefined>(
    contract: ContourContract<I, O, Rest>,
    impl: SequenceImpl<I, O, Rest>,
    opts: { metadata?: MetadataRecord } = {},
  ): ANativeProcedure => {
    assertNoResourcePathProducers(name, "sequence", contract as { queries?: unknown; effects?: unknown });
    const inSchema = normalizeInputVector(contract.input, contract.inputRest);
    const outSchema = normalizeVector(contract.output);
    const voidOut = isVoidOutput(contract.output);
    const effectful = contract.effectful ?? true;
    const cacheClass = contract.cacheClass;
    const provenanceMeta = assertContractAxes(name, "sequence", {
      inSchema,
      outSchema,
      effectful,
      cacheClass,
    });
    const adoptArgs = buildSlotAdopter(contract.input, contract.inputRest);
    // Erase to non-generic run shape (same boundary as rosetta's rawImpl).
    const run = function (this: CallCtx, ...args: readonly SchemeValue[]) {
      const adopted = adoptArgs === undefined ? args : adoptArgs(args);
      return impl(adopted as DecodedArgsWithRest<I, Rest, "scheme">, this.runCtx);
    } as SequenceSymbolDef["run"];
    const wrappedImpl = wrapContourImpl({
      op: name,
      outSchema,
      provenanceMeta,
      voidOut,
      rawImpl: (args, callCtx) => run.call(callCtx, ...args) as SchemeValue,
    });
    return new ANativeProcedure({
      name,
      arity: { min: 0, max: null },
      contract: {
        kind: "sequence",
        name,
        doc,
        in: inSchema,
        out: outSchema,
        run,
        type: contract.type,
        effectful,
        provenanceMeta,
        cacheClass,
        emit: contract.emit,
        narrows: contract.narrows,
        refPolicy: contract.refPolicy,
        preludeOnly: contract.preludeOnly,
        requiresConfig: contract.requiresConfig,
        metadata: opts.metadata,
      } satisfies SequenceSymbolDef,
      impl: wrappedImpl,
      provenanceMeta,
      cacheClass,
    });
  };
}
