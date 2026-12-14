# PLATONIC_UNIFICATION — The Single Object, Locked Rulings & 6-Wave Plan

> _"He experienced both readings at once: the causal unfolding through time, and the teleological view holding the entire structure as one timeless whole."_ (`PROVENANCE.md` epigraph; `packages/arrival-provenance/src/reflect/result-handle.ts`)

This document records the converged architecture and locked design rulings for unifying **partial evaluation**, **offloadable continuations**, **provenance**, **replay**, and **teleological queries** in Arrival. Every claim, file path, and symbol matches the actual repository; open choices (Rulings 1a, 2b, 3, 4, 5) are locked as normative decisions.

---

## 1. Core Thesis: Event-Coordinate System + `(WireframeProgram, Σ)`

In a pure, immutable core behind a membrane (`set!`/`vector-set!`/`call/cc` doored), pure reduction paths between external-world interactions are **path-irrelevant** (confluent up to termination/error). Therefore:

1. **Pure stretches factor into `uneval`-lenses**: Every pure computation connecting upstream boundary outputs to downstream boundary inputs (or egress) is semantically equivalent to a closed pure lens function $\ell : (u_1, \dots, u_k) \mapsto v$. Inside $\ell$, re-executing pure computation on demand is semantically indistinguishable from caching its intermediates.
2. **Chiang's Dual Reading (no separate `GoalSpec` tier)**:
   - **Causal reading** (`src/eval/evaluator.ts`, `src/eval/generator-exec.ts`): steps forward in time over expanded forms, invoking external ports and emitting boundary facts to $\Sigma$ at $O(\text{ports})$ cost.
   - **Teleological reading** (`(WireframeProgram, Σ)` + playback / local $\gamma$): views the whole computation timelessly as the hypergraph of pure `uneval`-lenses between external crossings, answering `why`/`where`/`how`/`dag`/`blast`/`attest` without allocating per-reduction `EvalTrace` frames in production.
   - P0/P15 coherence requires both readings plus interpretation-agreement laws.
3. **The Platonic kernel is the event-coordinate system**: naming dynamic boundary events deterministically under P18 concurrency, partial evaluation, edits, and macro expansion so that `(WireframeProgram, Σ)` and causal execution address the exact same world crossings.

### Prior-Art Mapping (Structural Isomorphism)

| Arrival Mechanism               | Exact Literature Analogue                                       | Design Consequence                                                                                                                                       |
| ------------------------------- | --------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Pure code + batched async ports | **Haxl**                                                        | Implicit concurrency & batching over pure segments                                                                                                       |
| Coordinate key vs content key   | **Build Systems à la Carte** (verifying vs constructive traces) | Unified storage `Σ`, **two distinct read policies** (`execution.md §11`): coordinate = history, `argsHash` = time-bounded assumption + determinism check |
| DO mid-run suspension/resume    | **Temporal deterministic replay**                               | `replayProgramWithPlayback` (`src/provenance/replay.ts`) switching to live on underflow + `argsHash` divergence detection                                |
| Memory vs recompute budget      | **Activation checkpointing / Revolve**                          | Explicit store-vs-recompute plan (`(length huge-fetch)` and `O(n^2)` loop replay need checkpoints), not dogmatic zero-interior storage                   |
| DO between-turn hibernation     | **Event-sourced session**                                       | `(program_i, Σ_i)` + periodic snapshots of defunctionalized `ALambda` bindings; mid-run continuation is the rarer secondary case                         |

### Explicit Non-Goals (Do NOT Build)

