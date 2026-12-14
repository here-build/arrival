// arrivalReflectCapability — the "ask a finished run why" half of the discovery plane.
//
// No config, no deps BY DESIGN: it only ever READS provenance off a ResultHandle some other verb
// (`require/eval`/`require/call`) already minted — it never launches a run itself.
//
// Direct `symbol.rosetta` declarations (no `type:` overrides that break `.d.ts` harvest). Each verb's
// fixed FIRST arg is a typed `z.instance(ResultHandle)` slot, so the codec doors any non-handle
// argument at the membrane boundary. Every verb declares `effectful: false` + `z.pipe(...)` on its
// output schema so reading a handle or extracting its value never mints a synthetic source provenance
// point in the caller run.

import { EnvCapability } from "@here.build/arrival";
import type { ImplThis } from "@here.build/arrival/capability";

import {
  attestOf,
  blastOf,
  circuitOf,
  dagOf,
  decodeOptionalAtPath,
  decodeSchemeFieldPathArgs,
  groundedOf,
  howOf,
  whereOf,
  whyOf,
} from "./handle-provenance.js";
import { ResultHandle } from "./result-handle.js";
import { assertWireSafe, detachEgressProxies } from "./wire-safe.js";

/** This capability's own `this` shape: no config, no resources. */
type ReflectThis = ImplThis<Record<string, never>, Record<string, never>>;

export const arrivalReflectCapability = EnvCapability.define("arrival/reflect", {
  symbols: (symbol, z) => ({
    why: symbol.rosetta`why: Lineage: the evidence/infer reads the value depended on (why-provenance). Optional (:at <path>).`(
      {
        input: [z.instance(ResultHandle)],
        inputRest: z.dynamic,
        output: [z.pipe(z.list(z.integer))],
        effectful: false,
      },
      function (this: ReflectThis, h: ResultHandle, ...rest: unknown[]) {
        const path = decodeOptionalAtPath("why", rest);
        return whyOf(h, this.runCtx.signal, path);
      },
    ),
    where:
      symbol.rosetta`where: Source locations (head@line:col) of the derivation (where-provenance). Optional (:at <path>).`(
        {
          input: [z.instance(ResultHandle)],
          inputRest: z.dynamic,
          output: [z.pipe(z.list(z.string))],
          effectful: false,
        },
        function (this: ReflectThis, h: ResultHandle, ...rest: unknown[]) {
          const path = decodeOptionalAtPath("where", rest);
          return whereOf(h, this.runCtx.signal, path);
        },
      ),
    how: symbol.rosetta`how: A runnable Scheme slice that re-derives the value (how-provenance).`(
      { input: [z.instance(ResultHandle)], output: [z.pipe(z.string)], effectful: false },
      function (this: ReflectThis, h: ResultHandle) {
        return howOf(h, this.runCtx.signal);
      },
    ),
    dag: symbol.rosetta`dag: Console overview: the run's computation DAG as homoiconic sexpr (nodes + dataflow edges). Timed-out or unfinished runs have no trace and throw provenance unavailable.`(
      { input: [z.instance(ResultHandle)], output: [z.pipe(z.string)], effectful: false },
      function (this: ReflectThis, h: ResultHandle) {
        return dagOf(h, this.runCtx.signal);
      },
    ),
    blast:
      symbol.rosetta`blast: Impact / blast radius: the dag node ids that re-fire if \`node\` changes — the causal FORWARD complement of (why h). \`node\` is a head@line:col id from (dag h).`(
        { input: [z.instance(ResultHandle), z.string], output: [z.pipe(z.list(z.string))], effectful: false },
        function (this: ReflectThis, h: ResultHandle, node: string) {
          return blastOf(h, node, this.runCtx.signal);
        },
      ),
    "result-value": symbol.rosetta`result-value: The value a run produced.`(
      { input: [z.instance(ResultHandle)], output: [z.pipe(z.dynamic)], effectful: false },
      (h: ResultHandle) => {
        const value = detachEgressProxies(h.value);
        assertWireSafe(value, "(result-value h)");
        return value;
      },
    ),
    circuit:
      symbol.rosetta`circuit: Static attribution circuit — live when the handle carries a host-injected circuitProvider capability; otherwise throws, routing to (dag h)/(why h). Optional (:at <path>) or positional <path>.`(
        { input: [z.instance(ResultHandle)], inputRest: z.dynamic, output: [z.pipe(z.string)], effectful: false },
        function (this: ReflectThis, h: ResultHandle, ...rest: unknown[]) {
          const path = decodeSchemeFieldPathArgs("circuit", rest);
          return circuitOf(h, this.runCtx.signal, path);
        },
      ),
    "grounded?":
      symbol.rosetta`grounded?: Grounding verdict over a handle's value, PER LEAF — the live static∧probe conjunction: content-attested / selection-attested / not-attestable per leaf; falls back to a fail-closed, trace-based ADVISORY (never a positive verdict) when the conjunction can't run for this handle. Optional (:at <path>) or positional <path>.`(
        { input: [z.instance(ResultHandle)], inputRest: z.dynamic, output: [z.pipe(z.string)], effectful: false },
        function (this: ReflectThis, h: ResultHandle, ...rest: unknown[]) {
          const path = decodeSchemeFieldPathArgs("grounded?", rest);
          return groundedOf(h, this.runCtx.signal, path);
        },
      ),
    attest:
      symbol.rosetta`attest: The full attestation artifact over a handle, PER LEAF — same live verdicts as (grounded? h), plus a selection-attested leaf's vocabulary and a not-attestable leaf's reason. Optional (:at <path>) or positional <path>.`(
        { input: [z.instance(ResultHandle)], inputRest: z.dynamic, output: [z.pipe(z.string)], effectful: false },
        function (this: ReflectThis, h: ResultHandle, ...rest: unknown[]) {
          const path = decodeSchemeFieldPathArgs("attest", rest);
          return attestOf(h, this.runCtx.signal, path);
        },
      ),
  }),
});
