# Migration Guide — Arrival `0.14.0`

Minor release adding five core capabilities extracted from real production consumers (`kley` and `inhuman-harness-public`), plus a major `@here.build/arrival-cli` REPL upgrade.

## Upgrading from `0.13.x`

- **Bump all `@here.build/arrival*` packages together to `^0.14.0`.** Because packages are `0.x`, `^0.13.x` does not satisfy `0.14.0`; upgrading only one package can install duplicate copies of `@here.build/arrival`.
- **Behavioral change in `arrival repl`:** the default display lens changed from `sugarcoat` to canonical `scheme`. Pass `--sugarcoat` (or run `,lens` inside the REPL) to restore sugarcoat output.
- All engine and stdlib additions below are backwards-compatible; existing code continues to work unchanged while new APIs let you remove ad-hoc TS/Scheme workarounds.

---

## 1. Host Call Budget (`host_call_budget`)

Limits how many live `YieldHostCall` / `YieldHostProcCall` crossings a single evaluation may perform before raising a structured `E-HOST-CALL-BUDGET` door error.

### Rust (`arrival-eval`)

```rust
eval.set_host_call_budget(Some(20));

// Inspect or reset between turns / ticks:
let used = eval.host_calls();
eval.reset_host_calls();
```

### TypeScript / Wasm (`ExecOptionsJson`)

Pass `hostCallBudget` alongside `stepBudget` on `WasmEngineSession.start_exec` (also accepted by `startExecInFrame`, `startExecPrelude`, and `startApply`; `snake_case` aliases `step_budget` and `host_call_budget` are also accepted in `0.14.7`):

```ts
const outcome = wasmSession.start_exec(source, {
  stepBudget: 100_000,
  hostCallBudget: 20,
});
```

**Before:** maintaining a manual `stepCalls` counter in `AsyncLocalStorage` / per-job rig and throwing custom errors.  
**After:** enforced inside the trampoline before yielding to the host; returns `error.code === "E-HOST-CALL-BUDGET"` with a teaching hint.

---

## 2. Deterministic Clock Capability (`arrival/clock`)

Replaces ad-hoc `Date.now()` / `startedAt` host wrappers with a pure, replay-safe, `wasm32`-compatible capability anchored to an explicit `started_at_ms` Unix epoch timestamp.

### Wiring (Rust)

```rust
use arrival_eval::CapabilityNode;
use arrival_stdlib::{base_roster_nodes, clock_capability};

let mut roots = base_roster_nodes();
roots.push(CapabilityNode::rust(clock_capability(started_at_ms)));
```

### Scheme Surface

| Form                        | Returns                                     | Example                                        |
| --------------------------- | ------------------------------------------- | ---------------------------------------------- |
| `(clock/now-ms)`            | Exact Unix ms                               | `1798027200000`                                |
| `(clock/now-unix)`          | Exact Unix seconds                          | `1798027200`                                   |
| `(clock/now-iso)`           | UTC ISO-8601 string                         | `"2026-12-23T12:00:00.000Z"`                   |
| `(clock/after-hours h)`     | Unix seconds at `now + h` hours             | `(clock/after-hours 2)`                        |
| `(clock/iso-after-hours h)` | ISO-8601 at `now + h` hours                 | `(clock/iso-after-hours 2)`                    |
| `(clock/parse-unix iso)`    | Exact Unix seconds                          | `(clock/parse-unix "2026-12-23T12:00:00Z")`    |
| `(clock/at spec)`           | Offset time in `"iso"`, `"unix"`, or `"ms"` | `(clock/at {:at "ago" :days 30 :shape "iso"})` |

`clock/at` accepts `:at` (`"ago"` | `"ahead"` | `"after"` | `"now"`), optional `:days`, `:hours`, `:minutes`, `:seconds`, and `:shape` (`"iso"` default, `"unix"`, `"ms"`). All derived outputs propagate `StampedValue` provenance automatically.

---

## 3. Top-Level Form Splitting & Splicing (`split_top_level_forms` / `unwrap_top_level_forms`)

Replaces hand-rolled bracket-depth scanners over `tokenize(source, true)` and TS-side AST unwrappers.

### Splitting source text into top-level forms (`arrival-syntax`)

```rust
use arrival_syntax::split_top_level_forms;

let slices = split_top_level_forms(source);
for form in slices {
    // `form.span`: exact UTF-16 half-open [start, end]
    // `form.text`: trimmed source slice (comments & `#;` datum comments skipped)
}
```

### Splicing top-level `(begin …)`, `(list …)`, `[…]` (`arrival-core`)

```rust
use arrival_core::{read_program, unwrap_top_level_forms, TopLevelSpliceKind};

