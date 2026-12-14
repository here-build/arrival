# @here.build/arrival-provenance

After an `@here.build/arrival` eval, this package turns either a zero-trace `SigmaStore` run or a finished `EvalTrace` into a forest, graph, grounding verdict, or slice. It **never drives the evaluator**. Core `@here.build/arrival/provenance` owns capture and the prospective wireframe (`SigmaStore`, `buildWireframe`, `resumeExec`, `EvalTrace`, stamping at the membrane); this package owns the query and analysis stack — `ResultHandle.fromSigma`, forest, statechart, region tree, flow graph, reverse-chain slicer (`buildUneval` / `buildSliceFromForms`), and grounding seal (`groundingVerdictFromSigma` / `groundingVerdict`).

## Install

```bash
pnpm add @here.build/arrival-provenance
```

## Usage

### Zero-trace `SigmaStore` (`ResultHandle.fromSigma` & `groundingVerdictFromSigma`)

```ts
import { execState, toJS } from "@here.build/arrival";
import { flushEmission, SigmaStore } from "@here.build/arrival/provenance";
import { ResultHandle, whyOf, whereOf } from "@here.build/arrival-provenance/reflect";
import { groundingVerdictFromSigma } from "@here.build/arrival-provenance/verdict";

const sigma = new SigmaStore();
const emission = sigma.emissionFor(regionId, { templateHash: "v1", ordinalPath: [0], regionEpoch: "e0" });
const state = await execState(source, { capabilities, emission, eagerStamps: true });
await flushEmission(emission);

const boxed = state.values.at(-1);
const handle = ResultHandle.fromSigma({
  value: toJS(boxed),
  sigma,
  regionId,
  source,
  sourceName: "main.scm",
  basePacks: capabilities,
  eagerStamps: true,
  capabilities: { boxedValue: boxed },
});

const why = await whyOf(handle, undefined, ["items", 0]); // optional `:at` field path
const where = await whereOf(handle);
const verdict = await groundingVerdictFromSigma({ result: boxed, sigma, regionId, source });
```

### Trace capture (`EvalTrace`)

For trace-driven diagrams, hand the evaluator an `EvalTrace` tap; analysis runs on the finished trace:

```ts
import { exec } from "@here.build/arrival";
import { EvalTrace, traceToForest } from "@here.build/arrival-provenance";

const trace = new EvalTrace();
await exec(`(filter (lambda (x) (> x 5)) (list 1 3 7 9 2))`, { tap: trace });

const forest = traceToForest(trace);
```

The heavier analysis stack lives at the `./analysis` subpath:

```ts
import { traceToStatechart, buildSlice, buildUneval } from "@here.build/arrival-provenance/analysis";

const statechart = traceToStatechart(trace);
```

Constitutional provenance law (contracts/axes, conservation, ports) lives in
[`@here.build/arrival`'s `docs/PROVENANCE.md`](../arrival/docs/PROVENANCE.md).
Notes under [`docs/`](./docs/) in this package are research, not living law.

The surface, in four subpaths:

- **`.`** — capture + region-model primitives: `EvalTrace` (re-exported from `@here.build/arrival/provenance`), `Invocation` (each carries its own computed `.provenance`; dataflow minted at boundaries), `traceToForest`, `traceToRegions` with an incremental `TraceRegionFold`. Plus `trace-snapshot` / `trace-artifact` serialization.
- **`./analysis`** — turn a finished trace into render-models: a statechart, a flow graph, forest-collapse (`collapseMDL`), and the reverse-chain slicer (`buildSlice` / `buildUneval`).
- **`./verdict`** — `groundingVerdictFromSigma` (zero-trace `SigmaStore`) and `groundingVerdict` (`EvalTrace`), the whole-result grounding seal: a lineage-completeness oracle over a finished run (not a truth oracle — it signs a provably-traced fabrication from a lying tool just as readily as a fact).
- **`./reflect`** — the query layer over a finished run: `ResultHandle` (including `ResultHandle.fromSigma`, causal value now, teleological provenance on demand), `whyOf`/`whereOf` (supporting optional `:at` field-path scoping)/`howOf`/`dagOf`/`blastOf`/`circuitOf`/`groundedOf`/`attestOf` (named projections of `/analysis`), the wire-safe choke, and the `arrival/reflect` Scheme capability (`why`, `where`, `how`, `dag`, `blast`, `result-value`, `circuit`, `grounded?`, `attest` — with `why`/`where` accepting `(:at <path>)`). Not re-exported from `.`.

## License

[MIT](./LICENSE.md)
