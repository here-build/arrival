//! Flat, stackless trampoline evaluator with:
//! - Explicit heap `Vec<Frame>` (zero recursion on the Rust call stack).
//! - Proper tail calls (`Control::Apply` replaces the active frame in O(1) space).
//! - Async host suspension (`StepOutcome::YieldHostCall` / `YieldHostProcCall` / `YieldReadField`,
//!   resumed via [`Evaluator::resume_with_value`] / [`Evaluator::resume_with_error`]).
//! - Ruling 1a single-assignment `define` and ancestor-shadowing split.
//! - Ruling 3 fiber-local immutable exception handler stack (`Arc<Vec<ValueId>>`).
//! - Full R7RS/Arrival special forms (`quote`, `quasiquote`, `if`, `begin`, `define`,
//!   `lambda`, `let`, `let*`, `letrec`, `letrec*`, named `let`, `cond`, `case`, `and`,
//!   `or`, `when`, `unless`, `do`, `guard`, `try`/`catch`/`finally`).
//! - Keyword accessors (`(:key dict-or-host-obj)`), `apply` tail-call bounce,
//!   `ValueExtension` propagation, and provenance unioning (P10/P11).

use crate::bytecode::{
    BytecodeChunk, BytecodeVmState, VmExecCtx, VmExit, compile_do, compile_lambda, run_vm,
    verify_sealed_guards,
};
use crate::capability::{EvalContext, HostScheduleBuf, HostScheduleTriple, NativeOutcome, Vocabulary};
use crate::env::{
    BindError, CompiledResolutionChain, EnvStore, FastOp, FrameId, LexicalScope, LookupResult,
};
use crate::region::{RegionId, RegionTable};
use arrival_core::{
    AExact, ArrivalError, BASE_EXT_TAG, ExtensionRegistry, FastIntBuildHasher, FastIntMap,
    HostHandle, LambdaValue, MAX_SAFE_INT, MIN_SAFE_INT, OriginId, ProvSetId, SymbolId,
    ValueArena, ValueFlags, ValueId, ValuePayload,
};
use arrival_syntax::Span;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Flag bit on `ValueSlot.flags` marking a `HostObject` as a plain JS dictionary
/// (`isPlainDict: true`), distinguishing plain `{ ... }` objects from `Error` / class instances.
pub const HOST_PLAIN_DICT_FLAG: u16 = 1 << 7;

/// Terminal or suspended outcome returned by [`Evaluator::step_until_yield`].
#[derive(Debug, Clone)]
pub enum StepOutcome {
    Done(Vec<ValueId>),
    YieldHostCall {
        host_fn_id: u32,
        args: Vec<ValueId>,
        region_id: RegionId,
        is_rosetta: bool,
        call_site: Option<(Option<SymbolId>, Span)>,
        root_site: Option<(SymbolId, Span)>,
        branch_track: Vec<i32>,
    },
    YieldHostProcCall {
        realm_id: u16,
        handle_id: u32,
        args: Vec<ValueId>,
    },
    YieldReadField {
        handle: HostHandle,
        key: String,
    },
    YieldReadFieldsBatch {
        handle: HostHandle,
        keys: Option<Vec<String>>,
    },
    YieldReadMultiFieldsBatch {
        handles: Vec<HostHandle>,
        keys: Option<Vec<String>>,
    },
    Err(ArrivalError),
}

#[derive(Debug, Clone)]
enum MultiBatchResume {
    Apply {
        callee: ValueId,
        args: Vec<ValueId>,
        tail: bool,
    },
    TrampolineBuiltin {
        name: SymbolId,
        args: Vec<ValueId>,
        tail: bool,
    },
}

#[derive(Debug, Clone)]
enum RaisedValue {
    Scheme(ValueId),
    Host(ArrivalError),
}

#[derive(Debug, Clone)]
enum PendingFinally {
    Return(ValueId),
    ReturnValues(Vec<ValueId>),
    Reraise(RaisedValue),
}

#[derive(Debug, Clone)]
struct DoVar {
    name: SymbolId,
    init: ValueId,
    step: Option<ValueId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapOutputKind {
    List,
    Vector,
    String,
}

/// Snapshot produced when a `map` frame suspends on an async host yield with remaining
/// elements so the host can drive every branch concurrently via separate evaluator runs.
pub struct ParallelMapSplit {
    pub proc: ValueId,
    pub first_eval: Evaluator,
    pub first_idx: usize,
    pub remaining: Vec<(usize, ValueId, Vec<i32>)>,
    pub last_call_site: Option<(Option<SymbolId>, Span)>,
    pub current_root_site: Option<(SymbolId, Span)>,
    pub user_ast_range: Option<(u32, u32)>,
    pub handlers: Arc<Vec<ValueId>>,
    pub turn_frame: FrameId,
    pub total_steps: Arc<AtomicU64>,
    pub host_calls: Arc<AtomicU64>,
    pub step_budget: Option<u64>,
    pub host_call_budget: Option<u64>,
}

#[derive(Debug, Clone)]
enum QqTask {
    EvalNode { node: ValueId, depth: usize },
    BuildList {
        remaining: Vec<ValueId>,
        tail: ValueId,
        acc: Vec<ValueId>,
        depth: usize,
        expect_splice: bool,
        pending_pair_tag: bool,
    },
    BuildPairTail { acc: Vec<ValueId> },
    BuildVector {
        remaining: Vec<ValueId>,
        acc: Vec<ValueId>,
        depth: usize,
        expect_splice: bool,
        pending_elem: bool,
        flags: u16,
    },
    BuildDict {
        remaining: Vec<(ValueId, ValueId)>,
        acc: Vec<(ValueId, ValueId)>,
        depth: usize,
        pending_pair: Option<ValueId>,
        awaiting_val: bool,
        flags: u16,
    },
    FinishQuotedHead { head: ValueId },
}

const INLINE_ARGS: usize = 4;

/// Compact inline argument buffer avoiding heap allocation for 0–4 argument calls.
#[derive(Debug, Clone)]
enum ArgBuf {
    Inline {
        len: u8,
        items: [ValueId; INLINE_ARGS],
    },
    Heap(Vec<ValueId>),
}

const ZERO_VALUE: ValueId = ValueId(0);

impl ArgBuf {
    #[inline]
    fn empty() -> Self {
        Self::Inline {
            len: 0,
            items: [ZERO_VALUE; INLINE_ARGS],
        }
    }

    #[inline]
    fn from_1(a: ValueId) -> Self {
        Self::Inline {
            len: 1,
            items: [a, ZERO_VALUE, ZERO_VALUE, ZERO_VALUE],
        }
    }

    #[inline]
    fn from_2(a: ValueId, b: ValueId) -> Self {
        Self::Inline {
            len: 2,
            items: [a, b, ZERO_VALUE, ZERO_VALUE],
        }
    }

    #[inline]
    fn from_vec(v: Vec<ValueId>) -> Self {
        if v.len() <= INLINE_ARGS {
            let mut items = [ZERO_VALUE; INLINE_ARGS];
            for (i, &val) in v.iter().enumerate() {
                items[i] = val;
            }
            Self::Inline {
                len: v.len() as u8,
                items,
            }
        } else {
            Self::Heap(v)
        }
    }

    #[inline]
    fn push(&mut self, val: ValueId) {
        match self {
            Self::Inline { len, items } => {
                let n = *len as usize;
                if n < INLINE_ARGS {
                    items[n] = val;
                    *len += 1;
                } else {
                    let mut v = Vec::with_capacity(INLINE_ARGS + 2);
                    v.extend_from_slice(items);
                    v.push(val);
                    *self = Self::Heap(v);
                }
            }
            Self::Heap(v) => v.push(val),
        }
    }

    #[inline]
    fn as_slice(&self) -> &[ValueId] {
        match self {
            Self::Inline { len, items } => &items[..*len as usize],
            Self::Heap(v) => v.as_slice(),
        }
    }

    #[inline]
    fn into_vec(self) -> Vec<ValueId> {
        match self {
            Self::Inline { len, items } => items[..len as usize].to_vec(),
            Self::Heap(v) => v,
        }
    }
}

#[derive(Debug, Clone)]
enum Frame {
    TopLevelForms {
        remaining: Vec<ValueId>,
        results: Vec<ValueId>,
        collect: bool,
    },
    Sequence {
        remaining: Vec<ValueId>,
        env: FrameId,
        tail: bool,
    },
    If {
        consequent: ValueId,
        alternate: Option<ValueId>,
        env: FrameId,
        tail: bool,
    },
    DefineValue {
        name: SymbolId,
        env: FrameId,
        split_for_shadow: bool,
        is_top_level: bool,
        is_reserved: bool,
    },
    /// Control-flow provenance attachment (`if`, `cond`, `case`, `when`, `unless`).
    /// Propagates causal lineage WITHOUT setting `ValueFlags::CONTENT_GROUNDED` (Decision D3).
    AttachProv(ProvSetId),
    EvalCallHead {
        arg_list: ValueId,
        env: FrameId,
        tail: bool,
        call_site: Option<(Option<SymbolId>, Span)>,
    },
    EvalCallArgs {
        callee: ValueId,
        evaluated: ArgBuf,
        remaining_list: ValueId,
        env: FrameId,
        tail: bool,
        call_site: Option<(Option<SymbolId>, Span)>,
        fork_ord: Option<i32>,
    },
    EvalVector {
        evaluated: Vec<ValueId>,
        remaining: Vec<ValueId>,
        env: FrameId,
    },
    EvalDict {
        evaluated: Vec<(ValueId, ValueId)>,
        pending_key: Option<ValueId>,
        remaining: Vec<(ValueId, ValueId)>,
        env: FrameId,
    },
    LetInit {
        names: Vec<SymbolId>,
        evaluated: Vec<ValueId>,
        remaining_exprs: Vec<ValueId>,
        body: Vec<ValueId>,
        eval_env: FrameId,
        body_parent: FrameId,
        named: Option<SymbolId>,
        is_star: bool,
        tail: bool,
    },
    LetrecInit {
        names: Vec<SymbolId>,
        remaining_exprs: Vec<ValueId>,
        idx: usize,
        body: Vec<ValueId>,
        env: FrameId,
        tail: bool,
    },
    CondTest {
        rest_clauses: Vec<ValueId>,
        current_clause: Vec<ValueId>,
        env: FrameId,
        tail: bool,
        fallback_reraise: Option<RaisedValue>,
        prior_prov: ProvSetId,
    },
    CondArrow {
        tested_val: ValueId,
        tail: bool,
    },
    CaseKey {
        clauses: Vec<ValueId>,
        env: FrameId,
        tail: bool,
    },
    CaseArrow {
        key_val: ValueId,
        tail: bool,
    },
    And {
        remaining: Vec<ValueId>,
        env: FrameId,
        tail: bool,
        prev_ext: Option<ValueId>,
    },
    Or {
        remaining: Vec<ValueId>,
        env: FrameId,
        tail: bool,
        prev_ext: Option<ValueId>,
    },
    DoInit {
        vars: Vec<DoVar>,
        idx: usize,
        init_vals: Vec<ValueId>,
        test_expr: ValueId,
        result_exprs: Vec<ValueId>,
        commands: Vec<ValueId>,
        outer_env: FrameId,
        tail: bool,
    },
    DoTest {
        vars: Vec<DoVar>,
        test_expr: ValueId,
        result_exprs: Vec<ValueId>,
        commands: Vec<ValueId>,
        env: FrameId,
        tail: bool,
    },
    DoCommands {
        vars: Vec<DoVar>,
        test_expr: ValueId,
        result_exprs: Vec<ValueId>,
        commands: Vec<ValueId>,
        cmd_idx: usize,
        env: FrameId,
        tail: bool,
    },
    DoStep {
        vars: Vec<DoVar>,
        idx: usize,
        next_vals: Vec<ValueId>,
        test_expr: ValueId,
        result_exprs: Vec<ValueId>,
        commands: Vec<ValueId>,
        env: FrameId,
        tail: bool,
    },
    WhileTest {
        test: ValueId,
        body: Vec<ValueId>,
        env: FrameId,
    },
    WhileBody {
        test: ValueId,
        body: Vec<ValueId>,
        idx: usize,
        env: FrameId,
    },
    Quasiquote {
        tasks: Vec<QqTask>,
        values: Vec<ValueId>,
        env: FrameId,
    },
    Guard {
        var: SymbolId,
        clauses: Vec<ValueId>,
        env: FrameId,
        saved_handlers: Arc<Vec<ValueId>>,
        tail: bool,
    },
    Try {
        catch_var: Option<SymbolId>,
        catch_body: Option<Vec<ValueId>>,
        finally_body: Option<Vec<ValueId>>,
        env: FrameId,
        saved_handlers: Arc<Vec<ValueId>>,
        tail: bool,
    },
    Finally {
        body: Vec<ValueId>,
        env: FrameId,
        saved_handlers: Arc<Vec<ValueId>>,
    },
    FinishFinally {
        pending: PendingFinally,
    },
    RestoreHandlers {
        prev_handlers: Arc<Vec<ValueId>>,
        handler_for_continuable: bool,
    },
    RaiseNonContinuableResult,
    AwaitHostCall {
        region_id: RegionId,
        arg_prov: ProvSetId,
    },
    AwaitReadField {
        origin: OriginId,
        key: SymbolId,
        target_prov: ProvSetId,
        default: Option<ValueId>,
    },
    AwaitReadFieldsBatch {
        origin: OriginId,
        callee: ValueId,
        args: Vec<ValueId>,
        tail: bool,
    },
    AwaitReadMultiFieldsBatch {
        origins: Vec<OriginId>,
        projected_keys: Option<Vec<SymbolId>>,
        resume: MultiBatchResume,
    },
    AwaitCollectionElements {
        origin: OriginId,
        name: SymbolId,
        args: Vec<ValueId>,
        replace_idx: usize,
        as_vector: bool,
    },
    MapStep {
        proc: ValueId,
        inputs: Vec<ValueId>,
        idx: usize,
        acc: Vec<ValueId>,
        input_prov: ProvSetId,
        output_kind: MapOutputKind,
        fork_ord: i32,
    },
    AwaitParallelMap {
        prefix: Vec<ValueId>,
        input_prov: ProvSetId,
        output_kind: MapOutputKind,
    },
    FilterStep {
        proc: ValueId,
        inputs: Vec<ValueId>,
        idx: usize,
        acc: Vec<ValueId>,
        current_item: ValueId,
        input_prov: ProvSetId,
        pred_prov: ProvSetId,
        as_vector: bool,
    },
    FoldStep {
        proc: ValueId,
        inputs: Vec<ValueId>,
        idx: usize,
        input_prov: ProvSetId,
    },
    ForEachStep {
        proc: ValueId,
        lists: Vec<Vec<ValueId>>,
        min_len: usize,
        idx: usize,
    },
    ResumeBytecode(Box<BytecodeVmState>),
}

const DOOR_PROC_ID_BIT: u32 = 0x8000_0000;

fn canonicalize_ident(s: &str) -> String {
    s.chars()
        .filter(|c| *c != '-' && *c != '_' && !c.is_whitespace())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn edit_distance_at_most(a: &str, b: &str, max: usize) -> usize {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    let m = ac.len();
    let n = bc.len();
    if m.abs_diff(n) > max {
        return max + 1;
    }
    let mut prev_prev: Option<Vec<usize>> = None;
    let mut prev: Vec<usize> = (0..=n).collect();
    for i in 1..=m {
        let mut cur = Vec::with_capacity(n + 1);
        cur.push(i);
        let mut row_min = i;
        for j in 1..=n {
            let cost = usize::from(ac[i - 1] != bc[j - 1]);
            let mut v = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
            if i > 1
                && j > 1
                && let Some(ref pp) = prev_prev
                && ac[i - 1] == bc[j - 2]
                && ac[i - 2] == bc[j - 1]
            {
                v = v.min(pp[j - 2] + 1);
            }
            cur.push(v);
            if v < row_min {
                row_min = v;
            }
        }
        if row_min > max {
            return max + 1;
        }
        prev_prev = Some(prev);
        prev = cur;
    }
    prev[n]
}

fn suggest_from_vocabulary(unbound_name: &str, vocab: &HashSet<String>) -> Vec<String> {
    const SYNTH_NAMES: [&str; 2] = ["car", "cdr"];
    const MAX_SUGGESTIONS: usize = 3;

    let mut candidates: HashSet<&str> = HashSet::with_capacity(vocab.len() + SYNTH_NAMES.len());
    for &s in &SYNTH_NAMES {
        candidates.insert(s);
    }
    for key in vocab {
        if !key.starts_with('%') {
            candidates.insert(key.as_str());
        }
    }
    candidates.remove(unbound_name);

    let canonical = canonicalize_ident(unbound_name);
    let mut canonical_hits: Vec<&str> = candidates
        .iter()
        .copied()
        .filter(|c| canonicalize_ident(c) == canonical)
        .collect();
    if !canonical_hits.is_empty() {
        canonical_hits.sort_unstable();
        canonical_hits.truncate(MAX_SUGGESTIONS);
        return canonical_hits.into_iter().map(str::to_owned).collect();
    }

    if unbound_name.chars().count() < 3 {
        return Vec::new();
    }
    let mut near_hits: Vec<&str> = candidates
        .iter()
        .copied()
        .filter(|c| c.chars().count() >= 3 && edit_distance_at_most(unbound_name, c, 1) <= 1)
        .collect();
    near_hits.sort_unstable();
    near_hits.truncate(MAX_SUGGESTIONS);
    near_hits.into_iter().map(str::to_owned).collect()
}

fn idiom_routing_code(name: &str) -> Option<&'static str> {
    match name {
        "fn" => Some("E-POLYGLOT-FN"),
        "defn" => Some("E-POLYGLOT-DEFN"),
        "" | "&&" | "===" | "!==" | "!=" | "!" => Some("E-UNBOUND-JS-OPERATOR"),
        "t" => Some("E-UNBOUND-CL-T"),
        _ if name.starts_with('@') && name.len() > 1 => Some("E-UNBOUND-AT-DEREF"),
        _ => None,
    }
}

fn idiom_routing_hint(name: &str, vocab: &HashSet<String>) -> Option<String> {
    match name {
        "require" => {
            let parsers: Vec<&str> = ["parse-json", "detect-parse"]
                .into_iter()
                .filter(|p| vocab.contains(*p))
                .collect();
            if !parsers.is_empty() {
                let list = parsers
                    .iter()
                    .map(|p| format!("({p} s)"))
                    .collect::<Vec<_>>()
                    .join(" or ");
                Some(format!(
                    "the parsers are already bound here — try {list}, not require."
                ))
            } else {
                Some(
                    "there is no `require' or module import in this sandbox — all available primitives and tools are already bound directly in scope."
                        .to_string(),
                )
            }
        }
        "read-all" => {
            if vocab.contains("detect-parse") {
                Some(
                    "there is no file/port IO in this sandbox; the tool's own result is already the data — parse it with (detect-parse s)."
                        .to_string(),
                )
            } else {
                Some(
                    "there is no file/port IO in this sandbox — tool results arrive directly as in-memory values."
                        .to_string(),
                )
            }
        }
        "unquote" => Some(
            "`,` is R7RS unquote — only legal inside quasiquote (`…`). A free `,x` or `(unquote x)` \
             is evaluated as a call and fails. Scheme lists use spaces, not JS commas: write \
             (list 1 2 3), not (list 1, 2, 3). Inside `[…]` / `{…}` one comma per element \
             boundary is absorbed as a separator (docs/grammar.md §COMMA)."
                .to_string(),
        ),
        "unquote-splicing" => Some(
            "`,@` is R7RS unquote-splicing — only legal inside quasiquote (`…`). Free `,@xs` outside \
             ` is evaluated as a call and fails."
                .to_string(),
        ),
        "fn" => Some("Clojure `fn' is not bound — write `(lambda (x) ...)'.".to_string()),
        "defn" => Some(
            "Clojure `defn' is not bound — write `(define (name args ...) body ...)'.".to_string(),
        ),
        "" => Some(
            "`||' reads as an empty bar-quoted symbol, not logical OR — write `(or a b)'."
                .to_string(),
        ),
        "&&" => Some("`&&' is JS syntax — write `(and a b)'.".to_string()),
        "===" => Some(
            "`===' is JS syntax — write `(equal? a b)' (or `(= a b)' for numbers).".to_string(),
        ),
        "!==" => Some("`!==' is JS syntax — write `(not (equal? a b))'.".to_string()),
        "!=" => Some(
            "`!=' is JS/Python syntax — write `(not (equal? a b))' (or `(not (= a b))' for numbers)."
                .to_string(),
        ),
        "!" => Some("`!' is JS negation — write `(not x)'.".to_string()),
        "t" => Some(
            "Common Lisp `t' is not bound in Scheme — write `#t' for true, or `else' as the final branch of `(cond ...)'."
                .to_string(),
        ),
        _ if name.starts_with('@') && name.len() > 1 => {
            let target = &name[1..];
            Some(format!(
                "`{name}' looks like Clojure @deref — in Arrival, `@' is the dict/field accessor function: write (@ {target} :key) or (:key {target})."
            ))
        }
        _ => None,
    }
}

fn js_type_name(payload: ValuePayload) -> &'static str {
    match payload {
        ValuePayload::Exact(_) | ValuePayload::Inexact(_) => "number",
        ValuePayload::Bool(_) => "boolean",
        ValuePayload::String(_) => "string",
        ValuePayload::Symbol(_) => "symbol",
        ValuePayload::Keyword(_) => "keyword",
        ValuePayload::Char(_) => "char",
        ValuePayload::Nil => "nil",
        ValuePayload::Pair { .. } => "pair",
        ValuePayload::Vector { .. } => "vector",
        ValuePayload::Bytevector { .. } => "bytevector",
        ValuePayload::Dict { .. } => "dict",
        other => other.kind().as_str(),
    }
}

#[derive(Debug, Clone)]
enum Control {
    Eval {
        expr: ValueId,
        env: FrameId,
        tail: bool,
    },
    Apply {
        callee: ValueId,
        args: ArgBuf,
        tail: bool,
        tail_env: Option<FrameId>,
    },
    Return(ValueId),
    ReturnValues(Vec<ValueId>),
    Raise(RaisedValue),
    RunBytecode(Box<BytecodeVmState>),
    Idle(StepOutcome),
}

