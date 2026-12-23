# Migration Guide — Arrival `0.14.0`

Minor release adding five core capabilities extracted from real production consumers (`kley` and `inhuman-harness-public`). All additions are backwards-compatible; existing code continues to work unchanged, while new APIs let you delete ad-hoc TS/Scheme workarounds.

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
Pass `host_call_budget` alongside `step_budget`:
```ts
const outcome = session.startExec(source, {
  step_budget: 100_000,
  host_call_budget: 20,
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
| Form | Returns | Example |
|---|---|---|
| `(clock/now-ms)` | Exact Unix ms | `1798027200000` |
| `(clock/now-unix)` | Exact Unix seconds | `1798027200` |
| `(clock/now-iso)` | UTC ISO-8601 string | `"2026-12-23T12:00:00.000Z"` |
| `(clock/after-hours h)` | Unix seconds at `now + h` hours | `(clock/after-hours 2)` |
| `(clock/iso-after-hours h)` | ISO-8601 at `now + h` hours | `(clock/iso-after-hours 2)` |
| `(clock/parse-unix iso)` | Exact Unix seconds | `(clock/parse-unix "2026-12-23T12:00:00Z")` |
| `(clock/at spec)` | Offset time in `"iso"`, `"unix"`, or `"ms"` | `(clock/at {:at "ago" :days 30 :shape "iso"})` |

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
