# Migrating to 0.12 — Schema-First Provenance

In **0.12**, `@here.build/arrival` replaces the 7-role `ProvenanceRole` taxonomy (`source`, `pipe`, `sink`, `fan`, `loop`, `transparent`, `opaque`) and `withCallbackRoles(...)` with **orthogonal, schema-first contract declarations** (`RULINGS.md` R14):

- **Effectfulness is an axis (`effectful?: boolean`)**, defaulting conservatively to `true` across all contract-bearing callable symbols (`symbol.rosetta`, `symbol.native`, `symbol.sequence`, and callable `symbol.define`). Contract-less `symbol.tagless` / `symbol.taglessGuard` and constant `symbol.define` always derive `effectful: false`; pure and read-only verbs explicitly declare `effectful: false`.
- **Output origin lives on the output schema**: every output slot defaults to **`source` (genesis)**; forwarding input lineage requires explicitly wrapping the output schema (or dict field / tuple element) with **`z.pipe(schema)`**.
- **Void actions and sinks share `output: []`**: there is no `provenance: "sink"` or `[z.undefinedResult]` sentinel. A `symbol.rosetta` verb with `output: []` and `effectful !== false` automatically derives as a deferred **`sink`** under `EffectLog`.
- **Callback constraints live on `z.lambda(opts?)` / `z.procedure(..., opts?)`**: concurrency (`parallelizing`), post-return region escape (`outOfTime`), and callback purity (`effectful`, defaulting to contagious effect polymorphism).
- **Render-only callback roles moved out of core**: UI/graph callback labels (`"element-transformer" | "control" | "effect" | "accumulator"`) now live in `@here.build/arrival-execution-graph` via `executionGraphCallbackRoles(...)`.

### Who needs to change code?