- **Do NOT build a `HypergraphStepper` live VM replacing `evaluator.ts`** — `evaluator.ts` stays the live causal executor; mid-run resume comes from `playback → live` replay.
- **Do NOT add `Apply` nodes or 1-CFA HOF slicing** — idiomatic Scheme HOFs would shatter wires into cuts; lens closedness comes from fixing the 4 purity holes and defunctionalizing `ALambda`.
- **Do NOT introduce an ANF `CoreGraph`** — excluded by `PROVENANCE.md §1`; it breaks homoiconic span/`writeForm` fidelity needed by `verdict.ts` literal attribution and `how`-slices.
- **Do NOT build `EffEdge` dependency arcs for void `sink`s** — `_bake.ts` (`assertContractAxes` / `assertResourcePathRoles`, `execution.md §7`) already proves sinks have no return value (`rosetta` + `output: []` + `effectful !== false` ⇒ `meta.sink === true`, and `sink` + `queries` throws `ResourcePathRoleConflictError`); only CQS hybrids (`queries` + `effects` with return) are non-deferrable. Burst order comes from deterministic structural coordinates partial-ordered by `ResourcePath`.
- **Do NOT build a separate normative `GoalSpec` layer** — `(WireframeProgram, Σ)` _is_ the teleological reading.
- **Do NOT add new identity-keyed (`Map<APair, ...>`) side tables** — coordinates must derive structurally from pre-expanded form positions × runtime track/iteration indices.

---

## 2. Four Core Purity Premises Falsified & Closed (Wave 0)

Audit and live reproduction against `packages/arrival/dist` showed that the "pure, closed-lens core" premise previously failed in four concrete places, making per-lens $\gamma$, continuation offload, and P18 parallelism unsound until closed:

1. **Top-level/turn `define` redefinition mutated closures retroactively** (`eval/evaluator.ts` `evalDefine`, `env/AmbientRuntime.ts`, `provenance/wireframe/builder.ts` `lastDefineForm`).
2. **`eq?` saw clone pointer identity across `withProvenance`/`cdr`** (`values/primitives/APair.ts:449,631`, `values/structural-equal.ts:175-202`), violating non-interference: `(eq? (cdr x) (cdr x))` returned `#t` unarmed vs `#f` under `EvalTrace`.
3. **Shared mutable `handlersByRun: WeakMap<RunContext, ...>`** across `await` (`env/r7rs/exceptions.ts:37,139-187`) corrupted concurrent fibers in `map` (`APair.ts:508-516`), causing handler cross-bleed and lost handlers, and leaving `raise-continuable` lenses unclosed.
4. **Unrecorded external / mutable channels**: runtime un-memoized macro re-expansion minting fresh pairs every run (`evaluator.ts:2957-2996`), `require` loading/spilling outside `rosetta`, `gensym` declared as `pipe` rather than `source` (`env/core/core.ts:55`), and `AJSObject` re-running JS getters across `withProvenance` wrappers (`membrane/AJSObject.ts`, `interop-access.ts:391`).

---

## 3. Locked Architectural Rulings

### Ruling 1a — `define` as Single-Assignment Assertion + Sealed Versioned Turn Frames

- **Concept**: `define` is an assertion (as in Lean/Coq/Agda), not mutation. Code before `define` cannot observe an undefined symbol; code after `define` sees it cleanly; overwriting an existing binding in the same scope is illegal.
- **Within a turn / frame**: `AmbientRuntime.prototype.bindOnce` enforces single-assignment, throwing `RedefinitionError` (`code: "E-REDEFINE"`, category `"prohibited-dynamics"`) if a binding already exists in the target frame (or in `turnDefines` within the same top-level turn).
- **Shadowing an ancestor within a turn**: If a top-level `(define x ...)` in a turn shadows a binding from an ancestor frame _after_ earlier expressions already ran in that turn, the evaluator splits onto a fresh child frame (sealing the prior frame) and evaluates the RHS before re-binding — so closures defined earlier in the same turn never observe a mutation.
- **Session turns (`LexicalScope.fresh()`)**: `execState(code, { scope })` evaluates each turn inside a fresh child `ResolvingAmbient` of the session's current frame; on exit (whenever at least one `define` executed), that turn frame is **sealed** and `scope._advanceSessionFrame(...)` points the session handle to it (preserving caller `scope` object identity `s1.scope === s2.scope`). Turn 1 closures forever capture Turn 1's sealed frame; Turn 2 `(define x 2)` shadows cleanly in Turn 2's frame without mutating Turn 1.
- **Mutual recursion**: Distinct new names defined in the same frame remain mutually recursive when called after their definitions.