#[inline]
fn sym_bloom(sym: SymbolId) -> u64 {
    1u64 << (sym.0 & 63)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpecialForm {
    Quote,
    Quasiquote,
    Unquote,
    UnquoteSplicing,
    If,
    Begin,
    Define,
    Lambda,
    CaseLambda,
    Let,
    LetStar,
    Letrec,
    Cond,
    Case,
    And,
    Or,
    When,
    Unless,
    Do,
    While,
    Guard,
    Try,
    SyntaxError,
    ProhibitedDynamics,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrampolineBuiltin {
    Apply,
    Values,
    Raise,
    RaiseContinuable,
    Error,
    WithExceptionHandler,
    Map,
    Filter,
    Fold,
    ForEach,
}

#[derive(Clone)]
struct WellKnownSymbols {
    special_bloom: u64,
    trampoline_bloom: u64,
    special_forms: FastIntMap<SymbolId, SpecialForm>,
    trampoline_builtins: FastIntMap<SymbolId, TrampolineBuiltin>,
    quasiquote: SymbolId,
    unquote: SymbolId,
    unquote_splicing: SymbolId,
    begin: SymbolId,
    case_lambda_dispatch: SymbolId,
    s_else: SymbolId,
    arrow: SymbolId,
    catch: SymbolId,
    finally: SymbolId,
}

impl WellKnownSymbols {
    fn intern_all(arena: &mut ValueArena) -> Self {
        let quote = arena.intern_symbol("quote");
        let quasiquote = arena.intern_symbol("quasiquote");
        let unquote = arena.intern_symbol("unquote");
        let unquote_splicing = arena.intern_symbol("unquote-splicing");
        let s_if = arena.intern_symbol("if");
        let begin = arena.intern_symbol("begin");
        let define = arena.intern_symbol("define");
        let lambda = arena.intern_symbol("lambda");
        let case_lambda = arena.intern_symbol("case-lambda");
        let case_lambda_dispatch = arena.intern_symbol("__case-lambda-dispatch$");
        let s_let = arena.intern_symbol("let");
        let let_star = arena.intern_symbol("let*");
        let letrec = arena.intern_symbol("letrec");
        let letrec_star = arena.intern_symbol("letrec*");
        let cond = arena.intern_symbol("cond");
        let case = arena.intern_symbol("case");
        let s_else = arena.intern_symbol("else");
        let arrow = arena.intern_symbol("=>");
        let and = arena.intern_symbol("and");
        let or = arena.intern_symbol("or");
        let when = arena.intern_symbol("when");
        let unless = arena.intern_symbol("unless");
        let s_do = arena.intern_symbol("do");
        let s_while = arena.intern_symbol("while");
        let guard = arena.intern_symbol("guard");
        let s_try = arena.intern_symbol("try");
        let catch = arena.intern_symbol("catch");
        let finally = arena.intern_symbol("finally");
        let apply = arena.intern_symbol("apply");
        let values = arena.intern_symbol("values");
        let raise = arena.intern_symbol("raise");
        let raise_continuable = arena.intern_symbol("raise-continuable");
        let error = arena.intern_symbol("error");
        let with_exception_handler = arena.intern_symbol("with-exception-handler");
        let map = arena.intern_symbol("map");
        let filter = arena.intern_symbol("filter");
        let fold = arena.intern_symbol("fold");
        let foldl = arena.intern_symbol("foldl");
        let for_each = arena.intern_symbol("for-each");
        let set_bang = arena.intern_symbol("set!");
        let set_car_bang = arena.intern_symbol("set-car!");
        let set_cdr_bang = arena.intern_symbol("set-cdr!");
        let vector_set_bang = arena.intern_symbol("vector-set!");
        let string_set_bang = arena.intern_symbol("string-set!");
        let call_cc = arena.intern_symbol("call/cc");
        let call_with_cc = arena.intern_symbol("call-with-current-continuation");
        let dynamic_wind = arena.intern_symbol("dynamic-wind");
        let syntax_error = arena.intern_symbol("__srfi26-syntax-error$");
        let prohibited_extra: Vec<SymbolId> = [
            "define-macro",
            "defmacro",
            "define-record-type",
            "define-library",
            "import",
            "include",
            "include-ci",
            "cond-expand",
            "syntax-error",
            "parameterize",
            "let-values",
            "let*-values",
            "define-values",
            "syntax-case",
            "syntax-parse",
            "datum->syntax",
            "syntax->datum",
            "define-for-syntax",
            "begin-for-syntax",
            "receive",
        ]
        .into_iter()
        .map(|s| arena.intern_symbol(s))
        .collect();

        let mut special_bloom = sym_bloom(case_lambda_dispatch);
        let mut special_forms: FastIntMap<SymbolId, SpecialForm> =
            HashMap::with_capacity_and_hasher(64, FastIntBuildHasher);
        for (s, form) in [
            (quote, SpecialForm::Quote),
            (quasiquote, SpecialForm::Quasiquote),
            (unquote, SpecialForm::Unquote),
            (unquote_splicing, SpecialForm::UnquoteSplicing),
            (s_if, SpecialForm::If),
            (begin, SpecialForm::Begin),
            (define, SpecialForm::Define),
            (lambda, SpecialForm::Lambda),
            (case_lambda, SpecialForm::CaseLambda),
            (s_let, SpecialForm::Let),
            (let_star, SpecialForm::LetStar),
            (letrec, SpecialForm::Letrec),
            (letrec_star, SpecialForm::Letrec),
            (cond, SpecialForm::Cond),
            (case, SpecialForm::Case),
            (and, SpecialForm::And),
            (or, SpecialForm::Or),
            (when, SpecialForm::When),
            (unless, SpecialForm::Unless),
            (s_do, SpecialForm::Do),
            (s_while, SpecialForm::While),
            (guard, SpecialForm::Guard),
            (s_try, SpecialForm::Try),
            (set_bang, SpecialForm::ProhibitedDynamics),
            (set_car_bang, SpecialForm::ProhibitedDynamics),
            (set_cdr_bang, SpecialForm::ProhibitedDynamics),
            (vector_set_bang, SpecialForm::ProhibitedDynamics),
            (string_set_bang, SpecialForm::ProhibitedDynamics),
            (call_cc, SpecialForm::ProhibitedDynamics),
            (call_with_cc, SpecialForm::ProhibitedDynamics),
            (dynamic_wind, SpecialForm::ProhibitedDynamics),
            (syntax_error, SpecialForm::SyntaxError),
        ] {
            special_bloom |= sym_bloom(s);
            special_forms.insert(s, form);
        }
        for s in prohibited_extra {
            special_bloom |= sym_bloom(s);
            special_forms.insert(s, SpecialForm::ProhibitedDynamics);
        }

        let mut trampoline_bloom = 0u64;
        let mut trampoline_builtins: FastIntMap<SymbolId, TrampolineBuiltin> =
            HashMap::with_capacity_and_hasher(32, FastIntBuildHasher);
        for (s, builtin) in [
            (apply, TrampolineBuiltin::Apply),
            (values, TrampolineBuiltin::Values),
            (raise, TrampolineBuiltin::Raise),
            (raise_continuable, TrampolineBuiltin::RaiseContinuable),
            (error, TrampolineBuiltin::Error),
            (with_exception_handler, TrampolineBuiltin::WithExceptionHandler),
            (map, TrampolineBuiltin::Map),
            (filter, TrampolineBuiltin::Filter),
            (fold, TrampolineBuiltin::Fold),
            (foldl, TrampolineBuiltin::Fold),
            (for_each, TrampolineBuiltin::ForEach),
        ] {
            trampoline_bloom |= sym_bloom(s);
            trampoline_builtins.insert(s, builtin);
        }

        Self {
            special_bloom,
            trampoline_bloom,
            special_forms,
            trampoline_builtins,
            quasiquote,
            unquote,
            unquote_splicing,
            begin,
            case_lambda_dispatch,
            s_else,
            arrow,
            catch,
            finally,
        }
    }

    #[inline]
    fn maybe_special(&self, sym: SymbolId) -> bool {
        (self.special_bloom & sym_bloom(sym)) != 0
    }

    #[inline]
    fn classify_special(&self, sym: SymbolId) -> Option<SpecialForm> {
        self.special_forms.get(&sym).copied()
    }

    #[inline]
    fn maybe_trampoline_builtin(&self, sym: SymbolId) -> bool {
        (self.trampoline_bloom & sym_bloom(sym)) != 0
    }

    #[inline]
    fn classify_trampoline_builtin(&self, sym: SymbolId) -> Option<TrampolineBuiltin> {
        self.trampoline_builtins.get(&sym).copied()
    }
}

/// Owned, `'static`, stackless trampoline evaluator for Arrival Scheme.
pub struct Evaluator {
    arena: ValueArena,
    envs: EnvStore,
    regions: RegionTable,
    chain: Arc<CompiledResolutionChain>,
    extensions: Arc<ExtensionRegistry>,
    syms: WellKnownSymbols,
    prov_armed: bool,
    emit_meta: bool,
    pub strict: bool,
    per_form_results: bool,
    frames: Vec<Frame>,
    control: Control,
    /// Ruling 3: fiber-local immutable exception handler stack.
    handlers: Arc<Vec<ValueId>>,
    turn_frame: FrameId,
    turn_ran_expr: bool,
    turn_defines: HashSet<SymbolId>,
    total_steps: Arc<AtomicU64>,
    step_budget: Option<u64>,
    host_calls: Arc<AtomicU64>,
    host_call_budget: Option<u64>,
    last_error_stack: Vec<String>,
    last_offending_value: Option<ValueId>,
    last_call_site: Option<(Option<SymbolId>, Span)>,
    current_root_site: Option<(SymbolId, Span)>,
    user_ast_range: Option<(u32, u32)>,
    next_fork_ord: i32,
    base_branch_track: Vec<i32>,
    host_schedule: HostScheduleBuf,
    origin_batch_cache: HashMap<OriginId, ValueId>,
    recorded_gensyms: Vec<(Option<String>, String)>,
    bytecode_cache: FastIntMap<ValueId, Option<Arc<BytecodeChunk>>>,
    do_bytecode_cache: FastIntMap<ValueId, Option<Arc<BytecodeChunk>>>,
}

impl Evaluator {
    /// Construct an evaluator owning its `arena` and `envs`, ready to run turns against `chain`.
    pub fn with_state(
        mut arena: ValueArena,
        envs: EnvStore,
        chain: Arc<CompiledResolutionChain>,
        extensions: Arc<ExtensionRegistry>,
        prov_armed: bool,
    ) -> Self {
        let syms = WellKnownSymbols::intern_all(&mut arena);
        Self {
            arena,
            envs,
            regions: RegionTable::new(),
            chain,
            extensions,
            syms,
            prov_armed,
            emit_meta: false,
            strict: false,
            per_form_results: false,
            frames: Vec::new(),
            control: Control::Idle(StepOutcome::Done(Vec::new())),
            handlers: Arc::new(Vec::new()),
            turn_frame: FrameId(0),
            turn_ran_expr: false,
            turn_defines: HashSet::new(),
            total_steps: Arc::new(AtomicU64::new(0)),
            step_budget: None,
            host_calls: Arc::new(AtomicU64::new(0)),
            host_call_budget: None,
            last_error_stack: Vec::new(),
            last_offending_value: None,
            last_call_site: None,
            current_root_site: None,
            user_ast_range: None,
            next_fork_ord: 0,
            base_branch_track: Vec::new(),
            host_schedule: HostScheduleBuf::default(),
            origin_batch_cache: HashMap::new(),
            recorded_gensyms: Vec::new(),
            bytecode_cache: HashMap::with_hasher(FastIntBuildHasher),
            do_bytecode_cache: HashMap::with_hasher(FastIntBuildHasher),
        }
    }

    /// Construct an evaluator from an assembled [`Vocabulary`], returning both the evaluator
    /// and a fresh multi-turn [`LexicalScope`].
    pub fn from_vocabulary(
        vocab: &Vocabulary,
        arena: ValueArena,
        prov_armed: bool,
    ) -> (Self, LexicalScope) {
        let mut envs = EnvStore::new();
        let scope = vocab.new_session(&mut envs);
        let eval = Self::with_state(
            arena,
            envs,
            Arc::clone(vocab.chain()),
            Arc::clone(vocab.extensions()),
            prov_armed,
        );
        (eval, scope)
    }

    pub fn set_prov_armed(&mut self, armed: bool) {
        self.prov_armed = armed;
    }

    /// Clear compiled bytecode caches (must be called after GC sweeps that may recycle `ValueId`s
    /// or after shadowing `define`s in an unsealed lexical frame).
    pub fn clear_bytecode_cache(&mut self) {
        self.bytecode_cache.clear();
        self.do_bytecode_cache.clear();
    }

    pub fn bytecode_cache_len(&self) -> usize {
        self.bytecode_cache.len()
    }

    pub fn do_bytecode_cache_len(&self) -> usize {
        self.do_bytecode_cache.len()
    }

    #[cfg(test)]
    pub fn bytecode_chunks(&self) -> Vec<Arc<BytecodeChunk>> {
        self.bytecode_cache
            .values()
            .filter_map(|opt| opt.as_ref().map(Arc::clone))
            .collect()
    }

    pub fn with_emit_meta(mut self, enabled: bool) -> Self {
        self.emit_meta = enabled;
        self
    }

    pub fn emit_meta(&self) -> bool {
        self.emit_meta
    }

    pub fn prov_armed(&self) -> bool {
        self.prov_armed
    }

    pub fn step_budget(&self) -> Option<u64> {
        self.step_budget
    }

    pub fn host_call_budget(&self) -> Option<u64> {
        self.host_call_budget
    }

    pub fn host_calls(&self) -> u64 {
        self.host_calls.load(Ordering::Relaxed)
    }

    pub fn set_host_call_budget(&mut self, budget: Option<u64>) {
        self.host_call_budget = budget;
    }

    pub fn reset_host_calls(&mut self) {
        self.host_calls.store(0, Ordering::Relaxed);
    }

    pub fn set_user_ast_range(&mut self, range: Option<(u32, u32)>) {
        self.user_ast_range = range;
    }

    #[inline]
    fn is_user_ast(&self, id: ValueId) -> bool {
        if (self.arena.flags(id) & ValueFlags::USER_AST) != 0 {
            return true;
        }
        match self.user_ast_range {
            Some((start, end)) => id.0 >= start && id.0 < end,
            None => true,
        }
    }

    #[inline]
    fn track_meta(&self) -> bool {
        self.prov_armed || self.emit_meta
    }

    #[inline]
    fn is_compound_expr(&self, id: ValueId) -> bool {
        matches!(
            self.arena.slot(id).payload,
            ValuePayload::Pair { .. } | ValuePayload::Vector { .. } | ValuePayload::Dict { .. }
        )
    }

    pub fn with_strict(mut self, strict: bool) -> Self {
        self.strict = strict;
        self
    }

    pub fn set_strict(&mut self, strict: bool) {
        self.strict = strict;
    }

    pub fn strict(&self) -> bool {
        self.strict
    }

    pub fn with_per_form_results(mut self, enabled: bool) -> Self {
        self.per_form_results = enabled;
        self
    }

    pub fn set_per_form_results(&mut self, enabled: bool) {
        self.per_form_results = enabled;
    }

    pub fn per_form_results(&self) -> bool {
        self.per_form_results
    }

    pub fn set_step_budget(&mut self, budget: Option<u64>) {
        self.step_budget = budget;
    }

    pub fn total_steps(&self) -> u64 {
        self.total_steps.load(Ordering::Relaxed)
    }

    pub fn last_error_stack(&self) -> &[String] {
        &self.last_error_stack
    }

    pub fn last_offending_value(&self) -> Option<ValueId> {
        self.last_offending_value
    }

    pub fn take_host_schedules(&mut self) -> Vec<Vec<HostScheduleTriple>> {
        self.host_schedule.take_completed()
    }

    fn set_current_root_form(&mut self, form: ValueId) {
        self.current_root_site = if self.track_meta() {
            match (self.arena.slot(form).payload, self.arena.span(form)) {
                (ValuePayload::Pair { car, .. }, Some(span)) => {
                    self.arena.as_symbol(car).map(|sym| (sym, span))
                }
                _ => None,
            }
        } else {
            None
        };
    }

    pub fn arena(&self) -> &ValueArena {
        &self.arena
    }

    pub fn arena_mut(&mut self) -> &mut ValueArena {
        &mut self.arena
    }

    pub fn envs(&self) -> &EnvStore {
        &self.envs
    }

    pub fn envs_mut(&mut self) -> &mut EnvStore {
        &mut self.envs
    }

    pub fn regions(&self) -> &RegionTable {
        &self.regions
    }

    pub fn regions_mut(&mut self) -> &mut RegionTable {
        &mut self.regions
    }

    pub fn current_turn_frame(&self) -> FrameId {
        self.turn_frame
    }

    pub fn turn_had_defines(&self) -> bool {
        !self.turn_defines.is_empty()
    }

    /// Take the set of top-level symbols defined during the current turn/in-frame evaluation.
    pub fn take_turn_defines(&mut self) -> HashSet<SymbolId> {
        std::mem::take(&mut self.turn_defines)
    }

    /// Adopt the active turn frame and spilled top-level defines from a completed nested
    /// `exec_in_frame` evaluation so subsequent forms and `finish_turn` observe them.
    pub fn adopt_spilled_turn_frame(&mut self, frame: FrameId, defines: HashSet<SymbolId>) {
        if !defines.is_empty() {
            self.turn_frame = frame;
            self.envs.mark_escaped_chain(frame);
            self.turn_defines.extend(defines);
        }
    }

    /// Visit every `ValueId` and `FrameId` directly reachable from this evaluator's
    /// live/parked trampoline state (control register, stack frames, handlers, turn frame,
    /// offending value, and origin batch cache).
    ///
    /// Uses exhaustive matches with no catch-all arms so adding a new `Frame`/`Control`
    /// variant without tracing its roots is a compile-time error.
    pub fn visit_gc_roots(
        &self,
        mut on_value: impl FnMut(ValueId),
        mut on_frame: impl FnMut(FrameId),
    ) {
        on_frame(self.turn_frame);
        for &h in self.handlers.iter() {
            on_value(h);
        }
        if let Some(v) = self.last_offending_value {
            on_value(v);
        }
        for &v in self.origin_batch_cache.values() {
            on_value(v);
        }

        let visit_raised = |rv: &RaisedValue, on_value: &mut dyn FnMut(ValueId)| match rv {
            RaisedValue::Scheme(v) => on_value(*v),
            RaisedValue::Host(_) => {}
        };

        match &self.control {
            Control::Eval { expr, env, .. } => {
                on_value(*expr);
                on_frame(*env);
            }
            Control::Apply {
                callee,
                args,
                tail_env,
                ..
            } => {
                on_value(*callee);
                for &a in args.as_slice() {
                    on_value(a);
                }
                if let Some(env) = *tail_env {
                    on_frame(env);
                }
            }
            Control::Return(v) => on_value(*v),
            Control::ReturnValues(vs) => {
                for &v in vs {
                    on_value(v);
                }
            }
            Control::Raise(rv) => visit_raised(rv, &mut on_value),
            Control::RunBytecode(vm_state) => {
                vm_state.visit_gc_roots(&mut on_value, &mut on_frame);
            }
            Control::Idle(outcome) => match outcome {
                StepOutcome::Done(vs) => {
                    for &v in vs {
                        on_value(v);
                    }
                }
                StepOutcome::YieldHostCall { args, .. }
                | StepOutcome::YieldHostProcCall { args, .. } => {
                    for &v in args {
                        on_value(v);
                    }
                }
                StepOutcome::YieldReadField { .. }
                | StepOutcome::YieldReadFieldsBatch { .. }
                | StepOutcome::YieldReadMultiFieldsBatch { .. }
                | StepOutcome::Err(_) => {}
            },
        }

        for frame in &self.frames {
            match frame {
                Frame::TopLevelForms {
                    remaining, results, ..
                } => {
                    for &v in remaining {
                        on_value(v);
                    }
                    for &v in results {
                        on_value(v);
                    }
                }
                Frame::Sequence { remaining, env, .. } => {
                    for &v in remaining {
                        on_value(v);
                    }
                    on_frame(*env);
                }
                Frame::If {
                    consequent,
                    alternate,
                    env,
                    ..
                } => {
                    on_value(*consequent);
                    if let Some(alt) = *alternate {
                        on_value(alt);
                    }
                    on_frame(*env);
                }
                Frame::DefineValue { env, .. } => {
                    on_frame(*env);
                }
                Frame::AttachProv(_) => {}
                Frame::EvalCallHead { arg_list, env, .. } => {
                    on_value(*arg_list);
                    on_frame(*env);
                }
                Frame::EvalCallArgs {
                    callee,
                    evaluated,
                    remaining_list,
                    env,
                    ..
                } => {
                    on_value(*callee);
                    for &v in evaluated.as_slice() {
                        on_value(v);
                    }
                    on_value(*remaining_list);
                    on_frame(*env);
                }
                Frame::EvalVector {
                    evaluated,
                    remaining,
                    env,
                } => {
                    for &v in evaluated {
                        on_value(v);
                    }
                    for &v in remaining {
                        on_value(v);
                    }
                    on_frame(*env);
                }
                Frame::EvalDict {
                    evaluated,
                    pending_key,
                    remaining,
                    env,
                } => {
                    for &(k, v) in evaluated {
                        on_value(k);
                        on_value(v);
                    }
                    if let Some(k) = *pending_key {
                        on_value(k);
                    }
                    for &(k, v) in remaining {
                        on_value(k);
                        on_value(v);
                    }
                    on_frame(*env);
                }
                Frame::LetInit {
                    evaluated,
                    remaining_exprs,
                    body,
                    eval_env,
                    body_parent,
                    ..
                } => {
                    for &v in evaluated {
                        on_value(v);
                    }
                    for &v in remaining_exprs {
                        on_value(v);
                    }
                    for &v in body {
                        on_value(v);
                    }
                    on_frame(*eval_env);
                    on_frame(*body_parent);
                }
                Frame::LetrecInit {
                    remaining_exprs,
                    body,
                    env,
                    ..
                } => {
                    for &v in remaining_exprs {
                        on_value(v);
                    }
                    for &v in body {
                        on_value(v);
                    }
                    on_frame(*env);
                }
                Frame::CondTest {
                    rest_clauses,
                    current_clause,
                    env,
                    fallback_reraise,
                    ..
                } => {
                    for &v in rest_clauses {
                        on_value(v);
                    }
                    for &v in current_clause {
                        on_value(v);
                    }
                    on_frame(*env);
                    if let Some(rv) = fallback_reraise {
                        visit_raised(rv, &mut on_value);
                    }
                }
                Frame::CondArrow { tested_val, .. } => {
                    on_value(*tested_val);
                }
                Frame::CaseKey { clauses, env, .. } => {
                    for &v in clauses {
                        on_value(v);
                    }
                    on_frame(*env);
                }
                Frame::CaseArrow { key_val, .. } => {
                    on_value(*key_val);
                }
                Frame::And {
                    remaining,
                    env,
                    prev_ext,
                    ..
                }
                | Frame::Or {
                    remaining,
                    env,
                    prev_ext,
                    ..
                } => {
                    for &v in remaining {
                        on_value(v);
                    }
                    on_frame(*env);
                    if let Some(v) = *prev_ext {
                        on_value(v);
                    }
                }
                Frame::DoInit {
                    vars,
                    init_vals,
                    test_expr,
                    result_exprs,
                    commands,
                    outer_env,
                    ..
                } => {
                    for dv in vars {
                        on_value(dv.init);
                        if let Some(s) = dv.step {
                            on_value(s);
                        }
                    }
                    for &v in init_vals {
                        on_value(v);
                    }
                    on_value(*test_expr);
                    for &v in result_exprs {
                        on_value(v);
                    }
                    for &v in commands {
                        on_value(v);
                    }
                    on_frame(*outer_env);
                }
                Frame::DoTest {
                    vars,
                    test_expr,
                    result_exprs,
                    commands,
                    env,
                    ..
                }
                | Frame::DoCommands {
                    vars,
                    test_expr,
                    result_exprs,
                    commands,
                    env,
                    ..
                } => {
                    for dv in vars {
                        on_value(dv.init);
                        if let Some(s) = dv.step {
                            on_value(s);
                        }
                    }
                    on_value(*test_expr);
                    for &v in result_exprs {
                        on_value(v);
                    }
                    for &v in commands {
                        on_value(v);
                    }
                    on_frame(*env);
                }
                Frame::DoStep {
                    vars,
                    next_vals,
                    test_expr,
                    result_exprs,
                    commands,
                    env,
                    ..
                } => {
                    for dv in vars {
                        on_value(dv.init);
                        if let Some(s) = dv.step {
                            on_value(s);
                        }
                    }
                    for &v in next_vals {
                        on_value(v);
                    }
                    on_value(*test_expr);
                    for &v in result_exprs {
                        on_value(v);
                    }
                    for &v in commands {
                        on_value(v);
                    }
                    on_frame(*env);
                }
                Frame::WhileTest { test, body, env }
                | Frame::WhileBody {
                    test, body, env, ..
                } => {
                    on_value(*test);
                    for &v in body {
                        on_value(v);
                    }
                    on_frame(*env);
                }
                Frame::Quasiquote { tasks, values, env } => {
                    for task in tasks {
                        match task {
                            QqTask::EvalNode { node, .. } => on_value(*node),
                            QqTask::BuildList {
                                remaining,
                                tail,
                                acc,
                                ..
                            } => {
                                for &v in remaining {
                                    on_value(v);
                                }
                                on_value(*tail);
                                for &v in acc {
                                    on_value(v);
                                }
                            }
                            QqTask::BuildPairTail { acc } => {
                                for &v in acc {
                                    on_value(v);
                                }
                            }
                            QqTask::BuildVector { remaining, acc, .. } => {
                                for &v in remaining {
                                    on_value(v);
                                }
                                for &v in acc {
                                    on_value(v);
                                }
                            }
                            QqTask::BuildDict {
                                remaining,
                                acc,
                                pending_pair,
                                ..
                            } => {
                                for &(k, v) in remaining {
                                    on_value(k);
                                    on_value(v);
                                }
                                for &(k, v) in acc {
                                    on_value(k);
                                    on_value(v);
                                }
                                if let Some(k) = *pending_pair {
                                    on_value(k);
                                }
                            }
                            QqTask::FinishQuotedHead { head } => on_value(*head),
                        }
                    }
                    for &v in values {
                        on_value(v);
                    }
                    on_frame(*env);
                }
                Frame::Guard {
                    clauses,
                    env,
                    saved_handlers,
                    ..
                } => {
                    for &v in clauses {
                        on_value(v);
                    }
                    on_frame(*env);
                    for &h in saved_handlers.iter() {
                        on_value(h);
                    }
                }
                Frame::Try {
                    catch_body,
                    finally_body,
                    env,
                    saved_handlers,
                    ..
                } => {
                    if let Some(body) = catch_body {
                        for &v in body {
                            on_value(v);
                        }
                    }
                    if let Some(body) = finally_body {
                        for &v in body {
                            on_value(v);
                        }
                    }
                    on_frame(*env);
                    for &h in saved_handlers.iter() {
                        on_value(h);
                    }
                }
                Frame::Finally {
                    body,
                    env,
                    saved_handlers,
                } => {
                    for &v in body {
                        on_value(v);
                    }
                    on_frame(*env);
                    for &h in saved_handlers.iter() {
                        on_value(h);
                    }
                }
                Frame::FinishFinally { pending } => match pending {
                    PendingFinally::Return(v) => on_value(*v),
                    PendingFinally::ReturnValues(vs) => {
                        for &v in vs {
                            on_value(v);
                        }
                    }
                    PendingFinally::Reraise(rv) => visit_raised(rv, &mut on_value),
                },
                Frame::RestoreHandlers { prev_handlers, .. } => {
                    for &h in prev_handlers.iter() {
                        on_value(h);
                    }
                }
                Frame::RaiseNonContinuableResult | Frame::AwaitHostCall { .. } => {}
                Frame::AwaitReadField { default, .. } => {
                    if let Some(v) = *default {
                        on_value(v);
                    }
                }
                Frame::AwaitReadFieldsBatch { callee, args, .. } => {
                    on_value(*callee);
                    for &v in args {
                        on_value(v);
                    }
                }
                Frame::AwaitReadMultiFieldsBatch { resume, .. } => match resume {
                    MultiBatchResume::Apply { callee, args, .. } => {
                        on_value(*callee);
                        for &v in args {
                            on_value(v);
                        }
                    }
                    MultiBatchResume::TrampolineBuiltin { args, .. } => {
                        for &v in args {
                            on_value(v);
                        }
                    }
                },
                Frame::AwaitCollectionElements { args, .. } => {
                    for &v in args {
                        on_value(v);
                    }
                }
                Frame::MapStep {
                    proc, inputs, acc, ..
                } => {
                    on_value(*proc);
                    for &v in inputs {
                        on_value(v);
                    }
                    for &v in acc {
                        on_value(v);
                    }
                }
                Frame::AwaitParallelMap { prefix, .. } => {
                    for &v in prefix {
                        on_value(v);
                    }
                }
                Frame::FilterStep {
                    proc,
                    inputs,
                    acc,
                    current_item,
                    ..
                } => {
                    on_value(*proc);
                    for &v in inputs {
                        on_value(v);
                    }
                    for &v in acc {
                        on_value(v);
                    }
                    on_value(*current_item);
                }
                Frame::FoldStep { proc, inputs, .. } => {
                    on_value(*proc);
                    for &v in inputs {
                        on_value(v);
                    }
                }
                Frame::ForEachStep { proc, lists, .. } => {
                    on_value(*proc);
                    for list in lists {
                        for &v in list {
                            on_value(v);
                        }
                    }
                }
                Frame::ResumeBytecode(vm_state) => {
                    vm_state.visit_gc_roots(&mut on_value, &mut on_frame);
                }
            }
        }
    }

    pub fn into_arena(self) -> ValueArena {
        self.arena
    }

    pub fn into_arena_and_envs(self) -> (ValueArena, EnvStore) {
        (self.arena, self.envs)
    }

    /// Extract `(arena, envs)` temporarily so a nested re-entrant [`Evaluator`] can share the
    /// same heap while this frame remains suspended on a host yield.
    pub fn take_arena_and_envs(&mut self) -> (ValueArena, EnvStore) {
        (std::mem::take(&mut self.arena), std::mem::take(&mut self.envs))
    }

    /// Restore `(arena, envs)` returned by a completed nested re-entrant [`Evaluator`].
    pub fn restore_arena_and_envs(&mut self, arena: ValueArena, envs: EnvStore) {
        self.arena = arena;
        self.envs = envs;
    }

    /// Schedule a direct procedure application `(callee args...)` without reading/expanding source.
    pub fn start_apply(&mut self, callee: ValueId, args: Vec<ValueId>) {
        self.frames.clear();
        self.handlers = Arc::new(Vec::new());
        self.turn_ran_expr = false;
        self.turn_defines.clear();
        self.last_error_stack.clear();
        self.last_offending_value = None;
        self.last_call_site = None;
        self.current_root_site = None;
        self.next_fork_ord = 0;
        self.host_schedule.clear();
        self.control = Control::Apply {
            callee,
            args: ArgBuf::from_vec(args),
            tail: true,
            tail_env: None,
        };
    }

    /// Prepare a fresh turn inside `scope` and schedule `forms` for top-level evaluation.
    pub fn start_turn(&mut self, scope: &LexicalScope, forms: &[ValueId]) {
        let turn_frame = scope.begin_turn(&mut self.envs);
        self.eval_forms_in_frame(forms, turn_frame);
    }

    /// Finish a turn after `step_until_yield` returns [`StepOutcome::Done`], advancing `scope`
    /// if any top-level `define` ran.
    pub fn finish_turn(&mut self, scope: &mut LexicalScope) {
        let had_defines = self.turn_had_defines();
        scope.commit_turn(&mut self.envs, self.turn_frame, had_defines);
    }

    /// Schedule top-level `forms` inside `turn_frame` (resets per-turn tracking).
    pub fn eval_forms_in_frame(&mut self, forms: &[ValueId], turn_frame: FrameId) {
        self.frames.clear();
        self.handlers = Arc::new(Vec::new());
        self.turn_frame = turn_frame;
        self.envs.mark_escaped_chain(turn_frame);
        self.turn_ran_expr = false;
        self.turn_defines.clear();
        self.last_error_stack.clear();
        self.last_offending_value = None;
        self.last_call_site = None;
        self.current_root_site = None;
        self.next_fork_ord = 0;
        self.base_branch_track.clear();
        self.host_schedule.clear();

        if forms.is_empty() {
            let out = if self.per_form_results {
                Vec::new()
            } else {
                vec![self.arena.void()]
            };
            self.control = Control::Idle(StepOutcome::Done(out));
            return;
        }
        let first = forms[0];
        let mut remaining = forms[1..].to_vec();
        remaining.reverse();
        self.set_current_root_form(first);
        if !remaining.is_empty() || self.per_form_results {
            self.frames.push(Frame::TopLevelForms {
                remaining,
                results: Vec::new(),
                collect: self.per_form_results,
            });
        }
        self.control = Control::Eval {
            expr: first,
            env: turn_frame,
            tail: true,
        };
    }

    pub fn set_base_branch_track(&mut self, track: Vec<i32>) {
        self.base_branch_track = track;
    }

    pub fn base_branch_track(&self) -> &[i32] {
        &self.base_branch_track
    }

    /// Compute the effective branch track at the current suspension point (base track plus
    /// any enclosing `MapStep` / parallel `EvalCallArgs` frames).
    pub fn current_branch_track(&self) -> Vec<i32> {
        let mut branch_track = self.base_branch_track.clone();
        if self.track_meta() {
            for frame in &self.frames {
                match frame {
                    Frame::MapStep { fork_ord, idx, .. } => {
                        branch_track.push(*fork_ord);
                        branch_track.push(-1);
                        branch_track.push(*idx as i32);
                    }
                    Frame::EvalCallArgs {
                        fork_ord: Some(ord),
                        evaluated,
                        ..
                    } => {
                        branch_track.push(*ord);
                        branch_track.push(-1);
                        branch_track.push(evaluated.as_slice().len() as i32);
                    }
                    _ => {}
                }
            }
        }
        branch_track
    }

    /// Drain recorded `(prefix, generated_symbol)` pairs produced by `(gensym ...)` calls.
    pub fn drain_recorded_gensyms(&mut self) -> Vec<(Option<String>, String)> {
        std::mem::take(&mut self.recorded_gensyms)
    }

    pub fn has_parallel_map_frame(&self) -> bool {
        self.frames
            .iter()
            .any(|f| matches!(f, Frame::MapStep { idx, inputs, .. } if idx + 1 < inputs.len()))
    }

    /// Split the outermost suspended `MapStep` frame that still has remaining elements into:
    /// - `self` awaiting completion via `Frame::AwaitParallelMap`
    /// - `first_eval` holding the already-suspended continuation for element `idx`
    /// - `remaining` `(element_idx, element_val, branch_track)` entries for `idx + 1 .. len`.
    pub fn try_split_map_fanout(&mut self) -> Option<ParallelMapSplit> {
        let map_pos = self.frames.iter().position(
            |f| matches!(f, Frame::MapStep { idx, inputs, .. } if idx + 1 < inputs.len()),
        )?;

        let mut prefix_track = self.base_branch_track.clone();
        if self.track_meta() {
            for frame in &self.frames[..map_pos] {
                match frame {
                    Frame::MapStep { fork_ord, idx, .. } => {
                        prefix_track.push(*fork_ord);
                        prefix_track.push(-1);
                        prefix_track.push(*idx as i32);
                    }
                    Frame::EvalCallArgs {
                        fork_ord: Some(ord),
                        evaluated,
                        ..
                    } => {
                        prefix_track.push(*ord);
                        prefix_track.push(-1);
                        prefix_track.push(evaluated.as_slice().len() as i32);
                    }
                    _ => {}
                }
            }
        }

        let tail_frames = self.frames.split_off(map_pos + 1);
        let Some(Frame::MapStep {
            proc,
            inputs,
            idx,
            acc,
            input_prov,
            output_kind,
            fork_ord,
        }) = self.frames.pop()
        else {
            unreachable!("map_pos pointed to Frame::MapStep");
        };

        self.frames.push(Frame::AwaitParallelMap {
            prefix: acc,
            input_prov,
            output_kind,
        });

        let mut first_track = prefix_track.clone();
        if self.track_meta() {
            first_track.push(fork_ord);
            first_track.push(-1);
            first_track.push(idx as i32);
        }

        let remaining: Vec<(usize, ValueId, Vec<i32>)> = inputs[idx + 1..]
            .iter()
            .enumerate()
            .map(|(offset, &item)| {
                let elem_idx = idx + 1 + offset;
                let mut track = prefix_track.clone();
                if self.track_meta() {
                    track.push(fork_ord);
                    track.push(-1);
                    track.push(elem_idx as i32);
                }
                (elem_idx, item, track)
            })
            .collect();

        let first_eval = Evaluator {
            arena: ValueArena::default(),
            envs: EnvStore::default(),
            regions: self.regions.clone(),
            chain: Arc::clone(&self.chain),
            extensions: Arc::clone(&self.extensions),
            syms: self.syms.clone(),
            prov_armed: self.prov_armed,
            emit_meta: self.emit_meta,
            strict: self.strict,
            per_form_results: false,
            frames: tail_frames,
            control: self.control.clone(),
            handlers: Arc::clone(&self.handlers),
            turn_frame: self.turn_frame,
            turn_ran_expr: self.turn_ran_expr,
            turn_defines: HashSet::new(),
            total_steps: Arc::clone(&self.total_steps),
            step_budget: self.step_budget,
            host_calls: Arc::clone(&self.host_calls),
            host_call_budget: self.host_call_budget,
            last_error_stack: Vec::new(),
            last_offending_value: None,
            last_call_site: self.last_call_site,
            current_root_site: self.current_root_site,
            user_ast_range: self.user_ast_range,
            next_fork_ord: self.next_fork_ord,
            base_branch_track: first_track,
            host_schedule: std::mem::take(&mut self.host_schedule),
            origin_batch_cache: self.origin_batch_cache.clone(),
            recorded_gensyms: Vec::new(),
            bytecode_cache: HashMap::with_hasher(FastIntBuildHasher),
            do_bytecode_cache: HashMap::with_hasher(FastIntBuildHasher),
        };

        Some(ParallelMapSplit {
            proc,
            first_eval,
            first_idx: idx,
            remaining,
            last_call_site: self.last_call_site,
            current_root_site: self.current_root_site,
            user_ast_range: self.user_ast_range,
            handlers: Arc::clone(&self.handlers),
            turn_frame: self.turn_frame,
            total_steps: Arc::clone(&self.total_steps),
            host_calls: Arc::clone(&self.host_calls),
            step_budget: self.step_budget,
            host_call_budget: self.host_call_budget,
        })
    }

    /// Seed inherited call-site metadata, exception handlers, turn frame, and shared
    /// budget counters for a child evaluator spawned by parallel `map`.
    #[allow(clippy::too_many_arguments)]
    pub fn set_parallel_branch_context(
        &mut self,
        last_call_site: Option<(Option<SymbolId>, Span)>,
        current_root_site: Option<(SymbolId, Span)>,
        user_ast_range: Option<(u32, u32)>,
        handlers: Arc<Vec<ValueId>>,
        turn_frame: FrameId,
        total_steps: Arc<AtomicU64>,
        host_calls: Arc<AtomicU64>,
        step_budget: Option<u64>,
        host_call_budget: Option<u64>,
    ) {
        self.last_call_site = last_call_site;
        self.current_root_site = current_root_site;
        self.user_ast_range = user_ast_range;
        self.handlers = handlers;
        self.turn_frame = turn_frame;
        self.envs.mark_escaped_chain(turn_frame);
        self.total_steps = total_steps;
        self.host_calls = host_calls;
        self.step_budget = step_budget;
        self.host_call_budget = host_call_budget;
    }

    /// Seed inherited call-site metadata for a child evaluator spawned by parallel `map`.
    pub fn set_parallel_call_context(
        &mut self,
        last_call_site: Option<(Option<SymbolId>, Span)>,
        current_root_site: Option<(SymbolId, Span)>,
        user_ast_range: Option<(u32, u32)>,
    ) {
        self.last_call_site = last_call_site;
        self.current_root_site = current_root_site;
        self.user_ast_range = user_ast_range;
    }

    /// Resume a parent evaluator suspended on `Frame::AwaitParallelMap` with the ordered
    /// branch result values (`idx .. inputs.len()`).
    pub fn resume_parallel_map(&mut self, branch_results: Vec<ValueId>) -> Result<(), ArrivalError> {
        let Some(frame) = self.frames.pop() else {
            return Err(ArrivalError::door_with_code(
                "E-INVALID-RESUME",
                "resume_parallel_map called when evaluator is not suspended",
            ));
        };
        match frame {
            Frame::AwaitParallelMap {
                mut prefix,
                input_prov,
                output_kind,
            } => {
                prefix.extend(branch_results);
                self.control = self.finalize_map_result(output_kind, prefix, input_prov);
                Ok(())
            }
            other => {
                self.frames.push(other);
                Err(ArrivalError::door_with_code(
                    "E-INVALID-RESUME",
                    "resume_parallel_map called when top frame is not awaiting parallel map",
                ))
            }
        }
    }

    fn finalize_map_result(
        &mut self,
        output_kind: MapOutputKind,
        acc: Vec<ValueId>,
        input_prov: ProvSetId,
    ) -> Control {
        let result = match output_kind {
            MapOutputKind::List => self.arena.alloc_list(&acc),
            MapOutputKind::Vector => self.arena.alloc_vector(&acc, ValueFlags::NONE),
            MapOutputKind::String => {
                let mut s = String::with_capacity(acc.len());
                for &item in &acc {
                    if let Some(c) = self.arena.as_char(item) {
                        s.push(c);
                    } else if let Some(part) = self.arena.as_string(item) {
                        s.push_str(part);
                    } else {
                        return Control::Raise(RaisedValue::Host(ArrivalError::type_error(
                            "char",
                            self.arena.kind(item).as_str(),
                            "map on string: callback must return a char",
                        )));
                    }
                }
                self.arena.alloc_string(s)
            }
        };
        let out = if self.prov_armed && input_prov != arrival_core::EMPTY_PROVENANCE {
            self.arena.merge_provenance(result, input_prov)
        } else {
            result
        };
        Control::Return(out)
    }

    /// If suspended on [`StepOutcome::YieldReadField`] or [`StepOutcome::YieldReadFieldsBatch`],
    /// return the container's `OriginId`.
    pub fn pending_read_field_origin(&self) -> Option<OriginId> {
        match self.frames.last() {
            Some(Frame::AwaitReadField { origin, .. })
            | Some(Frame::AwaitReadFieldsBatch { origin, .. })
            | Some(Frame::AwaitCollectionElements { origin, .. }) => Some(*origin),
            _ => None,
        }
    }

    /// True if the evaluator is currently suspended on [`StepOutcome::YieldReadFieldsBatch`].
    pub fn is_awaiting_batch_fields(&self) -> bool {
        matches!(self.frames.last(), Some(Frame::AwaitReadFieldsBatch { .. }))
    }

    /// True if the evaluator is currently suspended on [`StepOutcome::YieldReadMultiFieldsBatch`].
    pub fn is_awaiting_multi_batch_fields(&self) -> bool {
        matches!(
            self.frames.last(),
            Some(Frame::AwaitReadMultiFieldsBatch { .. })
        )
    }

    /// If suspended on [`StepOutcome::YieldReadMultiFieldsBatch`], return the container `OriginId`s
    /// in handle order.
    pub fn pending_read_multi_field_origins(&self) -> Option<&[OriginId]> {
        match self.frames.last() {
            Some(Frame::AwaitReadMultiFieldsBatch { origins, .. }) => Some(origins.as_slice()),
            _ => None,
        }
    }

    /// Resume a suspended [`StepOutcome::YieldReadMultiFieldsBatch`] by populating
    /// `origin_read_cache` (and `origin_batch_cache` when `projected_keys` is `None`)
    /// for all handles in one shot, then resuming the suspended native or HOF operation.
    pub fn resume_with_multi_batch_fields(
        &mut self,
        batches: Vec<Vec<(SymbolId, ValueId)>>,
    ) -> Result<(), ArrivalError> {
        let Some(frame) = self.frames.pop() else {
            return Err(ArrivalError::door_with_code(
                "E-INVALID-RESUME",
                "resume_with_multi_batch_fields called when evaluator is not suspended",
            ));
        };
        let Frame::AwaitReadMultiFieldsBatch {
            origins,
            projected_keys,
            resume,
        } = frame
        else {
            self.frames.push(frame);
            return Err(ArrivalError::door_with_code(
                "E-INVALID-RESUME",
                "resume_with_multi_batch_fields called when top frame is not awaiting multi batch fields",
            ));
        };
        if batches.len() != origins.len() {
            let expected = origins.len();
            let got = batches.len();
            self.frames.push(Frame::AwaitReadMultiFieldsBatch {
                origins,
                projected_keys,
                resume,
            });
            return Err(ArrivalError::door_with_code(
                "E-INVALID-RESUME",
                format!(
                    "resume_with_multi_batch_fields expected {expected} handle batches, got {got}"
                ),
            ));
        }
        for (origin, entries) in origins.into_iter().zip(batches.into_iter()) {
            if let Some(ref pkeys) = projected_keys {
                for (key_sym, val_id) in entries {
                    self.arena.cache_origin_field(origin, key_sym, val_id);
                }
                for &pk in pkeys {
                    if self.arena.get_cached_origin_field(origin, pk).is_none() {
                        self.arena.cache_origin_field(origin, pk, ValueArena::NIL_ID);
                    }
                }
            } else {
                let mut dict_entries = Vec::with_capacity(entries.len());
                for (key_sym, val_id) in entries {
                    self.arena.cache_origin_field(origin, key_sym, val_id);
                    let k_id = self.arena.alloc_keyword_id(key_sym);
                    dict_entries.push((k_id, val_id));
                }
                let dict_id = self.arena.alloc_dict(&dict_entries, ValueFlags::NONE);
                self.origin_batch_cache.insert(origin, dict_id);
            }
        }
        match resume {
            MultiBatchResume::Apply { callee, args, tail } => {
                self.control = Control::Apply {
                    callee,
                    args: ArgBuf::from_vec(args),
                    tail,
                    tail_env: None,
                };
            }
            MultiBatchResume::TrampolineBuiltin { name, args, tail } => {
                if let Some(ctrl) = self.try_dispatch_trampoline_builtin(name, &args, tail) {
                    self.control = ctrl;
                } else {
                    return Err(ArrivalError::door_with_code(
                        "E-INVALID-RESUME",
                        "resume_with_multi_batch_fields failed to resume trampoline builtin",
                    ));
                }
            }
        }
        Ok(())
    }

    /// Resume a suspended [`StepOutcome::YieldReadFieldsBatch`] by populating
    /// `origin_read_cache` and `origin_batch_cache` for all returned keys in one shot.
    pub fn resume_with_batch_fields(
        &mut self,
        entries: Vec<(SymbolId, ValueId)>,
    ) -> Result<(), ArrivalError> {
        let Some(frame) = self.frames.pop() else {
            return Err(ArrivalError::door_with_code(
                "E-INVALID-RESUME",
                "resume_with_batch_fields called when evaluator is not suspended",
            ));
        };
        let Frame::AwaitReadFieldsBatch {
            origin,
            callee,
            args,
            tail,
        } = frame
        else {
            self.frames.push(frame);
            return Err(ArrivalError::door_with_code(
                "E-INVALID-RESUME",
                "resume_with_batch_fields called when top frame is not awaiting batch fields",
            ));
        };
        let mut dict_entries = Vec::with_capacity(entries.len());
        for (key_sym, val_id) in entries {
            self.arena.cache_origin_field(origin, key_sym, val_id);
            let k_id = self.arena.alloc_keyword_id(key_sym);
            dict_entries.push((k_id, val_id));
        }
        let dict_id = self.arena.alloc_dict(&dict_entries, ValueFlags::NONE);
        self.origin_batch_cache.insert(origin, dict_id);
        self.control = Control::Apply {
            callee,
            args: ArgBuf::from_vec(args),
            tail,
            tail_env: None,
        };
        Ok(())
    }

    /// Resume a suspended [`StepOutcome::YieldHostCall`], [`StepOutcome::YieldHostProcCall`],
    /// or [`StepOutcome::YieldReadField`] with a host-supplied [`ValueId`].
    pub fn resume_with_value(&mut self, value: ValueId) -> Result<(), ArrivalError> {
        let Some(frame) = self.frames.pop() else {
            return Err(ArrivalError::door_with_code(
                "E-INVALID-RESUME",
                "resume_with_value called when evaluator is not suspended",
            ));
        };
        match frame {
            Frame::AwaitHostCall {
                region_id,
                arg_prov,
            } => {
                if let Err(err) = self.regions.close_region(region_id) {
                    self.control = Control::Raise(RaisedValue::Host(err));
                    return Ok(());
                }
                let val = if self.prov_armed && arg_prov != arrival_core::EMPTY_PROVENANCE {
                    self.arena.merge_provenance(value, arg_prov)
                } else {
                    value
                };
                self.control = Control::Return(val);
                Ok(())
            }
            Frame::AwaitReadField {
                origin,
                key,
                target_prov,
                default,
            } => {
                self.arena.cache_origin_field(origin, key, value);
                let effective = if matches!(self.arena.slot(value).payload, ValuePayload::Nil) {
                    default.unwrap_or(value)
                } else {
                    value
                };
                let out = if self.prov_armed && target_prov != arrival_core::EMPTY_PROVENANCE {
                    self.arena.merge_provenance(effective, target_prov)
                } else {
                    effective
                };
                self.control = Control::Return(out);
                Ok(())
            }
            Frame::AwaitCollectionElements {
                origin: _,
                name,
                mut args,
                replace_idx,
                as_vector,
            } => {
                let orig = args[replace_idx];
                let orig_prov = if self.prov_armed {
                    self.arena.prov(orig)
                } else {
                    arrival_core::EMPTY_PROVENANCE
                };
                let converted = if as_vector {
                    let (mut elems, _) = self.arena.split_list(value);
                    if self.prov_armed && orig_prov != arrival_core::EMPTY_PROVENANCE {
                        for e in &mut elems {
                            *e = self.arena.merge_provenance(*e, orig_prov);
                        }
                    }
                    self.arena.alloc_vector(&elems, ValueFlags::NONE)
                } else if self.prov_armed && orig_prov != arrival_core::EMPTY_PROVENANCE {
                    let (mut elems, _) = self.arena.split_list(value);
                    for e in &mut elems {
                        *e = self.arena.merge_provenance(*e, orig_prov);
                    }
                    self.alloc_list_with_spine_prov(&elems, orig_prov)
                } else {
                    value
                };
                let next_val = if self.prov_armed && orig_prov != arrival_core::EMPTY_PROVENANCE {
                    self.arena.merge_provenance(converted, orig_prov)
                } else {
                    converted
                };
                args[replace_idx] = next_val;
                if let Some(ctrl) = self.try_dispatch_trampoline_builtin(name, &args, false) {
                    self.control = ctrl;
                } else {
                    self.control = Control::Return(next_val);
                }
                Ok(())
            }
            other => {
                self.frames.push(other);
                Err(ArrivalError::door_with_code(
                    "E-INVALID-RESUME",
                    "resume_with_value called when top frame is not awaiting host",
                ))
            }
        }
    }

    /// Resume a suspended host yield with an [`ArrivalError`], entering the fiber-local
    /// exception handler stack (`guard` / `try` / `with-exception-handler`).
    pub fn resume_with_error(&mut self, err: ArrivalError) -> Result<(), ArrivalError> {
        let Some(frame) = self.frames.pop() else {
            return Err(ArrivalError::door_with_code(
                "E-INVALID-RESUME",
                "resume_with_error called when evaluator is not suspended",
            ));
        };
        match frame {
            Frame::AwaitHostCall { region_id, .. } => {
                // Always mark the region closed on error unwind; preserve the original host error.
                let _ = self.regions.close_region(region_id);
                self.control = Control::Raise(RaisedValue::Host(err));
                Ok(())
            }
            Frame::AwaitReadField { .. }
            | Frame::AwaitReadFieldsBatch { .. }
            | Frame::AwaitReadMultiFieldsBatch { .. }
            | Frame::AwaitCollectionElements { .. }
            | Frame::AwaitParallelMap { .. } => {
                self.control = Control::Raise(RaisedValue::Host(err));
                Ok(())
            }
            other => {
                self.frames.push(other);
                Err(ArrivalError::door_with_code(
                    "E-INVALID-RESUME",
                    "resume_with_error called when top frame is not awaiting host",
                ))
            }
        }
    }

    /// Schedule an uncatchable host error (`BudgetExceeded` / `Aborted`) on the active
    /// trampoline so `try`/`catch`, `guard`, and `with-exception-handler` are bypassed
    /// while `finally` blocks still unwind cleanly.
    pub fn raise_uncatchable(&mut self, err: ArrivalError) {
        self.control = Control::Raise(RaisedValue::Host(err));
    }

    /// Run the flat stackless trampoline until completion, error, host yield, or step budget.
    pub fn step_until_yield(&mut self, max_steps: Option<u64>) -> StepOutcome {
        self.step_loop(max_steps, None)
            .expect("step_loop without slice_steps never returns None")
    }

    /// Run the flat stackless trampoline for at most `slice_steps` steps. Returns `None`
    /// when the slice expires with the trampoline still active so the host can check
    /// wall-clock budgets / `AbortSignal` and resume via another call to `step_slice`.
    pub fn step_slice(&mut self, slice_steps: u64, max_steps: Option<u64>) -> Option<StepOutcome> {
        self.step_loop(max_steps, Some(slice_steps))
    }

    fn step_loop(
        &mut self,
        max_steps: Option<u64>,
        slice_steps: Option<u64>,
    ) -> Option<StepOutcome> {
        let mut local_steps: u64 = 0;
        let mut ctrl = std::mem::replace(
            &mut self.control,
            Control::Idle(StepOutcome::Done(Vec::new())),
        );
        let total_budget = self.step_budget;

        loop {
            if let Control::Idle(outcome) = ctrl {
                self.control = Control::Idle(outcome.clone());
                return Some(outcome);
            }

            if let Some(limit) = max_steps
                && local_steps >= limit
            {
                let err = ArrivalError::budget_exceeded(format!(
                    "step limit exceeded ({limit} steps in this slice)"
                ));
                self.control = Control::Idle(StepOutcome::Err(err.clone()));
                return Some(StepOutcome::Err(err));
            }
            if let Some(total_limit) = total_budget
                && self.total_steps.load(Ordering::Relaxed) >= total_limit
            {
                let err = ArrivalError::budget_exceeded(format!(
                    "total execution budget exceeded ({total_limit} steps)"
                ));
                self.control = Control::Idle(StepOutcome::Err(err.clone()));
                return Some(StepOutcome::Err(err));
            }
            if let Some(slice) = slice_steps
                && local_steps >= slice
            {
                self.control = ctrl;
                return None;
            }

            local_steps = local_steps.saturating_add(1);
            self.total_steps.fetch_add(1, Ordering::Relaxed);

            ctrl = match ctrl {
                Control::Eval { expr, env, tail } => self.step_eval(expr, env, tail),
                Control::Apply {
                    callee,
                    args,
                    tail,
                    tail_env,
                } => self.step_apply(callee, args, tail, tail_env),
                Control::Return(val) => self.step_return(val, None),
                Control::ReturnValues(vals) => {
                    let primary = vals.first().copied().unwrap_or_else(|| self.arena.void());
                    self.step_return(primary, Some(vals))
                }
                Control::Raise(raised) => self.step_raise(raised),
                Control::RunBytecode(vm_state) => {
                    let mut step_cap = u64::MAX;
                    if let Some(limit) = max_steps {
                        step_cap = step_cap.min(limit.saturating_sub(local_steps));
                    }
                    if let Some(total_limit) = total_budget {
                        let cur = self.total_steps.load(Ordering::Relaxed);
                        step_cap = step_cap.min(total_limit.saturating_sub(cur));
                    }
                    if let Some(slice) = slice_steps {
                        step_cap = step_cap.min(slice.saturating_sub(local_steps));
                    }
                    let step_cap = step_cap.max(1);
                    let mut vm_steps: u64 = 0;
                    let track_meta = self.track_meta();
                    let exit = {
                        let mut vm_ctx = VmExecCtx {
                            arena: &mut self.arena,
                            envs: &mut self.envs,
                            chain: &self.chain,
                            extensions: &self.extensions,
                            host_schedule: &mut self.host_schedule,
                            bytecode_cache: &mut self.bytecode_cache,
                            turn_frame: self.turn_frame,
                            strict: self.strict,
                            emit_meta: self.emit_meta,
                            track_meta,
                            step_cap,
                        };
                        run_vm(*vm_state, &mut vm_ctx, &mut vm_steps)
                    };
                    local_steps = local_steps.saturating_add(vm_steps);
                    self.total_steps.fetch_add(vm_steps, Ordering::Relaxed);
                    match exit {
                        VmExit::Done(val) => Control::Return(val),
                        VmExit::StepCapHit { state, .. } => {
                            self.frames.push(Frame::ResumeBytecode(state));
                            Control::Return(self.arena.void())
                        }
                        VmExit::Raise(err) => Control::Raise(RaisedValue::Host(err)),
                        VmExit::SuspendYieldHostCall {
                            state,
                            host_fn_id,
                            args,
                            is_rosetta,
                        } => {
                            self.frames.push(Frame::ResumeBytecode(state));
                            self.yield_host_call(host_fn_id, args, is_rosetta, false)
                        }
                        VmExit::SuspendYieldReadField {
                            state,
                            handle,
                            origin,
                            key,
                        } => {
                            self.frames.push(Frame::ResumeBytecode(state));
                            self.yield_read_field_with_origin(
                                handle,
                                origin,
                                key,
                                arrival_core::EMPTY_PROVENANCE,
                                None,
                            )
                        }
                        VmExit::SuspendTailCall {
                            state,
                            callee,
                            args,
                        } => {
                            self.frames.push(Frame::ResumeBytecode(state));
                            Control::Apply {
                                callee,
                                args: ArgBuf::from_vec(args),
                                tail: false,
                                tail_env: None,
                            }
                        }
                        VmExit::DirectTailCall { callee, args } => Control::Apply {
                            callee,
                            args: ArgBuf::from_vec(args),
                            tail: true,
                            tail_env: None,
                        },
                    }
                }
                Control::Idle(outcome) => {
                    self.control = Control::Idle(outcome.clone());
                    return Some(outcome);
                }
            };
        }
    }

    fn is_truthy(&self, id: ValueId) -> bool {
        !matches!(self.arena.slot(id).payload, ValuePayload::Bool(false))
    }

    fn host_error_to_scheme(&mut self, err: &ArrivalError) -> ValueId {
        let err_kw = self.arena.alloc_keyword("error");
        let code_kw = self.arena.alloc_keyword("code");
        let msg_kw = self.arena.alloc_keyword("message");
        let code_val = self.arena.alloc_string(err.code());
        let msg_val = self.arena.alloc_string(err.message());
        self.arena.alloc_dict(
            &[
                (err_kw, self.arena.bool_val(true)),
                (code_kw, code_val),
                (msg_kw, msg_val),
            ],
            ValueFlags::NONE,
        )
    }

    fn door_error(&self, sym: SymbolId, span: Option<[u32; 2]>) -> ArrivalError {
        let name = self.arena.symbol_name(sym);
        let message = match self.chain.door_for(sym) {
            Some(door) => match &door.owner {
                Some(owner) => {
                    format!("{name} @ {owner} is not available.\n  Why: {}", door.reason)
                }
                None => format!("{name} is not available.\n  Why: {}", door.reason),
            },
            None => format!(
                "'{name}' is omitted from arrival by design.\n  Why: prohibited in Arrival's pure immutable core — use immutable bindings (define/let), cons/dict-set, or guard/try for control flow."
            ),
        };
        ArrivalError::ProhibitedDynamics {
            message,
            span,
            hint: None,
        }
    }

    fn unbound_error(&self, sym: SymbolId, env: FrameId, span: Option<[u32; 2]>) -> ArrivalError {
        let name = self.arena.symbol_name(sym).to_owned();
        let mut vocab_syms = Vec::new();
        self.envs.collect_bound_symbols(env, &mut vocab_syms);
        let mut vocab = HashSet::with_capacity(
            vocab_syms.len() + self.chain.bindings().len() + self.chain.doors().len(),
        );
        for s in vocab_syms {
            vocab.insert(self.arena.symbol_name(s).to_owned());
        }
        for &s in self.chain.bindings().keys() {
            vocab.insert(self.arena.symbol_name(s).to_owned());
        }
        for &s in self.chain.doors().keys() {
            vocab.insert(self.arena.symbol_name(s).to_owned());
        }
        let mut err = if let Some(code) = idiom_routing_code(&name) {
            ArrivalError::Door {
                door_code: code.to_string(),
                message: format!("unbound variable: {name}"),
                span: None,
                hint: None,
            }
        } else {
            ArrivalError::unbound(&name)
        };
        if let Some(hint) = idiom_routing_hint(&name, &vocab) {
            err = err.with_hint(hint);
        } else {
            let suggestions = suggest_from_vocabulary(&name, &vocab);
            if !suggestions.is_empty() {
                let joined = suggestions
                    .iter()
                    .map(|s| format!("`{s}`"))
                    .collect::<Vec<_>>()
                    .join(" or ");
                err = err.with_hint(format!("did you mean {joined}?"));
            }
        }
        if let Some(sp) = span {
            err = err.with_span(sp);
        }
        err
    }

    fn step_eval(&mut self, expr: ValueId, env: FrameId, tail: bool) -> Control {
        let slot = *self.arena.slot(expr);
        match slot.payload {
            ValuePayload::Symbol(sym) => {
                match self.envs.lookup_cell(env, sym) {
                    LookupResult::Bound(val) => Control::Return(val),
                    LookupResult::Uninitialized => {
                        let name = self.arena.symbol_name(sym);
                        Control::Raise(RaisedValue::Host(ArrivalError::door_with_code(
                            "E-UNINITIALIZED-BINDING",
                            format!(
                                "letrec binding `{name}' read before initialization — reference it inside a lambda (read late, after every binding is set), or order the bindings with let*"
                            ),
                        )))
                    }
                    LookupResult::Missing => {
                        if self.chain.door_for(sym).is_some() {
                            let door_proc =
                                self.arena.alloc_native_proc(arrival_core::NativeProcValue {
                                    name: sym,
                                    proc_id: DOOR_PROC_ID_BIT | sym.0,
                                    min_arity: 0,
                                    max_arity: None,
                                });
                            return Control::Return(door_proc);
                        }
                        let err = self.unbound_error(sym, env, slot.span);
                        Control::Raise(RaisedValue::Host(err))
                    }
                }
            }
            ValuePayload::Vector { .. }
                if (slot.flags & ValueFlags::EVAL_ELEMENTS) != 0 =>
            {
                let elems = self.arena.as_vector(expr).unwrap_or(&[]).to_vec();
                if elems.is_empty() {
                    return Control::Return(self.arena.alloc_vector(&[], ValueFlags::NONE));
                }
                let first = elems[0];
                let mut remaining = elems[1..].to_vec();
                remaining.reverse();
                self.frames.push(Frame::EvalVector {
                    evaluated: Vec::with_capacity(elems.len()),
                    remaining,
                    env,
                });
                Control::Eval {
                    expr: first,
                    env,
                    tail: false,
                }
            }
            ValuePayload::Dict { .. }
                if (slot.flags & ValueFlags::DICT_LITERAL) != 0 =>
            {
                let entries = self.arena.as_dict(expr).unwrap_or(&[]).to_vec();
                if entries.is_empty() {
                    return Control::Return(self.arena.alloc_dict(&[], ValueFlags::NONE));
                }
                let mut rest = entries;
                rest.reverse();
                let first_key = rest.last().unwrap().0;
                self.frames.push(Frame::EvalDict {
                    evaluated: Vec::with_capacity(rest.len()),
                    pending_key: None,
                    remaining: rest,
                    env,
                });
                Control::Eval {
                    expr: first_key,
                    env,
                    tail: false,
                }
            }
            ValuePayload::Pair { .. } => self.step_eval_list(expr, env, tail),
            ValuePayload::Nil => {
                if !self.strict {
                    Control::Return(expr)
                } else {
                    Control::Raise(RaisedValue::Host(ArrivalError::syntax(
                        "cannot evaluate empty list '()'; quote it as '()",
                    )))
                }
            }
            // Self-evaluating literals.
            _ => Control::Return(expr),
        }
    }

    #[inline]
    fn is_proper_list(&self, cursor: ValueId) -> bool {
        self.arena.is_proper_list(cursor)
    }

    #[inline]
    fn bind_err_to_arrival(&self, sym: SymbolId, err: BindError) -> ArrivalError {
        let name = self.arena.symbol_name(sym);
        match err {
            BindError::Sealed => ArrivalError::redefinition(name)
                .with_hint("this scope frame is sealed; start a new turn or use a nested let to shadow"),
            BindError::Duplicate => ArrivalError::redefinition(name)
                .with_hint("define is single-assignment in the same scope; pick a fresh name or shadow in a nested let / new turn"),
        }
    }

    fn step_eval_list(&mut self, expr: ValueId, env: FrameId, tail: bool) -> Control {
        let ValuePayload::Pair {
            car: head,
            cdr: arg_list,
        } = self.arena.slot(expr).payload
        else {
            return Control::Raise(RaisedValue::Host(ArrivalError::syntax(
                "cannot evaluate improper (dotted) list",
            )));
        };

        let head_slot = *self.arena.slot(head);
        if let ValuePayload::Symbol(hsym) = head_slot.payload {
            if self.syms.maybe_special(hsym)
                && hsym == self.syms.case_lambda_dispatch
                && (head_slot.flags & ValueFlags::HYGIENE_GENSYM) != 0
            {
                let (args, tail_node) = self.arena.split_list(arg_list);
                if !matches!(self.arena.slot(tail_node).payload, ValuePayload::Nil) {
                    return self.syntax_err("cannot evaluate improper (dotted) list");
                }
                return self.step_case_lambda_dispatch(&args, env, tail);
            }

            let dispatch_sym = match self.envs.lookup_cell(env, hsym) {
                LookupResult::Bound(val) => self.arena.as_kernel_keyword(val).or_else(|| {
                    if self.chain.door_for(hsym).is_some() && self.syms.maybe_special(hsym) {
                        Some(hsym)
                    } else {
                        None
                    }
                }),
                LookupResult::Missing => {
                    if self.syms.maybe_special(hsym) {
                        Some(hsym)
                    } else {
                        None
                    }
                }
                LookupResult::Uninitialized => {
                    if self.chain.door_for(hsym).is_some() && self.syms.maybe_special(hsym) {
                        Some(hsym)
                    } else {
                        None
                    }
                }
            };

            if let Some(kw_sym) = dispatch_sym
                && let Some(ctrl) = self.dispatch_special_form(kw_sym, expr, arg_list, env, tail)
            {
                return ctrl;
            }
        }

        if !self.is_proper_list(arg_list) {
            return Control::Raise(RaisedValue::Host(ArrivalError::syntax(
                "cannot evaluate improper (dotted) list",
            )));
        }

        // Standard procedure call (zero heap allocation for AST slicing).
        let call_site = if self.track_meta() && self.is_user_ast(expr) {
            self.arena
                .span(expr)
                .map(|span| (self.arena.as_symbol(head), span))
        } else {
            None
        };
        self.frames.push(Frame::EvalCallHead {
            arg_list,
            env,
            tail,
            call_site,
        });
        Control::Eval {
            expr: head,
            env,
            tail: false,
        }
    }

    fn dispatch_special_form(
        &mut self,
        hsym: SymbolId,
        expr: ValueId,
        arg_list: ValueId,
        env: FrameId,
        tail: bool,
    ) -> Option<Control> {
        let form = self.syms.classify_special(hsym)?;

        if matches!(form, SpecialForm::Unquote | SpecialForm::UnquoteSplicing) {
            self.last_error_stack.push(self.arena.format_datum(expr));
            let err = self.unbound_error(hsym, env, self.arena.span(expr));
            return Some(Control::Raise(RaisedValue::Host(err)));
        }

        if !self.is_proper_list(arg_list) {
            return Some(Control::Raise(RaisedValue::Host(ArrivalError::syntax(
                "cannot evaluate improper (dotted) list",
            ))));
        }

        // Allocation-free fast paths for the hottest special forms.
        match form {
            SpecialForm::Unquote | SpecialForm::UnquoteSplicing => unreachable!(),
            SpecialForm::If => {
                let ValuePayload::Pair { car: test, cdr: r1 } = self.arena.slot(arg_list).payload
                else {
                    return Some(self.syntax_err("if expects 2 or 3 subexpressions"));
                };
                let ValuePayload::Pair {
                    car: consequent,
                    cdr: r2,
                } = self.arena.slot(r1).payload
                else {
                    return Some(self.syntax_err("if expects 2 or 3 subexpressions"));
                };
                let alternate = match self.arena.slot(r2).payload {
                    ValuePayload::Nil => None,
                    ValuePayload::Pair { car: alt, cdr: r3 }
                        if matches!(self.arena.slot(r3).payload, ValuePayload::Nil) =>
                    {
                        Some(alt)
                    }
                    _ => return Some(self.syntax_err("if expects 2 or 3 subexpressions")),
                };
                self.frames.push(Frame::If {
                    consequent,
                    alternate,
                    env,
                    tail,
                });
                Some(Control::Eval {
                    expr: test,
                    env,
                    tail: false,
                })
            }
            SpecialForm::Quote => {
                let ValuePayload::Pair { car: datum, cdr: r1 } = self.arena.slot(arg_list).payload
                else {
                    return Some(self.syntax_err("quote expects exactly 1 argument"));
                };
                if !matches!(self.arena.slot(r1).payload, ValuePayload::Nil) {
                    return Some(self.syntax_err("quote expects exactly 1 argument"));
                }
                Some(Control::Return(datum))
            }
            SpecialForm::SyntaxError => {
                let (args, _) = self.arena.split_list(arg_list);
                let msg = if let Some(&first) = args.first() {
                    self.arena
                        .as_string(first)
                        .map(str::to_owned)
                        .unwrap_or_else(|| self.arena.format_datum(first))
                } else {
                    "syntax-error".to_owned()
                };
                Some(self.syntax_err(msg))
            }
            SpecialForm::ProhibitedDynamics => {
                Some(Control::Raise(RaisedValue::Host(
                    self.door_error(hsym, self.arena.span(expr)),
                )))
            }
            other => {
                let (args, _) = self.arena.split_list(arg_list);
                let ctrl = match other {
                    SpecialForm::Quasiquote => {
                        if args.len() != 1 {
                            self.syntax_err("quasiquote expects exactly 1 argument")
                        } else {
                            self.start_quasiquote(args[0], env)
                        }
                    }
                    SpecialForm::Begin => self.start_begin(&args, env, tail),
                    SpecialForm::Define => self.start_define(&args, env),
                    SpecialForm::Lambda => self.eval_lambda(&args, env, None),
                    SpecialForm::CaseLambda => self.eval_case_lambda(&args, env),
                    SpecialForm::Let => self.start_let(&args, env, false, tail),
                    SpecialForm::LetStar => self.start_let(&args, env, true, tail),
                    SpecialForm::Letrec => self.start_letrec(&args, env, tail),
                    SpecialForm::Cond => {
                        self.start_cond(&args, env, tail, None, arrival_core::EMPTY_PROVENANCE)
                    }
                    SpecialForm::Case => self.start_case(&args, env, tail),
                    SpecialForm::And => self.start_and(&args, env, tail),
                    SpecialForm::Or => self.start_or(&args, env, tail),
                    SpecialForm::When => self.start_when_unless(&args, env, tail, true),
                    SpecialForm::Unless => self.start_when_unless(&args, env, tail, false),
                    SpecialForm::Do => self.start_do(expr, &args, env, tail),
                    SpecialForm::While => self.start_while(&args, env),
                    SpecialForm::Guard => self.start_guard(&args, env, tail),
                    SpecialForm::Try => self.start_try(&args, env, tail),
                    SpecialForm::If
                    | SpecialForm::Quote
                    | SpecialForm::Unquote
                    | SpecialForm::UnquoteSplicing
                    | SpecialForm::SyntaxError
                    | SpecialForm::ProhibitedDynamics => unreachable!(),
                };
                Some(ctrl)
            }
        }
    }

    fn syntax_err(&self, msg: impl Into<String>) -> Control {
        Control::Raise(RaisedValue::Host(ArrivalError::syntax(msg)))
    }

    fn is_top_level_frame(&self, env: FrameId) -> bool {
        env == self.turn_frame
            && self
                .frames
                .iter()
                .all(|f| matches!(f, Frame::TopLevelForms { .. }))
    }

    fn start_begin(&mut self, args: &[ValueId], env: FrameId, tail: bool) -> Control {
        if args.is_empty() {
            return Control::Return(self.arena.void());
        }
        if args.len() == 1 {
            return Control::Eval {
                expr: args[0],
                env,
                tail,
            };
        }
        let first = args[0];
        let mut remaining = args[1..].to_vec();
        remaining.reverse();
        let is_top = self.is_top_level_frame(env);
        if is_top {
            self.frames.push(Frame::TopLevelForms {
                remaining,
                results: Vec::new(),
                collect: false,
            });
            return Control::Eval {
                expr: first,
                env,
                tail: true,
            };
        }
        self.frames.push(Frame::Sequence {
            remaining,
            env,
            tail,
        });
        Control::Eval {
            expr: first,
            env,
            tail: false,
        }
    }

    fn parse_formals(&self, node: ValueId) -> Result<(Vec<SymbolId>, Option<SymbolId>), ArrivalError> {
        match self.arena.slot(node).payload {
            ValuePayload::Nil => Ok((Vec::new(), None)),
            ValuePayload::Symbol(s) => Ok((Vec::new(), Some(s))),
            ValuePayload::Pair { .. } => {
                let (items, tail) = self.arena.split_list(node);
                let mut params = Vec::with_capacity(items.len());
                for item in items {
                    let Some(sym) = self.arena.as_symbol(item) else {
                        return Err(ArrivalError::syntax("lambda parameter must be a symbol"));
                    };
                    params.push(sym);
                }
                let rest = match self.arena.slot(tail).payload {
                    ValuePayload::Nil => None,
                    ValuePayload::Symbol(s) => Some(s),
                    _ => return Err(ArrivalError::syntax("invalid rest parameter in lambda")),
                };
                Ok((params, rest))
            }
            _ => Err(ArrivalError::syntax("invalid parameter list in lambda/define")),
        }
    }

    fn eval_lambda(&mut self, args: &[ValueId], env: FrameId, name: Option<SymbolId>) -> Control {
        if args.len() < 2 {
            return self.syntax_err("lambda expects (lambda (<params>) <body> ...)");
        }
        let (params, rest_param) = match self.parse_formals(args[0]) {
            Ok(p) => p,
            Err(e) => return Control::Raise(RaisedValue::Host(e)),
        };
        self.envs.mark_escaped_chain(env);
        let lam = self.arena.alloc_lambda(LambdaValue {
            name,
            params,
            rest_param,
            body: args[1..].to_vec(),
            env_id: env.0,
        });
        Control::Return(lam)
    }

    fn eval_case_lambda(&mut self, args: &[ValueId], env: FrameId) -> Control {
        self.envs.mark_escaped_chain(env);
        let mut clause_lambdas = Vec::with_capacity(args.len());
        for &clause in args {
            let (c_items, c_tail) = self.arena.split_list(clause);
            if !matches!(self.arena.slot(c_tail).payload, ValuePayload::Nil) || c_items.len() < 2 {
                return self.syntax_err("case-lambda clause must be (<formals> <body> ...)");
            }
            let (params, rest_param) = match self.parse_formals(c_items[0]) {
                Ok(p) => p,
                Err(e) => return Control::Raise(RaisedValue::Host(e)),
            };
            let lam = self.arena.alloc_lambda(LambdaValue {
                name: None,
                params,
                rest_param,
                body: c_items[1..].to_vec(),
                env_id: env.0,
            });
            clause_lambdas.push(lam);
        }

        let rest_sym = self.arena.intern_symbol("__case-lambda-args$");
        let dispatch_head = self.arena.alloc_symbol_id(self.syms.case_lambda_dispatch);
        self.arena
            .add_flags(dispatch_head, ValueFlags::HYGIENE_GENSYM);
        let rest_node = self.arena.alloc_symbol_id(rest_sym);
        let mut dispatch_items = Vec::with_capacity(2 + clause_lambdas.len());
        dispatch_items.push(dispatch_head);
        dispatch_items.push(rest_node);
        dispatch_items.extend(clause_lambdas);
        let dispatch_expr = self.arena.alloc_list(&dispatch_items);

        let wrapper = self.arena.alloc_lambda(LambdaValue {
            name: None,
            params: Vec::new(),
            rest_param: Some(rest_sym),
            body: vec![dispatch_expr],
            env_id: env.0,
        });
        Control::Return(wrapper)
    }

    fn step_case_lambda_dispatch(
        &mut self,
        args: &[ValueId],
        env: FrameId,
        tail: bool,
    ) -> Control {
        let Some(&rest_node) = args.first() else {
            return self.syntax_err("case-lambda internal dispatch missing argument list");
        };
        let Some(rest_sym) = self.arena.as_symbol(rest_node) else {
            return self.syntax_err("case-lambda internal dispatch expected symbol");
        };
        let args_list = match self.envs.lookup_cell(env, rest_sym) {
            LookupResult::Bound(v) => v,
            _ => return self.syntax_err("case-lambda internal dispatch missing bound arguments"),
        };
        let (arg_vals, _) = self.arena.split_list(args_list);
        let argc = arg_vals.len();

        for &clause_lam in &args[1..] {
            let Some(lam) = self.arena.as_lambda(clause_lam) else {
                continue;
            };
            let matches = if lam.rest_param.is_some() {
                argc >= lam.params.len()
            } else {
                argc == lam.params.len()
            };
            if matches {
                return Control::Apply {
                    callee: clause_lam,
                    args: ArgBuf::from_vec(arg_vals),
                    tail,
                    tail_env: if tail { Some(env) } else { None },
                };
            }
        }

        Control::Raise(RaisedValue::Host(ArrivalError::type_error(
            "matching case-lambda clause arity",
            format!("{argc} argument(s)"),
            format!("case-lambda: no clause matches {argc} argument(s)"),
        )))
    }

    fn start_define(&mut self, args: &[ValueId], env: FrameId) -> Control {
        if args.len() < 2 {
            return self.syntax_err("define expects a binding name and value/body");
        }
        let is_top_level = env == self.turn_frame;

        // Value form: `(define x expr)`
        if let Some(sym) = self.arena.as_symbol(args[0]) {
            if args.len() != 2 {
                return self.syntax_err("value define expects (define <name> <expr>)");
            }
            let name_str = self.arena.symbol_name(sym).to_owned();
            let in_frame = self.envs.frame(env).get_cell(sym);
            let is_reserved = !is_top_level && in_frame == LookupResult::Uninitialized;
            if !is_reserved
                && (in_frame != LookupResult::Missing
                    || (is_top_level && self.turn_defines.contains(&sym)))
            {
                return Control::Raise(RaisedValue::Host(
                    ArrivalError::redefinition(name_str)
                        .with_hint("define is single-assignment within the same frame (Ruling 1a)"),
                ));
            }
            let split_for_shadow =
                is_top_level && self.turn_ran_expr && self.envs.has_in_ancestor(env, sym);
            self.frames.push(Frame::DefineValue {
                name: sym,
                env,
                split_for_shadow,
                is_top_level,
                is_reserved,
            });
            return Control::Eval {
                expr: args[1],
                env,
                tail: false,
            };
        }

        // Procedure shorthand: `(define (f x ...) body ...)` or `(define (f x . rest) body ...)`
        if let Some((head, formals_node)) = self.arena.as_pair(args[0]) {
            let Some(sym) = self.arena.as_symbol(head) else {
                return self.syntax_err("define procedure name must be a symbol");
            };
            let name_str = self.arena.symbol_name(sym).to_owned();
            let in_frame = self.envs.frame(env).get_cell(sym);
            let is_reserved = !is_top_level && in_frame == LookupResult::Uninitialized;
            if !is_reserved
                && (in_frame != LookupResult::Missing
                    || (is_top_level && self.turn_defines.contains(&sym)))
            {
                return Control::Raise(RaisedValue::Host(
                    ArrivalError::redefinition(name_str)
                        .with_hint("define is single-assignment within the same frame (Ruling 1a)"),
                ));
            }
            let (params, rest_param) = match self.parse_formals(formals_node) {
                Ok(p) => p,
                Err(e) => return Control::Raise(RaisedValue::Host(e)),
            };
            let target_env = if is_top_level
                && self.turn_ran_expr
                && self.envs.has_in_ancestor(env, sym)
            {
                let next = self.envs.split_for_shadow(env);
                self.turn_frame = next;
                next
            } else {
                env
            };
            self.envs.mark_escaped_chain(target_env);
            let lam = self.arena.alloc_lambda(LambdaValue {
                name: Some(sym),
                params,
                rest_param,
                body: args[1..].to_vec(),
                env_id: target_env.0,
            });
            let bind_res = if is_reserved {
                self.envs.init_reserved(target_env, sym, lam, &name_str)
            } else {
                self.envs.bind_once(target_env, sym, lam, &name_str)
            };
            if let Err(err) = bind_res {
                return Control::Raise(RaisedValue::Host(err));
            }
            if self.envs.has_in_ancestor(target_env, sym) {
                self.clear_bytecode_cache();
            }
            if is_top_level {
                self.turn_defines.insert(sym);
            }
            return Control::Return(self.arena.void());
        }

        self.syntax_err("invalid target in define")
    }

    fn start_let(&mut self, args: &[ValueId], env: FrameId, is_star: bool, tail: bool) -> Control {
        if args.len() < 2 {
            return self.syntax_err("let expects bindings and body");
        }
        let (named, bind_idx, body_idx) = if !is_star && let Some(n) = self.arena.as_symbol(args[0])
        {
            if args.len() < 3 {
                return self.syntax_err("named let expects (let name ((k v) ...) body ...)");
            }
            (Some(n), 1, 2)
        } else {
            (None, 0, 1)
        };

        let (binding_forms, b_tail) = self.arena.split_list(args[bind_idx]);
        if !matches!(self.arena.slot(b_tail).payload, ValuePayload::Nil) {
            return self.syntax_err("let bindings must be a proper list");
        }
        let mut names = Vec::with_capacity(binding_forms.len());
        let mut exprs = Vec::with_capacity(binding_forms.len());
        for bf in binding_forms {
            let (pair, p_tail) = self.arena.split_list(bf);
            if !matches!(self.arena.slot(p_tail).payload, ValuePayload::Nil) || pair.len() != 2 {
                return self.syntax_err("let binding must be (<name> <init>)");
            }
            let Some(sym) = self.arena.as_symbol(pair[0]) else {
                return self.syntax_err("let binding name must be a symbol");
            };
            names.push(sym);
            exprs.push(pair[1]);
        }
        let body = args[body_idx..].to_vec();

        if exprs.is_empty() {
            let child = self.envs.alloc_frame(Some(env));
            if let Some(loop_name) = named {
                self.envs.mark_escaped_chain(child);
                let lam = self.arena.alloc_lambda(LambdaValue {
                    name: Some(loop_name),
                    params: Vec::new(),
                    rest_param: None,
                    body,
                    env_id: child.0,
                });
                let ns = self.arena.symbol_name(loop_name).to_owned();
                if let Err(err) = self.envs.bind_once(child, loop_name, lam, &ns) {
                    return Control::Raise(RaisedValue::Host(err));
                }
                return Control::Apply {
                    callee: lam,
                    args: ArgBuf::empty(),
                    tail,
                    tail_env: None,
                };
            }
            return self.eval_body(body, child, tail);
        }

        let eval_env = if is_star {
            self.envs.alloc_frame(Some(env))
        } else {
            env
        };
        let first_expr = exprs[0];
        let mut remaining_exprs = exprs[1..].to_vec();
        remaining_exprs.reverse();
        self.frames.push(Frame::LetInit {
            names,
            evaluated: Vec::with_capacity(exprs.len()),
            remaining_exprs,
            body,
            eval_env,
            body_parent: env,
            named,
            is_star,
            tail,
        });
        Control::Eval {
            expr: first_expr,
            env: eval_env,
            tail: false,
        }
    }

    fn start_letrec(&mut self, args: &[ValueId], env: FrameId, tail: bool) -> Control {
        if args.len() < 2 {
            return self.syntax_err("letrec expects bindings and body");
        }
        let (binding_forms, b_tail) = self.arena.split_list(args[0]);
        if !matches!(self.arena.slot(b_tail).payload, ValuePayload::Nil) {
            return self.syntax_err("letrec bindings must be a proper list");
        }
        let child = self.envs.alloc_frame(Some(env));
        let mut names = Vec::with_capacity(binding_forms.len());
        let mut exprs = Vec::with_capacity(binding_forms.len());
        for bf in binding_forms {
            let (pair, p_tail) = self.arena.split_list(bf);
            if !matches!(self.arena.slot(p_tail).payload, ValuePayload::Nil) || pair.len() != 2 {
                return self.syntax_err("letrec binding must be (<name> <init>)");
            }
            let Some(sym) = self.arena.as_symbol(pair[0]) else {
                return self.syntax_err("letrec binding name must be a symbol");
            };
            let ns = self.arena.symbol_name(sym).to_owned();
            if let Err(err) = self.envs.reserve_slot(child, sym, &ns) {
                return Control::Raise(RaisedValue::Host(err));
            }
            names.push(sym);
            exprs.push(pair[1]);
        }
        let body = args[1..].to_vec();
        if exprs.is_empty() {
            return self.eval_body(body, child, tail);
        }
        let first_expr = exprs[0];
        let mut remaining_exprs = exprs[1..].to_vec();
        remaining_exprs.reverse();
        self.frames.push(Frame::LetrecInit {
            names,
            remaining_exprs,
            idx: 0,
            body,
            env: child,
            tail,
        });
        Control::Eval {
            expr: first_expr,
            env: child,
            tail: false,
        }
    }

    fn start_cond(
        &mut self,
        clauses: &[ValueId],
        env: FrameId,
        tail: bool,
        fallback_reraise: Option<RaisedValue>,
        prior_prov: ProvSetId,
    ) -> Control {
        if clauses.is_empty() {
            if let Some(raised) = fallback_reraise {
                return Control::Raise(raised);
            }
            self.push_attach_prov(prior_prov);
            return Control::Return(self.arena.void());
        }
        let (c_items, c_tail) = self.arena.split_list(clauses[0]);
        if !matches!(self.arena.slot(c_tail).payload, ValuePayload::Nil) || c_items.is_empty() {
            return self.syntax_err("cond clause must be a non-empty proper list");
        }
        let else_shadowed = self.envs.lookup_cell(env, self.syms.s_else) != LookupResult::Missing
            && self.chain.door_for(self.syms.s_else).is_none();
        if self.strict && self.arena.as_keyword(c_items[0]) == Some(self.syms.s_else) {
            return Control::Raise(RaisedValue::Host(ArrivalError::Door {
                door_code: "E-PORTABILITY".to_string(),
                message: "cond: `:else` keyword is a loose-mode Clojure extension — use bare `else` in strict R7RS mode".to_string(),
                span: None,
                hint: Some("replace `:else` with `else`".to_string()),
            }));
        }
        let is_else = (!else_shadowed && self.arena.as_symbol(c_items[0]) == Some(self.syms.s_else))
            || (!self.strict && self.arena.as_keyword(c_items[0]) == Some(self.syms.s_else));
        if is_else {
            self.push_attach_prov(prior_prov);
            return self.eval_body(c_items[1..].to_vec(), env, tail);
        }
        let test = c_items[0];
        self.frames.push(Frame::CondTest {
            rest_clauses: clauses[1..].to_vec(),
            current_clause: c_items,
            env,
            tail,
            fallback_reraise,
            prior_prov,
        });
        Control::Eval {
            expr: test,
            env,
            tail: false,
        }
    }

    fn start_case(&mut self, args: &[ValueId], env: FrameId, tail: bool) -> Control {
        if args.is_empty() {
            return self.syntax_err("case expects a key expression");
        }
        self.frames.push(Frame::CaseKey {
            clauses: args[1..].to_vec(),
            env,
            tail,
        });
        Control::Eval {
            expr: args[0],
            env,
            tail: false,
        }
    }

    fn start_and(&mut self, args: &[ValueId], env: FrameId, tail: bool) -> Control {
        if args.is_empty() {
            return Control::Return(self.arena.bool_val(true));
        }
        if args.len() == 1 {
            return Control::Eval {
                expr: args[0],
                env,
                tail,
            };
        }
        let mut remaining = args[1..].to_vec();
        remaining.reverse();
        self.frames.push(Frame::And {
            remaining,
            env,
            tail,
            prev_ext: None,
        });
        Control::Eval {
            expr: args[0],
            env,
            tail: false,
        }
    }

    fn start_or(&mut self, args: &[ValueId], env: FrameId, tail: bool) -> Control {
        if args.is_empty() {
            return Control::Return(self.arena.bool_val(false));
        }
        if args.len() == 1 {
            return Control::Eval {
                expr: args[0],
                env,
                tail,
            };
        }
        let mut remaining = args[1..].to_vec();
        remaining.reverse();
        self.frames.push(Frame::Or {
            remaining,
            env,
            tail,
            prev_ext: None,
        });
        Control::Eval {
            expr: args[0],
            env,
            tail: false,
        }
    }

    fn start_when_unless(
        &mut self,
        args: &[ValueId],
        env: FrameId,
        tail: bool,
        is_when: bool,
    ) -> Control {
        if args.len() < 2 {
            return self.syntax_err(if is_when {
                "when expects (when <test> <body> ...)"
            } else {
                "unless expects (unless <test> <body> ...)"
            });
        }
        let body_seq = if args.len() == 2 {
            args[1]
        } else {
            let begin_sym = self.arena.alloc_symbol_id(self.syms.begin);
            let mut list = Vec::with_capacity(args.len());
            list.push(begin_sym);
            list.extend_from_slice(&args[1..]);
            self.arena.alloc_list(&list)
        };
        let void_val = self.arena.void();
        let (consequent, alternate) = if is_when {
            (body_seq, Some(void_val))
        } else {
            (void_val, Some(body_seq))
        };
        self.frames.push(Frame::If {
            consequent,
            alternate,
            env,
            tail,
        });
        Control::Eval {
            expr: args[0],
            env,
            tail: false,
        }
    }

    fn start_do(&mut self, expr: ValueId, args: &[ValueId], env: FrameId, tail: bool) -> Control {
        if !self.prov_armed {
            let chunk_opt = if let Some(cached) = self.do_bytecode_cache.get(&expr) {
                cached.clone()
            } else {
                let compiled = compile_do(
                    &self.arena,
                    &self.envs,
                    &self.chain,
                    args,
                    env,
                    self.track_meta(),
                );
                self.do_bytecode_cache.insert(expr, compiled.clone());
                compiled
            };
            if let Some(chunk) = chunk_opt
                && verify_sealed_guards(&self.envs, env, &chunk)
            {
                let void_id = self.arena.void();
                let vm_state = BytecodeVmState::new_call(chunk, env, &[], void_id);
                return Control::RunBytecode(Box::new(vm_state));
            }
        }
        if args.len() < 2 {
            return self.syntax_err("do expects (do (<var> ...) (<test> <result> ...) <cmd> ...)");
        }
        let (var_specs, v_tail) = self.arena.split_list(args[0]);
        if !matches!(self.arena.slot(v_tail).payload, ValuePayload::Nil) {
            return self.syntax_err("do variable specs must be a proper list");
        }
        let mut vars = Vec::with_capacity(var_specs.len());
        for spec in var_specs {
            let (s_items, s_tail) = self.arena.split_list(spec);
            if !matches!(self.arena.slot(s_tail).payload, ValuePayload::Nil)
                || (s_items.len() != 2 && s_items.len() != 3)
            {
                return self.syntax_err("do var spec must be (<var> <init> [<step>])");
            }
            let Some(sym) = self.arena.as_symbol(s_items[0]) else {
                return self.syntax_err("do variable name must be a symbol");
            };
            vars.push(DoVar {
                name: sym,
                init: s_items[1],
                step: s_items.get(2).copied(),
            });
        }
        let (test_items, t_tail) = self.arena.split_list(args[1]);
        if !matches!(self.arena.slot(t_tail).payload, ValuePayload::Nil) || test_items.is_empty() {
            return self.syntax_err("do test clause must be (<test> <result> ...)");
        }
        let test_expr = test_items[0];
        let result_exprs = test_items[1..].to_vec();
        let commands = args[2..].to_vec();

        if vars.is_empty() {
            let loop_env = self.envs.alloc_frame(Some(env));
            self.frames.push(Frame::DoTest {
                vars,
                test_expr,
                result_exprs,
                commands,
                env: loop_env,
                tail,
            });
            return Control::Eval {
                expr: test_expr,
                env: loop_env,
                tail: false,
            };
        }

        let first_init = vars[0].init;
        self.frames.push(Frame::DoInit {
            vars,
            idx: 0,
            init_vals: Vec::new(),
            test_expr,
            result_exprs,
            commands,
            outer_env: env,
            tail,
        });
        Control::Eval {
            expr: first_init,
            env,
            tail: false,
        }
    }

    fn start_while(&mut self, args: &[ValueId], env: FrameId) -> Control {
        if args.is_empty() {
            return self.syntax_err("while expects (while <test> <body> ...)");
        }
        let test = args[0];
        let body = args[1..].to_vec();
        self.frames.push(Frame::WhileTest { test, body, env });
        Control::Eval {
            expr: test,
            env,
            tail: false,
        }
    }

    fn start_guard(&mut self, args: &[ValueId], env: FrameId, tail: bool) -> Control {
        if args.len() < 2 {
            return self.syntax_err("guard expects (guard (<var> <cond-clause> ...) <body> ...)");
        }
        let (spec, s_tail) = self.arena.split_list(args[0]);
        if !matches!(self.arena.slot(s_tail).payload, ValuePayload::Nil) || spec.is_empty() {
            return self.syntax_err("guard spec must be (<var> <clause> ...)");
        }
        let Some(var) = self.arena.as_symbol(spec[0]) else {
            return self.syntax_err("guard variable must be a symbol");
        };
        let clauses = spec[1..].to_vec();
        self.envs.mark_escaped_chain(env);
        let saved_handlers = Arc::clone(&self.handlers);
        self.frames.push(Frame::Guard {
            var,
            clauses,
            env,
            saved_handlers,
            tail,
        });
        self.eval_body(args[1..].to_vec(), env, false)
    }

    fn start_try(&mut self, args: &[ValueId], env: FrameId, tail: bool) -> Control {
        if args.is_empty() {
            return self.syntax_err("try expects a body and optional catch/finally clauses");
        }
        let mut body = Vec::new();
        let mut catch_var: Option<SymbolId> = None;
        let mut catch_body: Option<Vec<ValueId>> = None;
        let mut finally_body: Option<Vec<ValueId>> = None;

        let catch_shadowed =
            self.envs.lookup_cell(env, self.syms.catch) != LookupResult::Missing;
        let finally_shadowed =
            self.envs.lookup_cell(env, self.syms.finally) != LookupResult::Missing;
        for &item in args {
            if let Some((head, _)) = self.arena.as_pair(item) {
                let hsym = self.arena.as_symbol(head);
                if !catch_shadowed && hsym == Some(self.syms.catch) {
                    let (c_items, c_tail) = self.arena.split_list(item);
                    if !matches!(self.arena.slot(c_tail).payload, ValuePayload::Nil)
                        || c_items.len() < 3
                    {
                        return self.syntax_err(
                            "catch expects (catch <var> <body> ...) or (catch (<var>) <body> ...)",
                        );
                    }
                    let var = if let Some(var) = self.arena.as_symbol(c_items[1]) {
                        var
                    } else {
                        let (v_items, v_tail) = self.arena.split_list(c_items[1]);
                        if !matches!(self.arena.slot(v_tail).payload, ValuePayload::Nil)
                            || v_items.len() != 1
                        {
                            return self.syntax_err(
                                "catch variable must be a symbol or (<symbol>)",
                            );
                        }
                        let Some(var) = self.arena.as_symbol(v_items[0]) else {
                            return self.syntax_err("catch variable must be a symbol");
                        };
                        var
                    };
                    catch_var = Some(var);
                    catch_body = Some(c_items[2..].to_vec());
                    continue;
                }
                if !finally_shadowed && hsym == Some(self.syms.finally) {
                    let (f_items, f_tail) = self.arena.split_list(item);
                    if !matches!(self.arena.slot(f_tail).payload, ValuePayload::Nil)
                        || f_items.len() < 2
                    {
                        return self.syntax_err("finally expects (finally <body> ...)");
                    }
                    finally_body = Some(f_items[1..].to_vec());
                    continue;
                }
            }
            body.push(item);
        }

        if body.is_empty() {
            return self.syntax_err("try requires at least one body expression");
        }

        self.envs.mark_escaped_chain(env);
        let saved_handlers = Arc::clone(&self.handlers);
        if catch_body.is_some() {
            self.frames.push(Frame::Try {
                catch_var,
                catch_body,
                finally_body,
                env,
                saved_handlers,
                tail,
            });
            self.eval_body(body, env, false)
        } else if let Some(fb) = finally_body {
            self.frames.push(Frame::Finally {
                body: fb,
                env,
                saved_handlers,
            });
            self.eval_body(body, env, false)
        } else {
            return self.syntax_err("try requires a catch or finally clause");
        }
    }

    fn start_quasiquote(&mut self, template: ValueId, env: FrameId) -> Control {
        self.frames.push(Frame::Quasiquote {
            tasks: vec![QqTask::EvalNode {
                node: template,
                depth: 1,
            }],
            values: Vec::new(),
            env,
        });
        self.step_quasiquote()
    }

    fn step_quasiquote(&mut self) -> Control {
        loop {
            let Some(Frame::Quasiquote { tasks, values, env }) = self.frames.last_mut() else {
                return Control::Raise(RaisedValue::Host(ArrivalError::door_with_code(
                    "E-INTERNAL-QQ",
                    "missing Quasiquote frame",
                )));
            };
            let env = *env;
            let Some(task) = tasks.pop() else {
                let result = values.pop().unwrap_or_else(|| self.arena.nil());
                self.frames.pop();
                return Control::Return(result);
            };

            match task {
                QqTask::EvalNode { node, depth } => match self.arena.slot(node).payload {
                    ValuePayload::Pair { car, cdr } => {
                        if let Some(hsym) = self.arena.as_symbol(car) {
                            let (items, tail) = self.arena.split_list(node);
                            let proper = matches!(self.arena.slot(tail).payload, ValuePayload::Nil);
                            if proper && items.len() == 2 {
                                if hsym == self.syms.unquote && depth == 1 {
                                    return Control::Eval {
                                        expr: items[1],
                                        env,
                                        tail: false,
                                    };
                                }
                                if hsym == self.syms.unquote && depth > 1 {
                                    tasks.push(QqTask::FinishQuotedHead { head: items[0] });
                                    tasks.push(QqTask::EvalNode {
                                        node: items[1],
                                        depth: depth - 1,
                                    });
                                    continue;
                                }
                                if hsym == self.syms.quasiquote {
                                    tasks.push(QqTask::FinishQuotedHead { head: items[0] });
                                    tasks.push(QqTask::EvalNode {
                                        node: items[1],
                                        depth: depth + 1,
                                    });
                                    continue;
                                }
                            }
                        }
                        let (mut items, tail) = self.arena.split_list(node);
                        let _ = (car, cdr);
                        items.reverse();
                        tasks.push(QqTask::BuildList {
                            remaining: items,
                            tail,
                            acc: Vec::new(),
                            depth,
                            expect_splice: false,
                            pending_pair_tag: false,
                        });
                    }
                    ValuePayload::Vector { .. } => {
                        let flags = self.arena.flags(node);
                        let mut elems = self.arena.as_vector(node).unwrap_or(&[]).to_vec();
                        elems.reverse();
                        tasks.push(QqTask::BuildVector {
                            remaining: elems,
                            acc: Vec::new(),
                            depth,
                            expect_splice: false,
                            pending_elem: false,
                            flags,
                        });
                    }
                    ValuePayload::Dict { .. } => {
                        let flags = self.arena.flags(node);
                        let mut entries = self.arena.as_dict(node).unwrap_or(&[]).to_vec();
                        entries.reverse();
                        tasks.push(QqTask::BuildDict {
                            remaining: entries,
                            acc: Vec::new(),
                            depth,
                            pending_pair: None,
                            awaiting_val: false,
                            flags,
                        });
                    }
                    _ => values.push(node),
                },
                QqTask::FinishQuotedHead { head } => {
                    let inner = values.pop().unwrap_or_else(|| self.arena.nil());
                    let list = self.arena.alloc_list(&[head, inner]);
                    values.push(list);
                }
                QqTask::BuildList {
                    mut remaining,
                    tail,
                    mut acc,
                    depth,
                    expect_splice,
                    pending_pair_tag,
                } => {
                    if pending_pair_tag
                        && let Some(item) = values.pop()
                    {
                        if expect_splice {
                            let (spliced, sp_tail) = self.arena.split_list(item);
                            if !matches!(self.arena.slot(sp_tail).payload, ValuePayload::Nil) {
                                self.frames.pop();
                                return Control::Raise(RaisedValue::Host(
                                    ArrivalError::type_error(
                                        "proper list",
                                        self.arena.kind(sp_tail).as_str(),
                                        "unquote-splicing requires a proper list",
                                    ),
                                ));
                            }
                            acc.extend(spliced);
                        } else {
                            acc.push(item);
                        }
                    }
                    if remaining.is_empty() {
                        if matches!(self.arena.slot(tail).payload, ValuePayload::Nil) {
                            let list = self.arena.alloc_list(&acc);
                            values.push(list);
                        } else {
                            tasks.push(QqTask::BuildPairTail { acc });
                            tasks.push(QqTask::EvalNode { node: tail, depth });
                        }
                    } else {
                        let next = remaining.pop().unwrap();
                        let is_splice = depth == 1
                            && is_unquote_splicing_in(&self.arena, self.syms.unquote_splicing, next);
                        if is_splice {
                            let (sp_items, _) = self.arena.split_list(next);
                            tasks.push(QqTask::BuildList {
                                remaining,
                                tail,
                                acc,
                                depth,
                                expect_splice: true,
                                pending_pair_tag: true,
                            });
                            return Control::Eval {
                                expr: sp_items[1],
                                env,
                                tail: false,
                            };
                        }
                        tasks.push(QqTask::BuildList {
                            remaining,
                            tail,
                            acc,
                            depth,
                            expect_splice: false,
                            pending_pair_tag: true,
                        });
                        tasks.push(QqTask::EvalNode { node: next, depth });
                    }
                }
                QqTask::BuildPairTail { acc } => {
                    let tail_val = values.pop().unwrap_or_else(|| self.arena.nil());
                    let list = self.arena.alloc_improper_list(&acc, tail_val);
                    values.push(list);
                }
                QqTask::BuildVector {
                    mut remaining,
                    mut acc,
                    depth,
                    expect_splice,
                    pending_elem,
                    flags,
                } => {
                    if pending_elem
                        && let Some(item) = values.pop()
                    {
                        if expect_splice {
                            let (spliced, sp_tail) = self.arena.split_list(item);
                            if !matches!(self.arena.slot(sp_tail).payload, ValuePayload::Nil) {
                                self.frames.pop();
                                return Control::Raise(RaisedValue::Host(
                                    ArrivalError::type_error(
                                        "proper list",
                                        self.arena.kind(sp_tail).as_str(),
                                        "unquote-splicing in vector requires a proper list",
                                    ),
                                ));
                            }
                            acc.extend(spliced);
                        } else {
                            acc.push(item);
                        }
                    }
                    if remaining.is_empty() {
                        let vec_id = self.arena.alloc_vector(&acc, flags);
                        values.push(vec_id);
                    } else {
                        let next = remaining.pop().unwrap();
                        let is_splice = depth == 1
                            && is_unquote_splicing_in(&self.arena, self.syms.unquote_splicing, next);
                        if is_splice {
                            let (sp_items, _) = self.arena.split_list(next);
                            tasks.push(QqTask::BuildVector {
                                remaining,
                                acc,
                                depth,
                                expect_splice: true,
                                pending_elem: true,
                                flags,
                            });
                            return Control::Eval {
                                expr: sp_items[1],
                                env,
                                tail: false,
                            };
                        }
                        tasks.push(QqTask::BuildVector {
                            remaining,
                            acc,
                            depth,
                            expect_splice: false,
                            pending_elem: true,
                            flags,
                        });
                        tasks.push(QqTask::EvalNode { node: next, depth });
                    }
                }
                QqTask::BuildDict {
                    mut remaining,
                    mut acc,
                    depth,
                    pending_pair,
                    awaiting_val,
                    flags,
                } => {
                    if awaiting_val
                        && let (Some(k), Some(v)) = (pending_pair, values.pop())
                    {
                        if let Some(slot) = acc.iter_mut().find(|(ek, _)| self.arena.equal(*ek, k)) {
                            *slot = (k, v);
                        } else {
                            acc.push((k, v));
                        }
                    } else if let Some(val_node) = pending_pair
                        && let Some(k) = values.pop()
                    {
                        if depth == 1
                            && !matches!(
                                self.arena.slot(k).payload,
                                ValuePayload::Keyword(_)
                                    | ValuePayload::Symbol(_)
                                    | ValuePayload::String(_)
                            )
                        {
                            let rendered = self.arena.format_datum(k);
                            self.frames.pop();
                            return Control::Raise(RaisedValue::Host(
                                ArrivalError::syntax_with_code(
                                    "E-DICT-BAD-KEY",
                                    format!(
                                        "dict literal key substituted a non-string value ({rendered}) — keys must be :keywords or \"strings\""
                                    ),
                                ),
                            ));
                        }
                        tasks.push(QqTask::BuildDict {
                            remaining,
                            acc,
                            depth,
                            pending_pair: Some(k),
                            awaiting_val: true,
                            flags,
                        });
                        tasks.push(QqTask::EvalNode {
                            node: val_node,
                            depth,
                        });
                        continue;
                    }
                    if remaining.is_empty() {
                        let dict_id = self.arena.alloc_dict(&acc, flags);
                        values.push(dict_id);
                    } else {
                        let (k, v) = remaining.pop().unwrap();
                        tasks.push(QqTask::BuildDict {
                            remaining,
                            acc,
                            depth,
                            pending_pair: Some(v),
                            awaiting_val: false,
                            flags,
                        });
                        tasks.push(QqTask::EvalNode { node: k, depth });
                    }
                }
            }
        }
    }

    fn push_attach_prov(&mut self, prov: ProvSetId) {
        if !self.prov_armed || prov == arrival_core::EMPTY_PROVENANCE {
            return;
        }
        if let Some(Frame::AttachProv(existing)) = self.frames.last_mut() {
            *existing = self.arena.prov.union(*existing, prov);
        } else {
            self.frames.push(Frame::AttachProv(prov));
        }
    }

    fn alloc_list_with_spine_prov(&mut self, items: &[ValueId], spine_prov: ProvSetId) -> ValueId {
        let mut cur = if self.prov_armed && spine_prov != arrival_core::EMPTY_PROVENANCE {
            self.arena.merge_provenance(ValueArena::NIL_ID, spine_prov)
        } else {
            ValueArena::NIL_ID
        };
        for &item in items.iter().rev() {
            cur = self.arena.cons(item, cur);
            if self.prov_armed && spine_prov != arrival_core::EMPTY_PROVENANCE {
                cur = self.arena.merge_provenance(cur, spine_prov);
            }
        }
        cur
    }

    fn collect_leading_internal_defines(
        &self,
        forms: &[ValueId],
        env: FrameId,
        out: &mut Vec<SymbolId>,
    ) {
        let begin_shadowed = self.envs.lookup_cell(env, self.syms.begin) != LookupResult::Missing;
        for &form in forms {
            let Some((head, arg_list)) = self.arena.as_pair(form) else {
                break;
            };
            let Some(hsym) = self.arena.as_symbol(head) else {
                break;
            };
            if self.syms.classify_special(hsym) == Some(SpecialForm::Define)
                && self.envs.lookup_cell(env, hsym) == LookupResult::Missing
            {
                let (args, tail) = self.arena.split_list(arg_list);
                if !matches!(self.arena.slot(tail).payload, ValuePayload::Nil) || args.len() < 2 {
                    break;
                }
                if let Some(sym) = self.arena.as_symbol(args[0]) {
                    if args.len() == 2 {
                        out.push(sym);
                    } else {
                        break;
                    }
                } else if let Some((proc_head, _)) = self.arena.as_pair(args[0]) {
                    if let Some(sym) = self.arena.as_symbol(proc_head) {
                        out.push(sym);
                    } else {
                        break;
                    }
                } else {
                    break;
                }
            } else if !begin_shadowed && hsym == self.syms.begin {
                let (subforms, tail) = self.arena.split_list(arg_list);
                if !matches!(self.arena.slot(tail).payload, ValuePayload::Nil) {
                    break;
                }
                let before = out.len();
                self.collect_leading_internal_defines(&subforms, env, out);
                // If `begin` contained non-define expressions, stop scanning outer body.
                if out.len() - before < subforms.len() {
                    break;
                }
            } else {
                break;
            }
        }
    }

    fn eval_body(&mut self, mut body: Vec<ValueId>, env: FrameId, tail: bool) -> Control {
        if body.is_empty() {
            return Control::Return(self.arena.void());
        }
        // COMP-01: pre-scan leading internal `(define ...)` forms in non-top-level bodies
        // and reserve `Uninitialized` bindings in `env` so mutually recursive internal
        // `define`s resolve without unbound-variable errors (R7RS `letrec*` semantics).
        if env != self.turn_frame {
            let mut internal_defs = Vec::new();
            self.collect_leading_internal_defines(&body, env, &mut internal_defs);
            for sym in internal_defs {
                let name_str = self.arena.symbol_name(sym).to_owned();
                if let Err(err) = self.envs.reserve_slot(env, sym, &name_str) {
                    return Control::Raise(RaisedValue::Host(err));
                }
            }
        }
        if body.len() == 1 {
            return Control::Eval {
                expr: body[0],
                env,
                tail,
            };
        }
        body.reverse();
        let first = body.pop().unwrap();
        self.frames.push(Frame::Sequence {
            remaining: body,
            env,
            tail,
        });
        Control::Eval {
            expr: first,
            env,
            tail: false,
        }
    }

    #[inline]
    fn try_fast_op(&mut self, op: FastOp, args: &[ValueId]) -> Option<Control> {
        match op {
            FastOp::None => None,
            FastOp::Add if args.len() == 2 => {
                let sa = self.arena.slot(args[0]);
                let sb = self.arena.slot(args[1]);
                if sa.ext_tag == BASE_EXT_TAG
                    && sb.ext_tag == BASE_EXT_TAG
                    && let (ValuePayload::Exact(a), ValuePayload::Exact(b)) =
                        (sa.payload, sb.payload)
                    && a.denom() == 1
                    && b.denom() == 1
                {
                    let sum = a.num() + b.num();
                    if (MIN_SAFE_INT..=MAX_SAFE_INT).contains(&sum)
                        && let Ok(ex) = AExact::from_int(sum)
                    {
                        return Some(Control::Return(self.arena.alloc_exact(ex)));
                    }
                }
                None
            }
            FastOp::Sub if args.len() == 2 => {
                let sa = self.arena.slot(args[0]);
                let sb = self.arena.slot(args[1]);
                if sa.ext_tag == BASE_EXT_TAG
                    && sb.ext_tag == BASE_EXT_TAG
                    && let (ValuePayload::Exact(a), ValuePayload::Exact(b)) =
                        (sa.payload, sb.payload)
                    && a.denom() == 1
                    && b.denom() == 1
                {
                    let diff = a.num() - b.num();
                    if (MIN_SAFE_INT..=MAX_SAFE_INT).contains(&diff)
                        && let Ok(ex) = AExact::from_int(diff)
                    {
                        return Some(Control::Return(self.arena.alloc_exact(ex)));
                    }
                }
                None
            }
            FastOp::Mul if args.len() == 2 => {
                let sa = self.arena.slot(args[0]);
                let sb = self.arena.slot(args[1]);
                if sa.ext_tag == BASE_EXT_TAG
                    && sb.ext_tag == BASE_EXT_TAG
                    && let (ValuePayload::Exact(a), ValuePayload::Exact(b)) =
                        (sa.payload, sb.payload)
                    && a.denom() == 1
                    && b.denom() == 1
                {
                    let prod = (a.num() as i128) * (b.num() as i128);
                    if prod >= (MIN_SAFE_INT as i128)
                        && prod <= (MAX_SAFE_INT as i128)
                        && let Ok(ex) = AExact::from_int(prod as i64)
                    {
                        return Some(Control::Return(self.arena.alloc_exact(ex)));
                    }
                }
                None
            }
            FastOp::Modulo if args.len() == 2 => {
                if let (ValuePayload::Exact(a), ValuePayload::Exact(b)) = (
                    self.arena.slot(args[0]).payload,
                    self.arena.slot(args[1]).payload,
                ) && a.denom() == 1
                    && b.denom() == 1
                    && b.num() != 0
                {
                    let r = a.num() % b.num();
                    let m = if r != 0 && ((r < 0) != (b.num() < 0)) {
                        r + b.num()
                    } else {
                        r
                    };
                    if let Ok(ex) = AExact::from_int(m) {
                        return Some(Control::Return(self.arena.alloc_exact(ex)));
                    }
                }
                None
            }
            FastOp::NumEq if args.len() == 2 => {
                if let (ValuePayload::Exact(a), ValuePayload::Exact(b)) = (
                    self.arena.slot(args[0]).payload,
                    self.arena.slot(args[1]).payload,
                ) && a.denom() == 1
                    && b.denom() == 1
                {
                    return Some(Control::Return(self.arena.bool_val(a.num() == b.num())));
                }
                None
            }
            FastOp::NumLt if args.len() == 2 => {
                if let (ValuePayload::Exact(a), ValuePayload::Exact(b)) = (
                    self.arena.slot(args[0]).payload,
                    self.arena.slot(args[1]).payload,
                ) && a.denom() == 1
                    && b.denom() == 1
                {
                    return Some(Control::Return(self.arena.bool_val(a.num() < b.num())));
                }
                None
            }
            FastOp::NumLe if args.len() == 2 => {
                if let (ValuePayload::Exact(a), ValuePayload::Exact(b)) = (
                    self.arena.slot(args[0]).payload,
                    self.arena.slot(args[1]).payload,
                ) && a.denom() == 1
                    && b.denom() == 1
                {
                    return Some(Control::Return(self.arena.bool_val(a.num() <= b.num())));
                }
                None
            }
            FastOp::NumGt if args.len() == 2 => {
                if let (ValuePayload::Exact(a), ValuePayload::Exact(b)) = (
                    self.arena.slot(args[0]).payload,
                    self.arena.slot(args[1]).payload,
                ) && a.denom() == 1
                    && b.denom() == 1
                {
                    return Some(Control::Return(self.arena.bool_val(a.num() > b.num())));
                }
                None
            }
            FastOp::NumGe if args.len() == 2 => {
                if let (ValuePayload::Exact(a), ValuePayload::Exact(b)) = (
                    self.arena.slot(args[0]).payload,
                    self.arena.slot(args[1]).payload,
                ) && a.denom() == 1
                    && b.denom() == 1
                {
                    return Some(Control::Return(self.arena.bool_val(a.num() >= b.num())));
                }
                None
            }
            FastOp::ZeroP => {
                if let ValuePayload::Exact(a) = self.arena.slot(args[0]).payload
                    && a.denom() == 1
                {
                    return Some(Control::Return(self.arena.bool_val(a.num() == 0)));
                }
                None
            }
            FastOp::EvenP => {
                if let ValuePayload::Exact(a) = self.arena.slot(args[0]).payload
                    && a.denom() == 1
                {
                    return Some(Control::Return(self.arena.bool_val((a.num() & 1) == 0)));
                }
                None
            }
            FastOp::OddP => {
                if let ValuePayload::Exact(a) = self.arena.slot(args[0]).payload
                    && a.denom() == 1
                {
                    return Some(Control::Return(self.arena.bool_val((a.num() & 1) != 0)));
                }
                None
            }
            FastOp::NullP => {
                let slot = self.arena.slot(args[0]);
                match slot.payload {
                    ValuePayload::Nil => Some(Control::Return(self.arena.bool_val(true))),
                    ValuePayload::Vector { len: 0, .. }
                        if (slot.flags & ValueFlags::BORROWED_JS_ARRAY) != 0 =>
                    {
                        if !self.strict {
                            Some(Control::Return(self.arena.bool_val(true)))
                        } else {
                            None
                        }
                    }
                    _ => Some(Control::Return(self.arena.bool_val(false))),
                }
            }
            FastOp::PairP => {
                let ok = matches!(self.arena.slot(args[0]).payload, ValuePayload::Pair { .. });
                Some(Control::Return(self.arena.bool_val(ok)))
            }
            FastOp::Car => match self.arena.slot(args[0]).payload {
                ValuePayload::Pair { car, .. } => Some(Control::Return(car)),
                ValuePayload::Nil if !self.strict => Some(Control::Return(self.arena.nil())),
                _ => None,
            },
            FastOp::Cdr => match self.arena.slot(args[0]).payload {
                ValuePayload::Pair { cdr, .. } => Some(Control::Return(cdr)),
                ValuePayload::Nil if !self.strict => Some(Control::Return(self.arena.nil())),
                _ => None,
            },
            FastOp::Cons => Some(Control::Return(self.arena.cons(args[0], args[1]))),
            FastOp::Not => {
                let slot = self.arena.slot(args[0]);
                if slot.ext_tag == BASE_EXT_TAG {
                    let flipped = matches!(slot.payload, ValuePayload::Bool(false));
                    return Some(Control::Return(self.arena.bool_val(flipped)));
                }
                None
            }
            FastOp::EqP => Some(Control::Return(
                self.arena.bool_val(self.arena.eq(args[0], args[1])),
            )),
            _ => None,
        }
    }

    fn step_apply(
        &mut self,
        callee: ValueId,
        args: ArgBuf,
        tail: bool,
        tail_env: Option<FrameId>,
    ) -> Control {
        if let Some(dead_env) = tail_env {
            self.envs.recycle_unescaped_chain(dead_env);
        }
        let arg_slice = args.as_slice();
        let payload = self.arena.slot(callee).payload;
        match payload {
            ValuePayload::Lambda(idx) => {
                let Some(lam) = self.arena.as_lambda(callee) else {
                    return Control::Raise(RaisedValue::Host(ArrivalError::door(format!(
                        "corrupt lambda index {idx}"
                    ))));
                };
                let param_count = lam.params.len();
                if arg_slice.len() < param_count
                    || (lam.rest_param.is_none() && arg_slice.len() > param_count)
                {
                    let err = self.format_lambda_arity_error(
                        lam.name,
                        &lam.params,
                        lam.rest_param,
                        arg_slice.len(),
                    );
                    return Control::Raise(RaisedValue::Host(err));
                }

                // Hybrid bytecode VM fast path for eligible fixed-arity lambdas when
                // provenance tracking is not armed.
                if !self.prov_armed && lam.rest_param.is_none() {
                    let lam_env_id = FrameId(lam.env_id);
                    let chunk_opt = if let Some(cached) = self.bytecode_cache.get(&callee) {
                        cached.clone()
                    } else {
                        let compiled = compile_lambda(
                            &self.arena,
                            &self.envs,
                            &self.chain,
                            lam,
                            self.track_meta(),
                        );
                        self.bytecode_cache.insert(callee, compiled.clone());
                        compiled
                    };
                    if let Some(chunk) = chunk_opt {
                        let self_ok = match chunk.self_name {
                            Some(self_sym) => self.envs.lookup(lam_env_id, self_sym) == Some(callee),
                            None => true,
                        };
                        if self_ok {
                            let void_id = self.arena.void();
                            let vm_state =
                                BytecodeVmState::new_call(chunk, lam_env_id, arg_slice, void_id);
                            return Control::RunBytecode(Box::new(vm_state));
                        }
                    }
                }

                // Zero-clone fast path for lambdas with <= 4 params, no rest arg, single body expr.
                if lam.rest_param.is_none() && param_count <= INLINE_ARGS && lam.body.len() == 1 {
                    let mut inline_params = [SymbolId(0); INLINE_ARGS];
                    inline_params[..param_count].copy_from_slice(&lam.params);
                    let body0 = lam.body[0];
                    let parent = FrameId(lam.env_id);
                    if !self.envs.is_escaped(parent) {
                        self.envs.mark_escaped_chain(parent);
                    }
                    let call_env = match self.envs.alloc_frame_with_bindings(
                        Some(parent),
                        &inline_params[..param_count],
                        arg_slice,
                    ) {
                        Ok(fid) => fid,
                        Err((sym, err)) => {
                            return Control::Raise(RaisedValue::Host(
                                self.bind_err_to_arrival(sym, err),
                            ));
                        }
                    };
                    return Control::Eval {
                        expr: body0,
                        env: call_env,
                        tail: true,
                    };
                }

                let env_id = lam.env_id;
                let rest_param = lam.rest_param;
                let params = lam.params.clone();
                let body = lam.body.clone();
                let parent = FrameId(env_id);
                if !self.envs.is_escaped(parent) {
                    self.envs.mark_escaped_chain(parent);
                }
                let call_env = match self.envs.alloc_frame_with_bindings(
                    Some(parent),
                    &params,
                    &arg_slice[..param_count],
                ) {
                    Ok(fid) => fid,
                    Err((sym, err)) => {
                        return Control::Raise(RaisedValue::Host(
                            self.bind_err_to_arrival(sym, err),
                        ));
                    }
                };
                if let Some(rest_sym) = rest_param {
                    let rest_list = self.arena.alloc_list(&arg_slice[param_count..]);
                    if let Err(err) = self.envs.bind_once_raw(call_env, rest_sym, rest_list) {
                        return Control::Raise(RaisedValue::Host(
                            self.bind_err_to_arrival(rest_sym, err),
                        ));
                    }
                }
                self.eval_body(body, call_env, true)
            }
            ValuePayload::NativeProc(_) => {
                let Some(np) = self.arena.as_native_proc(callee) else {
                    return Control::Raise(RaisedValue::Host(ArrivalError::door(
                        "corrupt native procedure slot",
                    )));
                };
                let np_name = np.name;
                let np_proc_id = np.proc_id;
                let np_min_arity = np.min_arity;
                let np_max_arity = np.max_arity;
                if (np_proc_id & DOOR_PROC_ID_BIT) != 0 {
                    let door_sym = SymbolId(np_proc_id & !DOOR_PROC_ID_BIT);
                    return Control::Raise(RaisedValue::Host(self.door_error(door_sym, None)));
                }
                if arg_slice.len() < np_min_arity as usize {
                    let name = self.arena.symbol_name(np_name);
                    return Control::Raise(RaisedValue::Host(ArrivalError::type_error(
                        format!("at least {np_min_arity} argument(s)"),
                        format!("{} argument(s)", arg_slice.len()),
                        format!(
                            "{name}: expected at least {np_min_arity} argument(s), got {}",
                            arg_slice.len()
                        ),
                    )));
                }
                if let Some(max) = np_max_arity
                    && arg_slice.len() > max as usize
                {
                    let name = self.arena.symbol_name(np_name);
                    return Control::Raise(RaisedValue::Host(ArrivalError::type_error(
                        format!("at most {max} argument(s)"),
                        format!("{} argument(s)", arg_slice.len()),
                        format!(
                            "{name}: expected at most {max} argument(s), got {}",
                            arg_slice.len()
                        ),
                    )));
                }

                // Direct fast path for core pure primitives when provenance is not armed.
                if !self.prov_armed {
                    let fast_op = self.chain.fast_op(np_proc_id);
                    if fast_op != FastOp::None
                        && let Some(ctrl) = self.try_fast_op(fast_op, arg_slice)
                    {
                        return ctrl;
                    }
                }

                // Intercept trampoline-native builtins so they stay 100% stackless,
                // support proper tail calls, and survive async HostYield inside callbacks.
                if self.syms.maybe_trampoline_builtin(np_name)
                    && let Some(ctrl) = self.try_dispatch_trampoline_builtin(np_name, arg_slice, tail)
                {
                    return ctrl;
                }

                // D1: materialize plain JS dict handles via `YieldReadFieldsBatch` when
                // dict-wide operations (`dict-keys`, `@keys`, `deep-merge`, `join-by`, etc.)
                // need all fields (falling back cleanly to `origin_batch_cache` if cached).
                if let Some(ctrl) =
                    self.try_batch_plain_dict_native(callee, np_name, arg_slice, tail)
                {
                    return ctrl;
                }

                let Some(func) = self.chain.native(np_proc_id).map(|d| &d.func) else {
                    return Control::Raise(RaisedValue::Host(ArrivalError::door(format!(
                        "missing native definition for proc_id {np_proc_id}"
                    ))));
                };
                let is_gensym = self.arena.symbol_name(np_name) == "gensym";
                let gensym_prefix = if is_gensym && self.track_meta() {
                    arg_slice.first().and_then(|&id| {
                        self.arena
                            .as_string(id)
                            .map(str::to_owned)
                            .or_else(|| self.arena.as_symbol(id).map(|s| self.arena.symbol_name(s).to_owned()))
                    })
                } else {
                    None
                };
                let mut ctx = EvalContext {
                    arena: &mut self.arena,
                    extensions: &self.extensions,
                    prov_armed: self.prov_armed,
                    emit_meta: self.emit_meta,
                    strict: self.strict,
                    envs: &mut self.envs,
                    current_env: self.turn_frame,
                    host_schedule: &mut self.host_schedule,
                };
                match (func)(&mut ctx, arg_slice) {
                    Ok(NativeOutcome::Value(v)) => {
                        let out_id = v.value();
                        if is_gensym && self.track_meta() {
                            if let Some(sym) = self.arena.as_symbol(out_id) {
                                let name = self.arena.symbol_name(sym).to_owned();
                                self.recorded_gensyms.push((gensym_prefix, name));
                            }
                        }
                        Control::Return(out_id)
                    }
                    Ok(NativeOutcome::TailCall { callee, args }) => Control::Apply {
                        callee,
                        args: ArgBuf::from_vec(args),
                        tail,
                        tail_env: None,
                    },
                    Ok(NativeOutcome::YieldHostCall {
                        host_fn_id,
                        args,
                        is_rosetta,
                    }) => self.yield_host_call(host_fn_id, args, is_rosetta, false),
                    Ok(NativeOutcome::YieldReadField { handle, key }) => {
                        let origin = arg_slice
                            .iter()
                            .find_map(|&arg| match self.arena.slot(arg).payload {
                                ValuePayload::HostObject(h)
                                | ValuePayload::HostArray(h)
                                | ValuePayload::OpaqueHandle(h)
                                    if h == handle =>
                                {
                                    Some(self.arena.origin(arg))
                                }
                                _ => None,
                            })
                            .unwrap_or(OriginId(handle.origin_id));
                        let target_prov = if self.prov_armed {
                            let ids: Vec<ProvSetId> =
                                arg_slice.iter().map(|&v| self.arena.prov(v)).collect();
                            self.arena.prov.union_many(ids)
                        } else {
                            arrival_core::EMPTY_PROVENANCE
                        };
                        self.yield_read_field_with_origin(handle, origin, key, target_prov, None)
                    }
                    Err(err) => {
                        if let ArrivalError::TypeError { ref got, .. } = err {
                            self.last_offending_value = arg_slice
                                .iter()
                                .copied()
                                .find(|&id| self.arena.kind(id).as_str() == got.as_str())
                                .or_else(|| (arg_slice.len() == 1).then(|| arg_slice[0]));
                        }
                        let op_name = self.arena.symbol_name(np_name);
                        let rewritten = if matches!(op_name, "+" | "-" | "*" | "/")
                            && matches!(err, ArrivalError::TypeError { .. })
                            && err.message().contains("expected number")
                        {
                            let arg_types = arg_slice
                                .iter()
                                .map(|&id| js_type_name(self.arena.slot(id).payload))
                                .collect::<Vec<_>>()
                                .join(", ");
                            ArrivalError::type_error(
                                "number",
                                arg_types.clone(),
                                format!("cannot apply {op_name} to ({arg_types})"),
                            )
                        } else if self.strict
                            && matches!(op_name, "<" | ">" | "<=" | ">=" | "=")
                            && matches!(err, ArrivalError::TypeError { .. })
                            && err.message().contains("expected number")
                        {
                            ArrivalError::type_error(
                                "number",
                                "non-number",
                                format!(
                                    "{op_name}: strict mode is R7RS-numeric — a non-number operand is rejected."
                                ),
                            )
                        } else {
                            err
                        };
                        Control::Raise(RaisedValue::Host(rewritten))
                    }
                }
            }
            ValuePayload::HostProc(handle) => {
                if handle.realm_id == 0 {
                    let (is_rosetta, out_of_time) = match self.chain.host_fn(handle.handle_id) {
                        Some(spec) => {
                            if arg_slice.len() < spec.min_arity as usize {
                                return Control::Raise(RaisedValue::Host(ArrivalError::type_error(
                                    format!("at least {} argument(s)", spec.min_arity),
                                    format!("{} argument(s)", arg_slice.len()),
                                    format!("{}: arity mismatch", spec.name),
                                )));
                            }
                            if let Some(max) = spec.max_arity
                                && arg_slice.len() > max as usize
                            {
                                return Control::Raise(RaisedValue::Host(ArrivalError::type_error(
                                    format!("at most {max} argument(s)"),
                                    format!("{} argument(s)", arg_slice.len()),
                                    format!("{}: arity mismatch", spec.name),
                                )));
                            }
                            (spec.is_rosetta, spec.out_of_time)
                        }
                        None => (false, false),
                    };
                    self.yield_host_call(handle.handle_id, args.into_vec(), is_rosetta, out_of_time)
                } else {
                    self.yield_host_proc_call(handle.realm_id, handle.handle_id, args.into_vec())
                }
            }
            ValuePayload::Keyword(key_sym) => self.apply_keyword(key_sym, arg_slice),
            ValuePayload::String(_) => {
                let content = self.arena.as_string(callee).unwrap_or("").to_owned();
                Control::Raise(RaisedValue::Host(ArrivalError::type_error(
                    "procedure or keyword",
                    "string",
                    format!(
                        "\"{content}\" is a string, not a function — a quoted name is data, it is never called. \
                         Drop the quotes and call the symbol directly: ({content} …)."
                    ),
                )))
            }
            ValuePayload::Pair { .. } if arg_slice.is_empty() && {
                let (items, tail) = self.arena.split_list(callee);
                matches!(self.arena.slot(tail).payload, ValuePayload::Nil)
                    && items.len() == 4
                    && self
                        .arena
                        .as_symbol(items[0])
                        .is_some_and(|s| self.arena.symbol_name(s) == "comparator")
            } =>
            {
                if self.strict {
                    Control::Raise(RaisedValue::Host(ArrivalError::Door {
                        door_code: "E-PORTABILITY".to_string(),
                        message: "default-comparator is a value, not a 0-arg thunk — pass `default-comparator` directly without parentheses".to_string(),
                        span: None,
                        hint: Some("replace `(default-comparator)` with `default-comparator`".to_string()),
                    }))
                } else {
                    Control::Return(callee)
                }
            }
            ValuePayload::Dict { .. } => Control::Raise(RaisedValue::Host(ArrivalError::Door {
                door_code: "E-DICT-AS-OPERATOR".to_string(),
                message: "Not callable: a dict sits in operator/call-head position, and a dict is not a function \
                     (unlike Clojure maps) — read keys with `(:key d)` or `(@ d :key)` instead of `(d :key)`."
                    .to_string(),
                span: None,
                hint: None,
            })),
            ValuePayload::Vector { .. } => Control::Raise(RaisedValue::Host(ArrivalError::Door {
                door_code: "E-CLOJURE-ANON-FN-VECTOR".to_string(),
                message: "Not callable: a vector sits in operator/call-head position, and a vector is not a function — \
                     `#(...)` is an R7RS constant vector literal, not a Clojure anonymous function. Write `(lambda (x) ...)` or `(cut ...)`."
                    .to_string(),
                span: None,
                hint: None,
            })),
            other => {
                let kind = match other.kind().as_str() {
                    "exact" | "inexact" => "number",
                    s => s,
                };
                Control::Raise(RaisedValue::Host(ArrivalError::type_error(
                    "procedure or keyword",
                    kind,
                    format!(
                        "Not callable: a {kind} sits in operator/call-head position, and a {kind} is not a function \
                         — common cause: extra parentheses — ((f x)) calls f's RESULT, not f; write (f x)."
                    ),
                )))
            }
        }
    }

    fn format_lambda_arity_error(
        &self,
        lam_name: Option<SymbolId>,
        params: &[SymbolId],
        rest_param: Option<SymbolId>,
        got: usize,
    ) -> ArrivalError {
        let who = match lam_name {
            Some(sym) => format!("`{}`", self.arena.symbol_name(sym)),
            None => "this lambda".to_owned(),
        };
        let n = params.len();
        let variadic = rest_param.is_some();
        let plural = |k: usize| {
            if k == 1 {
                "1 argument".to_owned()
            } else {
                format!("{k} arguments")
            }
        };
        let param_names: Vec<&str> = params
            .iter()
            .map(|&s| self.arena.symbol_name(s))
            .collect();
        let list = if variadic {
            let rest_name = rest_param
                .map(|s| self.arena.symbol_name(s))
                .unwrap_or("rest");
            if param_names.is_empty() {
                rest_name.to_owned()
            } else {
                format!("({} . {rest_name})", param_names.join(" "))
            }
        } else {
            format!("({})", param_names.join(" "))
        };
        let takes = format!(
            "{who} takes {} {} {list}, got {got}",
            if variadic { "at least" } else { "exactly" },
            plural(n),
        );
        let with_rest = |ps: &[&str]| {
            if ps.is_empty() {
                "rest".to_owned()
            } else {
                format!("({} . rest)", ps.join(" "))
            }
        };
        let message = if got < n {
            let supply = param_names[got..]
                .iter()
                .map(|p| format!("`{p}`"))
                .collect::<Vec<_>>()
                .join(", ");
            if variadic {
                format!("{takes} — supply {supply}")
            } else {
                format!(
                    "{takes} — supply {supply}, or accept optional args with `{}`",
                    with_rest(&param_names[..got])
                )
            }
        } else {
            format!(
                "{takes} — drop the extras or accept them with `{}`",
                with_rest(&param_names)
            )
        };
        let expected = if variadic {
            format!("at least {}", plural(n))
        } else {
            plural(n)
        };
        ArrivalError::type_error(expected, plural(got), message)
    }

    fn is_procedure(&self, val: ValueId) -> bool {
        matches!(
            self.arena.slot(val).payload,
            ValuePayload::Lambda(_) | ValuePayload::NativeProc(_) | ValuePayload::HostProc(_)
        )
    }

    fn apply_keyword(&mut self, key_sym: SymbolId, args: &[ValueId]) -> Control {
        if args.is_empty() || args.len() > 2 {
            return Control::Raise(RaisedValue::Host(ArrivalError::type_error(
                "1 or 2 arguments",
                format!("{} arguments", args.len()),
                format!(
                    ":{}: expected (:{key_name} target [default])",
                    self.arena.symbol_name(key_sym),
                    key_name = self.arena.symbol_name(key_sym)
                ),
            )));
        }
        let target = args[0];
        match self.arena.slot(target).payload {
            ValuePayload::Dict { .. } => {
                let key_name = self.arena.symbol_name(key_sym).to_owned();
                let found = self.arena.as_dict(target).and_then(|entries| {
                    entries.iter().rev().find_map(|&(k, v)| match self.arena.slot(k).payload {
                        ValuePayload::Keyword(ks) if ks == key_sym => Some(v),
                        ValuePayload::String(_) if self.arena.as_string(k) == Some(&key_name) => {
                            Some(v)
                        }
                        _ => None,
                    })
                });
                let val = found.unwrap_or_else(|| {
                    if args.len() == 2 {
                        args[1]
                    } else {
                        self.arena.nil()
                    }
                });
                let out = if self.prov_armed {
                    let tp = self.arena.prov(target);
                    self.arena.merge_provenance(val, tp)
                } else {
                    val
                };
                Control::Return(out)
            }
            ValuePayload::Pair { .. } if !self.strict => {
                let (items, tail) = self.arena.split_list(target);
                let is_alist = matches!(self.arena.slot(tail).payload, ValuePayload::Nil)
                    && items.iter().all(|&item| self.arena.as_pair(item).is_some());
                if !is_alist {
                    return Control::Raise(RaisedValue::Host(ArrivalError::type_error(
                        "dict, alist, or host-object",
                        "pair",
                        format!(
                            ":{}: cannot access field on pair",
                            self.arena.symbol_name(key_sym),
                        ),
                    )));
                }
                let key_name = self.arena.symbol_name(key_sym);
                let found = items.iter().find_map(|&entry| {
                    let (k, v) = self.arena.as_pair(entry)?;
                    let matched = match self.arena.slot(k).payload {
                        ValuePayload::Symbol(s) | ValuePayload::Keyword(s) => s == key_sym,
                        ValuePayload::String(_) => self.arena.as_string(k) == Some(key_name),
                        _ => false,
                    };
                    if matched { Some(v) } else { None }
                });
                let val = found.unwrap_or_else(|| {
                    if args.len() == 2 {
                        args[1]
                    } else {
                        self.arena.nil()
                    }
                });
                let out = if self.prov_armed {
                    let tp = self.arena.prov(target);
                    self.arena.merge_provenance(val, tp)
                } else {
                    val
                };
                Control::Return(out)
            }
            ValuePayload::HostObject(handle) | ValuePayload::OpaqueHandle(handle) => {
                let origin = self.arena.origin(target);
                let target_prov = if self.prov_armed {
                    self.arena.prov(target)
                } else {
                    arrival_core::EMPTY_PROVENANCE
                };
                let default = if args.len() == 2 { Some(args[1]) } else { None };
                if let Some(cached) = self.arena.get_cached_origin_field(origin, key_sym) {
                    let effective = if matches!(self.arena.slot(cached).payload, ValuePayload::Nil) {
                        default.unwrap_or(cached)
                    } else {
                        cached
                    };
                    let out = if self.prov_armed && target_prov != arrival_core::EMPTY_PROVENANCE {
                        self.arena.merge_provenance(effective, target_prov)
                    } else {
                        effective
                    };
                    return Control::Return(out);
                }
                self.frames.push(Frame::AwaitReadField {
                    origin,
                    key: key_sym,
                    target_prov,
                    default,
                });
                Control::Idle(StepOutcome::YieldReadField {
                    handle,
                    key: self.arena.symbol_name(key_sym).to_owned(),
                })
            }
            other => {
                self.last_offending_value = Some(target);
                let kind_name = match other {
                    ValuePayload::Exact(_) | ValuePayload::Inexact(_) => "number",
                    _ => other.kind().as_str(),
                };
                let hint = if kind_name == "string"
                    && self
                        .arena
                        .lookup_symbol("detect-parse")
                        .is_some_and(|dp| self.chain.lookup(dp).is_some())
                {
                    " If this is text that should be parsed first, try (detect-parse s)."
                } else {
                    ""
                };
                Control::Raise(RaisedValue::Host(ArrivalError::type_error(
                    "dict or host-object",
                    kind_name,
                    format!(
                        ":{}: cannot access field on {kind_name}{hint}",
                        self.arena.symbol_name(key_sym),
                    ),
                )))
            }
        }
    }

    fn yield_host_call(
        &mut self,
        host_fn_id: u32,
        args: Vec<ValueId>,
        is_rosetta: bool,
        out_of_time: bool,
    ) -> Control {
        if let Some(limit) = self.host_call_budget
            && self.host_calls.load(Ordering::Relaxed) >= limit
        {
            return Control::Raise(RaisedValue::Host(ArrivalError::host_call_budget_exceeded(
                limit,
            )));
        }
        self.host_calls.fetch_add(1, Ordering::Relaxed);
        let region_id = self.regions.enter_region(out_of_time);
        let arg_prov = if self.prov_armed {
            let ids: Vec<ProvSetId> = args.iter().map(|&v| self.arena.prov(v)).collect();
            self.arena.prov.union_many(ids)
        } else {
            arrival_core::EMPTY_PROVENANCE
        };
        self.frames.push(Frame::AwaitHostCall {
            region_id,
            arg_prov,
        });
        let mut branch_track = self.base_branch_track.clone();
        if self.track_meta() {
            for frame in &self.frames {
                match frame {
                    Frame::MapStep { fork_ord, idx, .. } => {
                        branch_track.push(*fork_ord);
                        branch_track.push(-1);
                        branch_track.push(*idx as i32);
                    }
                    Frame::EvalCallArgs {
                        fork_ord: Some(ord),
                        evaluated,
                        ..
                    } => {
                        branch_track.push(*ord);
                        branch_track.push(-1);
                        branch_track.push(evaluated.as_slice().len() as i32);
                    }
                    _ => {}
                }
            }
        }
        Control::Idle(StepOutcome::YieldHostCall {
            host_fn_id,
            args,
            region_id,
            is_rosetta,
            call_site: self.last_call_site,
            root_site: self.current_root_site,
            branch_track,
        })
    }

    fn yield_host_proc_call(
        &mut self,
        realm_id: u16,
        handle_id: u32,
        args: Vec<ValueId>,
    ) -> Control {
        if let Some(limit) = self.host_call_budget
            && self.host_calls.load(Ordering::Relaxed) >= limit
        {
            return Control::Raise(RaisedValue::Host(ArrivalError::host_call_budget_exceeded(
                limit,
            )));
        }
        self.host_calls.fetch_add(1, Ordering::Relaxed);
        let region_id = self.regions.enter_region(false);
        let arg_prov = if self.prov_armed {
            let ids: Vec<ProvSetId> = args.iter().map(|&v| self.arena.prov(v)).collect();
            self.arena.prov.union_many(ids)
        } else {
            arrival_core::EMPTY_PROVENANCE
        };
        self.frames.push(Frame::AwaitHostCall {
            region_id,
            arg_prov,
        });
        Control::Idle(StepOutcome::YieldHostProcCall {
            realm_id,
            handle_id,
            args,
        })
    }

    fn yield_read_field_with_origin(
        &mut self,
        handle: HostHandle,
        origin: OriginId,
        key: SymbolId,
        target_prov: ProvSetId,
        default: Option<ValueId>,
    ) -> Control {
        if let Some(cached) = self.arena.get_cached_origin_field(origin, key) {
            let effective = if matches!(self.arena.slot(cached).payload, ValuePayload::Nil) {
                default.unwrap_or(cached)
            } else {
                cached
            };
            let out = if self.prov_armed && target_prov != arrival_core::EMPTY_PROVENANCE {
                self.arena.merge_provenance(effective, target_prov)
            } else {
                effective
            };
            return Control::Return(out);
        }
        self.frames.push(Frame::AwaitReadField {
            origin,
            key,
            target_prov,
            default,
        });
        Control::Idle(StepOutcome::YieldReadField {
            handle,
            key: self.arena.symbol_name(key).to_owned(),
        })
    }

    fn is_plain_dict_host_object(&self, id: ValueId) -> Option<(HostHandle, OriginId)> {
        let slot = self.arena.slot(id);
        if let ValuePayload::HostObject(handle) = slot.payload
            && (slot.flags & HOST_PLAIN_DICT_FLAG) != 0
        {
            return Some((handle, slot.origin));
        }
        None
    }

    fn resolve_cached_plain_dict(&mut self, id: ValueId, origin: OriginId) -> Option<ValueId> {
        let &dict_id = self.origin_batch_cache.get(&origin)?;
        let out = if self.prov_armed {
            let p = self.arena.prov(id);
            if p != arrival_core::EMPTY_PROVENANCE {
                self.arena.merge_provenance(dict_id, p)
            } else {
                dict_id
            }
        } else {
            dict_id
        };
        Some(out)
    }

    fn static_field_key_symbol(&mut self, id: ValueId) -> Option<SymbolId> {
        match self.arena.slot(id).payload {
            ValuePayload::Keyword(k_sym) => Some(k_sym),
            ValuePayload::String(_) => {
                let s = self.arena.as_string(id)?.to_owned();
                Some(self.arena.intern_symbol(&s))
            }
            _ => None,
        }
    }

    fn scan_lambda_projected_fields(&mut self, proc_id: ValueId) -> Option<Vec<SymbolId>> {
        match self.arena.slot(proc_id).payload {
            ValuePayload::Keyword(key_sym) => Some(vec![key_sym]),
            ValuePayload::Lambda(_) => {
                let lambda = self.arena.as_lambda(proc_id)?;
                if lambda.params.len() != 1 || lambda.rest_param.is_some() || lambda.body.is_empty()
                {
                    return None;
                }
                let param = lambda.params[0];
                let body = lambda.body.clone();
                let mut keys: Vec<SymbolId> = Vec::new();
                let mut budget: usize = 256;
                for expr in body {
                    if !self.scan_projected_expr(expr, param, &mut keys, &mut budget) {
                        return None;
                    }
                }
                if keys.is_empty() {
                    None
                } else {
                    Some(keys)
                }
            }
            _ => None,
        }
    }

    fn scan_projected_expr(
        &mut self,
        expr: ValueId,
        param: SymbolId,
        keys: &mut Vec<SymbolId>,
        budget: &mut usize,
    ) -> bool {
        if *budget == 0 {
            return false;
        }
        *budget -= 1;

        match self.arena.slot(expr).payload {
            ValuePayload::Symbol(s) => s != param,
            ValuePayload::Pair { .. } => {
                let (items, tail) = self.arena.split_list(expr);
                if !matches!(self.arena.slot(tail).payload, ValuePayload::Nil) {
                    return false;
                }
                if items.is_empty() {
                    return true;
                }
                match self.arena.slot(items[0]).payload {
                    ValuePayload::Keyword(k_sym)
                        if (items.len() == 2 || items.len() == 3)
                            && matches!(
                                self.arena.slot(items[1]).payload,
                                ValuePayload::Symbol(s) if s == param
                            ) =>
                    {
                        if !keys.contains(&k_sym) {
                            keys.push(k_sym);
                        }
                        if items.len() == 3 {
                            self.scan_projected_expr(items[2], param, keys, budget)
                        } else {
                            true
                        }
                    }
                    ValuePayload::Symbol(head_sym) => {
                        let head_name = self.arena.symbol_name(head_sym).to_owned();
                        match head_name.as_str() {
                            "quote" => true,
                            "define" => false,
                            "@" if items.len() == 3
                                && matches!(
                                    self.arena.slot(items[1]).payload,
                                    ValuePayload::Symbol(s) if s == param
                                ) =>
                            {
                                let Some(k_sym) = self.static_field_key_symbol(items[2]) else {
                                    return false;
                                };
                                if !keys.contains(&k_sym) {
                                    keys.push(k_sym);
                                }
                                true
                            }
                            "dict-ref"
                                if (items.len() == 3 || items.len() == 4)
                                    && matches!(
                                        self.arena.slot(items[1]).payload,
                                        ValuePayload::Symbol(s) if s == param
                                    ) =>
                            {
                                let Some(k_sym) = self.static_field_key_symbol(items[2]) else {
                                    return false;
                                };
                                if !keys.contains(&k_sym) {
                                    keys.push(k_sym);
                                }
                                if items.len() == 4 {
                                    self.scan_projected_expr(items[3], param, keys, budget)
                                } else {
                                    true
                                }
                            }
                            "lambda" => {
                                if items.len() < 3 {
                                    return false;
                                }
                                let mut shadowed = false;
                                let mut shadows_op = false;
                                let mut cur = items[1];
                                loop {
                                    match self.arena.slot(cur).payload {
                                        ValuePayload::Nil => break,
                                        ValuePayload::Symbol(s) => {
                                            if s == param {
                                                shadowed = true;
                                            } else if matches!(
                                                self.arena.symbol_name(s),
                                                "@" | "dict-ref"
                                            ) {
                                                shadows_op = true;
                                            }
                                            break;
                                        }
                                        ValuePayload::Pair { car, cdr } => {
                                            if let ValuePayload::Symbol(s) =
                                                self.arena.slot(car).payload
                                            {
                                                if s == param {
                                                    shadowed = true;
                                                } else if matches!(
                                                    self.arena.symbol_name(s),
                                                    "@" | "dict-ref"
                                                ) {
                                                    shadows_op = true;
                                                }
                                            }
                                            cur = cdr;
                                        }
                                        _ => return false,
                                    }
                                }
                                if shadowed {
                                    return true;
                                }
                                if shadows_op {
                                    return false;
                                }
                                items[2..]
                                    .iter()
                                    .all(|&e| self.scan_projected_expr(e, param, keys, budget))
                            }
                            "let" | "let*" | "letrec" | "letrec*" => {
                                if items.len() < 3 {
                                    return false;
                                }
                                let (named_sym, bindings_val, body_start) =
                                    if head_name == "let"
                                        && let ValuePayload::Symbol(loop_sym) =
                                            self.arena.slot(items[1]).payload
                                    {
                                        if items.len() < 4 {
                                            return false;
                                        }
                                        (Some(loop_sym), items[2], 3)
                                    } else {
                                        (None, items[1], 2)
                                    };
                                let (binding_pairs, btail) = self.arena.split_list(bindings_val);
                                if !matches!(self.arena.slot(btail).payload, ValuePayload::Nil) {
                                    return false;
                                }
                                let mut parsed: Vec<(SymbolId, ValueId)> =
                                    Vec::with_capacity(binding_pairs.len());
                                for bp in binding_pairs {
                                    let (parts, pt) = self.arena.split_list(bp);
                                    if !matches!(self.arena.slot(pt).payload, ValuePayload::Nil)
                                        || parts.len() != 2
                                    {
                                        return false;
                                    }
                                    let ValuePayload::Symbol(var_sym) =
                                        self.arena.slot(parts[0]).payload
                                    else {
                                        return false;
                                    };
                                    parsed.push((var_sym, parts[1]));
                                }
                                let is_rec = head_name == "letrec" || head_name == "letrec*";
                                let is_star = head_name == "let*";
                                let shadows_param = named_sym == Some(param)
                                    || parsed.iter().any(|&(v, _)| v == param);
                                let shadows_op = named_sym.is_some_and(|s| {
                                    matches!(self.arena.symbol_name(s), "@" | "dict-ref")
                                }) || parsed.iter().any(|&(v, _)| {
                                    matches!(self.arena.symbol_name(v), "@" | "dict-ref")
                                });
                                if is_rec {
                                    if shadows_param {
                                        return true;
                                    }
                                    if shadows_op {
                                        return false;
                                    }
                                    return parsed.iter().all(|&(_, init)| {
                                        self.scan_projected_expr(init, param, keys, budget)
                                    }) && items[body_start..].iter().all(|&e| {
                                        self.scan_projected_expr(e, param, keys, budget)
                                    });
                                }
                                if is_star {
                                    for &(var_sym, init) in &parsed {
                                        if !self.scan_projected_expr(init, param, keys, budget) {
                                            return false;
                                        }
                                        if var_sym == param {
                                            return true;
                                        }
                                        if matches!(
                                            self.arena.symbol_name(var_sym),
                                            "@" | "dict-ref"
                                        ) {
                                            return false;
                                        }
                                    }
                                    return items[body_start..].iter().all(|&e| {
                                        self.scan_projected_expr(e, param, keys, budget)
                                    });
                                }
                                // Standard `let` (or named `let`): inits evaluated in outer scope.
                                for &(_, init) in &parsed {
                                    if !self.scan_projected_expr(init, param, keys, budget) {
                                        return false;
                                    }
                                }
                                if shadows_param {
                                    return true;
                                }
                                if shadows_op {
                                    return false;
                                }
                                items[body_start..]
                                    .iter()
                                    .all(|&e| self.scan_projected_expr(e, param, keys, budget))
                            }
                            _ => items
                                .iter()
                                .all(|&e| self.scan_projected_expr(e, param, keys, budget)),
                        }
                    }
                    _ => items
                        .iter()
                        .all(|&e| self.scan_projected_expr(e, param, keys, budget)),
                }
            }
            ValuePayload::Vector { .. } => {
                let elems = self.arena.as_vector(expr).unwrap_or(&[]).to_vec();
                elems
                    .into_iter()
                    .all(|e| self.scan_projected_expr(e, param, keys, budget))
            }
            ValuePayload::Dict { .. } => {
                let entries = self.arena.as_dict(expr).unwrap_or(&[]).to_vec();
                entries.into_iter().all(|(k, v)| {
                    self.scan_projected_expr(k, param, keys, budget)
                        && self.scan_projected_expr(v, param, keys, budget)
                })
            }
            _ => true,
        }
    }

    fn try_prefetch_projected_fields(
        &mut self,
        name: SymbolId,
        args: &[ValueId],
        tail: bool,
        proc_id: ValueId,
        items: &[ValueId],
    ) -> Option<Control> {
        if items.len() < 2 {
            return None;
        }
        // Fast bail-out when fewer than 2 elements are plain-dict host handles.
        let mut plain_count = 0usize;
        for &item in items {
            if self.is_plain_dict_host_object(item).is_some() {
                plain_count += 1;
                if plain_count >= 2 {
                    break;
                }
            }
        }
        if plain_count < 2 {
            return None;
        }
        let projected_keys = self.scan_lambda_projected_fields(proc_id)?;
        let mut handles: Vec<HostHandle> = Vec::new();
        let mut origins: Vec<OriginId> = Vec::new();
        let mut seen: HashSet<OriginId> = HashSet::new();
        for &item in items {
            if let Some((handle, origin)) = self.is_plain_dict_host_object(item)
                && seen.insert(origin)
            {
                let all_cached = projected_keys
                    .iter()
                    .all(|&k| self.arena.get_cached_origin_field(origin, k).is_some());
                if !all_cached {
                    handles.push(handle);
                    origins.push(origin);
                }
            }
        }
        if handles.len() < 2 {
            return None;
        }
        let key_names: Vec<String> = projected_keys
            .iter()
            .map(|&k| self.arena.symbol_name(k).to_owned())
            .collect();
        self.frames.push(Frame::AwaitReadMultiFieldsBatch {
            origins,
            projected_keys: Some(projected_keys),
            resume: MultiBatchResume::TrampolineBuiltin {
                name,
                args: args.to_vec(),
                tail,
            },
        });
        Some(Control::Idle(StepOutcome::YieldReadMultiFieldsBatch {
            handles,
            keys: Some(key_names),
        }))
    }

    fn try_batch_plain_dict_native(
        &mut self,
        callee: ValueId,
        op_sym: SymbolId,
        arg_slice: &[ValueId],
        tail: bool,
    ) -> Option<Control> {
        #[derive(Clone, Copy)]
        enum BatchKind {
            DictRef,
            SingleFirst,
            AllArgs,
            JoinBy,
        }
        let kind = match self.arena.symbol_name(op_sym) {
            "dict-ref" if arg_slice.len() >= 2 => BatchKind::DictRef,
            "dict-keys" | "@keys" | "dict-values" | "dict-count" | "dict->alist"
            | "dict-has-key?" | "dict-has?" | "keys" | "vals" | "assoc" | "dissoc"
            | "dict-assoc" | "dict-dissoc" => BatchKind::SingleFirst,
            "deep-merge" | "merge" | "dict-merge" => BatchKind::AllArgs,
            "join-by" if arg_slice.len() >= 2 => BatchKind::JoinBy,
            _ => return None,
        };
        match kind {
            BatchKind::DictRef => {
                let (handle, origin) = self.is_plain_dict_host_object(arg_slice[0])?;
                let key_sym = self.static_field_key_symbol(arg_slice[1])?;
                let target_prov = if self.prov_armed {
                    self.arena.prov(arg_slice[0])
                } else {
                    arrival_core::EMPTY_PROVENANCE
                };
                let default = arg_slice.get(2).copied();
                Some(self.yield_read_field_with_origin(handle, origin, key_sym, target_prov, default))
            }
            BatchKind::SingleFirst => {
                let &target = arg_slice.first()?;
                let (handle, origin) = self.is_plain_dict_host_object(target)?;
                if let Some(dict_id) = self.resolve_cached_plain_dict(target, origin) {
                    let mut next_args = arg_slice.to_vec();
                    next_args[0] = dict_id;
                    return Some(Control::Apply {
                        callee,
                        args: ArgBuf::from_vec(next_args),
                        tail,
                        tail_env: None,
                    });
                }
                self.frames.push(Frame::AwaitReadFieldsBatch {
                    origin,
                    callee,
                    args: arg_slice.to_vec(),
                    tail,
                });
                Some(Control::Idle(StepOutcome::YieldReadFieldsBatch {
                    handle,
                    keys: None,
                }))
            }
            BatchKind::AllArgs => {
                let mut uncached_handles: Vec<HostHandle> = Vec::new();
                let mut uncached_origins: Vec<OriginId> = Vec::new();
                let mut seen: HashSet<OriginId> = HashSet::new();
                for &arg in arg_slice {
                    if let Some((handle, origin)) = self.is_plain_dict_host_object(arg)
                        && !self.origin_batch_cache.contains_key(&origin)
                        && seen.insert(origin)
                    {
                        uncached_handles.push(handle);
                        uncached_origins.push(origin);
                    }
                }
                if uncached_handles.len() >= 2 {
                    self.frames.push(Frame::AwaitReadMultiFieldsBatch {
                        origins: uncached_origins,
                        projected_keys: None,
                        resume: MultiBatchResume::Apply {
                            callee,
                            args: arg_slice.to_vec(),
                            tail,
                        },
                    });
                    return Some(Control::Idle(StepOutcome::YieldReadMultiFieldsBatch {
                        handles: uncached_handles,
                        keys: None,
                    }));
                }
                if let (Some(&handle), Some(&origin)) =
                    (uncached_handles.first(), uncached_origins.first())
                {
                    self.frames.push(Frame::AwaitReadFieldsBatch {
                        origin,
                        callee,
                        args: arg_slice.to_vec(),
                        tail,
                    });
                    return Some(Control::Idle(StepOutcome::YieldReadFieldsBatch {
                        handle,
                        keys: None,
                    }));
                }
                let mut replaced = false;
                let mut next_args = arg_slice.to_vec();
                for (i, &arg) in arg_slice.iter().enumerate() {
                    if let Some((_, origin)) = self.is_plain_dict_host_object(arg)
                        && let Some(dict_id) = self.resolve_cached_plain_dict(arg, origin)
                    {
                        next_args[i] = dict_id;
                        replaced = true;
                    }
                }
                if replaced {
                    Some(Control::Apply {
                        callee,
                        args: ArgBuf::from_vec(next_args),
                        tail,
                        tail_env: None,
                    })
                } else {
                    None
                }
            }
            BatchKind::JoinBy => {
                // Collect ALL uncached plain-dict handles across BOTH `base_rows` (`args[0]`)
                // and `extra_rows` (`args[1]`) so they materialize in ONE single crossing.
                let mut col_elems: [Option<(bool, Vec<ValueId>)>; 2] = [None, None];
                let mut uncached_handles: Vec<HostHandle> = Vec::new();
                let mut uncached_origins: Vec<OriginId> = Vec::new();
                let mut seen: HashSet<OriginId> = HashSet::new();

                for idx in 0..2 {
                    let col = arg_slice[idx];
                    let is_vec = matches!(self.arena.slot(col).payload, ValuePayload::Vector { .. });
                    let elems: Vec<ValueId> = if is_vec {
                        self.arena.as_vector(col).unwrap_or(&[]).to_vec()
                    } else if matches!(self.arena.slot(col).payload, ValuePayload::Pair { .. }) {
                        let (items, t) = self.arena.split_list(col);
                        if !matches!(self.arena.slot(t).payload, ValuePayload::Nil) {
                            continue;
                        }
                        items
                    } else {
                        continue;
                    };
                    for &elem in &elems {
                        if let Some((handle, origin)) = self.is_plain_dict_host_object(elem)
                            && !self.origin_batch_cache.contains_key(&origin)
                            && seen.insert(origin)
                        {
                            uncached_handles.push(handle);
                            uncached_origins.push(origin);
                        }
                    }
                    col_elems[idx] = Some((is_vec, elems));
                }

                if uncached_handles.len() >= 2 {
                    self.frames.push(Frame::AwaitReadMultiFieldsBatch {
                        origins: uncached_origins,
                        projected_keys: None,
                        resume: MultiBatchResume::Apply {
                            callee,
                            args: arg_slice.to_vec(),
                            tail,
                        },
                    });
                    return Some(Control::Idle(StepOutcome::YieldReadMultiFieldsBatch {
                        handles: uncached_handles,
                        keys: None,
                    }));
                }
                if let (Some(&handle), Some(&origin)) =
                    (uncached_handles.first(), uncached_origins.first())
                {
                    self.frames.push(Frame::AwaitReadFieldsBatch {
                        origin,
                        callee,
                        args: arg_slice.to_vec(),
                        tail,
                    });
                    return Some(Control::Idle(StepOutcome::YieldReadFieldsBatch {
                        handle,
                        keys: None,
                    }));
                }

                let mut replaced = false;
                let mut next_args = arg_slice.to_vec();
                for (idx, maybe_col) in col_elems.into_iter().enumerate() {
                    let Some((is_vec, elems)) = maybe_col else {
                        continue;
                    };
                    let mut col_changed = false;
                    let mut new_elems = elems.clone();
                    for (ei, &elem) in elems.iter().enumerate() {
                        if let Some((_, origin)) = self.is_plain_dict_host_object(elem)
                            && let Some(dict_id) = self.resolve_cached_plain_dict(elem, origin)
                        {
                            new_elems[ei] = dict_id;
                            col_changed = true;
                        }
                    }
                    if col_changed {
                        let col = next_args[idx];
                        let col_prov = self.arena.prov(col);
                        let flags = self.arena.slot(col).flags;
                        let rebuilt = if is_vec {
                            let v = self.arena.alloc_vector(&new_elems, flags);
                            if self.prov_armed && col_prov != arrival_core::EMPTY_PROVENANCE {
                                self.arena.merge_provenance(v, col_prov)
                            } else {
                                v
                            }
                        } else {
                            self.alloc_list_with_spine_prov(&new_elems, col_prov)
                        };
                        next_args[idx] = rebuilt;
                        replaced = true;
                    }
                }
                if replaced {
                    Some(Control::Apply {
                        callee,
                        args: ArgBuf::from_vec(next_args),
                        tail,
                        tail_env: None,
                    })
                } else {
                    None
                }
            }
        }
    }

    fn try_dispatch_trampoline_builtin(
        &mut self,
        name: SymbolId,
        args: &[ValueId],
        tail: bool,
    ) -> Option<Control> {
        let builtin = self.syms.classify_trampoline_builtin(name)?;
        let ctrl = match builtin {
            TrampolineBuiltin::Apply => {
                let callee = args[0];
                let mut flat = Vec::with_capacity(args.len());
                flat.extend_from_slice(&args[1..args.len() - 1]);
                let (tail_items, tail_end) = self.arena.split_list(args[args.len() - 1]);
                if !matches!(self.arena.slot(tail_end).payload, ValuePayload::Nil) {
                    return Some(Control::Raise(RaisedValue::Host(ArrivalError::type_error(
                        "proper list",
                        self.arena.kind(tail_end).as_str(),
                        "apply: final argument must be a proper list",
                    ))));
                }
                flat.extend(tail_items);
                Control::Apply {
                    callee,
                    args: ArgBuf::from_vec(flat),
                    tail,
                    tail_env: None,
                }
            }
            TrampolineBuiltin::Values => Control::ReturnValues(args.to_vec()),
            TrampolineBuiltin::Raise => Control::Raise(RaisedValue::Scheme(args[0])),
            TrampolineBuiltin::RaiseContinuable => self.step_raise_continuable(args[0]),
            TrampolineBuiltin::Error => {
                let msg = match self.arena.as_string(args[0]) {
                    Some(s) => s.to_owned(),
                    None => self.arena.format_datum(args[0]),
                };
                let err_kw = self.arena.alloc_keyword("error");
                let msg_kw = self.arena.alloc_keyword("message");
                let msg_val = self.arena.alloc_string(msg);
                let irritants_kw = self.arena.alloc_keyword("irritants");
                let irritants = self.arena.alloc_list(&args[1..]);
                let mut obj = self.arena.alloc_dict(
                    &[
                        (err_kw, self.arena.bool_val(true)),
                        (msg_kw, msg_val),
                        (irritants_kw, irritants),
                    ],
                    ValueFlags::NONE,
                );
                if self.prov_armed {
                    let mut combined = self.arena.prov(obj);
                    for &arg in args {
                        let p = self.arena.prov(arg);
                        combined = self.arena.prov.union(combined, p);
                    }
                    if combined != self.arena.prov(obj) {
                        obj = self.arena.with_provenance(obj, combined);
                    }
                }
                Control::Raise(RaisedValue::Scheme(obj))
            }
            TrampolineBuiltin::WithExceptionHandler => {
                let handler = args[0];
                let thunk = args[1];
                if !self.is_procedure(handler) {
                    return Some(Control::Raise(RaisedValue::Host(ArrivalError::type_error(
                        "procedure",
                        self.arena.kind(handler).as_str(),
                        format!(
                            "with-exception-handler: handler must be a procedure, got {}",
                            self.arena.kind(handler).as_str()
                        ),
                    ))));
                }
                if !self.is_procedure(thunk) {
                    return Some(Control::Raise(RaisedValue::Host(ArrivalError::type_error(
                        "procedure",
                        self.arena.kind(thunk).as_str(),
                        format!(
                            "with-exception-handler: thunk must be a procedure, got {}",
                            self.arena.kind(thunk).as_str()
                        ),
                    ))));
                }
                let prev = Arc::clone(&self.handlers);
                let mut next = (*prev).clone();
                next.push(handler);
                self.handlers = Arc::new(next);
                self.frames.push(Frame::RestoreHandlers {
                    prev_handlers: prev,
                    handler_for_continuable: false,
                });
                Control::Apply {
                    callee: thunk,
                    args: ArgBuf::empty(),
                    tail: false,
                    tail_env: None,
                }
            }
            TrampolineBuiltin::Map => {
                if matches!(self.arena.slot(args[0]).payload, ValuePayload::Vector { .. }) {
                    return Some(Control::Raise(RaisedValue::Host(ArrivalError::Door {
                        door_code: "E-CLOJURE-ANON-FN-VECTOR".to_string(),
                        message: "Not callable: a vector sits in operator/call-head position, and a vector is not a function — `#(...)` is an R7RS constant vector literal, not a Clojure anonymous function. Write `(lambda (x) ...)` or `(cut ...)`.".to_string(),
                        span: None,
                        hint: None,
                    })));
                }
                let (items, output_kind) = match self.arena.slot(args[1]).payload {
                    ValuePayload::OpaqueHandle(handle) | ValuePayload::HostArray(handle) => {
                        let origin = self.arena.origin(args[1]);
                        self.frames.push(Frame::AwaitCollectionElements {
                            origin,
                            name,
                            args: args.to_vec(),
                            replace_idx: 1,
                            as_vector: true,
                        });
                        return Some(Control::Idle(StepOutcome::YieldReadField {
                            handle,
                            key: "\0__elements__:map".to_owned(),
                        }));
                    }
                    ValuePayload::Vector { .. } => {
                        let elems = self.arena.as_vector(args[1]).unwrap_or(&[]).to_vec();
                        (elems, MapOutputKind::Vector)
                    }
                    ValuePayload::String(_) => {
                        if self.strict {
                            return Some(Control::Raise(RaisedValue::Host(ArrivalError::Door {
                                door_code: "E-PORTABILITY".to_string(),
                                message: "map on a string is a loose-mode extension — use `string-map` in strict R7RS mode".to_string(),
                                span: None,
                                hint: Some("use (string-map fn str)".to_string()),
                            })));
                        }
                        let s = self.arena.as_string(args[1]).unwrap_or("").to_owned();
                        let chars: Vec<ValueId> =
                            s.chars().map(|c| self.arena.alloc_char(c)).collect();
                        (chars, MapOutputKind::String)
                    }
                    _ => {
                        let (items, t) = self.arena.split_list(args[1]);
                        if !matches!(self.arena.slot(t).payload, ValuePayload::Nil) {
                            return Some(Control::Raise(RaisedValue::Host(
                                ArrivalError::type_error(
                                    "proper list",
                                    self.arena.kind(t).as_str(),
                                    "map: expected proper list",
                                ),
                            )));
                        }
                        (items, MapOutputKind::List)
                    }
                };
                let input_prov = if self.prov_armed {
                    self.arena.prov(args[1])
                } else {
                    arrival_core::EMPTY_PROVENANCE
                };
                if items.is_empty() {
                    let empty = match output_kind {
                        MapOutputKind::List => ValueArena::NIL_ID,
                        MapOutputKind::Vector => self.arena.alloc_vector(&[], ValueFlags::NONE),
                        MapOutputKind::String => self.arena.alloc_string(""),
                    };
                    let out = if self.prov_armed {
                        self.arena.merge_provenance(empty, input_prov)
                    } else {
                        empty
                    };
                    return Some(Control::Return(out));
                }
                let proc = args[0];
                if let Some(ctrl) =
                    self.try_prefetch_projected_fields(name, args, tail, proc, &items)
                {
                    return Some(ctrl);
                }
                let first = items[0];
                let cap = items.len();
                let fork_ord = self.next_fork_ord;
                self.next_fork_ord = self.next_fork_ord.wrapping_add(1);
                self.frames.push(Frame::MapStep {
                    proc,
                    inputs: items,
                    idx: 0,
                    acc: Vec::with_capacity(cap),
                    input_prov,
                    output_kind,
                    fork_ord,
                });
                Control::Apply {
                    callee: proc,
                    args: ArgBuf::from_1(first),
                    tail: false,
                    tail_env: None,
                }
            }
            TrampolineBuiltin::Filter => {
                if let ValuePayload::OpaqueHandle(handle) | ValuePayload::HostArray(handle) =
                    self.arena.slot(args[1]).payload
                {
                    let origin = self.arena.origin(args[1]);
                    self.frames.push(Frame::AwaitCollectionElements {
                        origin,
                        name,
                        args: args.to_vec(),
                        replace_idx: 1,
                        as_vector: true,
                    });
                    return Some(Control::Idle(StepOutcome::YieldReadField {
                        handle,
                        key: "\0__elements__:filter".to_owned(),
                    }));
                }
                let slot1 = self.arena.slot(args[1]);
                let (items, as_vector) = match slot1.payload {
                    ValuePayload::Vector { .. }
                        if !self.strict || (slot1.flags & ValueFlags::BORROWED_JS_ARRAY) != 0 =>
                    {
                        (self.arena.as_vector(args[1]).unwrap_or(&[]).to_vec(), true)
                    }
                    _ => {
                        let (items, t) = self.arena.split_list(args[1]);
                        if !matches!(self.arena.slot(t).payload, ValuePayload::Nil) {
                            return Some(Control::Raise(RaisedValue::Host(ArrivalError::type_error(
                                "proper list",
                                self.arena.kind(t).as_str(),
                                "filter: expected proper list",
                            ))));
                        }
                        (items, false)
                    }
                };
                let input_prov = if self.prov_armed {
                    self.arena.prov(args[1])
                } else {
                    arrival_core::EMPTY_PROVENANCE
                };
                if items.is_empty() {
                    let empty = if as_vector {
                        self.arena.alloc_vector(&[], ValueFlags::NONE)
                    } else {
                        ValueArena::NIL_ID
                    };
                    let out = if self.prov_armed {
                        self.arena.merge_provenance(empty, input_prov)
                    } else {
                        empty
                    };
                    return Some(Control::Return(out));
                }
                let proc = args[0];
                if let Some(ctrl) =
                    self.try_prefetch_projected_fields(name, args, tail, proc, &items)
                {
                    return Some(ctrl);
                }
                let first = items[0];
                let cap = items.len() / 2 + 1;
                self.frames.push(Frame::FilterStep {
                    proc,
                    inputs: items,
                    idx: 0,
                    acc: Vec::with_capacity(cap),
                    current_item: first,
                    input_prov,
                    pred_prov: arrival_core::EMPTY_PROVENANCE,
                    as_vector,
                });
                Control::Apply {
                    callee: proc,
                    args: ArgBuf::from_1(first),
                    tail: false,
                    tail_env: None,
                }
            }
            TrampolineBuiltin::Fold => {
                if let ValuePayload::OpaqueHandle(handle) | ValuePayload::HostArray(handle) =
                    self.arena.slot(args[2]).payload
                {
                    let origin = self.arena.origin(args[2]);
                    self.frames.push(Frame::AwaitCollectionElements {
                        origin,
                        name,
                        args: args.to_vec(),
                        replace_idx: 2,
                        as_vector: false,
                    });
                    return Some(Control::Idle(StepOutcome::YieldReadField {
                        handle,
                        key: "\0__elements__:fold".to_owned(),
                    }));
                }
                let slot2 = self.arena.slot(args[2]);
                let items = match slot2.payload {
                    ValuePayload::Vector { .. }
                        if !self.strict || (slot2.flags & ValueFlags::BORROWED_JS_ARRAY) != 0 =>
                    {
                        self.arena.as_vector(args[2]).unwrap_or(&[]).to_vec()
                    }
                    _ => {
                        let (items, t) = self.arena.split_list(args[2]);
                        if !matches!(self.arena.slot(t).payload, ValuePayload::Nil) {
                            return Some(Control::Raise(RaisedValue::Host(ArrivalError::type_error(
                                "proper list",
                                self.arena.kind(t).as_str(),
                                "fold: expected proper list",
                            ))));
                        }
                        items
                    }
                };
                let input_prov = if self.prov_armed {
                    self.arena.prov(args[2])
                } else {
                    arrival_core::EMPTY_PROVENANCE
                };
                if items.is_empty() {
                    let out = if self.prov_armed {
                        self.arena.merge_provenance(args[1], input_prov)
                    } else {
                        args[1]
                    };
                    return Some(Control::Return(out));
                }
                let first = items[0];
                let proc = args[0];
                let init = args[1];
                self.frames.push(Frame::FoldStep {
                    proc,
                    inputs: items,
                    idx: 0,
                    input_prov,
                });
                Control::Apply {
                    callee: proc,
                    args: ArgBuf::from_2(init, first),
                    tail: false,
                    tail_env: None,
                }
            }
            TrampolineBuiltin::ForEach => {
                for (i, &list_val) in args.iter().enumerate().skip(1) {
                    if let ValuePayload::OpaqueHandle(handle) | ValuePayload::HostArray(handle) =
                        self.arena.slot(list_val).payload
                    {
                        let origin = self.arena.origin(list_val);
                        self.frames.push(Frame::AwaitCollectionElements {
                            origin,
                            name,
                            args: args.to_vec(),
                            replace_idx: i,
                            as_vector: false,
                        });
                        return Some(Control::Idle(StepOutcome::YieldReadField {
                            handle,
                            key: "\0__elements__:for-each".to_owned(),
                        }));
                    }
                }
                let mut lists = Vec::with_capacity(args.len() - 1);
                let mut min_len = usize::MAX;
                for &list_val in &args[1..] {
                    let slot_lv = self.arena.slot(list_val);
                    let items = match slot_lv.payload {
                        ValuePayload::Vector { .. }
                            if !self.strict
                                || (slot_lv.flags & ValueFlags::BORROWED_JS_ARRAY) != 0 =>
                        {
                            self.arena.as_vector(list_val).unwrap_or(&[]).to_vec()
                        }
                        _ => {
                            let (items, t) = self.arena.split_list(list_val);
                            if !matches!(self.arena.slot(t).payload, ValuePayload::Nil) {
                                return Some(Control::Raise(RaisedValue::Host(ArrivalError::type_error(
                                    "proper list",
                                    self.arena.kind(t).as_str(),
                                    "for-each: expected proper list",
                                ))));
                            }
                            items
                        }
                    };
                    if items.len() < min_len {
                        min_len = items.len();
                    }
                    lists.push(items);
                }
                if lists.is_empty() || min_len == 0 {
                    return Some(Control::Return(self.arena.void()));
                }
                let proc = args[0];
                if lists.len() == 1
                    && let Some(ctrl) =
                        self.try_prefetch_projected_fields(name, args, tail, proc, &lists[0])
                {
                    return Some(ctrl);
                }
                let first_args: Vec<ValueId> = lists.iter().map(|l| l[0]).collect();
                self.frames.push(Frame::ForEachStep {
                    proc,
                    lists,
                    min_len,
                    idx: 0,
                });
                Control::Apply {
                    callee: proc,
                    args: ArgBuf::from_vec(first_args),
                    tail: false,
                    tail_env: None,
                }
            }
        };
        Some(ctrl)
    }

    fn combine_logical_ext(&mut self, op: &str, prev: Option<ValueId>, val: ValueId) -> ValueId {
        let Some(prev_id) = prev else {
            return val;
        };
        let (Some(le), Some(re)) = (
            self.arena.extension_of(prev_id).cloned(),
            self.arena.extension_of(val).cloned(),
        ) else {
            return val;
        };
        let Some(derived) = self.extensions.propagate_binary(op, &le, &re) else {
            return val;
        };
        let out = match self.arena.slot(val).payload {
            ValuePayload::Bool(b) => self.arena.alloc_bool_fresh(b),
            _ => return val,
        };
        let out = if self.prov_armed {
            let p = self
                .arena
                .prov
                .union(self.arena.prov(prev_id), self.arena.prov(val));
            if p != arrival_core::EMPTY_PROVENANCE {
                self.arena.with_provenance(out, p)
            } else {
                out
            }
        } else {
            out
        };
        self.arena.attach_extension(out, derived);
        out
    }

    fn step_raise_continuable(&mut self, obj: ValueId) -> Control {
        let Some((&handler, rest)) = self.handlers.split_last() else {
            return Control::Raise(RaisedValue::Scheme(obj));
        };
        let prev = Arc::clone(&self.handlers);
        self.handlers = Arc::new(rest.to_vec());
        self.frames.push(Frame::RestoreHandlers {
            prev_handlers: prev,
            handler_for_continuable: true,
        });
        Control::Apply {
            callee: handler,
            args: ArgBuf::from_1(obj),
            tail: false,
            tail_env: None,
        }
    }

    fn step_raise(&mut self, raised: RaisedValue) -> Control {
        let is_uncatchable = matches!(
            &raised,
            RaisedValue::Host(ArrivalError::BudgetExceeded { .. } | ArrivalError::Aborted { .. })
        ) || matches!(
            &raised,
            RaisedValue::Host(ArrivalError::Door { door_code, .. })
                if matches!(
                    door_code.as_str(),
                    "E-STACK-OVERFLOW"
                        | "E-HOST-CALL-BUDGET"
                        | "E-REPLAY-DIVERGENCE"
                        | "E-UNRECORDED-CROSSING"
                )
        );
        let has_outer_guard = !is_uncatchable
            && self.frames.iter().any(|f| matches!(f, Frame::Guard { .. }));
        while let Some(frame) = self.frames.pop() {
            match frame {
                Frame::Guard {
                    var,
                    clauses,
                    env,
                    saved_handlers,
                    tail,
                } => {
                    self.handlers = saved_handlers;
                    if is_uncatchable {
                        continue;
                    }
                    let scheme_val = match &raised {
                        RaisedValue::Scheme(v) => *v,
                        RaisedValue::Host(err) => self.host_error_to_scheme(err),
                    };
                    let clause_env = self.envs.alloc_frame(Some(env));
                    let var_name = self.arena.symbol_name(var).to_owned();
                    if let Err(err) = self.envs.bind_once(clause_env, var, scheme_val, &var_name) {
                        return Control::Raise(RaisedValue::Host(err));
                    }
                    return self.start_cond(
                        &clauses,
                        clause_env,
                        tail,
                        Some(raised),
                        arrival_core::EMPTY_PROVENANCE,
                    );
                }
                Frame::Try {
                    catch_var,
                    catch_body,
                    finally_body,
                    env,
                    saved_handlers,
                    tail,
                } => {
                    self.handlers = saved_handlers;
                    if has_outer_guard {
                        continue;
                    }
                    if !is_uncatchable
                        && let (Some(var), Some(cbody)) = (catch_var, catch_body)
                    {
                        let scheme_val = match &raised {
                            RaisedValue::Scheme(v) => *v,
                            RaisedValue::Host(err) => self.host_error_to_scheme(err),
                        };
                        let catch_env = self.envs.alloc_frame(Some(env));
                        let var_name = self.arena.symbol_name(var).to_owned();
                        if let Err(err) =
                            self.envs.bind_once(catch_env, var, scheme_val, &var_name)
                        {
                            return Control::Raise(RaisedValue::Host(err));
                        }
                        if let Some(fb) = finally_body {
                            self.frames.push(Frame::Finally {
                                body: fb,
                                env,
                                saved_handlers: Arc::clone(&self.handlers),
                            });
                            return self.eval_body(cbody, catch_env, false);
                        }
                        return self.eval_body(cbody, catch_env, tail);
                    }
                    if let Some(fb) = finally_body {
                        self.frames.push(Frame::FinishFinally {
                            pending: PendingFinally::Reraise(raised),
                        });
                        return self.eval_body(fb, env, false);
                    }
                }
                Frame::Finally {
                    body,
                    env,
                    saved_handlers,
                } => {
                    self.handlers = saved_handlers;
                    self.frames.push(Frame::FinishFinally {
                        pending: PendingFinally::Reraise(raised),
                    });
                    return self.eval_body(body, env, false);
                }
                Frame::RestoreHandlers {
                    prev_handlers,
                    handler_for_continuable: false,
                } => {
                    // Check if a fiber-local handler was pushed for this dynamic extent.
                    if !is_uncatchable
                        && let Some((&handler, rest)) = self.handlers.split_last()
                    {
                        let rest_vec = rest.to_vec();
                        let scheme_val = match &raised {
                            RaisedValue::Scheme(v) => *v,
                            RaisedValue::Host(err) => self.host_error_to_scheme(err),
                        };
                        self.handlers = Arc::new(rest_vec);
                        self.frames.push(Frame::RestoreHandlers {
                            prev_handlers,
                            handler_for_continuable: false,
                        });
                        self.frames.push(Frame::RaiseNonContinuableResult);
                        return Control::Apply {
                            callee: handler,
                            args: ArgBuf::from_1(scheme_val),
                            tail: false,
                            tail_env: None,
                        };
                    }
                    self.handlers = prev_handlers;
                }
                Frame::RestoreHandlers { prev_handlers, .. } => {
                    self.handlers = prev_handlers;
                }
                Frame::AwaitHostCall { region_id, .. } => {
                    let _ = self.regions.close_region(region_id);
                }
                _ => {}
            }
        }

        // Unhandled exception exits the trampoline cleanly.
        let err = match raised {
            RaisedValue::Host(e) => e,
            RaisedValue::Scheme(v) => {
                let repr = self.arena.format_datum(v);
                ArrivalError::SchemeRaise {
                    message: format!("unhandled exception: {repr}"),
                    value_repr: repr,
                    span: self.arena.span(v),
                    hint: Some("wrap the raising expression in (guard ...) or (try ... (catch e ...))".to_string()),
                }
            }
        };
        Control::Idle(StepOutcome::Err(err))
    }

    fn step_return(&mut self, val: ValueId, multi: Option<Vec<ValueId>>) -> Control {
        let Some(frame) = self.frames.pop() else {
            let values = multi.unwrap_or_else(|| vec![val]);
            return Control::Idle(StepOutcome::Done(values));
        };

        match frame {
            Frame::TopLevelForms {
                mut remaining,
                mut results,
                collect,
            } => {
                self.turn_ran_expr = true;
                let was_multi = multi.is_some();
                let vals = multi.unwrap_or_else(|| vec![val]);
                if collect {
                    // Match TS exec() contract: one slot per top-level form.
                    results.push(vals.first().copied().unwrap_or_else(|| self.arena.void()));
                }
                if remaining.is_empty() {
                    if !self.frames.is_empty() {
                        return if was_multi {
                            Control::ReturnValues(vals)
                        } else {
                            Control::Return(val)
                        };
                    }
                    return Control::Idle(StepOutcome::Done(if collect { results } else { vals }));
                }
                let next = remaining.pop().unwrap();
                self.set_current_root_form(next);
                if !remaining.is_empty() || collect {
                    self.frames.push(Frame::TopLevelForms {
                        remaining,
                        results,
                        collect,
                    });
                }
                Control::Eval {
                    expr: next,
                    env: self.turn_frame,
                    tail: true,
                }
            }
            Frame::Sequence {
                mut remaining,
                env,
                tail,
            } => {
                let next = remaining.pop().unwrap();
                let is_last = remaining.is_empty();
                if !is_last {
                    self.frames.push(Frame::Sequence {
                        remaining,
                        env,
                        tail,
                    });
                }
                Control::Eval {
                    expr: next,
                    env,
                    tail: is_last && tail,
                }
            }
            Frame::AttachProv(prov) => {
                if !self.prov_armed || prov == arrival_core::EMPTY_PROVENANCE {
                    return match multi {
                        Some(vals) => Control::ReturnValues(vals),
                        None => Control::Return(val),
                    };
                }
                if let Some(vals) = multi {
                    let stamped: Vec<ValueId> = vals
                        .into_iter()
                        .map(|v| self.arena.merge_provenance(v, prov))
                        .collect();
                    Control::ReturnValues(stamped)
                } else {
                    Control::Return(self.arena.merge_provenance(val, prov))
                }
            }
            Frame::If {
                consequent,
                alternate,
                env,
                tail,
            } => {
                let cond_prov = if self.prov_armed {
                    self.arena.prov(val)
                } else {
                    arrival_core::EMPTY_PROVENANCE
                };
                self.push_attach_prov(cond_prov);
                if self.is_truthy(val) {
                    Control::Eval {
                        expr: consequent,
                        env,
                        tail,
                    }
                } else if let Some(alt) = alternate {
                    Control::Eval {
                        expr: alt,
                        env,
                        tail,
                    }
                } else {
                    Control::Return(self.arena.void())
                }
            }
            Frame::DefineValue {
                name,
                env,
                split_for_shadow,
                is_top_level,
                is_reserved,
            } => {
                let name_str = self.arena.symbol_name(name).to_owned();
                let target_env = if split_for_shadow {
                    let next = self.envs.split_for_shadow(env);
                    self.turn_frame = next;
                    self.envs.mark_escaped_chain(next);
                    next
                } else {
                    env
                };
                let bind_res = if is_reserved {
                    self.envs.init_reserved(target_env, name, val, &name_str)
                } else {
                    self.envs.bind_once(target_env, name, val, &name_str)
                };
                if let Err(err) = bind_res {
                    return Control::Raise(RaisedValue::Host(err));
                }
                if self.envs.has_in_ancestor(target_env, name) {
                    self.clear_bytecode_cache();
                }
                if is_top_level {
                    self.turn_defines.insert(name);
                }
                Control::Return(self.arena.void())
            }
            Frame::EvalCallHead {
                arg_list,
                env,
                tail,
                call_site,
            } => {
                let ValuePayload::Pair {
                    car: first_arg,
                    cdr: rest_list,
                } = self.arena.slot(arg_list).payload
                else {
                    if call_site.is_some() {
                        self.last_call_site = call_site;
                    }
                    return Control::Apply {
                        callee: val,
                        args: ArgBuf::empty(),
                        tail,
                        tail_env: if tail { Some(env) } else { None },
                    };
                };
                let fork_ord = if self.track_meta() && call_site.is_some() {
                    let mut compound = 0usize;
                    let mut cur = arg_list;
                    while let ValuePayload::Pair { car, cdr } = self.arena.slot(cur).payload {
                        if self.is_compound_expr(car) {
                            compound += 1;
                            if compound >= 2 {
                                break;
                            }
                        }
                        cur = cdr;
                    }
                    if compound >= 2 {
                        let ord = self.next_fork_ord;
                        self.next_fork_ord = self.next_fork_ord.wrapping_add(1);
                        Some(ord)
                    } else {
                        None
                    }
                } else {
                    None
                };
                self.frames.push(Frame::EvalCallArgs {
                    callee: val,
                    evaluated: ArgBuf::empty(),
                    remaining_list: rest_list,
                    env,
                    tail,
                    call_site,
                    fork_ord,
                });
                Control::Eval {
                    expr: first_arg,
                    env,
                    tail: false,
                }
            }
            Frame::EvalCallArgs {
                callee,
                mut evaluated,
                remaining_list,
                env,
                tail,
                call_site,
                fork_ord,
            } => {
                evaluated.push(val);
                let ValuePayload::Pair {
                    car: next,
                    cdr: next_rest,
                } = self.arena.slot(remaining_list).payload
                else {
                    if call_site.is_some() {
                        self.last_call_site = call_site;
                    }
                    return Control::Apply {
                        callee,
                        args: evaluated,
                        tail,
                        tail_env: if tail { Some(env) } else { None },
                    };
                };
                self.frames.push(Frame::EvalCallArgs {
                    callee,
                    evaluated,
                    remaining_list: next_rest,
                    env,
                    tail,
                    call_site,
                    fork_ord,
                });
                Control::Eval {
                    expr: next,
                    env,
                    tail: false,
                }
            }
            Frame::EvalVector {
                mut evaluated,
                mut remaining,
                env,
            } => {
                evaluated.push(val);
                if remaining.is_empty() {
                    return Control::Return(self.arena.alloc_vector(&evaluated, ValueFlags::NONE));
                }
                let next = remaining.pop().unwrap();
                self.frames.push(Frame::EvalVector {
                    evaluated,
                    remaining,
                    env,
                });
                Control::Eval {
                    expr: next,
                    env,
                    tail: false,
                }
            }
            Frame::EvalDict {
                mut evaluated,
                pending_key,
                mut remaining,
                env,
            } => match pending_key {
                None => {
                    let val_expr = remaining.last().unwrap().1;
                    self.frames.push(Frame::EvalDict {
                        evaluated,
                        pending_key: Some(val),
                        remaining,
                        env,
                    });
                    Control::Eval {
                        expr: val_expr,
                        env,
                        tail: false,
                    }
                }
                Some(key_val) => {
                    if let Some(slot) = evaluated
                        .iter_mut()
                        .find(|(ek, _)| self.arena.equal(*ek, key_val))
                    {
                        *slot = (key_val, val);
                    } else {
                        evaluated.push((key_val, val));
                    }
                    remaining.pop();
                    if remaining.is_empty() {
                        return Control::Return(
                            self.arena.alloc_dict(&evaluated, ValueFlags::NONE),
                        );
                    }
                    let next_key = remaining.last().unwrap().0;
                    self.frames.push(Frame::EvalDict {
                        evaluated,
                        pending_key: None,
                        remaining,
                        env,
                    });
                    Control::Eval {
                        expr: next_key,
                        env,
                        tail: false,
                    }
                }
            },
            Frame::LetInit {
                names,
                mut evaluated,
                mut remaining_exprs,
                body,
                mut eval_env,
                body_parent,
                named,
                is_star,
                tail,
            } => {
                let idx = evaluated.len();
                evaluated.push(val);
                if is_star {
                    let ns = self.arena.symbol_name(names[idx]).to_owned();
                    let next_env = self.envs.alloc_frame(Some(eval_env));
                    if let Err(err) = self.envs.bind_once(next_env, names[idx], val, &ns) {
                        return Control::Raise(RaisedValue::Host(err));
                    }
                    eval_env = next_env;
                }
                if !remaining_exprs.is_empty() {
                    let next_expr = remaining_exprs.pop().unwrap();
                    self.frames.push(Frame::LetInit {
                        names,
                        evaluated,
                        remaining_exprs,
                        body,
                        eval_env,
                        body_parent,
                        named,
                        is_star,
                        tail,
                    });
                    return Control::Eval {
                        expr: next_expr,
                        env: eval_env,
                        tail: false,
                    };
                }
                if is_star {
                    return self.eval_body(body, eval_env, tail);
                }
                let child = self.envs.alloc_frame(Some(body_parent));
                if let Some(loop_name) = named {
                    self.envs.mark_escaped_chain(child);
                    let lam = self.arena.alloc_lambda(LambdaValue {
                        name: Some(loop_name),
                        params: names,
                        rest_param: None,
                        body,
                        env_id: child.0,
                    });
                    let ns = self.arena.symbol_name(loop_name).to_owned();
                    if let Err(err) = self.envs.bind_once(child, loop_name, lam, &ns) {
                        return Control::Raise(RaisedValue::Host(err));
                    }
                    return Control::Apply {
                        callee: lam,
                        args: ArgBuf::from_vec(evaluated),
                        tail,
                        tail_env: None,
                    };
                }
                for (name, v) in names.into_iter().zip(evaluated) {
                    let ns = self.arena.symbol_name(name).to_owned();
                    if let Err(err) = self.envs.bind_once(child, name, v, &ns) {
                        return Control::Raise(RaisedValue::Host(err));
                    }
                }
                self.eval_body(body, child, tail)
            }
            Frame::LetrecInit {
                names,
                mut remaining_exprs,
                idx,
                body,
                env,
                tail,
            } => {
                let ns = self.arena.symbol_name(names[idx]).to_owned();
                if let Err(err) = self.envs.init_reserved(env, names[idx], val, &ns) {
                    return Control::Raise(RaisedValue::Host(err));
                }
                if !remaining_exprs.is_empty() {
                    let next_expr = remaining_exprs.pop().unwrap();
                    self.frames.push(Frame::LetrecInit {
                        names,
                        remaining_exprs,
                        idx: idx + 1,
                        body,
                        env,
                        tail,
                    });
                    return Control::Eval {
                        expr: next_expr,
                        env,
                        tail: false,
                    };
                }
                self.eval_body(body, env, tail)
            }
            Frame::CondTest {
                rest_clauses,
                current_clause,
                env,
                tail,
                fallback_reraise,
                prior_prov,
            } => {
                let test_prov = if self.prov_armed {
                    self.arena.prov.union(prior_prov, self.arena.prov(val))
                } else {
                    arrival_core::EMPTY_PROVENANCE
                };
                if self.is_truthy(val) {
                    self.push_attach_prov(test_prov);
                    if current_clause.len() == 1 {
                        return Control::Return(val);
                    }
                    let arrow_shadowed =
                        self.envs.lookup_cell(env, self.syms.arrow) != LookupResult::Missing
                            && self.chain.door_for(self.syms.arrow).is_none();
                    if !arrow_shadowed
                        && current_clause.len() >= 2
                        && self.arena.as_symbol(current_clause[1]) == Some(self.syms.arrow)
                    {
                        if current_clause.len() != 3 {
                            return self.syntax_err(
                                "cond => clause must have the form (test => recipient)",
                            );
                        }
                        self.frames.push(Frame::CondArrow {
                            tested_val: val,
                            tail,
                        });
                        return Control::Eval {
                            expr: current_clause[2],
                            env,
                            tail: false,
                        };
                    }
                    return self.eval_body(current_clause[1..].to_vec(), env, tail);
                }
                self.start_cond(&rest_clauses, env, tail, fallback_reraise, test_prov)
            }
            Frame::CondArrow { tested_val, tail } => Control::Apply {
                callee: val,
                args: ArgBuf::from_1(tested_val),
                tail,
                tail_env: None,
            },
            Frame::CaseKey { clauses, env, tail } => {
                let key_prov = if self.prov_armed {
                    self.arena.prov(val)
                } else {
                    arrival_core::EMPTY_PROVENANCE
                };
                let else_shadowed =
                    self.envs.lookup_cell(env, self.syms.s_else) != LookupResult::Missing
                        && self.chain.door_for(self.syms.s_else).is_none();
                let arrow_shadowed =
                    self.envs.lookup_cell(env, self.syms.arrow) != LookupResult::Missing
                        && self.chain.door_for(self.syms.arrow).is_none();
                for clause in clauses {
                    let (c_items, c_tail) = self.arena.split_list(clause);
                    if !matches!(self.arena.slot(c_tail).payload, ValuePayload::Nil)
                        || c_items.is_empty()
                    {
                        return self.syntax_err("case clause must be a non-empty proper list");
                    }
                    if self.strict && self.arena.as_keyword(c_items[0]) == Some(self.syms.s_else) {
                        return Control::Raise(RaisedValue::Host(ArrivalError::Door {
                            door_code: "E-PORTABILITY".to_string(),
                            message: "case: `:else` keyword is a loose-mode Clojure extension — use bare `else` in strict R7RS mode".to_string(),
                            span: None,
                            hint: Some("replace `:else` with `else`".to_string()),
                        }));
                    }
                    let is_else = (!else_shadowed
                        && self.arena.as_symbol(c_items[0]) == Some(self.syms.s_else))
                        || (!self.strict
                            && self.arena.as_keyword(c_items[0]) == Some(self.syms.s_else));
                    let matched = if is_else {
                        true
                    } else {
                        if self.arena.as_pair(c_items[0]).is_none()
                            && !matches!(self.arena.slot(c_items[0]).payload, ValuePayload::Nil)
                        {
                            return self.syntax_err("case: expected list of datums");
                        }
                        let (datums, _) = self.arena.split_list(c_items[0]);
                        let mut hit = false;
                        for &d in &datums {
                            match self.arena.slot(d).payload {
                                ValuePayload::Dict { .. } => {
                                    return self.syntax_err(
                                        "`case` compares with eqv?, which never matches a dict literal — \
                                         use `(cond ((equal? x …) …))` or destructure with `:key`",
                                    );
                                }
                                ValuePayload::String(_)
                                | ValuePayload::Pair { .. }
                                | ValuePayload::Vector { .. }
                                | ValuePayload::Bytevector { .. } => {
                                    return self.syntax_err(
                                        "`case` compares with eqv?, which never matches a string/list literal — \
                                         use `(cond ((string=? s \"foo\") …))` or `(member s '(…))`",
                                    );
                                }
                                _ => {}
                            }
                            if self.arena.eqv(val, d) {
                                hit = true;
                                break;
                            }
                        }
                        hit
                    };
                    if matched {
                        self.push_attach_prov(key_prov);
                        if c_items.len() == 3
                            && !arrow_shadowed
                            && self.arena.as_symbol(c_items[1]) == Some(self.syms.arrow)
                        {
                            self.frames.push(Frame::CaseArrow { key_val: val, tail });
                            return Control::Eval {
                                expr: c_items[2],
                                env,
                                tail: false,
                            };
                        }
                        return self.eval_body(c_items[1..].to_vec(), env, tail);
                    }
                }
                self.push_attach_prov(key_prov);
                Control::Return(self.arena.void())
            }
            Frame::CaseArrow { key_val, tail } => Control::Apply {
                callee: val,
                args: ArgBuf::from_1(key_val),
                tail,
                tail_env: None,
            },
            Frame::And {
                mut remaining,
                env,
                tail,
                prev_ext,
            } => {
                let effective = self.combine_logical_ext("and", prev_ext, val);
                if !self.is_truthy(effective) || remaining.is_empty() {
                    return Control::Return(effective);
                }
                let next = remaining.pop().unwrap();
                let next_prev = if self.arena.extension_of(effective).is_some() {
                    Some(effective)
                } else {
                    None
                };
                if remaining.is_empty() && next_prev.is_none() {
                    return Control::Eval {
                        expr: next,
                        env,
                        tail,
                    };
                }
                self.frames.push(Frame::And {
                    remaining,
                    env,
                    tail,
                    prev_ext: next_prev,
                });
                Control::Eval {
                    expr: next,
                    env,
                    tail: false,
                }
            }
            Frame::Or {
                mut remaining,
                env,
                tail,
                prev_ext,
            } => {
                let effective = self.combine_logical_ext("or", prev_ext, val);
                if self.is_truthy(effective) || remaining.is_empty() {
                    return Control::Return(effective);
                }
                let next = remaining.pop().unwrap();
                let next_prev = if self.arena.extension_of(effective).is_some() {
                    Some(effective)
                } else {
                    None
                };
                if remaining.is_empty() && next_prev.is_none() {
                    return Control::Eval {
                        expr: next,
                        env,
                        tail,
                    };
                }
                self.frames.push(Frame::Or {
                    remaining,
                    env,
                    tail,
                    prev_ext: next_prev,
                });
                Control::Eval {
                    expr: next,
                    env,
                    tail: false,
                }
            }
            Frame::DoInit {
                vars,
                idx,
                mut init_vals,
                test_expr,
                result_exprs,
                commands,
                outer_env,
                tail,
            } => {
                init_vals.push(val);
                if idx + 1 < vars.len() {
                    let next_init = vars[idx + 1].init;
                    self.frames.push(Frame::DoInit {
                        vars,
                        idx: idx + 1,
                        init_vals,
                        test_expr,
                        result_exprs,
                        commands,
                        outer_env,
                        tail,
                    });
                    return Control::Eval {
                        expr: next_init,
                        env: outer_env,
                        tail: false,
                    };
                }
                let loop_env = self.envs.alloc_frame(Some(outer_env));
                for (var, v) in vars.iter().zip(init_vals) {
                    let ns = self.arena.symbol_name(var.name).to_owned();
                    if let Err(err) = self.envs.bind_once(loop_env, var.name, v, &ns) {
                        return Control::Raise(RaisedValue::Host(err));
                    }
                }
                self.frames.push(Frame::DoTest {
                    vars,
                    test_expr,
                    result_exprs,
                    commands,
                    env: loop_env,
                    tail,
                });
                Control::Eval {
                    expr: test_expr,
                    env: loop_env,
                    tail: false,
                }
            }
            Frame::DoTest {
                vars,
                test_expr,
                result_exprs,
                commands,
                env,
                tail,
            } => {
                if self.is_truthy(val) {
                    if result_exprs.is_empty() {
                        return Control::Return(self.arena.void());
                    }
                    return self.eval_body(result_exprs, env, tail);
                }
                if !commands.is_empty() {
                    let first_cmd = commands[0];
                    self.frames.push(Frame::DoCommands {
                        vars,
                        test_expr,
                        result_exprs,
                        commands,
                        cmd_idx: 0,
                        env,
                        tail,
                    });
                    return Control::Eval {
                        expr: first_cmd,
                        env,
                        tail: false,
                    };
                }
                self.start_do_step(vars, test_expr, result_exprs, commands, env, tail)
            }
            Frame::DoCommands {
                vars,
                test_expr,
                result_exprs,
                commands,
                cmd_idx,
                env,
                tail,
            } => {
                if cmd_idx + 1 < commands.len() {
                    let next_cmd = commands[cmd_idx + 1];
                    self.frames.push(Frame::DoCommands {
                        vars,
                        test_expr,
                        result_exprs,
                        commands,
                        cmd_idx: cmd_idx + 1,
                        env,
                        tail,
                    });
                    return Control::Eval {
                        expr: next_cmd,
                        env,
                        tail: false,
                    };
                }
                self.start_do_step(vars, test_expr, result_exprs, commands, env, tail)
            }
            Frame::DoStep {
                vars,
                idx,
                mut next_vals,
                test_expr,
                result_exprs,
                commands,
                env,
                tail,
            } => {
                next_vals.push(val);
                if idx + 1 < vars.len() {
                    let step_expr = vars[idx + 1]
                        .step
                        .unwrap_or_else(|| self.arena.alloc_symbol_id(vars[idx + 1].name));
                    self.frames.push(Frame::DoStep {
                        vars,
                        idx: idx + 1,
                        next_vals,
                        test_expr,
                        result_exprs,
                        commands,
                        env,
                        tail,
                    });
                    return Control::Eval {
                        expr: step_expr,
                        env,
                        tail: false,
                    };
                }
                // Reuse `env` in place when no closure captured it; otherwise allocate a fresh
                // sibling frame anchored at outer parent so captured closures stay immutable (Ruling 1a).
                let parent = self.envs.frame(env).parent();
                let next_env = if !self.envs.is_escaped(env) {
                    self.envs.reset_frame_in_place(env, parent);
                    env
                } else {
                    self.envs.alloc_frame(parent)
                };
                for (var, v) in vars.iter().zip(next_vals) {
                    let ns = self.arena.symbol_name(var.name).to_owned();
                    if let Err(err) = self.envs.bind_once(next_env, var.name, v, &ns) {
                        return Control::Raise(RaisedValue::Host(err));
                    }
                }
                self.frames.push(Frame::DoTest {
                    vars,
                    test_expr,
                    result_exprs,
                    commands,
                    env: next_env,
                    tail,
                });
                Control::Eval {
                    expr: test_expr,
                    env: next_env,
                    tail: false,
                }
            }
            Frame::WhileTest { test, body, env } => {
                if !self.is_truthy(val) {
                    return Control::Return(self.arena.void());
                }
                if body.is_empty() {
                    self.frames.push(Frame::WhileTest { test, body, env });
                    return Control::Eval {
                        expr: test,
                        env,
                        tail: false,
                    };
                }
                let first = body[0];
                self.frames.push(Frame::WhileBody {
                    test,
                    body,
                    idx: 0,
                    env,
                });
                Control::Eval {
                    expr: first,
                    env,
                    tail: false,
                }
            }
            Frame::WhileBody {
                test,
                body,
                idx,
                env,
            } => {
                if idx + 1 < body.len() {
                    let next = body[idx + 1];
                    self.frames.push(Frame::WhileBody {
                        test,
                        body,
                        idx: idx + 1,
                        env,
                    });
                    return Control::Eval {
                        expr: next,
                        env,
                        tail: false,
                    };
                }
                self.frames.push(Frame::WhileTest { test, body, env });
                Control::Eval {
                    expr: test,
                    env,
                    tail: false,
                }
            }
            Frame::Quasiquote {
                tasks,
                mut values,
                env,
            } => {
                values.push(val);
                self.frames.push(Frame::Quasiquote { tasks, values, env });
                self.step_quasiquote()
            }
            Frame::Guard { saved_handlers, .. } => {
                self.handlers = saved_handlers;
                match multi {
                    Some(vs) => Control::ReturnValues(vs),
                    None => Control::Return(val),
                }
            }
            Frame::Try {
                finally_body,
                env,
                saved_handlers,
                ..
            } => {
                self.handlers = saved_handlers;
                if let Some(fb) = finally_body {
                    let pending = match multi {
                        Some(vs) => PendingFinally::ReturnValues(vs),
                        None => PendingFinally::Return(val),
                    };
                    self.frames.push(Frame::FinishFinally { pending });
                    return self.eval_body(fb, env, false);
                }
                match multi {
                    Some(vs) => Control::ReturnValues(vs),
                    None => Control::Return(val),
                }
            }
            Frame::Finally {
                body,
                env,
                saved_handlers,
            } => {
                self.handlers = saved_handlers;
                let pending = match multi {
                    Some(vs) => PendingFinally::ReturnValues(vs),
                    None => PendingFinally::Return(val),
                };
                self.frames.push(Frame::FinishFinally { pending });
                self.eval_body(body, env, false)
            }
            Frame::FinishFinally { pending } => match pending {
                PendingFinally::Return(v) => Control::Return(v),
                PendingFinally::ReturnValues(vs) => Control::ReturnValues(vs),
                PendingFinally::Reraise(r) => Control::Raise(r),
            },
            Frame::RestoreHandlers { prev_handlers, .. } => {
                self.handlers = prev_handlers;
                match multi {
                    Some(vs) => Control::ReturnValues(vs),
                    None => Control::Return(val),
                }
            }
            Frame::RaiseNonContinuableResult => Control::Raise(RaisedValue::Host(
                ArrivalError::door_with_code(
                    "E-NON-CONTINUABLE",
                    "exception handler returned from non-continuable raise",
                ),
            )),
            Frame::AwaitHostCall { .. }
            | Frame::AwaitReadField { .. }
            | Frame::AwaitReadFieldsBatch { .. }
            | Frame::AwaitReadMultiFieldsBatch { .. }
            | Frame::AwaitCollectionElements { .. }
            | Frame::AwaitParallelMap { .. } => {
                Control::Raise(RaisedValue::Host(ArrivalError::door_with_code(
                    "E-INTERNAL-YIELD",
                    "unexpected return into host-await frame",
                )))
            }
            Frame::MapStep {
                proc,
                inputs,
                idx,
                mut acc,
                input_prov,
                output_kind,
                fork_ord,
            } => {
                acc.push(val);
                if idx + 1 < inputs.len() {
                    let next = inputs[idx + 1];
                    self.frames.push(Frame::MapStep {
                        proc,
                        inputs,
                        idx: idx + 1,
                        acc,
                        input_prov,
                        output_kind,
                        fork_ord,
                    });
                    return Control::Apply {
                        callee: proc,
                        args: ArgBuf::from_1(next),
                        tail: false,
                        tail_env: None,
                    };
                }
                self.finalize_map_result(output_kind, acc, input_prov)
            }
            Frame::FilterStep {
                proc,
                inputs,
                idx,
                mut acc,
                current_item,
                input_prov,
                mut pred_prov,
                as_vector,
            } => {
                if self.prov_armed {
                    let vp = self.arena.prov(val);
                    pred_prov = self.arena.prov.union(pred_prov, vp);
                }
                if self.is_truthy(val) {
                    acc.push(current_item);
                }
                if idx + 1 < inputs.len() {
                    let next = inputs[idx + 1];
                    self.frames.push(Frame::FilterStep {
                        proc,
                        inputs,
                        idx: idx + 1,
                        acc,
                        current_item: next,
                        input_prov,
                        pred_prov,
                        as_vector,
                    });
                    return Control::Apply {
                        callee: proc,
                        args: ArgBuf::from_1(next),
                        tail: false,
                        tail_env: None,
                    };
                }
                let spine_prov = if self.prov_armed {
                    self.arena.prov.union(input_prov, pred_prov)
                } else {
                    arrival_core::EMPTY_PROVENANCE
                };
                let out = if as_vector {
                    let seq = self.arena.alloc_vector(&acc, ValueFlags::NONE);
                    if self.prov_armed && spine_prov != arrival_core::EMPTY_PROVENANCE {
                        self.arena.merge_provenance(seq, spine_prov)
                    } else {
                        seq
                    }
                } else {
                    self.alloc_list_with_spine_prov(&acc, spine_prov)
                };
                Control::Return(out)
            }
            Frame::FoldStep {
                proc,
                inputs,
                idx,
                input_prov,
            } => {
                if idx + 1 < inputs.len() {
                    let next = inputs[idx + 1];
                    self.frames.push(Frame::FoldStep {
                        proc,
                        inputs,
                        idx: idx + 1,
                        input_prov,
                    });
                    return Control::Apply {
                        callee: proc,
                        args: ArgBuf::from_2(val, next),
                        tail: false,
                        tail_env: None,
                    };
                }
                let out = if self.prov_armed && input_prov != arrival_core::EMPTY_PROVENANCE {
                    self.arena.merge_provenance(val, input_prov)
                } else {
                    val
                };
                Control::Return(out)
            }
            Frame::ForEachStep {
                proc,
                lists,
                min_len,
                idx,
            } => {
                if idx + 1 < min_len {
                    let next_idx = idx + 1;
                    let next_args: Vec<ValueId> = lists.iter().map(|l| l[next_idx]).collect();
                    self.frames.push(Frame::ForEachStep {
                        proc,
                        lists,
                        min_len,
                        idx: next_idx,
                    });
                    return Control::Apply {
                        callee: proc,
                        args: ArgBuf::from_vec(next_args),
                        tail: false,
                        tail_env: None,
                    };
                }
                Control::Return(self.arena.void())
            }
            Frame::ResumeBytecode(mut vm_state) => {
                if vm_state.push_return_value {
                    vm_state.vm_stack.push(val);
                    vm_state.push_return_value = false;
                }
                Control::RunBytecode(vm_state)
            }
        }
    }

    fn start_do_step(
        &mut self,
        vars: Vec<DoVar>,
        test_expr: ValueId,
        result_exprs: Vec<ValueId>,
        commands: Vec<ValueId>,
        env: FrameId,
        tail: bool,
    ) -> Control {
        if vars.is_empty() {
            self.frames.push(Frame::DoTest {
                vars,
                test_expr,
                result_exprs,
                commands,
                env,
                tail,
            });
            return Control::Eval {
                expr: test_expr,
                env,
                tail: false,
            };
        }
        let first_step = vars[0]
            .step
            .unwrap_or_else(|| self.arena.alloc_symbol_id(vars[0].name));
        self.frames.push(Frame::DoStep {
            vars,
            idx: 0,
            next_vals: Vec::new(),
            test_expr,
            result_exprs,
            commands,
            env,
            tail,
        });
        Control::Eval {
            expr: first_step,
            env,
            tail: false,
        }
    }
}

fn is_unquote_splicing_in(arena: &ValueArena, splice_sym: SymbolId, node: ValueId) -> bool {
    let Some((head, _)) = arena.as_pair(node) else {
        return false;
    };
    if arena.as_symbol(head) != Some(splice_sym) {
        return false;
    }
    let (items, tail) = arena.split_list(node);
    matches!(arena.slot(tail).payload, ValuePayload::Nil) && items.len() == 2
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CapabilityNode, HostCapabilitySpec, HostFnSpec, core_capability};
    use arrival_core::{expand_program, read_program};

    fn make_eval() -> (Evaluator, LexicalScope) {
        let mut arena = ValueArena::new();
        let core = CapabilityNode::rust(core_capability());
        let vocab = Vocabulary::assemble(&[core], &mut arena, Arc::new(ExtensionRegistry::new()))
            .expect("assemble core vocab");
        Evaluator::from_vocabulary(&vocab, arena, false)
    }

    fn eval_src(eval: &mut Evaluator, scope: &mut LexicalScope, src: &str) -> ValueId {
        let raw = read_program(src, eval.arena_mut()).expect("read");
        let expanded = expand_program(&raw, eval.arena_mut()).expect("expand");
        eval.start_turn(scope, &expanded.forms);
        match eval.step_until_yield(None) {
            StepOutcome::Done(vals) => {
                eval.finish_turn(scope);
                vals.last().copied().unwrap_or_else(|| eval.arena().void())
            }
            other => panic!("expected Done for `{src}`, got {other:?}"),
        }
    }

    #[test]
    fn tail_recursive_50k_loop_and_do_loop_use_o1_env_frames() {
        let (mut eval, mut scope) = make_eval();

        // (a1) 50,000-iteration tail-recursive loop with nested `let` per iteration.
        let frames_before = eval.envs().frame_count();
        let res = eval_src(
            &mut eval,
            &mut scope,
            r#"
            (define (sum-tail n acc)
              (if (= n 0)
                  acc
                  (let ((next-acc (+ acc n)))
                    (sum-tail (- n 1) next-acc))))
            (sum-tail 50000 0)
            "#,
        );
        let frames_used_tail = eval.envs().frame_count() - frames_before;
        assert_eq!(eval.arena().format_datum(res), "1250025000");
        assert!(
            frames_used_tail < 20,
            "expected O(1) EnvFrames for 50k tail loop, allocated {frames_used_tail}"
        );

        // (a2) 50,000-iteration `do` loop reuses its iteration frame in place.
        let frames_before_do = eval.envs().frame_count();
        let res_do = eval_src(
            &mut eval,
            &mut scope,
            r#"
            (do ((i 50000 (- i 1))
                 (acc 0 (+ acc i)))
                ((= i 0) acc))
            "#,
        );
        let frames_used_do = eval.envs().frame_count() - frames_before_do;
        assert_eq!(eval.arena().format_datum(res_do), "1250025000");
        assert!(
            frames_used_do < 20,
            "expected O(1) EnvFrames for 50k do loop, allocated {frames_used_do}"
        );

        // (a3) Tight loop staying within small-int pool (-1024..=4096) allocates zero ValueSlots during execution.
        let _ = eval_src(
            &mut eval,
            &mut scope,
            r#"
            (define (spin n acc)
              (if (= n 0)
                  acc
                  (spin (- n 1) (modulo (+ acc 1) 4000))))
            "#,
        );
        let raw = read_program("(spin 4000 0)", eval.arena_mut()).expect("read");
        let expanded = expand_program(&raw, eval.arena_mut()).expect("expand");
        let slots_before_exec = eval.arena().slot_count();
        eval.start_turn(&scope, &expanded.forms);
        let StepOutcome::Done(vals) = eval.step_until_yield(None) else {
            panic!("expected Done");
        };
        let slots_used_exec = eval.arena().slot_count() - slots_before_exec;
        eval.finish_turn(&mut scope);
        assert_eq!(eval.arena().format_datum(*vals.last().unwrap()), "0");
        assert_eq!(
            slots_used_exec, 0,
            "expected 0 ValueSlot allocations for small-int loop, got {slots_used_exec}"
        );
    }

    #[test]
    fn nested_closure_in_let_inside_tail_recursive_loop_preserved_via_mark_escaped_chain() {
        let (mut eval, mut scope) = make_eval();

        // Each iteration creates a closure inside a `let` inside tail-recursive `run`,
        // capturing both `x` (in F_let) and `n` (in F_run). `mark_escaped_chain` must
        // mark both F_let and F_run escaped so looping does not corrupt prior closures.
        let res = eval_src(
            &mut eval,
            &mut scope,
            r#"
            (define (run n acc)
              (if (= n 0)
                  acc
                  (let ((x (+ n 100)))
                    (let ((f (lambda () (+ x n))))
                      (run (- n 1) (cons f acc))))))
            (map (lambda (f) (f)) (run 64 '()))
            "#,
        );
        let expected: Vec<String> = (1..=64).map(|k| (2 * k + 100).to_string()).collect();
        assert_eq!(
            eval.arena().format_datum(res),
            format!("({})", expected.join(" "))
        );

        // Same invariant for `do` loop when a closure captures the iteration frame.
        let res_do = eval_src(
            &mut eval,
            &mut scope,
            r#"
            (map (lambda (f) (f))
                 (do ((i 1 (+ i 1))
                      (acc '() (cons (lambda () (* i 10)) acc)))
                     ((> i 10) acc)))
            "#,
        );
        assert_eq!(
            eval.arena().format_datum(res_do),
            "(100 90 80 70 60 50 40 30 20 10)"
        );
    }

    #[test]
    fn guard_try_and_parallel_map_preserve_frames_with_tail_reuse() {
        let (mut eval, mut scope) = make_eval();

        // `guard` and `try`/`catch`/`finally` around tail-recursive helpers preserve outer frames.
        let res = eval_src(
            &mut eval,
            &mut scope,
            r#"
            (define (countdown-raise n)
              (if (= n 0)
                  (raise 'hit-zero)
                  (countdown-raise (- n 1))))
            (let ((outer 42))
              (list
                (guard (e ((eq? e 'hit-zero) (+ outer 1)))
                  (countdown-raise 1000))
                (try
                  (countdown-raise 1000)
                  (catch (e) (+ outer 2)))
                (let ((x 7))
                  (try
                    (+ x 3)
                    (finally (+ x 1))))))
            "#,
        );
        assert_eq!(eval.arena().format_datum(res), "(43 44 10)");

        // Parallel `map` fan-out with tail-recursive work inside each branch.
        let mut arena = ValueArena::new();
        let host_cap = HostCapabilitySpec::define("test/host")
            .host_fn(HostFnSpec::new(
                1,
                "fetch",
                1,
                Some(1),
                false,
                arrival_semantic_model::SymbolContractManifest::source_fn("fetch", true),
            ))
            .build();
        let vocab = Vocabulary::assemble(
            &[
                CapabilityNode::rust(core_capability()),
                CapabilityNode::host(host_cap),
            ],
            &mut arena,
            Arc::new(ExtensionRegistry::new()),
        )
        .expect("vocab");
        let (mut peval, mut pscope) = Evaluator::from_vocabulary(&vocab, arena, false);
        let raw = read_program(
            r#"
            (define (spin-add n acc)
              (if (= n 0) acc (spin-add (- n 1) (+ acc 1))))
            (let ((bias 10))
              (map (lambda (k)
                     (let ((v (fetch k)))
                       (spin-add 200 (+ v bias))))
                   '(1 2 3)))
            "#,
            peval.arena_mut(),
        )
        .expect("read");
        let expanded = expand_program(&raw, peval.arena_mut()).expect("expand");
        peval.start_turn(&pscope, &expanded.forms);
        let first_yield = peval.step_until_yield(None);
        assert!(matches!(first_yield, StepOutcome::YieldHostCall { .. }));

        let split = peval.try_split_map_fanout().expect("parallel map split");
        assert_eq!(split.remaining.len(), 2);

        // Drive first branch to completion (transferring shared arena/envs from parent).
        let (arena_shared, envs_shared) = peval.take_arena_and_envs();
        let mut first_eval = split.first_eval;
        first_eval.restore_arena_and_envs(arena_shared, envs_shared);
        let reply1 = first_eval.arena_mut().alloc_exact_int(100).unwrap();
        first_eval.resume_with_value(reply1).expect("resume branch 0");
        let StepOutcome::Done(v1) = first_eval.step_until_yield(None) else {
            panic!("branch 0 should complete");
        };
        let (mut arena_after, mut envs_after) = first_eval.into_arena_and_envs();
        let mut branch_results = vec![v1[0]];

        // Drive remaining branches on the same arena/envs sequentially as host would.
        for (idx, item, _track) in split.remaining {
            let mut branch_eval = Evaluator::with_state(
                arena_after,
                envs_after,
                Arc::clone(vocab.chain()),
                Arc::clone(vocab.extensions()),
                false,
            );
            branch_eval.set_parallel_branch_context(
                split.last_call_site,
                split.current_root_site,
                split.user_ast_range,
                Arc::clone(&split.handlers),
                split.turn_frame,
                Arc::clone(&split.total_steps),
                Arc::clone(&split.host_calls),
                split.step_budget,
                split.host_call_budget,
            );
            branch_eval.start_apply(split.proc, vec![item]);
            let y = branch_eval.step_until_yield(None);
            assert!(matches!(y, StepOutcome::YieldHostCall { .. }));
            let reply = branch_eval
                .arena_mut()
                .alloc_exact_int(((idx + 1) * 100) as i64)
                .unwrap();
            branch_eval.resume_with_value(reply).expect("resume branch");
            let StepOutcome::Done(vs) = branch_eval.step_until_yield(None) else {
                panic!("branch {idx} should complete");
            };
            branch_results.push(vs[0]);
            (arena_after, envs_after) = branch_eval.into_arena_and_envs();
        }

        peval.restore_arena_and_envs(arena_after, envs_after);
        peval.resume_parallel_map(branch_results).expect("resume parallel map");
        let StepOutcome::Done(final_vals) = peval.step_until_yield(None) else {
            panic!("parent map should complete");
        };
        peval.finish_turn(&mut pscope);
        assert_eq!(
            peval.arena().format_datum(*final_vals.last().unwrap()),
            "(310 410 510)"
        );
    }

    #[test]
    fn comp01_internal_define_mutual_recursion_and_ruling_1a() {
        let mut arena = ValueArena::new();
        let vocab = Vocabulary::assemble(
            &[CapabilityNode::rust(core_capability())],
            &mut arena,
            Arc::new(ExtensionRegistry::new()),
        )
        .expect("vocab");
        let (mut eval, mut scope) = Evaluator::from_vocabulary(&vocab, arena, false);
        let raw = read_program(
            r#"
            (let ((n 10))
              (define (is-even? k) (if (= k 0) #t (is-odd? (- k 1))))
              (define (is-odd? k) (if (= k 0) #f (is-even? (- k 1))))
              (list
                (is-even? n)
                (is-odd? n)
                ((lambda (m)
                   (define a (lambda (x) (if (= x 0) 0 (+ 1 (b (- x 1))))))
                   (define b (lambda (x) (if (= x 0) 0 (+ 2 (a (- x 1))))))
                   (a m))
                 4)))
            "#,
            eval.arena_mut(),
        )
        .unwrap();
        let expanded = expand_program(&raw, eval.arena_mut()).unwrap();
        eval.start_turn(&scope, &expanded.forms);
        let StepOutcome::Done(vs) = eval.step_until_yield(None) else {
            panic!("expected Done");
        };
        eval.finish_turn(&mut scope);
        assert_eq!(eval.arena().format_datum(vs[0]), "(#t #f 6)");

        // Duplicate internal define in the same body frame still fails Ruling 1a.
        let raw = read_program("(let () (define x 1) (define x 2) x)", eval.arena_mut()).unwrap();
        let expanded = expand_program(&raw, eval.arena_mut()).unwrap();
        eval.start_turn(&scope, &expanded.forms);
        let out = eval.step_until_yield(None);
        assert!(matches!(out, StepOutcome::Err(ref e) if e.code() == "E-REDEFINE"));
    }

    #[test]
    fn prov01_attach_prov_on_control_flow_without_content_grounded_and_filter_empty() {
        let mut arena = ValueArena::new();
        let host_cap = HostCapabilitySpec::define("test/prov")
            .host_fn(HostFnSpec::new(
                1,
                "src",
                1,
                Some(1),
                false,
                arrival_semantic_model::SymbolContractManifest::source_fn("src", true),
            ))
            .build();
        let vocab = Vocabulary::assemble(
            &[
                CapabilityNode::rust(core_capability()),
                CapabilityNode::host(host_cap),
            ],
            &mut arena,
            Arc::new(ExtensionRegistry::new()),
        )
        .expect("vocab");
        let (mut eval, _scope) = Evaluator::from_vocabulary(&vocab, arena, true);

        // `if`, `cond`, `case`, `when`, `unless` attach control-flow prov WITHOUT CONTENT_GROUNDED,
        // and `filter` stamps empty `Nil` with predicate prov.
        let src_prog = r#"
            (list
              (if (src 1) "a" "b")
              (cond ((src 2) "c") (else "d"))
              (case (src 3) ((10) "ten") (else "other"))
              (when (src 4) "w")
              (unless (src 5) "u")
              (filter (lambda (x) (equal? x (src 6))) '(1 2)))
        "#;
        let raw = read_program(src_prog, eval.arena_mut()).unwrap();
        let expanded = expand_program(&raw, eval.arena_mut()).unwrap();
        eval.start_turn(&_scope, &expanded.forms);

        let replies = [
            (1u32, ValuePayload::Bool(true)),
            (2, ValuePayload::Bool(false)),
            (3, ValuePayload::Exact(AExact::from_int(10).unwrap())),
            (4, ValuePayload::Bool(true)),
            (5, ValuePayload::Bool(false)),
            (6, ValuePayload::Exact(AExact::from_int(999).unwrap())),
            (7, ValuePayload::Exact(AExact::from_int(999).unwrap())),
        ];
        let mut reply_idx = 0;
        let final_val = loop {
            match eval.step_until_yield(None) {
                StepOutcome::Done(vs) => break vs[0],
                StepOutcome::YieldHostCall { .. } => {
                    let (pt, payload) = replies[reply_idx];
                    reply_idx += 1;
                    let p = eval.arena_mut().prov.mint(pt);
                    let raw_v = match payload {
                        ValuePayload::Bool(b) => eval.arena_mut().alloc_bool_fresh(b),
                        ValuePayload::Exact(e) => eval.arena_mut().alloc_exact_fresh(e),
                        _ => unreachable!(),
                    };
                    let stamped = eval.arena_mut().with_provenance(raw_v, p);
                    eval.resume_with_value(stamped).unwrap();
                }
                other => panic!("unexpected outcome: {other:?}"),
            }
        };

        let (items, _) = eval.arena().split_list(final_val);
        assert_eq!(items.len(), 6);
        assert_eq!(eval.arena().prov.members(eval.arena().prov(items[0])), vec![1]);
        assert_eq!(eval.arena().flags(items[0]) & ValueFlags::CONTENT_GROUNDED, 0);
        assert_eq!(eval.arena().prov.members(eval.arena().prov(items[1])), vec![2]);
        assert_eq!(eval.arena().flags(items[1]) & ValueFlags::CONTENT_GROUNDED, 0);
        assert_eq!(eval.arena().prov.members(eval.arena().prov(items[2])), vec![3]);
        assert_eq!(eval.arena().prov.members(eval.arena().prov(items[3])), vec![4]);
        assert_eq!(eval.arena().prov.members(eval.arena().prov(items[4])), vec![5]);
        assert!(matches!(eval.arena().slot(items[5]).payload, ValuePayload::Nil));
        assert_eq!(eval.arena().prov.members(eval.arena().prov(items[5])), vec![6, 7]);
    }
}