| Audience                                     | What changes in 0.12                                                                                                                                                        | Start here                                                                                                                     |
| -------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------ |
| **Capability authors**                       | Replace `provenance: "..."`, wrap pure outputs in `z.pipe(...)`, switch sinks to `output: []`, update `z.lambda` → `z.lambda(...)`, align `symbol.define` purity            | [§1](#1-quick-reference-mapping-011--012), [§2](#2-step-by-step-migration-recipes), [§4](#4-migration--verification-checklist) |
| **Host / runtime consumers**                 | New `@here.build/arrival/errors` barrel (and root re-exports), `stdlibCapabilities` helper, strict `EnvCapability.define(name, spec)` argument validation                   | [§3](#3-api--sibling-package-surface-summary)                                                                                  |
| **Provenance / wireframe / graph consumers** | `provenanceMeta` replaces `provenanceRole`, `Classifier.metaOf`, `executionGraphCallbackRoles`, `SigmaStore.exportSnapshot` / `fromSnapshot`, `SigmaCrossingRecord.handled` | [§2.7](#27-execution-graph-render-roles-herebuildarrival-execution-graph), [§3](#3-api--sibling-package-surface-summary)       |

> **Three silent pitfalls (`tsc` will not catch these):**
>
> 1. **Forgetting `effectful: false`** on a pure verb leaves it effectful (`effectful: true` is now the default).
> 2. **Forgetting `z.pipe(...)`** on a pure verb's output leaves `outputOrigin: "all-source"` — minting a fresh provenance point on every call.
> 3. **Leaving `output: [z.undefinedResult]`** on a sink compiles cleanly (the schema still exists), but silently turns the verb into `all-source` (`sink: false`) and throws `ResourcePathRoleConflictError("effects-only-return")` if it declares `effects`.

---

## 1. Quick-reference mapping (0.11 → 0.12)

| 0.11 pattern                                                  | 0.12 replacement                                                                        | Notes                                                                                                 |
| ------------------------------------------------------------- | --------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------- |
| `provenance: "source"`                                        | Omit `provenance` (defaults to `effectful: true`, `outputOrigin: "all-source"`)         | For read-only / deterministic sources (e.g. `gensym`), add `effectful: false` and keep output unpiped |
| `provenance: "pipe"`                                          | `effectful: false` + `output: [z.pipe(schema)]`                                         | Every pure transforming output slot must be wrapped in `z.pipe(...)`                                  |
| `provenance: "sink", output: [z.undefinedResult]`             | `output: []` (omit `provenance`, `impl` returns `void`)                                 | `rosetta` + `output: []` + `effectful !== false` ⇒ deferred `sink` (`EffectLog`)                      |
| Void pure HOF (e.g. `for-each`)                               | `output: []`, `effectful: false`, `z.lambda({ parallelizing: true })`                   | Runs for callback effects only; host symbol itself is pure (`sink: false`)                            |
| _(new)_ Partial-genesis / mixed outputs                       | `z.dict({ kept: z.pipe(z.string), fresh: z.number })` or `[z.pipe(z.string), z.string]` | `outputOrigin: "mixed"` — mints fresh origin and forwards matching piped fields                       |
| `provenance: "fan"`                                           | `z.lambda({ parallelizing: true })` / `z.procedure(..., { parallelizing: true })`       | Combinator HOFs also set `effectful: false` + `output: [z.pipe(...)]` (or `output: []`)               |
| `withCallbackRoles(fn, ["accumulator"])` / `declaresAccChain` | Removed from core; use `opts.metadata: executionGraphCallbackRoles(["accumulator"])`    | Imported from `@here.build/arrival-execution-graph`; ignored by core provenance                       |
| `provenance: "transparent"`                                   | Deleted (`effectful: false` + `z.pipe(...)`)                                            | No transparent role; identity wrappers use `effectful: false` + `z.pipe(...)`                         |
| `provenance: "loop"` / `closure.ref.role === "loop"`          | Deleted                                                                                 | Loops are detected structurally (`binder{cycles: true}`); core infers `sink`/`pipe`/etc.              |
| `provenance: "opaque"` on capability `symbol.define`          | Honest contract (`effectful: false` vs `true`, `z.pipe(...)` vs source)                 | Port/effectful `symbol.define` compiles into `DefineTemplate` (`template-ref`) instead of `"opaque"`  |
| Bare `z.lambda`                                               | `z.lambda()` or `z.lambda({ parallelizing?, outOfTime?, effectful? })`                  | `z.lambda` is now a factory function, not a schema instance                                           |
| `ProvenanceRoleShapeError`                                    | Removed; purity/drift checks throw `ContractPurityError`                                | Bake-time drift on `symbol.define`; wireframe/replay callback checks on `validateCallbackEffects`     |

---

## 2. Step-by-step migration recipes

### 2.1 Sources (`rosetta`, `native`, `sequence`)

Because `effectful` defaults to `true` and unpiped outputs default to `source`, external/effectful sources simplify by removing `provenance: "source"`. Read-only or deterministic minting primitives keep an unpiped output and explicitly set `effectful: false`.

For `symbol.native` and `symbol.sequence` procedures whose outputs are not `all-pipe`, core's `wrapContourImpl` automatically wires minting, eager stamps, and deterministic playback — delete any manual `playback.consume` / `emitCrossingMint` / `claimRunStampId` boilerplate from `gensym`-like primitives.

```typescript
// BEFORE (0.11)
"fetch-user": symbol.rosetta`fetch-user: fetch profile by id`(
  { input: [z.string], output: [z.dict({ name: z.string })], provenance: "source" },
  async function (id) {
    return db.getUser(id);
  },
),
"gensym": symbol.native`gensym: fresh uninterned symbol`(
  { input: [], output: [z.symbol], provenance: "source" },
  function (this: CallCtx) {
    // manual playback + stamp minting + emission boilerplate
  },
),

// AFTER (0.12)
"fetch-user": symbol.rosetta`fetch-user: fetch profile by id`(
  { input: [z.string], output: [z.dict({ name: z.string })] }, // effectful: true (default), outputOrigin: "all-source"
  async function (id) {
    return db.getUser(id);
  },
),
"gensym": symbol.native`gensym: fresh uninterned symbol`(
  { input: [], output: [z.symbol], effectful: false }, // pure genesis; wrapContourImpl owns mint/playback
  function () {
    return new ASymbol(Symbol("#:g")); // or `gensym("g")` — `#:` marks ES6-symbol carriers as gensym
  },
),
```

---

### 2.2 Pure pipes (`z.pipe(...)` + `effectful: false`)

Pure transforms and accessors must declare **both**:

1. `effectful: false` (otherwise the symbol is treated as effectful).
2. `z.pipe(...)` on every output slot that forwards input lineage.

> **Common pitfall:** Omitting `z.pipe(...)` on a `symbol.rosetta` or `symbol.native` verb with `effectful: false` leaves `outputOrigin: "all-source"`, causing it to mint a fresh provenance point at every call and be classified statically as a source instead of a pipe.
>
> Always call **`z.pipe(schema)`** from `@here.build/arrival`'s `z` namespace — **not** Zod's method `schema.pipe(...)`.

```typescript
// BEFORE (0.11)
"normalize-city": symbol.rosetta`normalize-city: canonicalize a city name`(
  { input: [z.string], output: [z.string], provenance: "pipe" },
  function (city) {
    return city.trim().toLowerCase();
  },
),

// AFTER (0.12)
"normalize-city": symbol.rosetta`normalize-city: canonicalize a city name`(
  { input: [z.string], output: [z.pipe(z.string)], effectful: false },
  function (city) {
    return city.trim().toLowerCase();
  },
),
```

For multi-value outputs (`output: [z.pipe(z.string), z.pipe(z.number)]`), wrap each forwarded slot. `symbol.tagless` and `symbol.taglessGuard` have no contract slots and always derive `PURE_PIPE_META` (`effectful: false`, `outputOrigin: "all-pipe"`).

---

### 2.3 Mixed / partial-genesis outputs

When a single verb preserves some fields/slots from inputs while minting new values for others, wrap only the forwarded slots or `z.dict(shape)` fields with `z.pipe(...)`. This derives `outputOrigin: "mixed"`.

```typescript
"enrich-user": symbol.rosetta`enrich-user: keep input name and attach live score`(
  {
    input: [z.string],
    output: [
      z.dict({
        name: z.pipe(z.string), // forwards caller provenance
        score: z.number,        // minted with a fresh provenance point
      }),
    ],
  },
  async function (name) {
    return { name, score: await fetchScore(name) };
  },
),
```

---

### 2.4 Void actions & deferred sinks (`output: []`)

Replace `{ output: [z.undefinedResult], provenance: "sink" }` with `{ output: [] }`, and return `void` (`undefined` in JS) instead of `undefined` typed against `z.undefinedResult`.

| `output`             | `effectful`        | Derived behavior                                                                                                        |
| -------------------- | ------------------ | ----------------------------------------------------------------------------------------------------------------------- |
| `[]`                 | `true` _(default)_ | **`rosetta`: deferred `sink`** (`EffectLog` gathers calls when `effects` is armed); `native`/`sequence`: effectful void |
| `[]`                 | `false`            | **Pure void** (e.g. `for-each`, `raise`/`error`; never gathered as a sink)                                              |
| `[schema]` (unpiped) | `true` _(default)_ | **Effectful source** (mints origin, executes inline)                                                                    |
| `[z.pipe(schema)]`   | `false`            | **Pure pipe** (`PRINCIPLES.md` P11; forwards input provenance)                                                          |

> Remember: deferred `sink` verbs cannot declare `queries` resource paths (`ResourcePathRoleConflictError`). Verbs that read resources and return a value are sources (`output` non-empty); verbs that declare `effects` must either return void (`output: []`) or also declare `queries` (running inline as effectful sources/hybrids).
>
> **Warning:** `z.undefinedResult` still exists in `z`, so leaving `output: [z.undefinedResult]` in 0.12 silently derives `outputOrigin: "all-source"` — breaking deferred sinks (`sink: false`) and throwing `ResourcePathRoleConflictError("effects-only-return")` on `effects`-only verbs.

```typescript
// BEFORE (0.11)
"write-audit": symbol.rosetta`write-audit: record an audit line`(
  { input: [z.string], output: [z.undefinedResult], provenance: "sink", effects: (p) => [p] },
  async function (line) {
    await sink.write(line);
    return undefined;
  },
),

// AFTER (0.12)
"write-audit": symbol.rosetta`write-audit: record an audit line`(
  { input: [z.string], output: [], effects: (p) => [p] },
  async function (line) {
    await sink.write(line);
  },
),
```

---

### 2.5 Higher-order verbs & callable options (`z.lambda` / `z.procedure`)

`z.lambda` is now a factory **`z.lambda(opts?)`**, and both `z.lambda` and `z.procedure` accept **`CallableSchemaOptions`**:

```typescript
interface CallableSchemaOptions {
  readonly parallelizing?: boolean;
  readonly outOfTime?: boolean;
  readonly effectful?: boolean;
}
```

- **`parallelizing: true`** — declares that calls to this callback slot execute independent, parallelizable iterations (replaces `provenance: "fan"`).
- **`effectful?: boolean`** —
  - **Omitted (default):** enables **contagious effect polymorphism**. A higher-order call `(map f xs)` is statically and dynamically treated as effectful iff the host verb itself is effectful _or_ the passed callback `f` is effectful.
  - **`effectful: false`:** rejects effectful callbacks at wireframe build / replay (`ContractPurityError`), used by operators whose contract forbids side effects (such as ordering comparators in `sort`).
  - **`effectful: true`:** requires an effectful callback (`ContractPurityError` when given a pure lambda).
- **`outOfTime: true`** — allows the decoded callback wrapper to be invoked **after** the host symbol returns (`RegionScope.outOfTime = true` skips `RegionEscapeError` / `RegionIncompleteError` at symbol exit), while still enclosing execution in `RunContext` and failing with `RunDisposedError` after `disposeRunContext(runCtx)`.

```typescript
// BEFORE (0.11)
"my-map": symbol.sequence`my-map: apply f over xs`(
  { input: [z.lambda, z.schemeValue], output: [z.schemeValue], provenance: "fan" },
  function (args, runCtx) { /* ... */ },
),
"my-sort": symbol.rosetta`my-sort: sort xs with comparator`(
  { input: [z.procedure(z.number, z.boolean), z.list(z.number)], output: [z.list(z.number)], provenance: "pipe" },
  async function (cmp, xs) { /* ... */ },
),
"on-idle": symbol.rosetta`on-idle: schedule callback`(
  { input: [z.procedure()], output: [z.undefinedResult], provenance: "sink" },
  function (cb) { queueMicrotask(() => void cb()); },
),

// AFTER (0.12)
"my-map": symbol.sequence`my-map: apply f over xs`(
  { input: [z.lambda({ parallelizing: true }), z.schemeValue], output: [z.pipe(z.schemeValue)], effectful: false },
  function (args, runCtx) { /* ... */ },
),
"my-sort": symbol.rosetta`my-sort: sort xs with comparator`(
  {
    input: [z.procedure(z.number, z.boolean, { effectful: false }), z.list(z.number)],
    output: [z.pipe(z.list(z.number))],
    effectful: false,
  },
  async function (cmp, xs) { /* ... */ },
),
"on-idle": symbol.rosetta`on-idle: schedule callback`(
  { input: [z.procedure({ outOfTime: true })], output: [] },
  function (cb) { queueMicrotask(() => void cb()); },
),
```

Note that `z.procedure` applies `inputSchema` element-wise to each callback argument and supports both positional and options-bag forms:

- `z.procedure(inputSchema, outputSchema, { parallelizing?, outOfTime?, effectful? })`
- `z.procedure({ input?, output?, parallelizing?, outOfTime?, effectful? })`

---

### 2.6 Capability `symbol.define` contracts

In 0.12, capability-level `symbol.define` procedures participate directly in provenance derivation and compile into **`DefineTemplate`s (`template-ref`)** instead of degrading to `"opaque"`:

- Declare honest contracts on `symbol.define`: if the body reaches an effectful or port symbol (`source`/`sink`/effectful helper), omit `effectful: false` (or pass `effectful: true`) and avoid false `z.pipe(...)` claims unless output lineage truly pipes.
- Bake-time Pass-2 fixpoint drift check in capability assembly throws **`ContractPurityError`** if a `symbol.define` declares `effectful: false` (or `"all-pipe"`) while transitively reaching an effectful/port operation.
- Pure Scheme helpers (`effectful: false` + `z.pipe(...)`) must satisfy the same purity check against all symbols they call.

```typescript
"process-city": symbol.define`process-city: normalize and fetch forecast`(
  { input: [z.string], output: [z.string] }, // honest: calls effectful `forecast-for`, returns fresh result
  "(lambda (c) (forecast-for (normalize-city c)))",
),
```

---

### 2.7 Execution-graph render roles (`@here.build/arrival-execution-graph`)

Callback display categories used solely by the UI execution graph were decoupled from `@here.build/arrival`. Remove `withCallbackRoles(...)` and `declaresAccChain` and pass `opts.metadata` using `executionGraphCallbackRoles`:

```typescript
// BEFORE (0.11 — internal helper, not a @here.build/arrival root export)
import { withCallbackRoles } from "@here.build/arrival/dist/common/symbols/_bake"; // or internal import

"my-reduce": withCallbackRoles(
  symbol.sequence`my-reduce: fold left`(
    { input: [z.lambda, z.schemeValue, z.schemeValue], output: [z.schemeValue], provenance: "pipe" },
    function (args, runCtx) { /* ... */ },
  ),
  ["accumulator"],
),

// AFTER (0.12)
import { executionGraphCallbackRoles } from "@here.build/arrival-execution-graph";

"my-reduce": symbol.sequence`my-reduce: fold left`(
  { input: [z.lambda(), z.schemeValue, z.schemeValue], output: [z.pipe(z.schemeValue)], effectful: false },
  function (args, runCtx) { /* ... */ },
  { metadata: executionGraphCallbackRoles(["accumulator"]) },
),
```

Public render-role exports from `@here.build/arrival-execution-graph`: `executionGraphCallbackRoles`, `EXECUTION_GRAPH_ROLE_KEY`, and `type CallbackRole` (`"element-transformer" | "control" | "effect" | "accumulator"`). When `EXECUTION_GRAPH_ROLE_KEY` metadata is absent, the internal `resolveRenderCallbackRole` helper in `render-roles.ts` automatically checks the stdlib render table (`filter`, `find`, `sort`, `take-while`, `drop-while`, `member`, `assoc` → `"control"`; `reduce`, `reduce-right`, `fold-right`, `vector-fold`, `vector-fold-right` → `"accumulator"`) and otherwise falls back from `provenanceMeta` (`outputOrigin === "void"` → `"effect"`, else `parallelizing` → `"element-transformer"`).

---

## 3. API & sibling-package surface summary

### `@here.build/arrival` root & subpath exports

- **Removed:** `ProvenanceRole` (the only retired provenance-role export at `@here.build/arrival` root in 0.11; `withCallbackRoles`, `declaresAccChain`, and `ProvenanceRoleShapeError` were internal and are now removed).
- **Added types:** `SymbolProvenanceMeta`, `OutputOrigin`, `CallableSchemaOptions`, `CallableSlotMeta` (a discriminated union over `kind: "positional" | "rest" | "keyword"`).
- **Added helpers:** `z.pipe(schema)` (on the `z` namespace).
- **Errors (`@here.build/arrival/errors` & root re-export):** ALL public Arrival error classes — including `ContractPurityError`, `ContractSealError`, `ReplayScopeError`, `ReplayDivergenceError`, `SnapshotError`, `EpochRefusalError`, etc. — are now exported from `@here.build/arrival/errors` AND re-exported from `@here.build/arrival` root for `instanceof` checks (catch by class or `err["arrival/error-category"] === "contract-shape"`).
- **Capabilities (`@here.build/arrival/capabilities`):** Added `stdlibCapabilities` (`BASE_ROSTER`) so capability authors whose `symbol.define` / `symbol.defineSyntax` bodies call base Scheme primitives can pass `deps: [...stdlibCapabilities]`.
- **Changed:**
  - `ContractSealError.channel` narrowed to `"withContractFields"`.
  - `EnvCapability.define(name, spec)` now validates its arguments at call time and throws a descriptive `TypeError` if `name` is empty/non-string or `spec.symbols` is missing (e.g. passing a bare factory function as arg 2).

### Provenance, wireframe & sibling packages

- **`@here.build/arrival/provenance`:**
  - `Classifier.roleOf` / `DeclaredRole` → `Classifier.metaOf` / `DeclaredMeta` (`DeclaredMeta` is internal to `provenance/lineage.ts`, aliasing `SymbolProvenanceMeta`).
  - `ANativeProcedure.provenanceRole` / `ARosettaProcedure` role fields → `ARosettaProcedure.provenanceMeta: SymbolProvenanceMeta` and `ANativeProcedure.provenanceMeta: SymbolProvenanceMeta`.
  - `WireframeNode` dropped `kind: "transparent"` and `fan.callbackRoles`, and `closure.ref.role` dropped `"transparent"` and `"loop"`; `LineageNode` also no longer has `kind: "transparent"`.
  - `WireframeBuildOptions.defineFormOf?: (op: string) => SchemeValue | undefined` lowers capability `symbol.define` procedures into `DefineTemplate`s (`template-ref`) via `ANativeProcedure.defineTemplateForm`.
  - Added exports: `countCone`, `fieldCone`, `fullCone`, `countOpaqueNodes`, `isCallableEffectful`, `isEffectfulExpr`, `validateCallbackEffects`, `recordIdKey`, `burst`, `MemoryEffectLog`, and durable snapshot support (`SigmaStoreSnapshot`, `sigma.exportSnapshot()`, `SigmaStore.fromSnapshot()`, plus `markRaisedHandled` / `isRaisedHandled`).
- **`@here.build/arrival/reflect-internals`:** Added `AJSObject` and `AJSArray` exports.
- **`@here.build/arrival-execution-graph`:**
  - Added `executionGraphCallbackRoles`, `EXECUTION_GRAPH_ROLE_KEY`, and `type CallbackRole` (see [§2.7](#27-execution-graph-render-roles-herebuildarrival-execution-graph)).
  - `SigmaCrossingRecord` gained `handled?: boolean`; `SigmaProgressProjector` now resolves `guard` / `try` frames when all raised errors inside them were handled instead of leaving the frame `rejected`.
- **`@here.build/arrival-provenance`:** `(why h)` and `(where h)` in `arrival/reflect` now accept an optional `(:at <path>)` argument for sub-value provenance.

---

## 4. Migration & verification checklist

1. **Locate every 0.11 declaration** in your repository:

```bash
# 1. Explicit provenance fields on contracts
rg 'provenance:\s*"' src/

# 2. Removed types, wrappers, and errors
rg '\b(ProvenanceRole|CallbackRole|CallbackRoles|withCallbackRoles|declaresAccChain|ProvenanceRoleShapeError)\b' src/

# 3. Bare z.lambda references (must become z.lambda(...) or pass options)
rg -P '\bz\.lambda\b(?!\s*\()' src/

# 4. Old void sentinel (replace with output: [] and void return)
rg '\bundefinedResult\b' src/
```

2. **Audit pure verbs without `provenance:`**: any `symbol.rosetta` / `symbol.native` / `symbol.sequence` / callable `symbol.define` that should be pure needs both `effectful: false` and `z.pipe(...)` on forwarded outputs.
3. **Run typecheck** (`pnpm typecheck` / `tsc --noEmit`) to catch bare `z.lambda`, removed `ProvenanceRole` imports, and `output: []` return types.
4. **Run capability bake & execution tests** — watch specifically for `ContractPurityError` (a `symbol.define` or callback claiming `effectful: false` while reaching an effectful verb) and `ResourcePathRoleConflictError` (an `effects`-only verb still returning a non-empty `output`).

See [writing-capabilities.md](./writing-capabilities.md) for capability authoring rules, [environments.md](./environments.md) for contract and bake mechanics, [PROVENANCE.md](./PROVENANCE.md) for the full provenance specification, and [RULINGS.md](./RULINGS.md) (R14) for the design record.