### Ruling 2b — Provenance Non-Interference Law via `.origin` Identity

- `eval(P, armed)` and `eval(P, unarmed)` must agree on ALL Scheme equivalence predicates (`eq?`, `eqv?`, `equal?`, `memq`, `assq`).
- Composite `AValue`s (`APair`/`AJSArrayList`, `AVector`, `AString`, `ADict`, `ABytevector`, `AJSObject`, `AJSArray`) carry a non-enumerable `readonly origin` property (defaulting to `this`, preserved across `withProvenance` and `withLocation` clones, matching `ALambda.origin`).
- `eq()` in `src/values/structural-equal.ts` compares `.origin === .origin` for same-kind composite values. Distinct fresh allocations (`(list 1)` vs `(list 1)`, `(string-copy "abc")`) still keep distinct origins (`#f`, preserving R7RS §6.1 `r7rs-identity.test.ts`), while provenance re-stamps and `cdr` projections preserve identity (`#t`).

### Ruling 3 — Fiber-Local Dynamic Exception Extent

- `handlersByRun` WeakMap is eliminated. Exception handler stacks are immutable arrays threaded on `EvalContext.exceptionHandlers` and `CallCtx.exceptionHandlers` (plus sync-window propagation through `enterCallSite` / `wrapLambdaArgs` / `RunContext.ambient.exceptionHandlers` for JS HOFs and reverse-membrane callbacks). Concurrent `map` fibers never overwrite or observe each other's handlers across `await`.

### Ruling 4 — Pre-Execution Hygienic Macro Expansion (Phase 1.5 `expandProgram`)

- `parseProgram` feeds a deterministic Phase 1.5 hygienic `expandProgram` pass (and the same expander runs on `.scm` modules loaded by `require`), preserving source/use-site spans and assigning structural `siteId`s. Both `evaluator.ts` and `buildWireframe` consume the **same** expanded AST (fixing macro blindness in `WireframeProgram` and static `arrival-execution-graph`, and eliminating per-iteration macro re-expansion).

### Ruling 5 — Unified Storage `Σ` with Two Read Policies (`execution.md §11`)

- Decouple `RunContext.emission` and `rosetta.ts` provenance point minting from `EvalTrace` (`inv.id`).
- Record structural scheduling-invariant coordinates alongside `{ op, site, argsHash }` in every `MintRecord`.
- Unify physical storage of `ProvenanceStore`/`PayloadStore` and `RunCache`/`EffectLog` (`Σ`), while explicitly preserving two distinct read policies: coordinate lookup = deterministic history ($\gamma$, resume, provenance), `argsHash` lookup = time-bounded `view` cache / determinism oracle.

---

## 4. Six-Wave Implementation Roadmap

