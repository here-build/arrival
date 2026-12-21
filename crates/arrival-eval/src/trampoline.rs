//! Flat, stackless trampoline evaluator with:
//! - Explicit heap `Vec<Frame>` (zero recursion on the Rust call stack).
//! - Proper tail calls (`Control::Apply` replaces the active frame in O(1) space).
//! - Async host suspension (`StepOutcome::YieldHostCall` / `YieldHostProcCall` / `YieldReadField`,
//!   resumed via [`Evaluator::resume_with_value`] / [`Evaluator::resume_with_error`]).
//! - Ruling 1a single-assignment `define` and ancestor-shadowing split.
//! - Ruling 3 fiber-local immutable exception handler stack (`Arc<Vec<ValueId>>`).
//! - Full R7RS/Arrival special forms (`quote`, `quasiquote`, `if`, `begin`, `define`,
//!   `lambda`, `let`, `let*`, `letrec`, `letrec*`, named `let`, `cond`, `case`, `and`,
//!   `or`, `when`, `unless`, `do`, `guard`, `try`/`catch`/`finally`, `delay`/`force`/
//!   `delay-force`).
//! - Keyword accessors (`(:key dict-or-host-obj)`), `apply` tail-call bounce,
//!   `ValueExtension` propagation, and provenance unioning (P10/P11).

use crate::capability::{EvalContext, NativeOutcome, Vocabulary};
use crate::env::{
    BindError, CompiledResolutionChain, EnvStore, FastOp, FrameId, LexicalScope, LookupResult,
};
use crate::region::{RegionId, RegionTable};
use arrival_core::{
    AExact, ArrivalError, BASE_EXT_TAG, ExtensionRegistry, HostHandle, LambdaValue, MAX_SAFE_INT,
    MIN_SAFE_INT, OriginId, ProvSetId, SymbolId, ValueArena, ValueFlags, ValueId, ValuePayload,
};
use std::collections::HashSet;
use std::sync::Arc;

const PROMISE_REALM_ID: u16 = u16::MAX;

/// Terminal or suspended outcome returned by [`Evaluator::step_until_yield`].
#[derive(Debug, Clone)]
pub enum StepOutcome {
    Done(Vec<ValueId>),
    YieldHostCall {
        host_fn_id: u32,
        args: Vec<ValueId>,
        region_id: RegionId,
        is_rosetta: bool,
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
    Err(ArrivalError),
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
    FinishQuotedHead { head: ValueId },
}

#[derive(Debug, Clone)]
enum PromiseState {
    Delayed { expr: ValueId, env: FrameId },
    DelayedForce { expr: ValueId, env: FrameId },
    Forced(ValueId),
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
    },
    EvalCallHead {
        arg_list: ValueId,
        env: FrameId,
        tail: bool,
    },
    EvalCallArgs {
        callee: ValueId,
        evaluated: ArgBuf,
        remaining_list: ValueId,
        env: FrameId,
        tail: bool,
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
    },
    Or {
        remaining: Vec<ValueId>,
        env: FrameId,
        tail: bool,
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
    },
    MapStep {
        proc: ValueId,
        inputs: Vec<ValueId>,
        idx: usize,
        acc: Vec<ValueId>,
        input_prov: ProvSetId,
    },
    FilterStep {
        proc: ValueId,
        inputs: Vec<ValueId>,
        idx: usize,
        acc: Vec<ValueId>,
        current_item: ValueId,
        input_prov: ProvSetId,
    },
    FoldStep {
        proc: ValueId,
        inputs: Vec<ValueId>,
        idx: usize,
        input_prov: ProvSetId,
    },
    ForEachStep {
        proc: ValueId,
        inputs: Vec<ValueId>,
        idx: usize,
    },
    ForcePromise {
        promise_id: u32,
        is_iterative: bool,
        tail: bool,
    },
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
    },
    Return(ValueId),
    ReturnValues(Vec<ValueId>),
    Raise(RaisedValue),
    Idle(StepOutcome),
}

#[inline]
fn sym_bloom(sym: SymbolId) -> u64 {
    1u64 << (sym.0 & 63)
}

struct WellKnownSymbols {
    special_bloom: u64,
    trampoline_bloom: u64,
    quote: SymbolId,
    quasiquote: SymbolId,
    unquote: SymbolId,
    unquote_splicing: SymbolId,
    s_if: SymbolId,
    begin: SymbolId,
    define: SymbolId,
    lambda: SymbolId,
    case_lambda: SymbolId,
    case_lambda_dispatch: SymbolId,
    s_let: SymbolId,
    let_star: SymbolId,
    letrec: SymbolId,
    letrec_star: SymbolId,
    cond: SymbolId,
    case: SymbolId,
    s_else: SymbolId,
    arrow: SymbolId,
    and: SymbolId,
    or: SymbolId,
    when: SymbolId,
    unless: SymbolId,
    s_do: SymbolId,
    s_while: SymbolId,
    guard: SymbolId,
    s_try: SymbolId,
    catch: SymbolId,
    finally: SymbolId,
    delay: SymbolId,
    delay_force: SymbolId,
    force: SymbolId,
    apply: SymbolId,
    values: SymbolId,
    raise: SymbolId,
    raise_continuable: SymbolId,
    error: SymbolId,
    with_exception_handler: SymbolId,
    map: SymbolId,
    filter: SymbolId,
    fold: SymbolId,
    foldl: SymbolId,
    for_each: SymbolId,
    set_bang: SymbolId,
    set_car_bang: SymbolId,
    set_cdr_bang: SymbolId,
    vector_set_bang: SymbolId,
    string_set_bang: SymbolId,
    call_cc: SymbolId,
    call_with_cc: SymbolId,
    dynamic_wind: SymbolId,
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
        let delay = arena.intern_symbol("delay");
        let delay_force = arena.intern_symbol("delay-force");
        let force = arena.intern_symbol("force");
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

