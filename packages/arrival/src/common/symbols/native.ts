// symbol.native — contour host fn over scheme values (no validation, no codec crossing).
// Per-tag factory; shared types in ./_bake.js.
// docs/environments.md §SYMBOL-KINDS (native row), §CONTRACT (scheme face).
// Tagged template carries `name: doc`; returns a generic so TS infers contract then checks
// the impl against decoded types — wrong-typed impl is a compile error.

import { buildSlotAdopter } from "../../membrane/adopt-spine.js";
import { ANativeProcedure, type NativeSymbolDef } from "../../values/primitives/ANativeProcedure.js";
import { type SchemeValue } from "../../values/types.js";
import { type CallCtx } from "../../run/CallCtx.js";
import {
  assertContractAxes,
  type ContourContract,
  isVoidOutput,
  normalizeInputVector,
  normalizeVector,
  parseNameDoc,
  type Impl,
  type MetadataRecord,
  type RestSpec,
  type VectorSpec,
} from "./_bake.js";
import { assertNoResourcePathProducers } from "../../run/resource-paths.js";
import { wrapContourImpl } from "./native-source.js";

/** Native host fn over scheme values. Slot bans on ContourContract (`_bake.ts` §1.7). */
function native(tpl: TemplateStringsArray, ...sub: unknown[]) {
  const { name, doc } = parseNameDoc(tpl, sub);
  return <const I extends VectorSpec, const O extends VectorSpec, const Rest extends RestSpec = undefined>(
    contract: ContourContract<I, O, Rest>,
    impl: Impl<I, O, Rest, "scheme">,
    opts: { metadata?: MetadataRecord } = {},
  ): ANativeProcedure => {
    assertNoResourcePathProducers(name, "native", contract as { queries?: unknown; effects?: unknown });
    const inSchema = normalizeInputVector(contract.input, contract.inputRest);
    const outSchema = normalizeVector(contract.output);
    const voidOut = isVoidOutput(contract.output);
    const effectful = contract.effectful ?? true;
    const cacheClass = contract.cacheClass;
    const provenanceMeta = assertContractAxes(name, "native", {
      inSchema,
      outSchema,
      effectful,
      cacheClass,
    });
    // Spine adoption (docs/environments.md §CONTRACT): z.listAlike borrowed arrays / boxed
    // vectors projected before impl runs — native has no validation, and .car on a raw
    // array reads undefined.
    // Computed once; undefined when no slot adopts.
    const adoptArgs = buildSlotAdopter(contract.input, contract.inputRest);
    // Interpreter args are untyped SchemeValues; impl wants the contract tuple.
    // Passthrough (no list slot) is the same widening — adoption is the typed path.
    const hostImpl: (this: CallCtx, ...a: readonly SchemeValue[]) => unknown =
      adoptArgs === undefined
        ? (impl as (this: CallCtx, ...a: readonly SchemeValue[]) => unknown)
        : function (this: CallCtx, ...args: readonly SchemeValue[]) {
            // apply demands a mutable array; the adopter's tuple is one.
            return (impl as (this: CallCtx, ...a: SchemeValue[]) => ReturnType<typeof impl>).apply(
              this,
              adoptArgs(args),
            );
          };
    const wrappedImpl = wrapContourImpl({
      op: name,
      outSchema,
      provenanceMeta,
      voidOut,
      rawImpl: (args, callCtx) => hostImpl.apply(callCtx, args as SchemeValue[]) as SchemeValue,
    });
    return new ANativeProcedure({
      name,
      arity: { min: 0, max: null },
      contract: {
        kind: "native",
        name,
        doc,
        in: inSchema,
        out: outSchema,
        impl: hostImpl,
        type: contract.type,
        preludeOnly: contract.preludeOnly,
        requiresConfig: contract.requiresConfig,
        effectful,
        provenanceMeta,
        cacheClass,
        emit: contract.emit,
        narrows: contract.narrows,
        refPolicy: contract.refPolicy,
        metadata: opts.metadata,
      } satisfies NativeSymbolDef,
      impl: wrappedImpl,
      provenanceMeta,
      cacheClass,
    });
  };
}

export default native;