| Wave       | Scope                                                                                                                                                                                                                                                                                                                                                     | Primary Files                                                                                                                                                                                                                                                                                                                                               | Gate / Key Verification                                                                                |
| ---------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------ |
| **Wave 0** | Close 4 purity holes: `define` single-assignment + sealed turn frames (1a); fiber-local exception stack via `CallCtx`; `.origin` identity for provenance non-interference (2b); `gensym` `outputOrigin: "all-source"` (`effectful: false`, non-piped `output: [z.symbol]` under the schema-first model) + origin-keyed getter memoization on `AJSObject`. | `src/errors.ts`, `src/env/AmbientRuntime.ts`, `src/eval/LexicalScope.ts`, `src/eval/evaluator.ts`, `src/eval/generator-exec.ts`, `src/run/{RunContext,CallCtx}.ts`, `src/eval/dynamic-call-site.ts`, `src/env/r7rs/exceptions.ts`, `src/values/primitives/*`, `src/values/structural-equal.ts`, `src/membrane/AJS{Object,Array}.ts`, `src/env/core/core.ts` | `platonic-wave0-purity.law.test.ts` + full workspace build/typecheck/lint/test green                   |
| **Wave 1** | Phase 1.5 `expandProgram` (+ `.scm` modules in `require`), stable structural `siteId`s, prune dead `let` frames in `unevalWire`, cache parsed AST by `lensHash` (`gamma.ts` & `dataflow.ts`), add `field` node (`PathStep`, closing `car/cons` gap), collapse pure loops (`do`/`while`) into lenses.                                                      | `src/eval/exec-phases.ts`, `src/eval/syntax-rules/*`, `packages/arrival-modules/`, `src/provenance/uneval.ts`, `src/provenance/gamma.ts`, `src/provenance/wireframe/*`, `packages/arrival-execution-graph/src/dataflow.ts`                                                                                                                                  | Expanded corpus agreement + zero macro re-expansion + `car/cons` ledger gap flipped                    |
| **Wave 2** | Scheduling-invariant structural coordinates; decouple `rosetta.ts` & `provenance-hooks.ts` from `EvalTrace` (`inv.id`); `{ op, site, argsHash }` in `MintRecord`; retire `q16:` hack & FIFO `FrozenMints` guessing; unified storage `Σ` with two read policies (`§11`).                                                                                   | `src/common/symbols/rosetta.ts`, `src/eval/provenance-hooks.ts`, `src/provenance/store/*`, `src/provenance/replay.ts`, `src/run/{run-cache,penetration,effect-log}.ts`                                                                                                                                                                                      | Zero-tap live emission emits all mints; randomized scheduler yields invariant coordinate sets          |
| **Wave 3** | Defunctionalize `ALambda` (`{ siteId, formals, rest, bodyAst, captures }`); deduplicate `replay.ts` & `replay-walk.ts`; `resumeExec` (`replayProgramWithPlayback` `playback → live` with `argsHash` verification); event-sourced session snapshots + Revolve-aware checkpointing.                                                                         | `src/values/primitives/ACallable.ts`, `src/provenance/{replay,replay-walk,offload}.ts`, `src/eval/generator-exec.ts`, `src/membrane/region-scope.ts`                                                                                                                                                                                                        | DO pause/resume tests across isolates + `argsHash` divergence detection + session round-trip snapshots |
| **Wave 4** | Migrate `ResultHandle.teleological()`, `@here.build/arrival-provenance` (`why`/`where`/`how`/`dag`/`blast`/`attest` + unified `uneval`), and `@here.build/arrival-execution-graph` onto `(Wireframe, Σ)` + playback / local $\gamma$; retire `EvalTrace` to test-only P15 coherence oracle.                                                               | `packages/arrival-provenance/src/**`, `packages/arrival-execution-graph/src/**`, `packages/arrival-cli/src/run-view.ts`, `src/provenance/{trace,slice}.ts`                                                                                                                                                                                                  | Zero production `EvalTrace` re-runs; DO memory budget & P15 oracle parity green                        |
| **Wave 5** | Enable P18 automatic parallelism in `evaluateArgs` & `let` over closed handlers, invariant coordinates, immutable `define`, and partial-order `EffectLog` / `read-guard`.                                                                                                                                                                                 | `src/eval/evaluator.ts`, `src/run/{effect-log,read-guard,resource-paths}.ts`                                                                                                                                                                                                                                                                                | Randomized parallel scheduling P18 conformance + CQS partial-order laws green                          |

**Status**: Waves 0–5 are implemented and verified end-to-end across all five workspace packages (`@here.build/arrival`, `@here.build/arrival-provenance`, `@here.build/arrival-modules`, `@here.build/arrival-execution-graph`, `@here.build/arrival-cli`).