        let mut special_bloom = 0u64;
        for s in [
            case_lambda_dispatch,
            quote,
            quasiquote,
            s_if,
            begin,
            define,
            lambda,
            case_lambda,
            s_let,
            let_star,
            letrec,
            letrec_star,
            cond,
            case,
            and,
            or,
            when,
            unless,
            s_do,
            s_while,
            guard,
            s_try,
            delay,
            delay_force,
            set_bang,
            set_car_bang,
            set_cdr_bang,
            vector_set_bang,
            string_set_bang,
            call_cc,
            call_with_cc,
            dynamic_wind,
        ] {
            special_bloom |= sym_bloom(s);
        }

        let mut trampoline_bloom = 0u64;
        for s in [
            apply,
            values,
            raise,
            raise_continuable,
            error,
            with_exception_handler,
            force,
            map,
            filter,
            fold,
            foldl,
            for_each,
        ] {
            trampoline_bloom |= sym_bloom(s);
        }

        Self {
            special_bloom,
            trampoline_bloom,
            quote,
            quasiquote,
            unquote,
            unquote_splicing,
            s_if,
            begin,
            define,
            lambda,
            case_lambda,
            case_lambda_dispatch,
            s_let,
            let_star,
            letrec,
            letrec_star,
            cond,
            case,
            s_else,
            arrow,
            and,
            or,
            when,
            unless,
            s_do,
            s_while,
            guard,
            s_try,
            catch,
            finally,
            delay,
            delay_force,
            force,
            apply,
            values,
            raise,
            raise_continuable,
            error,
            with_exception_handler,
            map,
            filter,
            fold,
            foldl,
            for_each,
            set_bang,
            set_car_bang,
            set_cdr_bang,
            vector_set_bang,
            string_set_bang,
            call_cc,
            call_with_cc,
            dynamic_wind,
        }
    }

    #[inline]
    fn maybe_special(&self, sym: SymbolId) -> bool {
        (self.special_bloom & sym_bloom(sym)) != 0
    }

    #[inline]
    fn maybe_trampoline_builtin(&self, sym: SymbolId) -> bool {
        (self.trampoline_bloom & sym_bloom(sym)) != 0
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
    frames: Vec<Frame>,
    control: Control,
    /// Ruling 3: fiber-local immutable exception handler stack.
    handlers: Arc<Vec<ValueId>>,
    promises: Vec<PromiseState>,
    turn_frame: FrameId,
    turn_ran_expr: bool,
    turn_defines: HashSet<SymbolId>,
    total_steps: u64,
    step_budget: Option<u64>,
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
            frames: Vec::new(),
            control: Control::Idle(StepOutcome::Done(Vec::new())),
            handlers: Arc::new(Vec::new()),
            promises: Vec::new(),
            turn_frame: FrameId(0),
            turn_ran_expr: false,
            turn_defines: HashSet::new(),
            total_steps: 0,
            step_budget: None,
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

    pub fn set_step_budget(&mut self, budget: Option<u64>) {
        self.step_budget = budget;
    }

    pub fn total_steps(&self) -> u64 {
        self.total_steps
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

    pub fn into_arena(self) -> ValueArena {
        self.arena
    }

    pub fn into_arena_and_envs(self) -> (ValueArena, EnvStore) {
        (self.arena, self.envs)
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
        self.turn_ran_expr = false;
        self.turn_defines.clear();

        if forms.is_empty() {
            self.control = Control::Idle(StepOutcome::Done(vec![self.arena.void()]));
            return;
        }
        let first = forms[0];
        let remaining = forms[1..].to_vec();
        if !remaining.is_empty() {
            self.frames.push(Frame::TopLevelForms { remaining });
        }
        self.control = Control::Eval {
            expr: first,
            env: turn_frame,
            tail: true,
        };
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
            Frame::AwaitReadField { origin, key } => {
                self.arena.cache_origin_field(origin, key, value);
                self.control = Control::Return(value);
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
            Frame::AwaitReadField { .. } => {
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

    /// Run the flat stackless trampoline until completion, error, host yield, or step budget.
    pub fn step_until_yield(&mut self, max_steps: Option<u64>) -> StepOutcome {
        let mut local_steps: u64 = 0;
        let mut ctrl = std::mem::replace(
            &mut self.control,
            Control::Idle(StepOutcome::Done(Vec::new())),
        );
        let total_budget = self.step_budget;

        loop {
            if let Control::Idle(outcome) = ctrl {
                self.control = Control::Idle(outcome.clone());
                return outcome;
            }

            if let Some(limit) = max_steps
                && local_steps >= limit
            {
                let err = ArrivalError::budget_exceeded(format!(
                    "step limit exceeded ({limit} steps in this slice)"
                ));
                self.control = Control::Idle(StepOutcome::Err(err.clone()));
                return StepOutcome::Err(err);
            }
            if let Some(total_limit) = total_budget
                && self.total_steps >= total_limit
            {
                let err = ArrivalError::budget_exceeded(format!(
                    "total execution budget exceeded ({total_limit} steps)"
                ));
                self.control = Control::Idle(StepOutcome::Err(err.clone()));
                return StepOutcome::Err(err);
            }

            local_steps = local_steps.saturating_add(1);
            self.total_steps = self.total_steps.saturating_add(1);

            ctrl = match ctrl {
                Control::Eval { expr, env, tail } => self.step_eval(expr, env, tail),
                Control::Apply { callee, args, tail } => self.step_apply(callee, args, tail),
                Control::Return(val) => self.step_return(val, None),
                Control::ReturnValues(vals) => {
                    let primary = vals.first().copied().unwrap_or_else(|| self.arena.void());
                    self.step_return(primary, Some(vals))
                }
                Control::Raise(raised) => self.step_raise(raised),
                Control::Idle(outcome) => {
                    self.control = Control::Idle(outcome.clone());
                    return outcome;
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

    fn step_eval(&mut self, expr: ValueId, env: FrameId, tail: bool) -> Control {
        let slot = *self.arena.slot(expr);
        match slot.payload {
            ValuePayload::Symbol(sym) => {
                if let Some(door) = self.chain.door_for(sym) {
                    return Control::Raise(RaisedValue::Host(ArrivalError::ProhibitedDynamics {
                        message: format!("{}: {}", self.arena.symbol_name(sym), door.reason),
                        span: slot.span,
                        hint: None,
                    }));
                }
                match self.envs.lookup_cell(env, sym) {
                    LookupResult::Bound(val) => Control::Return(val),
                    LookupResult::Uninitialized => {
                        Control::Raise(RaisedValue::Host(ArrivalError::door_with_code(
                            "E-UNINITIALIZED-BINDING",
                            format!(
                                "cannot read letrec binding '{}' before its initializer completes",
                                self.arena.symbol_name(sym)
                            ),
                        )))
                    }
                    LookupResult::Missing => {
                        let name = self.arena.symbol_name(sym).to_owned();
                        let mut err = ArrivalError::unbound(name);
                        if let Some(sp) = slot.span {
                            err = err.with_span(sp);
                        }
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
                let remaining = elems[1..].to_vec();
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
                let (k0, v0) = entries[0];
                let mut rest = Vec::with_capacity(entries.len());
                rest.push((k0, v0));
                rest.extend_from_slice(&entries[1..]);
                let first_key = rest[0].0;
                self.frames.push(Frame::EvalDict {
                    evaluated: Vec::with_capacity(entries.len()),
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
            ValuePayload::Nil => Control::Raise(RaisedValue::Host(ArrivalError::syntax(
                "cannot evaluate empty list '()'; quote it as '()",
            ))),
            // Self-evaluating literals.
            _ => Control::Return(expr),
        }
    }

    #[inline]
    fn is_proper_list(&self, mut cursor: ValueId) -> bool {
        while let ValuePayload::Pair { cdr, .. } = self.arena.slot(cursor).payload {
            cursor = cdr;
        }
        matches!(self.arena.slot(cursor).payload, ValuePayload::Nil)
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
        if let ValuePayload::Symbol(hsym) = head_slot.payload
            && self.syms.maybe_special(hsym)
        {
            if hsym == self.syms.case_lambda_dispatch
                && (head_slot.flags & ValueFlags::HYGIENE_GENSYM) != 0
            {
                let (args, tail_node) = self.arena.split_list(arg_list);
                if !matches!(self.arena.slot(tail_node).payload, ValuePayload::Nil) {
                    return self.syntax_err("cannot evaluate improper (dotted) list");
                }
                return self.step_case_lambda_dispatch(&args, env, tail);
            }

            let is_special = hsym == self.syms.quote
                || hsym == self.syms.quasiquote
                || hsym == self.syms.s_if
                || hsym == self.syms.begin
                || hsym == self.syms.define
                || hsym == self.syms.lambda
                || hsym == self.syms.case_lambda
                || hsym == self.syms.s_let
                || hsym == self.syms.let_star
                || hsym == self.syms.letrec
                || hsym == self.syms.letrec_star
                || hsym == self.syms.cond
                || hsym == self.syms.case
                || hsym == self.syms.and
                || hsym == self.syms.or
                || hsym == self.syms.when
                || hsym == self.syms.unless
                || hsym == self.syms.s_do
                || hsym == self.syms.s_while
                || hsym == self.syms.guard
                || hsym == self.syms.s_try
                || hsym == self.syms.delay
                || hsym == self.syms.delay_force
                || hsym == self.syms.set_bang
                || hsym == self.syms.set_car_bang
                || hsym == self.syms.set_cdr_bang
                || hsym == self.syms.vector_set_bang
                || hsym == self.syms.string_set_bang
                || hsym == self.syms.call_cc
                || hsym == self.syms.call_with_cc
                || hsym == self.syms.dynamic_wind;

            if is_special {
                if !self.is_proper_list(arg_list) {
                    return Control::Raise(RaisedValue::Host(ArrivalError::syntax(
                        "cannot evaluate improper (dotted) list",
                    )));
                }
                let shadowed = self.envs.lookup_cell(env, hsym) != LookupResult::Missing
                    && self.chain.door_for(hsym).is_none();

                if !shadowed {
                    // Allocation-free fast paths for the hottest special forms.
                    if hsym == self.syms.s_if {
                        let ValuePayload::Pair { car: test, cdr: r1 } =
                            self.arena.slot(arg_list).payload
                        else {
                            return self.syntax_err("if expects 2 or 3 subexpressions");
                        };
                        let ValuePayload::Pair {
                            car: consequent,
                            cdr: r2,
                        } = self.arena.slot(r1).payload
                        else {
                            return self.syntax_err("if expects 2 or 3 subexpressions");
                        };
                        let alternate = match self.arena.slot(r2).payload {
                            ValuePayload::Nil => None,
                            ValuePayload::Pair { car: alt, cdr: r3 }
                                if matches!(self.arena.slot(r3).payload, ValuePayload::Nil) =>
                            {
                                Some(alt)
                            }
                            _ => return self.syntax_err("if expects 2 or 3 subexpressions"),
                        };
                        self.frames.push(Frame::If {
                            consequent,
                            alternate,
                            env,
                            tail,
                        });
                        return Control::Eval {
                            expr: test,
                            env,
                            tail: false,
                        };
                    }
                    if hsym == self.syms.quote {
                        let ValuePayload::Pair { car: datum, cdr: r1 } =
                            self.arena.slot(arg_list).payload
                        else {
                            return self.syntax_err("quote expects exactly 1 argument");
                        };
                        if !matches!(self.arena.slot(r1).payload, ValuePayload::Nil) {
                            return self.syntax_err("quote expects exactly 1 argument");
                        }
                        return Control::Return(datum);
                    }
                    if hsym == self.syms.delay {
                        let ValuePayload::Pair { car: body, cdr: r1 } =
                            self.arena.slot(arg_list).payload
                        else {
                            return self.syntax_err("delay expects exactly 1 expression");
                        };
                        if !matches!(self.arena.slot(r1).payload, ValuePayload::Nil) {
                            return self.syntax_err("delay expects exactly 1 expression");
                        }
                        let id = self.alloc_promise(PromiseState::Delayed { expr: body, env });
                        return Control::Return(id);
                    }
                    if hsym == self.syms.delay_force {
                        let ValuePayload::Pair { car: body, cdr: r1 } =
                            self.arena.slot(arg_list).payload
                        else {
                            return self.syntax_err("delay-force expects exactly 1 expression");
                        };
                        if !matches!(self.arena.slot(r1).payload, ValuePayload::Nil) {
                            return self.syntax_err("delay-force expects exactly 1 expression");
                        }
                        let id =
                            self.alloc_promise(PromiseState::DelayedForce { expr: body, env });
                        return Control::Return(id);
                    }
                    if hsym == self.syms.set_bang
                        || hsym == self.syms.set_car_bang
                        || hsym == self.syms.set_cdr_bang
                        || hsym == self.syms.vector_set_bang
                        || hsym == self.syms.string_set_bang
                        || hsym == self.syms.call_cc
                        || hsym == self.syms.call_with_cc
                        || hsym == self.syms.dynamic_wind
                    {
                        let name = self.arena.symbol_name(hsym).to_owned();
                        return Control::Raise(RaisedValue::Host(
                            ArrivalError::ProhibitedDynamics {
                                message: format!(
                                    "'{name}' is prohibited in Arrival's pure immutable core"
                                ),
                                span: self.arena.span(expr),
                                hint: Some(
                                    "use immutable bindings (define/let), cons/dict-set, or guard/try for control flow"
                                        .to_string(),
                                ),
                            },
                        ));
                    }

                    let (args, _) = self.arena.split_list(arg_list);
                    if hsym == self.syms.quasiquote {
                        if args.len() != 1 {
                            return self.syntax_err("quasiquote expects exactly 1 argument");
                        }
                        return self.start_quasiquote(args[0], env);
                    }
                    if hsym == self.syms.begin {
                        return self.start_begin(&args, env, tail);
                    }
                    if hsym == self.syms.define {
                        return self.start_define(&args, env);
                    }
                    if hsym == self.syms.lambda {
                        return self.eval_lambda(&args, env, None);
                    }
                    if hsym == self.syms.case_lambda {
                        return self.eval_case_lambda(&args, env);
                    }
                    if hsym == self.syms.s_let {
                        return self.start_let(&args, env, false, tail);
                    }
                    if hsym == self.syms.let_star {
                        return self.start_let(&args, env, true, tail);
                    }
                    if hsym == self.syms.letrec || hsym == self.syms.letrec_star {
                        return self.start_letrec(&args, env, tail);
                    }
                    if hsym == self.syms.cond {
                        return self.start_cond(&args, env, tail, None);
                    }
                    if hsym == self.syms.case {
                        return self.start_case(&args, env, tail);
                    }
                    if hsym == self.syms.and {
                        return self.start_and(&args, env, tail);
                    }
                    if hsym == self.syms.or {
                        return self.start_or(&args, env, tail);
                    }
                    if hsym == self.syms.when {
                        return self.start_when_unless(&args, env, tail, true);
                    }
                    if hsym == self.syms.unless {
                        return self.start_when_unless(&args, env, tail, false);
                    }
                    if hsym == self.syms.s_do {
                        return self.start_do(&args, env, tail);
                    }
                    if hsym == self.syms.s_while {
                        return self.start_while(&args, env);
                    }
                    if hsym == self.syms.guard {
                        return self.start_guard(&args, env, tail);
                    }
                    if hsym == self.syms.s_try {
                        return self.start_try(&args, env, tail);
                    }
                }
            }
        }

        if !self.is_proper_list(arg_list) {
            return Control::Raise(RaisedValue::Host(ArrivalError::syntax(
                "cannot evaluate improper (dotted) list",
            )));
        }

        // Standard procedure call (zero heap allocation for AST slicing).
        self.frames.push(Frame::EvalCallHead {
            arg_list,
            env,
            tail,
        });
        Control::Eval {
            expr: head,
            env,
            tail: false,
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
        let is_top = self.is_top_level_frame(env);
        if is_top {
            self.frames.push(Frame::TopLevelForms {
                remaining: args[1..].to_vec(),
            });
            return Control::Eval {
                expr: first,
                env,
                tail: true,
            };
        }
        self.frames.push(Frame::Sequence {
            remaining: args[1..].to_vec(),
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
            if self.envs.has_in_frame(env, sym)
                || (is_top_level && self.turn_defines.contains(&sym))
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
            if self.envs.has_in_frame(env, sym)
                || (is_top_level && self.turn_defines.contains(&sym))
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
            let lam = self.arena.alloc_lambda(LambdaValue {
                name: Some(sym),
                params,
                rest_param,
                body: args[1..].to_vec(),
                env_id: target_env.0,
            });
            if let Err(err) = self.envs.bind_once(target_env, sym, lam, &name_str) {
                return Control::Raise(RaisedValue::Host(err));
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
        let remaining_exprs = exprs[1..].to_vec();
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
        let remaining_exprs = exprs[1..].to_vec();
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
    ) -> Control {
        if clauses.is_empty() {
            if let Some(raised) = fallback_reraise {
                return Control::Raise(raised);
            }
            return Control::Return(self.arena.void());
        }
        let (c_items, c_tail) = self.arena.split_list(clauses[0]);
        if !matches!(self.arena.slot(c_tail).payload, ValuePayload::Nil) || c_items.is_empty() {
            return self.syntax_err("cond clause must be a non-empty proper list");
        }
        let else_shadowed = self.envs.lookup_cell(env, self.syms.s_else) != LookupResult::Missing
            && self.chain.door_for(self.syms.s_else).is_none();
        if !else_shadowed && self.arena.as_symbol(c_items[0]) == Some(self.syms.s_else) {
            return self.eval_body(c_items[1..].to_vec(), env, tail);
        }
        let test = c_items[0];
        self.frames.push(Frame::CondTest {
            rest_clauses: clauses[1..].to_vec(),
            current_clause: c_items,
            env,
            tail,
            fallback_reraise,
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
        self.frames.push(Frame::And {
            remaining: args[1..].to_vec(),
            env,
            tail,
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
        self.frames.push(Frame::Or {
            remaining: args[1..].to_vec(),
            env,
            tail,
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

    fn start_do(&mut self, args: &[ValueId], env: FrameId, tail: bool) -> Control {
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

        for &item in args {
            if let Some((head, _)) = self.arena.as_pair(item) {
                let hsym = self.arena.as_symbol(head);
                if hsym == Some(self.syms.catch) {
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
                if hsym == Some(self.syms.finally) {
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
            self.eval_body(body, env, tail)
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
                        let (items, tail) = self.arena.split_list(node);
                        let _ = (car, cdr);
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
                        let elems = self.arena.as_vector(node).unwrap_or(&[]).to_vec();
                        tasks.push(QqTask::BuildVector {
                            remaining: elems,
                            acc: Vec::new(),
                            depth,
                            expect_splice: false,
                            pending_elem: false,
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
                        let next = remaining.remove(0);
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
                        let vec_id = self.arena.alloc_vector(&acc, flags & !ValueFlags::EVAL_ELEMENTS);
                        values.push(vec_id);
                    } else {
                        let next = remaining.remove(0);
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
            }
        }
    }

    fn eval_body(&mut self, mut body: Vec<ValueId>, env: FrameId, tail: bool) -> Control {
        if body.is_empty() {
            return Control::Return(self.arena.void());
        }
        let first = body.remove(0);
        if body.is_empty() {
            return Control::Eval {
                expr: first,
                env,
                tail,
            };
        }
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
                let ok = matches!(self.arena.slot(args[0]).payload, ValuePayload::Nil);
                Some(Control::Return(self.arena.bool_val(ok)))
            }
            FastOp::PairP => {
                let ok = matches!(self.arena.slot(args[0]).payload, ValuePayload::Pair { .. });
                Some(Control::Return(self.arena.bool_val(ok)))
            }
            FastOp::Car => {
                if let ValuePayload::Pair { car, .. } = self.arena.slot(args[0]).payload {
                    return Some(Control::Return(car));
                }
                None
            }
            FastOp::Cdr => {
                if let ValuePayload::Pair { cdr, .. } = self.arena.slot(args[0]).payload {
                    return Some(Control::Return(cdr));
                }
                None
            }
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

    fn step_apply(&mut self, callee: ValueId, args: ArgBuf, tail: bool) -> Control {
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

                // Zero-clone fast path for lambdas with <= 4 params, no rest arg, single body expr.
                if lam.rest_param.is_none() && param_count <= INLINE_ARGS && lam.body.len() == 1 {
                    let mut inline_params = [SymbolId(0); INLINE_ARGS];
                    inline_params[..param_count].copy_from_slice(&lam.params);
                    let body0 = lam.body[0];
                    let parent = FrameId(lam.env_id);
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
                        tail,
                    };
                }

                let env_id = lam.env_id;
                let rest_param = lam.rest_param;
                let params = lam.params.clone();
                let body = lam.body.clone();
                let call_env = match self.envs.alloc_frame_with_bindings(
                    Some(FrameId(env_id)),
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
                self.eval_body(body, call_env, tail)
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

                let Some(func) = self.chain.native(np_proc_id).map(|d| Arc::clone(&d.func)) else {
                    return Control::Raise(RaisedValue::Host(ArrivalError::door(format!(
                        "missing native definition for proc_id {np_proc_id}"
                    ))));
                };
                let mut ctx = EvalContext {
                    arena: &mut self.arena,
                    extensions: &self.extensions,
                    prov_armed: self.prov_armed,
                    envs: &mut self.envs,
                    current_env: self.turn_frame,
                };
                match (func)(&mut ctx, arg_slice) {
                    Ok(NativeOutcome::Value(v)) => Control::Return(v),
                    Ok(NativeOutcome::TailCall { callee, args }) => Control::Apply {
                        callee,
                        args: ArgBuf::from_vec(args),
                        tail,
                    },
                    Ok(NativeOutcome::YieldHostCall {
                        host_fn_id,
                        args,
                        is_rosetta,
                    }) => self.yield_host_call(host_fn_id, args, is_rosetta, false),
                    Ok(NativeOutcome::YieldReadField { handle, key }) => {
                        self.yield_read_field(handle, key)
                    }
                    Err(err) => Control::Raise(RaisedValue::Host(err)),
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
            ValuePayload::Dict { .. } => Control::Raise(RaisedValue::Host(
                ArrivalError::type_error(
                    "procedure or keyword",
                    "dict",
                    "Not callable: a dict sits in operator/call-head position, and a dict is not a function \
                     (unlike Clojure maps) — read keys with `(:key d)` or `(@ d :key)` instead of `(d :key)`.",
                ),
            )),
            ValuePayload::Vector { .. } => Control::Raise(RaisedValue::Host(
                ArrivalError::type_error(
                    "procedure or keyword",
                    "vector",
                    "Not callable: a vector sits in operator/call-head position, and a vector is not a function — \
                     `#(...)` is an R7RS constant vector literal, not a Clojure anonymous function. Write `(lambda (x) ...)` or `(cut ...)`.",
                ),
            )),
            other => {
                let kind = other.kind().as_str();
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
            ValuePayload::HostObject(handle) => {
                let origin = self.arena.origin(target);
                if let Some(cached) = self.arena.get_cached_origin_field(origin, key_sym) {
                    return Control::Return(cached);
                }
                self.frames.push(Frame::AwaitReadField { origin, key: key_sym });
                Control::Idle(StepOutcome::YieldReadField {
                    handle,
                    key: self.arena.symbol_name(key_sym).to_owned(),
                })
            }
            other => Control::Raise(RaisedValue::Host(ArrivalError::type_error(
                "dict or host-object",
                other.kind().as_str(),
                format!(
                    ":{}: cannot access field on {}",
                    self.arena.symbol_name(key_sym),
                    other.kind().as_str()
                ),
            ))),
        }
    }

    fn yield_host_call(
        &mut self,
        host_fn_id: u32,
        args: Vec<ValueId>,
        is_rosetta: bool,
        out_of_time: bool,
    ) -> Control {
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
        Control::Idle(StepOutcome::YieldHostCall {
            host_fn_id,
            args,
            region_id,
            is_rosetta,
        })
    }

    fn yield_host_proc_call(
        &mut self,
        realm_id: u16,
        handle_id: u32,
        args: Vec<ValueId>,
    ) -> Control {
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

    fn yield_read_field(&mut self, handle: HostHandle, key: SymbolId) -> Control {
        let origin = OriginId(handle.origin_id);
        if let Some(cached) = self.arena.get_cached_origin_field(origin, key) {
            return Control::Return(cached);
        }
        self.frames.push(Frame::AwaitReadField { origin, key });
        Control::Idle(StepOutcome::YieldReadField {
            handle,
            key: self.arena.symbol_name(key).to_owned(),
        })
    }

    fn try_dispatch_trampoline_builtin(
        &mut self,
        name: SymbolId,
        args: &[ValueId],
        tail: bool,
    ) -> Option<Control> {
        if name == self.syms.apply {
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
            return Some(Control::Apply {
                callee,
                args: ArgBuf::from_vec(flat),
                tail,
            });
        }
        if name == self.syms.values {
            return Some(Control::ReturnValues(args.to_vec()));
        }
        if name == self.syms.raise {
            return Some(Control::Raise(RaisedValue::Scheme(args[0])));
        }
        if name == self.syms.raise_continuable {
            return Some(self.step_raise_continuable(args[0]));
        }
        if name == self.syms.error {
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
            return Some(Control::Raise(RaisedValue::Scheme(obj)));
        }
        if name == self.syms.with_exception_handler {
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
            return Some(Control::Apply {
                callee: thunk,
                args: ArgBuf::empty(),
                tail: false,
            });
        }
        if name == self.syms.force {
            return Some(self.start_force(args[0], tail));
        }
        if name == self.syms.map {
            let (items, t) = self.arena.split_list(args[1]);
            if !matches!(self.arena.slot(t).payload, ValuePayload::Nil) {
                return Some(Control::Raise(RaisedValue::Host(ArrivalError::type_error(
                    "proper list",
                    self.arena.kind(t).as_str(),
                    "map: expected proper list",
                ))));
            }
            if items.is_empty() {
                return Some(Control::Return(self.arena.nil()));
            }
            let input_prov = if self.prov_armed {
                self.arena.prov(args[1])
            } else {
                arrival_core::EMPTY_PROVENANCE
            };
            let first = items[0];
            let proc = args[0];
            let cap = items.len();
            self.frames.push(Frame::MapStep {
                proc,
                inputs: items,
                idx: 0,
                acc: Vec::with_capacity(cap),
                input_prov,
            });
            return Some(Control::Apply {
                callee: proc,
                args: ArgBuf::from_1(first),
                tail: false,
            });
        }
        if name == self.syms.filter {
            let (items, t) = self.arena.split_list(args[1]);
            if !matches!(self.arena.slot(t).payload, ValuePayload::Nil) {
                return Some(Control::Raise(RaisedValue::Host(ArrivalError::type_error(
                    "proper list",
                    self.arena.kind(t).as_str(),
                    "filter: expected proper list",
                ))));
            }
            if items.is_empty() {
                return Some(Control::Return(self.arena.nil()));
            }
            let input_prov = if self.prov_armed {
                self.arena.prov(args[1])
            } else {
                arrival_core::EMPTY_PROVENANCE
            };
            let first = items[0];
            let proc = args[0];
            let cap = items.len() / 2 + 1;
            self.frames.push(Frame::FilterStep {
                proc,
                inputs: items,
                idx: 0,
                acc: Vec::with_capacity(cap),
                current_item: first,
                input_prov,
            });
            return Some(Control::Apply {
                callee: proc,
                args: ArgBuf::from_1(first),
                tail: false,
            });
        }
        if name == self.syms.fold || name == self.syms.foldl {
            let (items, t) = self.arena.split_list(args[2]);
            if !matches!(self.arena.slot(t).payload, ValuePayload::Nil) {
                return Some(Control::Raise(RaisedValue::Host(ArrivalError::type_error(
                    "proper list",
                    self.arena.kind(t).as_str(),
                    "fold: expected proper list",
                ))));
            }
            if items.is_empty() {
                return Some(Control::Return(args[1]));
            }
            let input_prov = if self.prov_armed {
                self.arena.prov(args[2])
            } else {
                arrival_core::EMPTY_PROVENANCE
            };
            let first = items[0];
            let proc = args[0];
            let init = args[1];
            self.frames.push(Frame::FoldStep {
                proc,
                inputs: items,
                idx: 0,
                input_prov,
            });
            return Some(Control::Apply {
                callee: proc,
                args: ArgBuf::from_2(init, first),
                tail: false,
            });
        }
        if name == self.syms.for_each {
            let (items, t) = self.arena.split_list(args[1]);
            if !matches!(self.arena.slot(t).payload, ValuePayload::Nil) {
                return Some(Control::Raise(RaisedValue::Host(ArrivalError::type_error(
                    "proper list",
                    self.arena.kind(t).as_str(),
                    "for-each: expected proper list",
                ))));
            }
            if items.is_empty() {
                return Some(Control::Return(self.arena.void()));
            }
            let first = items[0];
            let proc = args[0];
            self.frames.push(Frame::ForEachStep {
                proc,
                inputs: items,
                idx: 0,
            });
            return Some(Control::Apply {
                callee: proc,
                args: ArgBuf::from_1(first),
                tail: false,
            });
        }
        None
    }

    fn alloc_promise(&mut self, state: PromiseState) -> ValueId {
        let id = u32::try_from(self.promises.len()).expect("promise pool overflow");
        self.promises.push(state);
        self.arena.alloc_opaque_handle(HostHandle {
            realm_id: PROMISE_REALM_ID,
            handle_id: id,
            origin_id: id,
        })
    }

    fn promise_id_of(&self, val: ValueId) -> Option<u32> {
        match self.arena.slot(val).payload {
            ValuePayload::OpaqueHandle(h) if h.realm_id == PROMISE_REALM_ID => Some(h.handle_id),
            _ => None,
        }
    }

    fn start_force(&mut self, val: ValueId, tail: bool) -> Control {
        let Some(pid) = self.promise_id_of(val) else {
            return Control::Return(val);
        };
        let state = self.promises[pid as usize].clone();
        match state {
            PromiseState::Forced(v) => Control::Return(v),
            PromiseState::Delayed { expr, env } => {
                self.frames.push(Frame::ForcePromise {
                    promise_id: pid,
                    is_iterative: false,
                    tail,
                });
                Control::Eval {
                    expr,
                    env,
                    tail: false,
                }
            }
            PromiseState::DelayedForce { expr, env } => {
                self.frames.push(Frame::ForcePromise {
                    promise_id: pid,
                    is_iterative: true,
                    tail,
                });
                Control::Eval {
                    expr,
                    env,
                    tail: false,
                }
            }
        }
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
        }
    }

    fn step_raise(&mut self, raised: RaisedValue) -> Control {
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
                    let scheme_val = match &raised {
                        RaisedValue::Scheme(v) => *v,
                        RaisedValue::Host(err) => self.host_error_to_scheme(err),
                    };
                    let clause_env = self.envs.alloc_frame(Some(env));
                    let var_name = self.arena.symbol_name(var).to_owned();
                    if let Err(err) = self.envs.bind_once(clause_env, var, scheme_val, &var_name) {
                        return Control::Raise(RaisedValue::Host(err));
                    }
                    return self.start_cond(&clauses, clause_env, tail, Some(raised));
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
                    if let (Some(var), Some(cbody)) = (catch_var, catch_body) {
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
                    if let Some((&handler, rest)) = self.handlers.split_last() {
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
            Frame::TopLevelForms { mut remaining } => {
                self.turn_ran_expr = true;
                let vals = multi.unwrap_or_else(|| vec![val]);
                if remaining.is_empty() {
                    return Control::Idle(StepOutcome::Done(vals));
                }
                let next = remaining.remove(0);
                if !remaining.is_empty() {
                    self.frames.push(Frame::TopLevelForms { remaining });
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
                let next = remaining.remove(0);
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
            Frame::If {
                consequent,
                alternate,
                env,
                tail,
            } => {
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
            } => {
                let name_str = self.arena.symbol_name(name).to_owned();
                let target_env = if split_for_shadow {
                    let next = self.envs.split_for_shadow(env);
                    self.turn_frame = next;
                    next
                } else {
                    env
                };
                if let Err(err) = self.envs.bind_once(target_env, name, val, &name_str) {
                    return Control::Raise(RaisedValue::Host(err));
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
            } => {
                let ValuePayload::Pair {
                    car: first_arg,
                    cdr: rest_list,
                } = self.arena.slot(arg_list).payload
                else {
                    return Control::Apply {
                        callee: val,
                        args: ArgBuf::empty(),
                        tail,
                    };
                };
                self.frames.push(Frame::EvalCallArgs {
                    callee: val,
                    evaluated: ArgBuf::empty(),
                    remaining_list: rest_list,
                    env,
                    tail,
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
            } => {
                evaluated.push(val);
                let ValuePayload::Pair {
                    car: next,
                    cdr: next_rest,
                } = self.arena.slot(remaining_list).payload
                else {
                    return Control::Apply {
                        callee,
                        args: evaluated,
                        tail,
                    };
                };
                self.frames.push(Frame::EvalCallArgs {
                    callee,
                    evaluated,
                    remaining_list: next_rest,
                    env,
                    tail,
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
                let next = remaining.remove(0);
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
                    let val_expr = remaining[0].1;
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
                    evaluated.push((key_val, val));
                    remaining.remove(0);
                    if remaining.is_empty() {
                        return Control::Return(
                            self.arena.alloc_dict(&evaluated, ValueFlags::NONE),
                        );
                    }
                    let next_key = remaining[0].0;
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
                    let next_expr = remaining_exprs.remove(0);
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
                    let next_expr = remaining_exprs.remove(0);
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
            } => {
                if self.is_truthy(val) {
                    if current_clause.len() == 1 {
                        return Control::Return(val);
                    }
                    let arrow_shadowed =
                        self.envs.lookup_cell(env, self.syms.arrow) != LookupResult::Missing
                            && self.chain.door_for(self.syms.arrow).is_none();
                    if current_clause.len() == 3
                        && !arrow_shadowed
                        && self.arena.as_symbol(current_clause[1]) == Some(self.syms.arrow)
                    {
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
                self.start_cond(&rest_clauses, env, tail, fallback_reraise)
            }
            Frame::CondArrow { tested_val, tail } => Control::Apply {
                callee: val,
                args: ArgBuf::from_1(tested_val),
                tail,
            },
            Frame::CaseKey { clauses, env, tail } => {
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
                    let is_else = !else_shadowed
                        && self.arena.as_symbol(c_items[0]) == Some(self.syms.s_else);
                    let matched = if is_else {
                        true
                    } else {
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
                Control::Return(self.arena.void())
            }
            Frame::CaseArrow { key_val, tail } => Control::Apply {
                callee: val,
                args: ArgBuf::from_1(key_val),
                tail,
            },
            Frame::And {
                mut remaining,
                env,
                tail,
            } => {
                if !self.is_truthy(val) {
                    return Control::Return(val);
                }
                let next = remaining.remove(0);
                if remaining.is_empty() {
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
            } => {
                if self.is_truthy(val) {
                    return Control::Return(val);
                }
                let next = remaining.remove(0);
                if remaining.is_empty() {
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
                // Bind next iteration into a fresh sibling frame anchored at outer parent
                // so closures captured on prior iterations stay immutable (Ruling 1a)!
                let parent = self.envs.frame(env).parent();
                let next_env = self.envs.alloc_frame(parent);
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
            Frame::AwaitHostCall { .. } | Frame::AwaitReadField { .. } => {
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
                    });
                    return Control::Apply {
                        callee: proc,
                        args: ArgBuf::from_1(next),
                        tail: false,
                    };
                }
                let list = self.arena.alloc_list(&acc);
                let out = if self.prov_armed && input_prov != arrival_core::EMPTY_PROVENANCE {
                    self.arena.merge_provenance(list, input_prov)
                } else {
                    list
                };
                Control::Return(out)
            }
            Frame::FilterStep {
                proc,
                inputs,
                idx,
                mut acc,
                current_item,
                input_prov,
            } => {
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
                    });
                    return Control::Apply {
                        callee: proc,
                        args: ArgBuf::from_1(next),
                        tail: false,
                    };
                }
                let list = self.arena.alloc_list(&acc);
                let out = if self.prov_armed && input_prov != arrival_core::EMPTY_PROVENANCE {
                    self.arena.merge_provenance(list, input_prov)
                } else {
                    list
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
                    };
                }
                let out = if self.prov_armed && input_prov != arrival_core::EMPTY_PROVENANCE {
                    self.arena.merge_provenance(val, input_prov)
                } else {
                    val
                };
                Control::Return(out)
            }
            Frame::ForEachStep { proc, inputs, idx } => {
                if idx + 1 < inputs.len() {
                    let next = inputs[idx + 1];
                    self.frames.push(Frame::ForEachStep {
                        proc,
                        inputs,
                        idx: idx + 1,
                    });
                    return Control::Apply {
                        callee: proc,
                        args: ArgBuf::from_1(next),
                        tail: false,
                    };
                }
                Control::Return(self.arena.void())
            }
            Frame::ForcePromise {
                promise_id,
                is_iterative,
                tail,
            } => {
                if is_iterative {
                    if let Some(next_pid) = self.promise_id_of(val) {
                        let next_state = self.promises[next_pid as usize].clone();
                        match next_state {
                            PromiseState::Forced(v) => {
                                self.promises[promise_id as usize] = PromiseState::Forced(v);
                                return Control::Return(v);
                            }
                            PromiseState::Delayed { expr, env } => {
                                self.frames.push(Frame::ForcePromise {
                                    promise_id,
                                    is_iterative: false,
                                    tail,
                                });
                                return Control::Eval {
                                    expr,
                                    env,
                                    tail: false,
                                };
                            }
                            PromiseState::DelayedForce { expr, env } => {
                                self.frames.push(Frame::ForcePromise {
                                    promise_id,
                                    is_iterative: true,
                                    tail,
                                });
                                return Control::Eval {
                                    expr,
                                    env,
                                    tail: false,
                                };
                            }
                        }
                    }
                }
                self.promises[promise_id as usize] = PromiseState::Forced(val);
                Control::Return(val)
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