let raw = read_program(source, &mut arena)?;
let unwrapped = unwrap_top_level_forms(&raw, &arena);
// `unwrapped.forms`: flattened Vec<ValueId> preserving original spans & flags
// `unwrapped.kinds`: first-seen splice kinds (Begin / List / Vector)
// Improper forms like `(begin . x)` are left untouched so eval fails honestly.
```

---

## 4. Structured Error Fields (No More Regex Parsing)

`ArrivalError` and `WasmErrorJson` now expose structured fields directly so consumers do not need regexes like `/Unbound variable .../` or `/execution budget exceeded/`:

### Rust (`arrival-core`)

```rust
if let Some(sym) = err.symbol() {
    // Populated for UnboundVariable and RedefinitionError
}
```

### Wasm / JSON (`WasmErrorJson`)

Optional fields serialized when present:

- `code`: `"E-UNBOUND"`, `"E-HOST-CALL-BUDGET"`, `"E-BUDGET"`, etc.
- `kind`: `"unboundVariable"`, `"typeError"`, `"numericOverflow"`, `"budgetExceeded"`, `"door"`, etc.
- `symbol`: missing/redefined identifier name (`UnboundVariable`, `RedefinitionError`)
- `expected`, `got`: expected/actual types (`TypeError`)
- `op`: overflowing operator (`NumericOverflow`)

**Before:**

```ts
const m = /Unbound variable [`']?([^`'\s]+)/.exec(err.message);
```

**After:**

```ts
if (err.kind === "unboundVariable" && err.symbol) { ... }
if (err.code === "E-HOST-CALL-BUDGET") { ... }
```

---

## 5. Native Data Combinators (`deep-merge`, `join-by`, `vector-chunk`)

Added directly to `scheme/polyglot-clojure` (included in `BASE_ROSTER`) as native Rust procedures with full `StampedValue` provenance propagation.

```scheme
;; Recursive dictionary merge (variadic; non-dict right value wins)
(deep-merge {:a 1 :nested {:x 10 :y 20}}
            {:nested {:y 99 :z 30} :b 2})
; => {:a 1 :nested {:x 10 :y 99 :z 30} :b 2}

;; Hash-join two collections of dicts by key (preserves vector vs list container)
(join-by [{:id "1" :name "Alice"} {:id "2" :name "Bob"}]
         [{:id "2" :role "admin"}]
         :id)
; => #({:id "1" :name "Alice"} {:id "2" :name "Bob" :role "admin"})

;; Split a vector or list into fixed-size chunks (replaces manual take/drop loops)
(vector-chunk [1 2 3 4 5] 2)
; => #(#(1 2) #(3 4) #(5))
```

**Before:** shipping Scheme source strings for `deep-merge`, `join-by`, and `expand-batches` inside each host capability pack.  
**After:** remove the custom prelude definitions; the built-in Rust versions are available automatically in `BASE_ROSTER`.

---

## 6. CLI REPL (`@here.build/arrival-cli`)

### Default Lens & Flags

- **Default lens is now `scheme`** (previously `sugarcoat`). Use `--sugarcoat` to start in sugarcoat mode, or toggle live with `,lens`.
- Added `--banner <quote|wordmark|off>` to control the startup greeting.

```sh
# Canonical Scheme (default in 0.14.0)
arrival repl

# Opt into sugarcoat display
arrival repl --sugarcoat
```

### Interactive Completion & Inspection

- **Interactive `Tab` menu:** shows signatures and kinds, supports kebab-case acronym matching (`dm` → `deep-merge`), and live-filters as you type.
- **Type-driven argument completion:** inside a call like `(deep-merge `, `Tab` ranks matching session bindings first, then shows a `── functions returning <type> ──` section with callables formatted as `(<name> …)`. Accepting a callable automatically inserts `(<name> ` (without duplicating `(` if already typed).
- **Inline empty-argument placeholders:** unfilled parameter slots render dimmed inline hints (e.g. `extra:coll key`) directly after the cursor.
- **New REPL commands & controls:** `,env` (session bindings), `,caps` (armed capabilities), `,prov` (provenance of last result), `,reset` (fresh lexical scope), `,clear` / `Ctrl-L` (clear screen), and `Ctrl-C` (abort running evaluation or dismiss completion menu).
- **Terminal polish:** OSC 10/11 background probing now runs in raw mode so terminal replies no longer echo onto the prompt.

---

## Reference Example

A complete durable-execution ("Temporal on Arrival") example backed by Redis is included at `crates/arrival-provenance/examples/temporal_redis.rs`.
