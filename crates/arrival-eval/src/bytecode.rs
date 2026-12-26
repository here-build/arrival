//! Hybrid bytecode compiler & compact stack VM for pure Arrival Scheme compute.
//!
//! Compiles eligible `LambdaValue`s (fixed-arity) and `(do ...)` loops into compact
//! `Arc<BytecodeChunk>` instruction streams executed by a register-like stack VM with:
//! - 8-byte `Op` instructions (`size_of::<Op>() <= 8`).
//! - Zero-allocation `TailCallSelf` and tight `do` / named-`let` loops.
//! - Fast-path `i64` exact integer arithmetic with full R7RS/Arrival numeric tower
//!   fallback (`AExact` rationals, `E-EXACT-OVERFLOW`, `AInexact` contagion, modulo-by-zero).
//! - Shadowing-safe compilation: super-instructions and `CallNative` are only emitted
//!   when the head symbol resolves to a **sealed** prelude binding with the expected
//!   `NativeProc`; shadowed bindings or unsupported forms return `None` to fall back
//!   transparently to the AST trampoline.
//! - Cooperative `step_budget` / `YieldTimeSlice` / `MAX_VM_FRAMES` enforcement and
//!   full GC-root traceability via [`BytecodeVmState`].

use crate::capability::{EvalContext, HostScheduleBuf, NativeOutcome};
use crate::env::{CompiledResolutionChain, EnvStore, FastOp, FrameId, LookupResult};
use arrival_core::{
    AExact, ArrivalError, BASE_EXT_TAG, ExtensionRegistry, FastIntMap, HostHandle, LambdaValue,
    MAX_SAFE_INT, MIN_SAFE_INT, OriginId, SchemeNumber, SymbolId, ValueArena, ValueFlags, ValueId,
    ValuePayload,
};
use std::cmp::Ordering;
use std::collections::HashSet;
use std::sync::Arc;

/// Maximum nested self-call frames inside the bytecode VM before raising `E-STACK-OVERFLOW`.
/// Heap-allocated (16 bytes per frame, zero Rust call-stack usage), high enough to match
/// Arrival's stackless AST trampoline for deep non-tail recursion (5k+ frames) while still
/// bounding runaway infinite recursion.
pub const MAX_VM_FRAMES: usize = 65_536;

/// Mirror of `trampoline::DOOR_PROC_ID_BIT` to guard against compiling door procs.
const DOOR_PROC_ID_BIT: u32 = 0x8000_0000;

/// Compact bytecode instruction (`<= 8` bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    // Constants & locals
    PushConst(ValueId),
    PushSmallInt(i32),
    PushBool(bool),
    PushNil,
    GetLocal(u16),
    SetLocal(u16),
    GetCapture(u16),
    GetEnv(SymbolId),
    Pop,
    Dup,

    // Control flow
    Jump(u32),
    JumpIfFalse(u32),
    JumpIfTrue(u32),
    Return,

    // Arithmetic / numeric super-instructions
    Add2,
    Sub2,
    Mul2,
    Mod2,
    AddConst(i32),
    SubConst(i32),
    Lt2,
    Le2,
    Gt2,
    Ge2,
    EqNum2,
    LtConst(i32),
    LeConst(i32),
    GtConst(i32),
    GeConst(i32),
    EqConst(i32),
    ZeroP,

    // Lisp & container fast ops
    Not,
    NullP,
    PairP,
    Eq2,
    Car,
    Cdr,
    Cons,
    DictGetKw(SymbolId),
    VectorRef,
    VectorLen,

    // Calls
    CallSelf(u8),
    TailCallSelf(u8),
    CallKnown { const_idx: u16, argc: u8 },
    TailCallKnown { const_idx: u16, argc: u8 },
    CallNative { proc_id: u32, argc: u8 },
}

const _: () = assert!(std::mem::size_of::<Op>() <= 8);

/// Compiled bytecode chunk for a fixed-arity `LambdaValue` or `(do ...)` form.
#[derive(Debug, Clone)]
pub struct BytecodeChunk {
    pub ops: Vec<Op>,
    /// All `ValueId` constants referenced by `Op::PushConst`, `Op::CallKnown`, and
    /// `Op::TailCallKnown` (traced by GC).
    pub consts: Vec<ValueId>,
    /// Immutable captured free-variable values referenced by `Op::GetCapture` (traced by GC).
    pub captures: Vec<ValueId>,
    pub num_params: u16,
    pub num_locals: u16,
    /// If the chunk contains `CallSelf` / `TailCallSelf`, the symbol that must still
    /// resolve to the callee `ValueId` in `closure_env` at call entry.
    pub self_name: Option<SymbolId>,
    /// Sealed bindings assumed by inlined super-instructions or `CallNative` calls.
    /// Checked at entry for `do` chunks (which may be entered from varying `env`s).
    pub sealed_guards: Vec<(SymbolId, ValueId)>,
    /// Non-sealed lexical bindings assumed by `CallKnown` / `GetCapture` / constant folding
    /// in `do` chunks (checked at entry since `do` chunks may be entered from varying `env`s).
    pub env_guards: Vec<(SymbolId, ValueId)>,
}

/// Call frame pushed by `Op::CallSelf` or `Op::CallKnown`.
#[derive(Debug, Clone)]
pub struct VmFrame {
    pub chunk: Arc<BytecodeChunk>,
    pub closure_env: FrameId,
    pub bp: usize,
    pub pc: usize,
}

/// Resumable bytecode VM state stored in `Frame::ResumeBytecode` across
/// `YieldTimeSlice`, `YieldReadField`, `YieldHostCall`, or native `TailCall`.
#[derive(Debug, Clone)]
pub struct BytecodeVmState {
    pub chunk: Arc<BytecodeChunk>,
    pub closure_env: FrameId,
    pub vm_stack: Vec<ValueId>,
    pub vm_frames: Vec<VmFrame>,
    pub bp: usize,
    pub pc: usize,
    /// When `true`, resuming into this VM pushes the returned `ValueId` onto `vm_stack`.
    /// When `false`, execution resumes directly at `pc` (e.g. after `YieldTimeSlice`).
    pub push_return_value: bool,
}

impl BytecodeVmState {
    /// Construct initial VM state for calling `chunk` with `args`.
    pub fn new_call(
        chunk: Arc<BytecodeChunk>,
        closure_env: FrameId,
        args: &[ValueId],
        void_id: ValueId,
    ) -> Self {
        let num_locals = chunk.num_locals as usize;
        let mut vm_stack = Vec::with_capacity(num_locals.max(16) + 16);
        vm_stack.extend_from_slice(args);
        if num_locals > args.len() {
            vm_stack.resize(num_locals, void_id);
        }
        Self {
            chunk,
            closure_env,
            vm_stack,
            vm_frames: Vec::with_capacity(16),
            bp: 0,
            pc: 0,
            push_return_value: false,
        }
    }

    /// Visit all GC roots held by this suspended VM state.
    pub fn visit_gc_roots(
        &self,
        mut on_value: impl FnMut(ValueId),
        mut on_frame: impl FnMut(FrameId),
    ) {
        on_frame(self.closure_env);
        for &v in &self.vm_stack {
            on_value(v);
        }
        for &v in &self.chunk.consts {
            on_value(v);
        }
        for &v in &self.chunk.captures {
            on_value(v);
        }
        for frame in &self.vm_frames {
            on_frame(frame.closure_env);
            for &v in &frame.chunk.consts {
                on_value(v);
            }
            for &v in &frame.chunk.captures {
                on_value(v);
            }
        }
    }
}

/// Outcome returned by [`run_vm`] to the enclosing `Evaluator`.
#[derive(Debug)]
pub enum VmExit {
    /// Chunk completed normally with a single return value.
    Done(ValueId),
    /// Slice or budget check fired; caller distinguishes budget exceeded vs `YieldTimeSlice`.
    StepCapHit {
        state: Box<BytecodeVmState>,
        /// True when `vm_steps` hit the cap on a back-edge / call.
        hit_cap: bool,
    },
    /// Runtime error (type error, overflow, stack overflow, unbound var, etc.).
    Raise(ArrivalError),
    /// A `CallNative` returned `NativeOutcome::YieldHostCall`.
    SuspendYieldHostCall {
        state: Box<BytecodeVmState>,
        host_fn_id: u32,
        args: Vec<ValueId>,
        is_rosetta: bool,
    },
    /// `DictGetKw` or `CallNative` needs an async host field read.
    SuspendYieldReadField {
        state: Box<BytecodeVmState>,
        handle: HostHandle,
        origin: OriginId,
        key: SymbolId,
    },
    /// A `CallNative` returned `NativeOutcome::TailCall`, or `CallKnown` / `TailCallKnown`
    /// targeted an uncompilable lambda while caller VM frames remain.
    SuspendTailCall {
        state: Box<BytecodeVmState>,
        callee: ValueId,
        args: Vec<ValueId>,
    },
    /// `TailCallKnown` targeted an uncompilable lambda with no remaining VM caller frames:
    /// transfer directly to AST `Control::Apply` in true tail position.
    DirectTailCall {
        callee: ValueId,
        args: Vec<ValueId>,
    },
}

// ---------------------------------------------------------------------------
// Compiler
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct NamedLoop {
    name: SymbolId,
    slots: Vec<u16>,
    start_pc: u32,
}

#[derive(Debug, Clone, Copy)]
enum LocalBinding {
    /// Stack slot relative to `bp`.
    Slot(u16),
    /// Immutable compile-time exact `i32` integer (`BASE_EXT_TAG`).
    ConstInt(i32),
    /// Immutable compile-time constant `ValueId` (bool, nil, quoted datum, etc.).
    ConstVal(ValueId),
}

/// Recursively scan `exprs` for `(set! target ...)` forms (ignoring `quote`d datums)
/// so constant/copy propagation and flat captures never fold a `set!`-mutated variable.
fn collect_set_targets(arena: &ValueArena, exprs: &[ValueId], out: &mut HashSet<SymbolId>) {
    let mut stack: Vec<ValueId> = exprs.to_vec();
    while let Some(expr) = stack.pop() {
        let ValuePayload::Pair { car: head, cdr: rest } = arena.slot(expr).payload else {
            continue;
        };
        if let Some(head_sym) = arena.as_symbol(head) {
            match arena.symbol_name(head_sym) {
                "quote" => continue,
                "set!" => {
                    let (args, tail) = arena.split_list(rest);
                    if let Some(&first) = args.first()
                        && let Some(target_sym) = arena.as_symbol(first)
                    {
                        out.insert(target_sym);
                    }
                    for &arg in args.iter().skip(1) {
                        stack.push(arg);
                    }
                    if !matches!(arena.slot(tail).payload, ValuePayload::Nil) {
                        stack.push(tail);
                    }
                    continue;
                }
                _ => {}
            }
        }
        stack.push(head);
        let (items, tail) = arena.split_list(rest);
        for item in items {
            stack.push(item);
        }
        if !matches!(arena.slot(tail).payload, ValuePayload::Nil) {
            stack.push(tail);
        }
    }
}

struct Compiler<'a> {
    arena: &'a ValueArena,
    envs: &'a EnvStore,
    chain: &'a CompiledResolutionChain,
    def_env: FrameId,
    track_meta: bool,
    is_do: bool,
    ops: Vec<Op>,
    consts: Vec<ValueId>,
    captures: Vec<ValueId>,
    scopes: Vec<Vec<(SymbolId, LocalBinding)>>,
    next_slot: u16,
    max_locals: u16,
    self_name: Option<SymbolId>,
    self_arity: usize,
    used_self_call: bool,
    named_loops: Vec<NamedLoop>,
    sealed_guards: Vec<(SymbolId, ValueId)>,
    env_guards: Vec<(SymbolId, ValueId)>,
    mutated_vars: HashSet<SymbolId>,
    void_id: ValueId,
}

impl<'a> Compiler<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        arena: &'a ValueArena,
        envs: &'a EnvStore,
        chain: &'a CompiledResolutionChain,
        def_env: FrameId,
        self_name: Option<SymbolId>,
        self_arity: usize,
        track_meta: bool,
        is_do: bool,
        mutated_vars: HashSet<SymbolId>,
    ) -> Self {
        Self {
            arena,
            envs,
            chain,
            def_env,
            track_meta,
            is_do,
            ops: Vec::with_capacity(32),
            consts: Vec::new(),
            captures: Vec::new(),
            scopes: Vec::with_capacity(4),
            next_slot: 0,
            max_locals: 0,
            self_name,
            self_arity,
            used_self_call: false,
            named_loops: Vec::new(),
            sealed_guards: Vec::new(),
            env_guards: Vec::new(),
            mutated_vars,
            void_id: arena.void(),
        }
    }

    fn emit(&mut self, op: Op) -> usize {
        let idx = self.ops.len();
        self.ops.push(op);
        idx
    }

    fn intern_const(&mut self, val: ValueId) -> Option<u16> {
        if let Some(pos) = self.consts.iter().position(|&v| v == val) {
            return u16::try_from(pos).ok();
        }
        let idx = u16::try_from(self.consts.len()).ok()?;
        self.consts.push(val);
        Some(idx)
    }

    fn intern_capture(&mut self, val: ValueId) -> Option<u16> {
        if let Some(pos) = self.captures.iter().position(|&v| v == val) {
            return u16::try_from(pos).ok();
        }
        let idx = u16::try_from(self.captures.len()).ok()?;
        self.captures.push(val);
        Some(idx)
    }

    fn emit_const(&mut self, val: ValueId) {
        if !self.consts.contains(&val) {
            self.consts.push(val);
        }
        self.emit(Op::PushConst(val));
    }

    fn emit_const_val(&mut self, val: ValueId) {
        let slot = *self.arena.slot(val);
        if slot.ext_tag == BASE_EXT_TAG {
            match slot.payload {
                ValuePayload::Exact(e)
                    if e.denom() == 1
                        && e.num() >= ValueArena::SMALL_INT_MIN
                        && e.num() <= ValueArena::SMALL_INT_MAX =>
                {
                    self.emit(Op::PushSmallInt(e.num() as i32));
                    return;
                }
                ValuePayload::Bool(b) => {
                    self.emit(Op::PushBool(b));
                    return;
                }
                ValuePayload::Nil => {
                    self.emit(Op::PushNil);
                    return;
                }
                _ => {}
            }
        }
        self.emit_const(val);
    }

    fn record_sealed_guard(&mut self, sym: SymbolId, val: ValueId) {
        if !self.sealed_guards.iter().any(|&(s, _)| s == sym) {
            self.sealed_guards.push((sym, val));
        }
    }

    fn record_env_guard(&mut self, sym: SymbolId, val: ValueId) {
        if !self.env_guards.iter().any(|&(s, _)| s == sym) {
            self.env_guards.push((sym, val));
        }
    }

    fn alloc_slot(&mut self) -> Option<u16> {
        let slot = self.next_slot;
        self.next_slot = self.next_slot.checked_add(1)?;
        if self.next_slot > self.max_locals {
            self.max_locals = self.next_slot;
        }
        Some(slot)
    }

    fn push_scope(&mut self) {
        self.scopes.push(Vec::new());
    }

    fn pop_scope(&mut self, saved_next_slot: u16) {
        self.scopes.pop();
        self.next_slot = saved_next_slot;
    }

    fn bind_local(&mut self, sym: SymbolId, binding: LocalBinding) {
        if let Some(top) = self.scopes.last_mut() {
            top.push((sym, binding));
        }
    }

    fn lookup_local(&self, sym: SymbolId) -> Option<LocalBinding> {
        for scope in self.scopes.iter().rev() {
            for &(s, binding) in scope.iter().rev() {
                if s == sym {
                    return Some(binding);
                }
            }
        }
        None
    }

    fn lookup_named_loop(&self, sym: SymbolId) -> Option<usize> {
        // Innermost named loop wins unless shadowed by a closer local variable.
        // We check locals first at call sites; here we just find the innermost loop.
        for (idx, nl) in self.named_loops.iter().enumerate().rev() {
            if nl.name == sym {
                return Some(idx);
            }
        }
        None
    }

    /// True if `sym` is NOT locally shadowed and resolves in `def_env` as a special form
    /// (either unbound or bound to a sealed `KernelKeyword` matching `sym`).
    fn is_unshadowed_special(&self, sym: SymbolId) -> bool {
        if self.lookup_local(sym).is_some() || self.lookup_named_loop(sym).is_some() {
            return false;
        }
        match self.envs.lookup_with_sealed(self.def_env, sym) {
            None => matches!(
                self.envs.lookup_cell(self.def_env, sym),
                LookupResult::Missing
            ),
            Some((val, true)) => self.arena.as_kernel_keyword(val) == Some(sym),
            Some((_, false)) => false,
        }
    }

    fn extract_i32_literal(&self, expr: ValueId) -> Option<i32> {
        let slot = self.arena.slot(expr);
        if slot.ext_tag != BASE_EXT_TAG {
            return None;
        }
        match slot.payload {
            ValuePayload::Exact(e) if e.denom() == 1 => i32::try_from(e.num()).ok(),
            _ => None,
        }
    }

    /// Recognize an `i32` compile-time constant: either a literal, a constant-propagated
    /// `let` binding (`LocalBinding::ConstInt`), or an immutable sealed / flat-captured
    /// outer integer constant.
    fn extract_i32_const(&mut self, expr: ValueId) -> Option<i32> {
        if let Some(k) = self.extract_i32_literal(expr) {
            return Some(k);
        }
        let ValuePayload::Symbol(sym) = self.arena.slot(expr).payload else {
            return None;
        };
        if let Some(binding) = self.lookup_local(sym) {
            return match binding {
                LocalBinding::ConstInt(k) => Some(k),
                LocalBinding::ConstVal(v) => self.extract_i32_literal(v),
                LocalBinding::Slot(_) => None,
            };
        }
        if self.lookup_named_loop(sym).is_some() {
            return None;
        }
        if let Some((val, true)) = self.envs.lookup_with_sealed(self.def_env, sym) {
            if let Some(k) = self.extract_i32_literal(val) {
                self.record_sealed_guard(sym, val);
                return Some(k);
            }
            return None;
        }
        if !self.mutated_vars.contains(&sym)
            && let LookupResult::Bound(val) = self.envs.lookup_cell(self.def_env, sym)
            && let Some(k) = self.extract_i32_literal(val)
        {
            if self.is_do {
                self.record_env_guard(sym, val);
            }
            return Some(k);
        }
        None
    }

    /// Attempt to classify a non-mutated `let` / `let*` RHS as either a compile-time constant
    /// or a zero-copy alias to an existing immutable local slot.
    fn try_const_or_copy_binding(
        &mut self,
        rhs: ValueId,
        mutated_locals: &HashSet<SymbolId>,
    ) -> Option<LocalBinding> {
        let slot = *self.arena.slot(rhs);
        match slot.payload {
            ValuePayload::Exact(e) => {
                if slot.ext_tag == BASE_EXT_TAG
                    && e.denom() == 1
                    && let Ok(k) = i32::try_from(e.num())
                {
                    return Some(LocalBinding::ConstInt(k));
                }
                Some(LocalBinding::ConstVal(rhs))
            }
            ValuePayload::Bool(_)
            | ValuePayload::Nil
            | ValuePayload::Inexact(_)
            | ValuePayload::String(_)
            | ValuePayload::Char(_)
            | ValuePayload::Keyword(_)
            | ValuePayload::Void => Some(LocalBinding::ConstVal(rhs)),
            ValuePayload::Pair { car: head, cdr: rest } => {
                if let Some(head_sym) = self.arena.as_symbol(head)
                    && self.is_unshadowed_special(head_sym)
                    && self.arena.symbol_name(head_sym) == "quote"
                {
                    let (args, tail) = self.arena.split_list(rest);
                    if matches!(self.arena.slot(tail).payload, ValuePayload::Nil) && args.len() == 1
                    {
                        return Some(LocalBinding::ConstVal(args[0]));
                    }
                }
                None
            }
            ValuePayload::Symbol(sym) => {
                if let Some(existing) = self.lookup_local(sym) {
                    return match existing {
                        LocalBinding::ConstInt(k) => Some(LocalBinding::ConstInt(k)),
                        LocalBinding::ConstVal(v) => Some(LocalBinding::ConstVal(v)),
                        LocalBinding::Slot(src_slot) => {
                            if !mutated_locals.contains(&sym) {
                                Some(LocalBinding::Slot(src_slot))
                            } else {
                                None
                            }
                        }
                    };
                }
                if self.lookup_named_loop(sym).is_some() {
                    return None;
                }
                if let Some((val, true)) = self.envs.lookup_with_sealed(self.def_env, sym) {
                    if self.arena.as_kernel_keyword(val).is_some() {
                        return None;
                    }
                    self.record_sealed_guard(sym, val);
                    if let Some(k) = self.extract_i32_literal(val) {
                        return Some(LocalBinding::ConstInt(k));
                    }
                    return Some(LocalBinding::ConstVal(val));
                }
                if !self.mutated_vars.contains(&sym)
                    && !mutated_locals.contains(&sym)
                    && let LookupResult::Bound(val) = self.envs.lookup_cell(self.def_env, sym)
                {
                    if self.arena.as_kernel_keyword(val).is_some() {
                        return None;
                    }
                    if self.is_do {
                        self.record_env_guard(sym, val);
                    }
                    if let Some(k) = self.extract_i32_literal(val) {
                        return Some(LocalBinding::ConstInt(k));
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn patch_jump(&mut self, patch_idx: usize, target: usize) -> Option<()> {
        let target_u32 = u32::try_from(target).ok()?;
        match &mut self.ops[patch_idx] {
            Op::Jump(t) | Op::JumpIfFalse(t) | Op::JumpIfTrue(t) => {
                *t = target_u32;
                Some(())
            }
            _ => None,
        }
    }

    fn compile_body(&mut self, body: &[ValueId], tail: bool, tail_loop: Option<usize>) -> Option<()> {
        if body.is_empty() {
            self.emit_const(self.void_id);
            return Some(());
        }
        let last_idx = body.len() - 1;
        for (i, &expr) in body.iter().enumerate() {
            let is_last = i == last_idx;
            self.compile_expr(expr, is_last && tail, if is_last { tail_loop } else { None })?;
            if !is_last {
                self.emit(Op::Pop);
            }
        }
        Some(())
    }

    fn compile_expr(&mut self, expr: ValueId, tail: bool, tail_loop: Option<usize>) -> Option<()> {
        let slot = *self.arena.slot(expr);
        match slot.payload {
            ValuePayload::Exact(e) => {
                if slot.ext_tag == BASE_EXT_TAG
                    && e.denom() == 1
                    && e.num() >= ValueArena::SMALL_INT_MIN
                    && e.num() <= ValueArena::SMALL_INT_MAX
                {
                    self.emit(Op::PushSmallInt(e.num() as i32));
                } else {
                    self.emit_const(expr);
                }
                Some(())
            }
            ValuePayload::Bool(b) => {
                if slot.ext_tag == BASE_EXT_TAG {
                    self.emit(Op::PushBool(b));
                } else {
                    self.emit_const(expr);
                }
                Some(())
            }
            ValuePayload::Nil => {
                if slot.ext_tag == BASE_EXT_TAG {
                    self.emit(Op::PushNil);
                } else {
                    self.emit_const(expr);
                }
                Some(())
            }
            ValuePayload::Inexact(_)
            | ValuePayload::String(_)
            | ValuePayload::Char(_)
            | ValuePayload::Keyword(_)
            | ValuePayload::Void => {
                self.emit_const(expr);
                Some(())
            }
            ValuePayload::Symbol(sym) => {
                if let Some(binding) = self.lookup_local(sym) {
                    match binding {
                        LocalBinding::Slot(local_slot) => {
                            self.emit(Op::GetLocal(local_slot));
                        }
                        LocalBinding::ConstInt(k) => {
                            self.emit(Op::PushSmallInt(k));
                        }
                        LocalBinding::ConstVal(val) => {
                            self.emit_const_val(val);
                        }
                    }
                    return Some(());
                }
                // Named-let loop symbol referenced as a first-class value: bail out.
                if self.lookup_named_loop(sym).is_some() {
                    return None;
                }
                // Constant-fold immutable sealed scalar/value bindings when safe.
                if let Some((val, true)) = self.envs.lookup_with_sealed(self.def_env, sym) {
                    if self.arena.as_kernel_keyword(val).is_some() {
                        return None;
                    }
                    self.record_sealed_guard(sym, val);
                    self.emit_const(val);
                    return Some(());
                }
                // Copy-by-value flat capture for initialized, non-mutated lexical bindings.
                if !self.mutated_vars.contains(&sym)
                    && let LookupResult::Bound(val) = self.envs.lookup_cell(self.def_env, sym)
                {
                    if self.arena.as_kernel_keyword(val).is_some() {
                        return None;
                    }
                    if self.is_do {
                        self.record_env_guard(sym, val);
                    }
                    if let Some(idx) = self.intern_capture(val) {
                        self.emit(Op::GetCapture(idx));
                        return Some(());
                    }
                }
                self.emit(Op::GetEnv(sym));
                Some(())
            }
            ValuePayload::Pair { car: head, cdr: arg_list } => {
                let (args, list_tail) = self.arena.split_list(arg_list);
                if !matches!(self.arena.slot(list_tail).payload, ValuePayload::Nil) {
                    return None;
                }

                // Keyword accessor: `(:kw target)`
                if let ValuePayload::Keyword(kw_sym) = self.arena.slot(head).payload {
                    if args.len() == 1 {
                        self.compile_expr(args[0], false, None)?;
                        self.emit(Op::DictGetKw(kw_sym));
                        return Some(());
                    }
                    return None;
                }

                let head_sym = self.arena.as_symbol(head)?;

                // Check special forms (only when unshadowed!)
                if self.is_unshadowed_special(head_sym) {
                    match self.arena.symbol_name(head_sym) {
                        "quote" => {
                            if args.len() != 1 {
                                return None;
                            }
                            self.emit_const(args[0]);
                            return Some(());
                        }
                        "if" => return self.compile_if(&args, tail, tail_loop),
                        "when" => return self.compile_when_unless(&args, tail, tail_loop, true),
                        "unless" => return self.compile_when_unless(&args, tail, tail_loop, false),
                        "begin" => return self.compile_body(&args, tail, tail_loop),
                        "and" => return self.compile_and(&args, tail, tail_loop),
                        "or" => return self.compile_or(&args, tail, tail_loop),
                        "let" => return self.compile_let(&args, tail, tail_loop, false),
                        "let*" => return self.compile_let(&args, tail, tail_loop, true),
                        "do" => return self.compile_do_form(&args, tail, tail_loop),
                        // Unsupported special forms -> bail out to AST trampoline.
                        "lambda" | "case-lambda" | "define" | "letrec" | "letrec*"
                        | "cond" | "case" | "while" | "guard" | "try" | "quasiquote"
                        | "unquote" | "unquote-splicing" | "set!" | "set-car!" | "set-cdr!"
                        | "vector-set!" | "string-set!" | "call/cc"
                        | "call-with-current-continuation" | "dynamic-wind"
                        | "define-syntax" | "define-syntax-rule" | "syntax-error"
                        | "__srfi26-syntax-error$" | "__case-lambda-dispatch$" => {
                            return None;
                        }
                        _ => {}
                    }
                }

                // Local variable in head position -> dynamic call, bail out.
                if self.lookup_local(head_sym).is_some() {
                    return None;
                }

                // Tail call to an active named-let loop?
                if let Some(loop_idx) = self.lookup_named_loop(head_sym) {
                    if tail_loop != Some(loop_idx) {
                        return None;
                    }
                    let nl = self.named_loops[loop_idx].clone();
                    if args.len() != nl.slots.len() {
                        return None;
                    }
                    for &arg in &args {
                        self.compile_expr(arg, false, None)?;
                    }
                    for &slot in nl.slots.iter().rev() {
                        self.emit(Op::SetLocal(slot));
                    }
                    self.emit(Op::Jump(nl.start_pc));
                    return Some(());
                }

                // Self-recursion?
                if self.self_name == Some(head_sym) {
                    if args.len() != self.self_arity || args.len() > u8::MAX as usize {
                        return None;
                    }
                    for &arg in &args {
                        self.compile_expr(arg, false, None)?;
                    }
                    self.used_self_call = true;
                    if tail {
                        self.emit(Op::TailCallSelf(args.len() as u8));
                    } else {
                        self.emit(Op::CallSelf(args.len() as u8));
                    }
                    return Some(());
                }

                // Sealed prelude native proc vs known fixed-arity lambda call.
                if let Some((val, true)) = self.envs.lookup_with_sealed(self.def_env, head_sym)
                    && self.arena.as_native_proc(val).is_some()
                {
                    return self.compile_sealed_native_call(head_sym, &args);
                }
                self.compile_known_lambda_call(head_sym, &args, tail)
            }
            // Vector/dict literals evaluate elements in Arrival; bail out to AST trampoline.
            _ => None,
        }
    }

    fn compile_if(&mut self, args: &[ValueId], tail: bool, tail_loop: Option<usize>) -> Option<()> {
        if args.len() != 2 && args.len() != 3 {
            return None;
        }
        self.compile_expr(args[0], false, None)?;
        let jf = self.emit(Op::JumpIfFalse(0));
        self.compile_expr(args[1], tail, tail_loop)?;
        let jend = self.emit(Op::Jump(0));
        let else_pc = self.ops.len();
        self.patch_jump(jf, else_pc)?;
        if args.len() == 3 {
            self.compile_expr(args[2], tail, tail_loop)?;
        } else {
            self.emit_const(self.void_id);
        }
        let end_pc = self.ops.len();
        self.patch_jump(jend, end_pc)?;
        Some(())
    }

    fn compile_when_unless(
        &mut self,
        args: &[ValueId],
        tail: bool,
        tail_loop: Option<usize>,
        is_when: bool,
    ) -> Option<()> {
        if args.len() < 2 {
            return None;
        }
        self.compile_expr(args[0], false, None)?;
        let jskip = if is_when {
            self.emit(Op::JumpIfFalse(0))
        } else {
            self.emit(Op::JumpIfTrue(0))
        };
        self.compile_body(&args[1..], tail, tail_loop)?;
        let jend = self.emit(Op::Jump(0));
        let skip_pc = self.ops.len();
        self.patch_jump(jskip, skip_pc)?;
        self.emit_const(self.void_id);
        let end_pc = self.ops.len();
        self.patch_jump(jend, end_pc)?;
        Some(())
    }

    fn compile_and(
        &mut self,
        args: &[ValueId],
        tail: bool,
        tail_loop: Option<usize>,
    ) -> Option<()> {
        if args.is_empty() {
            self.emit(Op::PushBool(true));
            return Some(());
        }
        if args.len() == 1 {
            return self.compile_expr(args[0], tail, tail_loop);
        }
        let mut exit_jumps = Vec::with_capacity(args.len() - 1);
        for &arg in &args[..args.len() - 1] {
            self.compile_expr(arg, false, None)?;
            self.emit(Op::Dup);
            exit_jumps.push(self.emit(Op::JumpIfFalse(0)));
            self.emit(Op::Pop);
        }
        self.compile_expr(*args.last().unwrap(), tail, tail_loop)?;
        let end_pc = self.ops.len();
        for j in exit_jumps {
            self.patch_jump(j, end_pc)?;
        }
        Some(())
    }

    fn compile_or(
        &mut self,
        args: &[ValueId],
        tail: bool,
        tail_loop: Option<usize>,
    ) -> Option<()> {
        if args.is_empty() {
            self.emit(Op::PushBool(false));
            return Some(());
        }
        if args.len() == 1 {
            return self.compile_expr(args[0], tail, tail_loop);
        }
        let mut exit_jumps = Vec::with_capacity(args.len() - 1);
        for &arg in &args[..args.len() - 1] {
            self.compile_expr(arg, false, None)?;
            self.emit(Op::Dup);
            exit_jumps.push(self.emit(Op::JumpIfTrue(0)));
            self.emit(Op::Pop);
        }
        self.compile_expr(*args.last().unwrap(), tail, tail_loop)?;
        let end_pc = self.ops.len();
        for j in exit_jumps {
            self.patch_jump(j, end_pc)?;
        }
        Some(())
    }

    fn compile_let(
        &mut self,
        args: &[ValueId],
        tail: bool,
        tail_loop: Option<usize>,
        is_star: bool,
    ) -> Option<()> {
        if args.len() < 2 {
            return None;
        }
        let (named, bind_idx, body_idx) = if !is_star
            && let Some(loop_sym) = self.arena.as_symbol(args[0])
        {
            if args.len() < 3 {
                return None;
            }
            (Some(loop_sym), 1, 2)
        } else {
            (None, 0, 1)
        };

        let (binding_forms, b_tail) = self.arena.split_list(args[bind_idx]);
        if !matches!(self.arena.slot(b_tail).payload, ValuePayload::Nil) {
            return None;
        }
        let mut names = Vec::with_capacity(binding_forms.len());
        let mut exprs = Vec::with_capacity(binding_forms.len());
        for bf in binding_forms {
            let (pair, p_tail) = self.arena.split_list(bf);
            if !matches!(self.arena.slot(p_tail).payload, ValuePayload::Nil) || pair.len() != 2 {
                return None;
            }
            let sym = self.arena.as_symbol(pair[0])?;
            if !is_star && names.contains(&sym) {
                return None;
            }
            names.push(sym);
            exprs.push(pair[1]);
        }
        let body = &args[body_idx..];
        let saved_next_slot = self.next_slot;

        if is_star {
            let mut mutated_locals = HashSet::new();
            collect_set_targets(self.arena, &exprs, &mut mutated_locals);
            collect_set_targets(self.arena, body, &mut mutated_locals);
            self.push_scope();
            for (&sym, &init_expr) in names.iter().zip(exprs.iter()) {
                if !mutated_locals.contains(&sym)
                    && let Some(binding) =
                        self.try_const_or_copy_binding(init_expr, &mutated_locals)
                {
                    self.bind_local(sym, binding);
                    continue;
                }
                self.compile_expr(init_expr, false, None)?;
                let slot = self.alloc_slot()?;
                self.emit(Op::SetLocal(slot));
                self.bind_local(sym, LocalBinding::Slot(slot));
            }
            let res = self.compile_body(body, tail, tail_loop);
            self.pop_scope(saved_next_slot);
            return res;
        }

        // Regular parallel `let`: constant & copy propagation for non-mutated bindings.
        if named.is_none() {
            let mut mutated_locals = HashSet::new();
            collect_set_targets(self.arena, body, &mut mutated_locals);
            let mut resolved_bindings = Vec::with_capacity(names.len());
            let mut runtime_slots = Vec::new();
            for (&sym, &init_expr) in names.iter().zip(exprs.iter()) {
                if !mutated_locals.contains(&sym)
                    && let Some(binding) =
                        self.try_const_or_copy_binding(init_expr, &mutated_locals)
                {
                    resolved_bindings.push((sym, binding));
                    continue;
                }
                self.compile_expr(init_expr, false, None)?;
                let slot = self.alloc_slot()?;
                runtime_slots.push(slot);
                resolved_bindings.push((sym, LocalBinding::Slot(slot)));
            }
            for &slot in runtime_slots.iter().rev() {
                self.emit(Op::SetLocal(slot));
            }
            self.push_scope();
            for (sym, binding) in resolved_bindings {
                self.bind_local(sym, binding);
            }
            let res = self.compile_body(body, tail, tail_loop);
            self.pop_scope(saved_next_slot);
            return res;
        }

        // Named `let` loop: evaluate all inits in outer scope first; loop vars require mutable slots.
        for &init_expr in &exprs {
            self.compile_expr(init_expr, false, None)?;
        }
        let mut slots = Vec::with_capacity(names.len());
        for _ in 0..names.len() {
            slots.push(self.alloc_slot()?);
        }
        for &slot in slots.iter().rev() {
            self.emit(Op::SetLocal(slot));
        }

        self.push_scope();
        for (&sym, &slot) in names.iter().zip(slots.iter()) {
            self.bind_local(sym, LocalBinding::Slot(slot));
        }

        let loop_name = named.unwrap();
        let start_pc = u32::try_from(self.ops.len()).ok()?;
        let loop_idx = self.named_loops.len();
        self.named_loops.push(NamedLoop {
            name: loop_name,
            slots,
            start_pc,
        });
        let res = self.compile_body(body, tail, Some(loop_idx));
        self.named_loops.pop();
        self.pop_scope(saved_next_slot);
        res
    }

    fn compile_do_form(
        &mut self,
        args: &[ValueId],
        tail: bool,
        tail_loop: Option<usize>,
    ) -> Option<()> {
        if args.len() < 2 {
            return None;
        }
        let (var_specs, v_tail) = self.arena.split_list(args[0]);
        if !matches!(self.arena.slot(v_tail).payload, ValuePayload::Nil) {
            return None;
        }
        let mut names = Vec::with_capacity(var_specs.len());
        let mut inits = Vec::with_capacity(var_specs.len());
        let mut steps: Vec<Option<ValueId>> = Vec::with_capacity(var_specs.len());
        for spec in var_specs {
            let (s_items, s_tail) = self.arena.split_list(spec);
            if !matches!(self.arena.slot(s_tail).payload, ValuePayload::Nil)
                || (s_items.len() != 2 && s_items.len() != 3)
            {
                return None;
            }
            let sym = self.arena.as_symbol(s_items[0])?;
            if names.contains(&sym) {
                return None;
            }
            names.push(sym);
            inits.push(s_items[1]);
            steps.push(s_items.get(2).copied());
        }
        let (test_items, t_tail) = self.arena.split_list(args[1]);
        if !matches!(self.arena.slot(t_tail).payload, ValuePayload::Nil) || test_items.is_empty() {
            return None;
        }
        let test_expr = test_items[0];
        let result_exprs = &test_items[1..];
        let commands = &args[2..];

        let saved_next_slot = self.next_slot;

        // Evaluate all inits in outer scope.
        for &init_expr in &inits {
            self.compile_expr(init_expr, false, None)?;
        }
        let mut slots = Vec::with_capacity(names.len());
        for _ in 0..names.len() {
            slots.push(self.alloc_slot()?);
        }
        for &slot in slots.iter().rev() {
            self.emit(Op::SetLocal(slot));
        }

        self.push_scope();
        for (&sym, &slot) in names.iter().zip(slots.iter()) {
            self.bind_local(sym, LocalBinding::Slot(slot));
        }

        let loop_start = u32::try_from(self.ops.len()).ok()?;
        self.compile_expr(test_expr, false, None)?;
        let exit_jump = self.emit(Op::JumpIfTrue(0));

        // Body commands (results discarded).
        for &cmd in commands {
            self.compile_expr(cmd, false, None)?;
            self.emit(Op::Pop);
        }

        // Parallel step updates: evaluate all step exprs first, then store in reverse order.
        let mut stepped_slots = Vec::with_capacity(slots.len());
        for (&slot, &step_opt) in slots.iter().zip(steps.iter()) {
            if let Some(step_expr) = step_opt {
                self.compile_expr(step_expr, false, None)?;
                stepped_slots.push(slot);
            }
        }
        for &slot in stepped_slots.iter().rev() {
            self.emit(Op::SetLocal(slot));
        }

        self.emit(Op::Jump(loop_start));

        let done_pc = self.ops.len();
        self.patch_jump(exit_jump, done_pc)?;

        let res = if result_exprs.is_empty() {
            self.emit_const(self.void_id);
            Some(())
        } else {
            self.compile_body(result_exprs, tail, tail_loop)
        };
        self.pop_scope(saved_next_slot);
        res
    }

    fn compile_sealed_native_call(&mut self, head_sym: SymbolId, args: &[ValueId]) -> Option<()> {
        let (val, is_sealed) = self.envs.lookup_with_sealed(self.def_env, head_sym)?;
        if !is_sealed {
            return None;
        }
        let np = self.arena.as_native_proc(val)?;
        if (np.proc_id & DOOR_PROC_ID_BIT) != 0 {
            return None;
        }
        let argc = args.len();
        if argc < np.min_arity as usize {
            return None;
        }
        if let Some(max) = np.max_arity
            && argc > max as usize
        {
            return None;
        }

        let np_name = self.arena.symbol_name(np.name);
        // Never bypass trampoline builtins or plain-dict-batching natives.
        if is_trampoline_builtin_name(np_name) || is_plain_dict_batch_native_name(np_name) {
            return None;
        }
        if self.track_meta && np_name == "gensym" {
            return None;
        }

        self.record_sealed_guard(head_sym, val);

        let fast_op = self.chain.fast_op(np.proc_id);
        match (fast_op, argc) {
            (FastOp::Add, 2) => {
                if let Some(k) = self.extract_i32_const(args[1]) {
                    self.compile_expr(args[0], false, None)?;
                    self.emit(Op::AddConst(k));
                    return Some(());
                }
                if let Some(k) = self.extract_i32_const(args[0]) {
                    self.compile_expr(args[1], false, None)?;
                    self.emit(Op::AddConst(k));
                    return Some(());
                }
                self.compile_expr(args[0], false, None)?;
                self.compile_expr(args[1], false, None)?;
                self.emit(Op::Add2);
                return Some(());
            }
            (FastOp::Sub, 2) => {
                if let Some(k) = self.extract_i32_const(args[1]) {
                    self.compile_expr(args[0], false, None)?;
                    self.emit(Op::SubConst(k));
                    return Some(());
                }
                self.compile_expr(args[0], false, None)?;
                self.compile_expr(args[1], false, None)?;
                self.emit(Op::Sub2);
                return Some(());
            }
            (FastOp::Mul, 2) => {
                self.compile_expr(args[0], false, None)?;
                self.compile_expr(args[1], false, None)?;
                self.emit(Op::Mul2);
                return Some(());
            }
            (FastOp::Modulo, 2) => {
                self.compile_expr(args[0], false, None)?;
                self.compile_expr(args[1], false, None)?;
                self.emit(Op::Mod2);
                return Some(());
            }
            (FastOp::NumLt, 2) => {
                if let Some(k) = self.extract_i32_const(args[1]) {
                    self.compile_expr(args[0], false, None)?;
                    self.emit(Op::LtConst(k));
                    return Some(());
                }
                self.compile_expr(args[0], false, None)?;
                self.compile_expr(args[1], false, None)?;
                self.emit(Op::Lt2);
                return Some(());
            }
            (FastOp::NumLe, 2) => {
                if let Some(k) = self.extract_i32_const(args[1]) {
                    self.compile_expr(args[0], false, None)?;
                    self.emit(Op::LeConst(k));
                    return Some(());
                }
                self.compile_expr(args[0], false, None)?;
                self.compile_expr(args[1], false, None)?;
                self.emit(Op::Le2);
                return Some(());
            }
            (FastOp::NumGt, 2) => {
                if let Some(k) = self.extract_i32_const(args[1]) {
                    self.compile_expr(args[0], false, None)?;
                    self.emit(Op::GtConst(k));
                    return Some(());
                }
                self.compile_expr(args[0], false, None)?;
                self.compile_expr(args[1], false, None)?;
                self.emit(Op::Gt2);
                return Some(());
            }
            (FastOp::NumGe, 2) => {
                if let Some(k) = self.extract_i32_const(args[1]) {
                    self.compile_expr(args[0], false, None)?;
                    self.emit(Op::GeConst(k));
                    return Some(());
                }
                self.compile_expr(args[0], false, None)?;
                self.compile_expr(args[1], false, None)?;
                self.emit(Op::Ge2);
                return Some(());
            }
            (FastOp::NumEq, 2) => {
                if let Some(k) = self.extract_i32_const(args[1]) {
                    self.compile_expr(args[0], false, None)?;
                    self.emit(Op::EqConst(k));
                    return Some(());
                }
                if let Some(k) = self.extract_i32_const(args[0]) {
                    self.compile_expr(args[1], false, None)?;
                    self.emit(Op::EqConst(k));
                    return Some(());
                }
                self.compile_expr(args[0], false, None)?;
                self.compile_expr(args[1], false, None)?;
                self.emit(Op::EqNum2);
                return Some(());
            }
            (FastOp::ZeroP, 1) => {
                self.compile_expr(args[0], false, None)?;
                self.emit(Op::ZeroP);
                return Some(());
            }
            (FastOp::Not, 1) => {
                self.compile_expr(args[0], false, None)?;
                self.emit(Op::Not);
                return Some(());
            }
            (FastOp::NullP, 1) => {
                self.compile_expr(args[0], false, None)?;
                self.emit(Op::NullP);
                return Some(());
            }
            (FastOp::PairP, 1) => {
                self.compile_expr(args[0], false, None)?;
                self.emit(Op::PairP);
                return Some(());
            }
            (FastOp::EqP, 2) => {
                self.compile_expr(args[0], false, None)?;
                self.compile_expr(args[1], false, None)?;
                self.emit(Op::Eq2);
                return Some(());
            }
            (FastOp::Car, 1) => {
                self.compile_expr(args[0], false, None)?;
                self.emit(Op::Car);
                return Some(());
            }
            (FastOp::Cdr, 1) => {
                self.compile_expr(args[0], false, None)?;
                self.emit(Op::Cdr);
                return Some(());
            }
            (FastOp::Cons, 2) => {
                self.compile_expr(args[0], false, None)?;
                self.compile_expr(args[1], false, None)?;
                self.emit(Op::Cons);
                return Some(());
            }
            _ => {}
        }

        if np_name == "vector-ref" && argc == 2 && self.chain.lookup(np.name) == Some(val) {
            self.compile_expr(args[0], false, None)?;
            self.compile_expr(args[1], false, None)?;
            self.emit(Op::VectorRef);
            return Some(());
        }
        if np_name == "vector-length" && argc == 1 && self.chain.lookup(np.name) == Some(val) {
            self.compile_expr(args[0], false, None)?;
            self.emit(Op::VectorLen);
            return Some(());
        }

        // General sealed NativeProc call.
        if argc > u8::MAX as usize {
            return None;
        }
        if self.chain.native(np.proc_id).is_none() {
            return None;
        }
        for &arg in args {
            self.compile_expr(arg, false, None)?;
        }
        self.emit(Op::CallNative {
            proc_id: np.proc_id,
            argc: argc as u8,
        });
        Some(())
    }

    fn compile_known_lambda_call(
        &mut self,
        head_sym: SymbolId,
        args: &[ValueId],
        tail: bool,
    ) -> Option<()> {
        if self.mutated_vars.contains(&head_sym) {
            return None;
        }
        let callee_id = self.envs.lookup(self.def_env, head_sym)?;
        let lam = self.arena.as_lambda(callee_id)?;
        if lam.rest_param.is_some()
            || lam.params.len() != args.len()
            || args.len() > u8::MAX as usize
        {
            return None;
        }
        if self.is_do {
            self.record_env_guard(head_sym, callee_id);
        }
        let const_idx = self.intern_const(callee_id)?;
        for &arg in args {
            self.compile_expr(arg, false, None)?;
        }
        if tail {
            self.emit(Op::TailCallKnown {
                const_idx,
                argc: args.len() as u8,
            });
        } else {
            self.emit(Op::CallKnown {
                const_idx,
                argc: args.len() as u8,
            });
        }
        Some(())
    }
}

fn is_trampoline_builtin_name(name: &str) -> bool {
    matches!(
        name,
        "apply"
            | "values"
            | "raise"
            | "raise-continuable"
            | "error"
            | "with-exception-handler"
            | "map"
            | "filter"
            | "fold"
            | "foldl"
            | "for-each"
    )
}

fn is_plain_dict_batch_native_name(name: &str) -> bool {
    matches!(
        name,
        "dict-ref"
            | "dict-keys"
            | "@keys"
            | "dict-values"
            | "dict-count"
            | "dict->alist"
            | "dict-has-key?"
            | "dict-has?"
            | "keys"
            | "vals"
            | "assoc"
            | "dissoc"
            | "dict-assoc"
            | "dict-dissoc"
            | "deep-merge"
            | "merge"
            | "dict-merge"
            | "join-by"
    )
}

/// Compile a fixed-arity [`LambdaValue`] into a [`BytecodeChunk`].
/// Returns `None` if the lambda uses any unsupported form or shadowed primitives.
pub fn compile_lambda(
    arena: &ValueArena,
    envs: &EnvStore,
    chain: &CompiledResolutionChain,
    lam: &LambdaValue,
    track_meta: bool,
) -> Option<Arc<BytecodeChunk>> {
    if lam.rest_param.is_some() || lam.body.is_empty() || lam.params.len() > u8::MAX as usize {
        return None;
    }
    // Reject duplicate parameter names so AST trampoline raises the exact RedefinitionError.
    for i in 1..lam.params.len() {
        if lam.params[..i].contains(&lam.params[i]) {
            return None;
        }
    }

    let def_env = FrameId(lam.env_id);
    let mut mutated_vars = HashSet::new();
    collect_set_targets(arena, &lam.body, &mut mutated_vars);
    let mut c = Compiler::new(
        arena,
        envs,
        chain,
        def_env,
        lam.name,
        lam.params.len(),
        track_meta,
        false,
        mutated_vars,
    );
    c.push_scope();
    for &p in &lam.params {
        let slot = c.alloc_slot()?;
        c.bind_local(p, LocalBinding::Slot(slot));
    }
    c.compile_body(&lam.body, true, None)?;
    c.emit(Op::Return);

    Some(Arc::new(BytecodeChunk {
        ops: c.ops,
        consts: c.consts,
        captures: c.captures,
        num_params: lam.params.len() as u16,
        num_locals: c.max_locals,
        self_name: if c.used_self_call { lam.name } else { None },
        sealed_guards: c.sealed_guards,
        env_guards: c.env_guards,
    }))
}

/// Compile a standalone `(do ...)` form into a [`BytecodeChunk`].
/// Returns `None` if the `do` form is malformed or uses unsupported forms.
pub fn compile_do(
    arena: &ValueArena,
    envs: &EnvStore,
    chain: &CompiledResolutionChain,
    do_args: &[ValueId],
    env: FrameId,
    track_meta: bool,
) -> Option<Arc<BytecodeChunk>> {
    let mut mutated_vars = HashSet::new();
    collect_set_targets(arena, do_args, &mut mutated_vars);
    let mut c = Compiler::new(
        arena,
        envs,
        chain,
        env,
        None,
        0,
        track_meta,
        true,
        mutated_vars,
    );
    c.compile_do_form(do_args, true, None)?;
    c.emit(Op::Return);

    Some(Arc::new(BytecodeChunk {
        ops: c.ops,
        consts: c.consts,
        captures: c.captures,
        num_params: 0,
        num_locals: c.max_locals,
        self_name: None,
        sealed_guards: c.sealed_guards,
        env_guards: c.env_guards,
    }))
}

/// Verify that every sealed and lexical guard baked into `chunk` still resolves identically in `env`.
#[inline]
pub fn verify_sealed_guards(envs: &EnvStore, env: FrameId, chunk: &BytecodeChunk) -> bool {
    for &(sym, expected_val) in &chunk.sealed_guards {
        match envs.lookup_with_sealed(env, sym) {
            Some((v, true)) if v == expected_val => {}
            _ => return false,
        }
    }
    for &(sym, expected_val) in &chunk.env_guards {
        if envs.lookup(env, sym) != Some(expected_val) {
            return false;
        }
    }
    true
}

// ---------------------------------------------------------------------------
// Stack VM Execution
// ---------------------------------------------------------------------------

/// Context passed into [`run_vm`] from `Evaluator`.
pub struct VmExecCtx<'a> {
    pub arena: &'a mut ValueArena,
    pub envs: &'a mut EnvStore,
    pub chain: &'a CompiledResolutionChain,
    pub extensions: &'a ExtensionRegistry,
    pub host_schedule: &'a mut HostScheduleBuf,
    pub bytecode_cache: &'a mut FastIntMap<ValueId, Option<Arc<BytecodeChunk>>>,
    pub turn_frame: FrameId,
    pub strict: bool,
    pub emit_meta: bool,
    pub track_meta: bool,
    pub step_cap: u64,
}

#[inline]
fn compile_or_get_bytecode(
    ctx: &mut VmExecCtx<'_>,
    callee_id: ValueId,
) -> Option<(Arc<BytecodeChunk>, FrameId)> {
    let lam = ctx.arena.as_lambda(callee_id)?;
    if lam.rest_param.is_some() {
        return None;
    }
    let lam_env_id = FrameId(lam.env_id);
    let chunk = if let Some(cached) = ctx.bytecode_cache.get(&callee_id) {
        cached.clone()?
    } else {
        let compiled = compile_lambda(ctx.arena, ctx.envs, ctx.chain, lam, ctx.track_meta);
        ctx.bytecode_cache.insert(callee_id, compiled.clone());
        compiled?
    };
    if let Some(self_sym) = chunk.self_name
        && ctx.envs.lookup(lam_env_id, self_sym) != Some(callee_id)
    {
        return None;
    }
    Some((chunk, lam_env_id))
}

/// Execute `state` until completion, runtime error, host suspension, or `step_cap` steps.
///
/// Updates `*steps_taken` with the exact number of back-edges / calls executed in this run.
pub fn run_vm(
    mut state: BytecodeVmState,
    ctx: &mut VmExecCtx<'_>,
    steps_taken: &mut u64,
) -> VmExit {
    let mut cur_chunk = Arc::clone(&state.chunk);
    let mut cur_closure_env = state.closure_env;
    let void_id = ctx.arena.void();
    let step_cap = ctx.step_cap;

    let mut pc = state.pc;
    let mut bp = state.bp;
    let mut vm_steps: u64 = 0;

    macro_rules! flush_and_return {
        ($exit:expr) => {{
            *steps_taken = vm_steps;
            return $exit;
        }};
    }

    macro_rules! save_state {
        ($push_ret:expr) => {{
            state.chunk = cur_chunk;
            state.closure_env = cur_closure_env;
            state.pc = pc;
            state.bp = bp;
            state.push_return_value = $push_ret;
            Box::new(state)
        }};
    }

    loop {
        let op = cur_chunk.ops[pc];
        pc += 1;

        match op {
            Op::PushConst(vid) => {
                state.vm_stack.push(vid);
            }
            Op::PushSmallInt(n) => {
                let vid = match ctx.arena.alloc_exact_int(n as i64) {
                    Ok(v) => v,
                    Err(e) => flush_and_return!(VmExit::Raise(e)),
                };
                state.vm_stack.push(vid);
            }
            Op::PushBool(b) => {
                state.vm_stack.push(ctx.arena.bool_val(b));
            }
            Op::PushNil => {
                state.vm_stack.push(ctx.arena.nil());
            }
            Op::GetLocal(slot) => {
                let val = state.vm_stack[bp + slot as usize];
                state.vm_stack.push(val);
            }
            Op::SetLocal(slot) => {
                let val = state.vm_stack.pop().expect("vm stack underflow on SetLocal");
                state.vm_stack[bp + slot as usize] = val;
            }
            Op::GetCapture(idx) => {
                let val = cur_chunk.captures[idx as usize];
                state.vm_stack.push(val);
            }
            Op::GetEnv(sym) => match ctx.envs.lookup_cell(cur_closure_env, sym) {
                LookupResult::Bound(v) => state.vm_stack.push(v),
                LookupResult::Uninitialized => {
                    let name = ctx.arena.symbol_name(sym).to_owned();
                    flush_and_return!(VmExit::Raise(ArrivalError::unbound(format!(
                        "{name} (referenced before initialization)"
                    ))));
                }
                LookupResult::Missing => {
                    let name = ctx.arena.symbol_name(sym).to_owned();
                    flush_and_return!(VmExit::Raise(ArrivalError::unbound(name)));
                }
            },
            Op::Pop => {
                state.vm_stack.pop();
            }
            Op::Dup => {
                let top = *state.vm_stack.last().expect("vm stack underflow on Dup");
                state.vm_stack.push(top);
            }
            Op::Jump(target) => {
                let target_usize = target as usize;
                let is_back_edge = target_usize < pc;
                pc = target_usize;
                if is_back_edge {
                    vm_steps += 1;
                    if vm_steps >= step_cap {
                        flush_and_return!(VmExit::StepCapHit {
                            state: save_state!(false),
                            hit_cap: true,
                        });
                    }
                }
            }
            Op::JumpIfFalse(target) => {
                let v = state.vm_stack.pop().expect("vm stack underflow on JumpIfFalse");
                if matches!(ctx.arena.slot(v).payload, ValuePayload::Bool(false)) {
                    pc = target as usize;
                }
            }
            Op::JumpIfTrue(target) => {
                let v = state.vm_stack.pop().expect("vm stack underflow on JumpIfTrue");
                if !matches!(ctx.arena.slot(v).payload, ValuePayload::Bool(false)) {
                    pc = target as usize;
                }
            }
            Op::Return => {
                let ret = state.vm_stack.pop().expect("vm stack underflow on Return");
                if let Some(frame) = state.vm_frames.pop() {
                    state.vm_stack.truncate(bp);
                    state.vm_stack.push(ret);
                    cur_chunk = frame.chunk;
                    cur_closure_env = frame.closure_env;
                    bp = frame.bp;
                    pc = frame.pc;
                } else {
                    flush_and_return!(VmExit::Done(ret));
                }
            }

            // ---- Arithmetic fast paths with full numeric-tower fallback ----
            Op::Add2 => {
                let b_id = state.vm_stack.pop().unwrap();
                let a_id = state.vm_stack.pop().unwrap();
                let sa = *ctx.arena.slot(a_id);
                let sb = *ctx.arena.slot(b_id);
                let res = if sa.ext_tag == BASE_EXT_TAG
                    && sb.ext_tag == BASE_EXT_TAG
                    && let (ValuePayload::Exact(a), ValuePayload::Exact(b)) =
                        (sa.payload, sb.payload)
                    && a.denom() == 1
                    && b.denom() == 1
                {
                    let sum = a.num() + b.num();
                    if (MIN_SAFE_INT..=MAX_SAFE_INT).contains(&sum) {
                        ctx.arena.alloc_exact_int(sum)
                    } else {
                        slow_bin_arith(ctx.arena, ctx.extensions, a_id, b_id, ArithOp::Add)
                    }
                } else {
                    slow_bin_arith(ctx.arena, ctx.extensions, a_id, b_id, ArithOp::Add)
                };
                match res {
                    Ok(v) => state.vm_stack.push(v),
                    Err(e) => flush_and_return!(VmExit::Raise(e)),
                }
            }
            Op::Sub2 => {
                let b_id = state.vm_stack.pop().unwrap();
                let a_id = state.vm_stack.pop().unwrap();
                let sa = *ctx.arena.slot(a_id);
                let sb = *ctx.arena.slot(b_id);
                let res = if sa.ext_tag == BASE_EXT_TAG
                    && sb.ext_tag == BASE_EXT_TAG
                    && let (ValuePayload::Exact(a), ValuePayload::Exact(b)) =
                        (sa.payload, sb.payload)
                    && a.denom() == 1
                    && b.denom() == 1
                {
                    let diff = a.num() - b.num();
                    if (MIN_SAFE_INT..=MAX_SAFE_INT).contains(&diff) {
                        ctx.arena.alloc_exact_int(diff)
                    } else {
                        slow_bin_arith(ctx.arena, ctx.extensions, a_id, b_id, ArithOp::Sub)
                    }
                } else {
                    slow_bin_arith(ctx.arena, ctx.extensions, a_id, b_id, ArithOp::Sub)
                };
                match res {
                    Ok(v) => state.vm_stack.push(v),
                    Err(e) => flush_and_return!(VmExit::Raise(e)),
                }
            }
            Op::Mul2 => {
                let b_id = state.vm_stack.pop().unwrap();
                let a_id = state.vm_stack.pop().unwrap();
                let sa = *ctx.arena.slot(a_id);
                let sb = *ctx.arena.slot(b_id);
                let res = if sa.ext_tag == BASE_EXT_TAG
                    && sb.ext_tag == BASE_EXT_TAG
                    && let (ValuePayload::Exact(a), ValuePayload::Exact(b)) =
                        (sa.payload, sb.payload)
                    && a.denom() == 1
                    && b.denom() == 1
                {
                    let prod = (a.num() as i128) * (b.num() as i128);
                    if prod >= (MIN_SAFE_INT as i128) && prod <= (MAX_SAFE_INT as i128) {
                        ctx.arena.alloc_exact_int(prod as i64)
                    } else {
                        slow_bin_arith(ctx.arena, ctx.extensions, a_id, b_id, ArithOp::Mul)
                    }
                } else {
                    slow_bin_arith(ctx.arena, ctx.extensions, a_id, b_id, ArithOp::Mul)
                };
                match res {
                    Ok(v) => state.vm_stack.push(v),
                    Err(e) => flush_and_return!(VmExit::Raise(e)),
                }
            }
            Op::Mod2 => {
                let b_id = state.vm_stack.pop().unwrap();
                let a_id = state.vm_stack.pop().unwrap();
                let sa = *ctx.arena.slot(a_id);
                let sb = *ctx.arena.slot(b_id);
                let res = if let (ValuePayload::Exact(a), ValuePayload::Exact(b)) =
                    (sa.payload, sb.payload)
                    && a.denom() == 1
                    && b.denom() == 1
                    && b.num() != 0
                {
                    let r = a.num() % b.num();
                    let m = if r != 0 && ((r < 0) != (b.num() < 0)) {
                        r + b.num()
                    } else {
                        r
                    };
                    ctx.arena.alloc_exact_int(m)
                } else {
                    slow_bin_arith(ctx.arena, ctx.extensions, a_id, b_id, ArithOp::Mod)
                };
                match res {
                    Ok(v) => state.vm_stack.push(v),
                    Err(e) => flush_and_return!(VmExit::Raise(e)),
                }
            }
            Op::AddConst(k) => {
                let a_id = state.vm_stack.pop().unwrap();
                let sa = *ctx.arena.slot(a_id);
                let res = if sa.ext_tag == BASE_EXT_TAG
                    && let ValuePayload::Exact(a) = sa.payload
                    && a.denom() == 1
                {
                    let sum = a.num() + (k as i64);
                    if (MIN_SAFE_INT..=MAX_SAFE_INT).contains(&sum) {
                        ctx.arena.alloc_exact_int(sum)
                    } else {
                        slow_const_arith(ctx.arena, ctx.extensions, a_id, k, ArithOp::Add)
                    }
                } else {
                    slow_const_arith(ctx.arena, ctx.extensions, a_id, k, ArithOp::Add)
                };
                match res {
                    Ok(v) => state.vm_stack.push(v),
                    Err(e) => flush_and_return!(VmExit::Raise(e)),
                }
            }
            Op::SubConst(k) => {
                let a_id = state.vm_stack.pop().unwrap();
                let sa = *ctx.arena.slot(a_id);
                let res = if sa.ext_tag == BASE_EXT_TAG
                    && let ValuePayload::Exact(a) = sa.payload
                    && a.denom() == 1
                {
                    let diff = a.num() - (k as i64);
                    if (MIN_SAFE_INT..=MAX_SAFE_INT).contains(&diff) {
                        ctx.arena.alloc_exact_int(diff)
                    } else {
                        slow_const_arith(ctx.arena, ctx.extensions, a_id, k, ArithOp::Sub)
                    }
                } else {
                    slow_const_arith(ctx.arena, ctx.extensions, a_id, k, ArithOp::Sub)
                };
                match res {
                    Ok(v) => state.vm_stack.push(v),
                    Err(e) => flush_and_return!(VmExit::Raise(e)),
                }
            }

            // ---- Comparisons ----
            Op::Lt2 => {
                let b_id = state.vm_stack.pop().unwrap();
                let a_id = state.vm_stack.pop().unwrap();
                let ok = if let (ValuePayload::Exact(a), ValuePayload::Exact(b)) = (
                    ctx.arena.slot(a_id).payload,
                    ctx.arena.slot(b_id).payload,
                ) && a.denom() == 1
                    && b.denom() == 1
                {
                    Ok(a.num() < b.num())
                } else {
                    slow_cmp(ctx.arena, a_id, b_id, ctx.strict, CmpOp::Lt)
                };
                match ok {
                    Ok(v) => state.vm_stack.push(ctx.arena.bool_val(v)),
                    Err(e) => flush_and_return!(VmExit::Raise(e)),
                }
            }
            Op::Le2 => {
                let b_id = state.vm_stack.pop().unwrap();
                let a_id = state.vm_stack.pop().unwrap();
                let ok = if let (ValuePayload::Exact(a), ValuePayload::Exact(b)) = (
                    ctx.arena.slot(a_id).payload,
                    ctx.arena.slot(b_id).payload,
                ) && a.denom() == 1
                    && b.denom() == 1
                {
                    Ok(a.num() <= b.num())
                } else {
                    slow_cmp(ctx.arena, a_id, b_id, ctx.strict, CmpOp::Le)
                };
                match ok {
                    Ok(v) => state.vm_stack.push(ctx.arena.bool_val(v)),
                    Err(e) => flush_and_return!(VmExit::Raise(e)),
                }
            }
            Op::Gt2 => {
                let b_id = state.vm_stack.pop().unwrap();
                let a_id = state.vm_stack.pop().unwrap();
                let ok = if let (ValuePayload::Exact(a), ValuePayload::Exact(b)) = (
                    ctx.arena.slot(a_id).payload,
                    ctx.arena.slot(b_id).payload,
                ) && a.denom() == 1
                    && b.denom() == 1
                {
                    Ok(a.num() > b.num())
                } else {
                    slow_cmp(ctx.arena, a_id, b_id, ctx.strict, CmpOp::Gt)
                };
                match ok {
                    Ok(v) => state.vm_stack.push(ctx.arena.bool_val(v)),
                    Err(e) => flush_and_return!(VmExit::Raise(e)),
                }
            }
            Op::Ge2 => {
                let b_id = state.vm_stack.pop().unwrap();
                let a_id = state.vm_stack.pop().unwrap();
                let ok = if let (ValuePayload::Exact(a), ValuePayload::Exact(b)) = (
                    ctx.arena.slot(a_id).payload,
                    ctx.arena.slot(b_id).payload,
                ) && a.denom() == 1
                    && b.denom() == 1
                {
                    Ok(a.num() >= b.num())
                } else {
                    slow_cmp(ctx.arena, a_id, b_id, ctx.strict, CmpOp::Ge)
                };
                match ok {
                    Ok(v) => state.vm_stack.push(ctx.arena.bool_val(v)),
                    Err(e) => flush_and_return!(VmExit::Raise(e)),
                }
            }
            Op::EqNum2 => {
                let b_id = state.vm_stack.pop().unwrap();
                let a_id = state.vm_stack.pop().unwrap();
                let ok = if let (ValuePayload::Exact(a), ValuePayload::Exact(b)) = (
                    ctx.arena.slot(a_id).payload,
                    ctx.arena.slot(b_id).payload,
                ) && a.denom() == 1
                    && b.denom() == 1
                {
                    Ok(a.num() == b.num())
                } else {
                    slow_cmp(ctx.arena, a_id, b_id, ctx.strict, CmpOp::Eq)
                };
                match ok {
                    Ok(v) => state.vm_stack.push(ctx.arena.bool_val(v)),
                    Err(e) => flush_and_return!(VmExit::Raise(e)),
                }
            }
            Op::LtConst(k) => {
                let a_id = state.vm_stack.pop().unwrap();
                let ok = if let ValuePayload::Exact(a) = ctx.arena.slot(a_id).payload
                    && a.denom() == 1
                {
                    Ok(a.num() < (k as i64))
                } else {
                    slow_const_cmp(ctx.arena, a_id, k, ctx.strict, CmpOp::Lt)
                };
                match ok {
                    Ok(v) => state.vm_stack.push(ctx.arena.bool_val(v)),
                    Err(e) => flush_and_return!(VmExit::Raise(e)),
                }
            }
            Op::LeConst(k) => {
                let a_id = state.vm_stack.pop().unwrap();
                let ok = if let ValuePayload::Exact(a) = ctx.arena.slot(a_id).payload
                    && a.denom() == 1
                {
                    Ok(a.num() <= (k as i64))
                } else {
                    slow_const_cmp(ctx.arena, a_id, k, ctx.strict, CmpOp::Le)
                };
                match ok {
                    Ok(v) => state.vm_stack.push(ctx.arena.bool_val(v)),
                    Err(e) => flush_and_return!(VmExit::Raise(e)),
                }
            }
            Op::GtConst(k) => {
                let a_id = state.vm_stack.pop().unwrap();
                let ok = if let ValuePayload::Exact(a) = ctx.arena.slot(a_id).payload
                    && a.denom() == 1
                {
                    Ok(a.num() > (k as i64))
                } else {
                    slow_const_cmp(ctx.arena, a_id, k, ctx.strict, CmpOp::Gt)
                };
                match ok {
                    Ok(v) => state.vm_stack.push(ctx.arena.bool_val(v)),
                    Err(e) => flush_and_return!(VmExit::Raise(e)),
                }
            }
            Op::GeConst(k) => {
                let a_id = state.vm_stack.pop().unwrap();
                let ok = if let ValuePayload::Exact(a) = ctx.arena.slot(a_id).payload
                    && a.denom() == 1
                {
                    Ok(a.num() >= (k as i64))
                } else {
                    slow_const_cmp(ctx.arena, a_id, k, ctx.strict, CmpOp::Ge)
                };
                match ok {
                    Ok(v) => state.vm_stack.push(ctx.arena.bool_val(v)),
                    Err(e) => flush_and_return!(VmExit::Raise(e)),
                }
            }
            Op::EqConst(k) => {
                let a_id = state.vm_stack.pop().unwrap();
                let ok = if let ValuePayload::Exact(a) = ctx.arena.slot(a_id).payload
                    && a.denom() == 1
                {
                    Ok(a.num() == (k as i64))
                } else {
                    slow_const_cmp(ctx.arena, a_id, k, ctx.strict, CmpOp::Eq)
                };
                match ok {
                    Ok(v) => state.vm_stack.push(ctx.arena.bool_val(v)),
                    Err(e) => flush_and_return!(VmExit::Raise(e)),
                }
            }
            Op::ZeroP => {
                let a_id = state.vm_stack.pop().unwrap();
                let ok = match ctx.arena.slot(a_id).payload {
                    ValuePayload::Exact(a) if a.denom() == 1 => Ok(a.num() == 0),
                    ValuePayload::Exact(a) => Ok(SchemeNumber::Exact(a).is_zero()),
                    ValuePayload::Inexact(i) => Ok(SchemeNumber::Inexact(i).is_zero()),
                    other => Err(ArrivalError::type_error(
                        "number",
                        other.kind().as_str(),
                        format!("zero?: expected number, got {}", other.kind().as_str()),
                    )),
                };
                match ok {
                    Ok(v) => state.vm_stack.push(ctx.arena.bool_val(v)),
                    Err(e) => flush_and_return!(VmExit::Raise(e)),
                }
            }

            // ---- Lisp & container fast ops ----
            Op::Not => {
                let a_id = state.vm_stack.pop().unwrap();
                let slot = *ctx.arena.slot(a_id);
                let flipped = matches!(slot.payload, ValuePayload::Bool(false));
                let res = ctx.arena.bool_val(flipped);
                if slot.ext_tag != BASE_EXT_TAG
                    && let Some(entry) = ctx.arena.extension_of(a_id).cloned()
                    && let Some(derived) = ctx.extensions.propagate_unary("not", &entry)
                {
                    let fresh = ctx.arena.alloc_bool_fresh(flipped);
                    ctx.arena.attach_extension(fresh, derived);
                    state.vm_stack.push(fresh);
                } else {
                    state.vm_stack.push(res);
                }
            }
            Op::NullP => {
                let a_id = state.vm_stack.pop().unwrap();
                let slot = *ctx.arena.slot(a_id);
                let ok = match slot.payload {
                    ValuePayload::Nil => true,
                    ValuePayload::Vector { len: 0, .. }
                        if !ctx.strict && (slot.flags & ValueFlags::BORROWED_JS_ARRAY) != 0 =>
                    {
                        true
                    }
                    _ => false,
                };
                state.vm_stack.push(ctx.arena.bool_val(ok));
            }
            Op::PairP => {
                let a_id = state.vm_stack.pop().unwrap();
                let ok = matches!(ctx.arena.slot(a_id).payload, ValuePayload::Pair { .. });
                state.vm_stack.push(ctx.arena.bool_val(ok));
            }
            Op::Eq2 => {
                let b_id = state.vm_stack.pop().unwrap();
                let a_id = state.vm_stack.pop().unwrap();
                let ok = ctx.arena.eq(a_id, b_id);
                state.vm_stack.push(ctx.arena.bool_val(ok));
            }
            Op::Car => {
                let a_id = state.vm_stack.pop().unwrap();
                match ctx.arena.slot(a_id).payload {
                    ValuePayload::Pair { car, .. } => state.vm_stack.push(car),
                    ValuePayload::Nil if !ctx.strict => state.vm_stack.push(ctx.arena.nil()),
                    ValuePayload::Vector { .. } if !ctx.strict => {
                        let first = ctx
                            .arena
                            .as_vector(a_id)
                            .and_then(|v| v.first().copied())
                            .unwrap_or_else(|| ctx.arena.nil());
                        state.vm_stack.push(first);
                    }
                    ValuePayload::OpaqueHandle(handle) | ValuePayload::HostArray(handle) => {
                        let origin = ctx.arena.origin(a_id);
                        let key = ctx.arena.intern_symbol("\0__car__");
                        flush_and_return!(VmExit::SuspendYieldReadField {
                            state: save_state!(true),
                            handle,
                            origin,
                            key,
                        });
                    }
                    other => flush_and_return!(VmExit::Raise(ArrivalError::type_error(
                        "pair",
                        other.kind().as_str(),
                        format!("car: expected pair, got {}", other.kind().as_str()),
                    ))),
                }
            }
            Op::Cdr => {
                let a_id = state.vm_stack.pop().unwrap();
                match ctx.arena.slot(a_id).payload {
                    ValuePayload::Pair { cdr, .. } => state.vm_stack.push(cdr),
                    ValuePayload::Nil if !ctx.strict => state.vm_stack.push(ctx.arena.nil()),
                    ValuePayload::Vector { .. } if !ctx.strict => {
                        let flags = ctx.arena.slot(a_id).flags;
                        let elems = ctx.arena.as_vector(a_id).unwrap_or(&[]).to_vec();
                        let out = if elems.len() <= 1 {
                            ctx.arena.nil()
                        } else {
                            ctx.arena.alloc_vector(&elems[1..], flags)
                        };
                        state.vm_stack.push(out);
                    }
                    ValuePayload::OpaqueHandle(handle) | ValuePayload::HostArray(handle) => {
                        let origin = ctx.arena.origin(a_id);
                        let key = ctx.arena.intern_symbol("\0__cdr__");
                        flush_and_return!(VmExit::SuspendYieldReadField {
                            state: save_state!(true),
                            handle,
                            origin,
                            key,
                        });
                    }
                    other => flush_and_return!(VmExit::Raise(ArrivalError::type_error(
                        "pair",
                        other.kind().as_str(),
                        format!("cdr: expected pair, got {}", other.kind().as_str()),
                    ))),
                }
            }
            Op::Cons => {
                let b_id = state.vm_stack.pop().unwrap();
                let a_id = state.vm_stack.pop().unwrap();
                let pair = ctx.arena.cons(a_id, b_id);
                state.vm_stack.push(pair);
            }
            Op::DictGetKw(key_sym) => {
                let target = state.vm_stack.pop().unwrap();
                match ctx.arena.slot(target).payload {
                    ValuePayload::Dict { .. } => {
                        let key_name = ctx.arena.symbol_name(key_sym);
                        let found = ctx.arena.as_dict(target).and_then(|entries| {
                            entries.iter().rev().find_map(|&(k, v)| {
                                match ctx.arena.slot(k).payload {
                                    ValuePayload::Keyword(ks) if ks == key_sym => Some(v),
                                    ValuePayload::String(_)
                                        if ctx.arena.as_string(k) == Some(key_name) =>
                                    {
                                        Some(v)
                                    }
                                    _ => None,
                                }
                            })
                        });
                        state
                            .vm_stack
                            .push(found.unwrap_or_else(|| ctx.arena.nil()));
                    }
                    ValuePayload::HostObject(handle) | ValuePayload::OpaqueHandle(handle) => {
                        let origin = ctx.arena.origin(target);
                        if let Some(cached) = ctx.arena.get_cached_origin_field(origin, key_sym) {
                            state.vm_stack.push(cached);
                        } else {
                            flush_and_return!(VmExit::SuspendYieldReadField {
                                state: save_state!(true),
                                handle,
                                origin,
                                key: key_sym,
                            });
                        }
                    }
                    ValuePayload::Pair { .. } if !ctx.strict => {
                        match slow_alist_get_kw(ctx.arena, target, key_sym) {
                            Ok(v) => state.vm_stack.push(v),
                            Err(e) => flush_and_return!(VmExit::Raise(e)),
                        }
                    }
                    other => {
                        let kind_name = match other {
                            ValuePayload::Exact(_) | ValuePayload::Inexact(_) => "number",
                            _ => other.kind().as_str(),
                        };
                        flush_and_return!(VmExit::Raise(ArrivalError::type_error(
                            "dict, alist, or host-object",
                            kind_name,
                            format!(
                                ":{}: cannot access field on {kind_name}",
                                ctx.arena.symbol_name(key_sym)
                            ),
                        )));
                    }
                }
            }
            Op::VectorRef => {
                let idx_id = state.vm_stack.pop().unwrap();
                let vec_id = state.vm_stack.pop().unwrap();
                let idx = match ctx.arena.slot(idx_id).payload {
                    ValuePayload::Exact(e) if e.denom() == 1 && e.num() >= 0 => {
                        match usize::try_from(e.num()) {
                            Ok(i) => i,
                            Err(_) => {
                                flush_and_return!(VmExit::Raise(ArrivalError::type_error(
                                    "usize index",
                                    e.to_string(),
                                    "vector-ref: index too large",
                                )));
                            }
                        }
                    }
                    _ => {
                        flush_and_return!(VmExit::Raise(ArrivalError::type_error(
                            "non-negative exact integer",
                            ctx.arena.kind(idx_id).as_str(),
                            "vector-ref: index must be an exact non-negative integer",
                        )));
                    }
                };
                let Some(v) = ctx.arena.as_vector(vec_id) else {
                    flush_and_return!(VmExit::Raise(ArrivalError::type_error(
                        "vector",
                        ctx.arena.kind(vec_id).as_str(),
                        "vector-ref: expected vector",
                    )));
                };
                let Some(&elem) = v.get(idx) else {
                    flush_and_return!(VmExit::Raise(ArrivalError::type_error(
                        format!("index < {}", v.len()),
                        idx.to_string(),
                        format!("vector-ref: index {idx} out of bounds"),
                    )));
                };
                state.vm_stack.push(elem);
            }
            Op::VectorLen => {
                let vec_id = state.vm_stack.pop().unwrap();
                let Some(v) = ctx.arena.as_vector(vec_id) else {
                    flush_and_return!(VmExit::Raise(ArrivalError::type_error(
                        "vector",
                        ctx.arena.kind(vec_id).as_str(),
                        "vector-length: expected vector",
                    )));
                };
                let len = match i64::try_from(v.len()) {
                    Ok(l) => l,
                    Err(_) => {
                        flush_and_return!(VmExit::Raise(ArrivalError::numeric_overflow(
                            "vector-length",
                            "vector too long",
                        )));
                    }
                };
                match ctx.arena.alloc_exact_int(len) {
                    Ok(vid) => state.vm_stack.push(vid),
                    Err(e) => flush_and_return!(VmExit::Raise(e)),
                }
            }

            // ---- Calls ----
            Op::CallSelf(argc) => {
                if state.vm_frames.len() >= MAX_VM_FRAMES {
                    flush_and_return!(VmExit::Raise(ArrivalError::door_with_code(
                        "E-STACK-OVERFLOW",
                        format!(
                            "maximum bytecode recursion depth exceeded ({MAX_VM_FRAMES} frames)"
                        ),
                    )));
                }
                vm_steps += 1;
                let argc_usize = argc as usize;
                let new_bp = state.vm_stack.len() - argc_usize;
                state.vm_frames.push(VmFrame {
                    chunk: Arc::clone(&cur_chunk),
                    closure_env: cur_closure_env,
                    bp,
                    pc,
                });
                let num_locals = cur_chunk.num_locals as usize;
                if num_locals > argc_usize {
                    state.vm_stack.resize(new_bp + num_locals, void_id);
                }
                bp = new_bp;
                pc = 0;
                if vm_steps >= step_cap {
                    flush_and_return!(VmExit::StepCapHit {
                        state: save_state!(false),
                        hit_cap: true,
                    });
                }
            }
            Op::TailCallSelf(argc) => {
                vm_steps += 1;
                let argc_usize = argc as usize;
                let arg_start = state.vm_stack.len() - argc_usize;
                if arg_start != bp {
                    state.vm_stack.copy_within(arg_start.., bp);
                }
                let target_len = bp + cur_chunk.num_locals as usize;
                if state.vm_stack.len() > target_len {
                    state.vm_stack.truncate(target_len);
                } else if state.vm_stack.len() < target_len {
                    state.vm_stack.resize(target_len, void_id);
                }
                pc = 0;
                if vm_steps >= step_cap {
                    flush_and_return!(VmExit::StepCapHit {
                        state: save_state!(false),
                        hit_cap: true,
                    });
                }
            }
            Op::CallKnown { const_idx, argc } => {
                let callee_id = cur_chunk.consts[const_idx as usize];
                let argc_usize = argc as usize;
                if let Some((target_chunk, target_env)) = compile_or_get_bytecode(ctx, callee_id) {
                    if state.vm_frames.len() >= MAX_VM_FRAMES {
                        flush_and_return!(VmExit::Raise(ArrivalError::door_with_code(
                            "E-STACK-OVERFLOW",
                            format!(
                                "maximum bytecode recursion depth exceeded ({MAX_VM_FRAMES} frames)"
                            ),
                        )));
                    }
                    vm_steps += 1;
                    let new_bp = state.vm_stack.len() - argc_usize;
                    state.vm_frames.push(VmFrame {
                        chunk: Arc::clone(&cur_chunk),
                        closure_env: cur_closure_env,
                        bp,
                        pc,
                    });
                    cur_chunk = target_chunk;
                    cur_closure_env = target_env;
                    let target_num_locals = cur_chunk.num_locals as usize;
                    if target_num_locals > argc_usize {
                        state.vm_stack.resize(new_bp + target_num_locals, void_id);
                    }
                    bp = new_bp;
                    pc = 0;
                    if vm_steps >= step_cap {
                        flush_and_return!(VmExit::StepCapHit {
                            state: save_state!(false),
                            hit_cap: true,
                        });
                    }
                } else {
                    let arg_start = state.vm_stack.len() - argc_usize;
                    let args = state.vm_stack.split_off(arg_start);
                    flush_and_return!(VmExit::SuspendTailCall {
                        state: save_state!(true),
                        callee: callee_id,
                        args,
                    });
                }
            }
            Op::TailCallKnown { const_idx, argc } => {
                let callee_id = cur_chunk.consts[const_idx as usize];
                let argc_usize = argc as usize;
                if let Some((target_chunk, target_env)) = compile_or_get_bytecode(ctx, callee_id) {
                    vm_steps += 1;
                    let arg_start = state.vm_stack.len() - argc_usize;
                    if arg_start != bp {
                        state.vm_stack.copy_within(arg_start.., bp);
                    }
                    cur_chunk = target_chunk;
                    cur_closure_env = target_env;
                    let target_len = bp + cur_chunk.num_locals as usize;
                    if state.vm_stack.len() > target_len {
                        state.vm_stack.truncate(target_len);
                    } else if state.vm_stack.len() < target_len {
                        state.vm_stack.resize(target_len, void_id);
                    }
                    pc = 0;
                    if vm_steps >= step_cap {
                        flush_and_return!(VmExit::StepCapHit {
                            state: save_state!(false),
                            hit_cap: true,
                        });
                    }
                } else {
                    let arg_start = state.vm_stack.len() - argc_usize;
                    let args = state.vm_stack.split_off(arg_start);
                    if let Some(frame) = state.vm_frames.pop() {
                        state.vm_stack.truncate(bp);
                        cur_chunk = frame.chunk;
                        cur_closure_env = frame.closure_env;
                        bp = frame.bp;
                        pc = frame.pc;
                        flush_and_return!(VmExit::SuspendTailCall {
                            state: save_state!(true),
                            callee: callee_id,
                            args,
                        });
                    } else {
                        flush_and_return!(VmExit::DirectTailCall {
                            callee: callee_id,
                            args,
                        });
                    }
                }
            }
            Op::CallNative { proc_id, argc } => {
                let argc_usize = argc as usize;
                let arg_start = state.vm_stack.len() - argc_usize;
                let Some(def) = ctx.chain.native(proc_id) else {
                    flush_and_return!(VmExit::Raise(ArrivalError::door(format!(
                        "missing native definition for proc_id {proc_id}"
                    ))));
                };
                let func = &def.func;
                let mut eval_ctx = EvalContext {
                    arena: ctx.arena,
                    extensions: ctx.extensions,
                    prov_armed: false,
                    emit_meta: ctx.emit_meta,
                    strict: ctx.strict,
                    envs: ctx.envs,
                    current_env: ctx.turn_frame,
                    host_schedule: ctx.host_schedule,
                };
                let outcome = (func)(&mut eval_ctx, &state.vm_stack[arg_start..]);
                match outcome {
                    Ok(NativeOutcome::Value(v)) => {
                        state.vm_stack.truncate(arg_start);
                        state.vm_stack.push(v.value());
                    }
                    Ok(NativeOutcome::TailCall { callee, args }) => {
                        state.vm_stack.truncate(arg_start);
                        flush_and_return!(VmExit::SuspendTailCall {
                            state: save_state!(true),
                            callee,
                            args,
                        });
                    }
                    Ok(NativeOutcome::YieldHostCall {
                        host_fn_id,
                        args,
                        is_rosetta,
                    }) => {
                        state.vm_stack.truncate(arg_start);
                        flush_and_return!(VmExit::SuspendYieldHostCall {
                            state: save_state!(true),
                            host_fn_id,
                            args,
                            is_rosetta,
                        });
                    }
                    Ok(NativeOutcome::YieldReadField { handle, key }) => {
                        let origin = state.vm_stack[arg_start..]
                            .iter()
                            .find_map(|&arg| match ctx.arena.slot(arg).payload {
                                ValuePayload::HostObject(h)
                                | ValuePayload::HostArray(h)
                                | ValuePayload::OpaqueHandle(h)
                                    if h == handle =>
                                {
                                    Some(ctx.arena.origin(arg))
                                }
                                _ => None,
                            })
                            .unwrap_or(OriginId(handle.origin_id));
                        state.vm_stack.truncate(arg_start);
                        flush_and_return!(VmExit::SuspendYieldReadField {
                            state: save_state!(true),
                            handle,
                            origin,
                            key,
                        });
                    }
                    Err(e) => {
                        flush_and_return!(VmExit::Raise(e));
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Cold Slow-Path Helpers (Exact rationals, overflow doors, inexact contagion,
// ValueExtension propagation, loose comparisons, alists)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum ArithOp {
    Add,
    Sub,
    Mul,
    Mod,
}

impl ArithOp {
    fn name(self) -> &'static str {
        match self {
            ArithOp::Add => "+",
            ArithOp::Sub => "-",
            ArithOp::Mul => "*",
            ArithOp::Mod => "modulo",
        }
    }
}

#[derive(Clone, Copy)]
enum CmpOp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
}

impl CmpOp {
    fn name(self) -> &'static str {
        match self {
            CmpOp::Lt => "<",
            CmpOp::Le => "<=",
            CmpOp::Gt => ">",
            CmpOp::Ge => ">=",
            CmpOp::Eq => "=",
        }
    }

    fn matches(self, ord: Ordering) -> bool {
        match self {
            CmpOp::Lt => ord == Ordering::Less,
            CmpOp::Le => ord != Ordering::Greater,
            CmpOp::Gt => ord == Ordering::Greater,
            CmpOp::Ge => ord != Ordering::Less,
            CmpOp::Eq => ord == Ordering::Equal,
        }
    }
}

fn as_scheme_number(arena: &ValueArena, id: ValueId, op: &str) -> Result<SchemeNumber, ArrivalError> {
    match arena.slot(id).payload {
        ValuePayload::Exact(e) => Ok(SchemeNumber::Exact(e)),
        ValuePayload::Inexact(i) => Ok(SchemeNumber::Inexact(i)),
        other => Err(ArrivalError::type_error(
            "number",
            other.kind().as_str(),
            format!("{op}: expected number, got {}", other.kind().as_str()),
        )),
    }
}

fn alloc_scheme_number(arena: &mut ValueArena, num: SchemeNumber) -> ValueId {
    match num {
        SchemeNumber::Exact(e) => arena.alloc_exact(e),
        SchemeNumber::Inexact(i) => arena.alloc_inexact(i),
    }
}

#[cold]
#[inline(never)]
fn slow_bin_arith(
    arena: &mut ValueArena,
    extensions: &ExtensionRegistry,
    a_id: ValueId,
    b_id: ValueId,
    op: ArithOp,
) -> Result<ValueId, ArrivalError> {
    let op_name = op.name();
    let a = as_scheme_number(arena, a_id, op_name)?;
    let b = as_scheme_number(arena, b_id, op_name)?;
    let out_num = match op {
        ArithOp::Add => a.add(b)?,
        ArithOp::Sub => a.sub(b)?,
        ArithOp::Mul => a.mul(b)?,
        ArithOp::Mod => a.modulo(b)?,
    };
    let res = alloc_scheme_number(arena, out_num);
    if !matches!(op, ArithOp::Mod)
        && let (Some(le), Some(re)) = (
            arena.extension_of(a_id).cloned(),
            arena.extension_of(b_id).cloned(),
        )
        && let Some(derived) = extensions.propagate_binary(op_name, &le, &re)
    {
        arena.attach_extension(res, derived);
    }
    Ok(res)
}

#[cold]
#[inline(never)]
fn slow_const_arith(
    arena: &mut ValueArena,
    extensions: &ExtensionRegistry,
    a_id: ValueId,
    k: i32,
    op: ArithOp,
) -> Result<ValueId, ArrivalError> {
    let op_name = op.name();
    let a = as_scheme_number(arena, a_id, op_name)?;
    let b = SchemeNumber::Exact(AExact::from_int(k as i64)?);
    let out_num = match op {
        ArithOp::Add => a.add(b)?,
        ArithOp::Sub => a.sub(b)?,
        ArithOp::Mul => a.mul(b)?,
        ArithOp::Mod => a.modulo(b)?,
    };
    let _ = extensions;
    Ok(alloc_scheme_number(arena, out_num))
}

#[cold]
#[inline(never)]
fn slow_cmp(
    arena: &ValueArena,
    a_id: ValueId,
    b_id: ValueId,
    strict: bool,
    op: CmpOp,
) -> Result<bool, ArrivalError> {
    let op_name = op.name();
    if strict {
        let a = as_scheme_number(arena, a_id, op_name)?;
        let b = as_scheme_number(arena, b_id, op_name)?;
        return Ok(a.numeric_cmp(b).is_some_and(|ord| op.matches(ord)));
    }
    let a_nil = matches!(arena.slot(a_id).payload, ValuePayload::Nil);
    let b_nil = matches!(arena.slot(b_id).payload, ValuePayload::Nil);
    if matches!(op, CmpOp::Eq) {
        if a_nil || b_nil {
            return Ok(a_nil && b_nil);
        }
        let a = as_scheme_number(arena, a_id, op_name)?;
        let b = as_scheme_number(arena, b_id, op_name)?;
        return Ok(a.numeric_cmp(b).is_some_and(|ord| op.matches(ord)));
    }
    if a_nil || b_nil {
        let ord = match (a_nil, b_nil) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            _ => unreachable!(),
        };
        return Ok(op.matches(ord));
    }
    let ord = match (arena.slot(a_id).payload, arena.slot(b_id).payload) {
        (ValuePayload::Exact(ea), ValuePayload::Exact(eb)) => {
            SchemeNumber::Exact(ea).numeric_cmp(SchemeNumber::Exact(eb))
        }
        (ValuePayload::Exact(ea), ValuePayload::Inexact(ib)) => {
            SchemeNumber::Exact(ea).numeric_cmp(SchemeNumber::Inexact(ib))
        }
        (ValuePayload::Inexact(ia), ValuePayload::Exact(eb)) => {
            SchemeNumber::Inexact(ia).numeric_cmp(SchemeNumber::Exact(eb))
        }
        (ValuePayload::Inexact(ia), ValuePayload::Inexact(ib)) => {
            SchemeNumber::Inexact(ia).numeric_cmp(SchemeNumber::Inexact(ib))
        }
        (ValuePayload::String(_), ValuePayload::String(_)) => {
            Some(arena.as_string(a_id).unwrap_or("").cmp(arena.as_string(b_id).unwrap_or("")))
        }
        (ValuePayload::Char(ca), ValuePayload::Char(cb)) => Some(ca.cmp(&cb)),
        (ValuePayload::Symbol(sa), ValuePayload::Symbol(sb)) => {
            Some(arena.symbol_name(sa).cmp(arena.symbol_name(sb)))
        }
        (pa, pb) => {
            return Err(ArrivalError::type_error(
                "comparable values of the same order",
                format!("{} and {}", pa.kind().as_str(), pb.kind().as_str()),
                format!(
                    "{op_name}: cannot compare {} and {} — incompatible types",
                    pa.kind().as_str(),
                    pb.kind().as_str()
                ),
            ));
        }
    };
    Ok(ord.is_some_and(|o| op.matches(o)))
}

#[cold]
#[inline(never)]
fn slow_const_cmp(
    arena: &ValueArena,
    a_id: ValueId,
    k: i32,
    strict: bool,
    op: CmpOp,
) -> Result<bool, ArrivalError> {
    let op_name = op.name();
    let b = SchemeNumber::Exact(AExact::from_int(k as i64)?);
    if !strict && matches!(arena.slot(a_id).payload, ValuePayload::Nil) {
        return Ok(match op {
            CmpOp::Eq => false,
            _ => op.matches(Ordering::Less),
        });
    }
    let a = as_scheme_number(arena, a_id, op_name)?;
    Ok(a.numeric_cmp(b).is_some_and(|ord| op.matches(ord)))
}

#[cold]
#[inline(never)]
fn slow_alist_get_kw(
    arena: &ValueArena,
    target: ValueId,
    key_sym: SymbolId,
) -> Result<ValueId, ArrivalError> {
    let (items, tail) = arena.split_list(target);
    let is_alist = matches!(arena.slot(tail).payload, ValuePayload::Nil)
        && items.iter().all(|&item| arena.as_pair(item).is_some());
    if !is_alist {
        return Err(ArrivalError::type_error(
            "dict, alist, or host-object",
            "pair",
            format!(":{}: cannot access field on pair", arena.symbol_name(key_sym)),
        ));
    }
    let key_name = arena.symbol_name(key_sym);
    let found = items.iter().find_map(|&entry| {
        let (k, v) = arena.as_pair(entry)?;
        let matched = match arena.slot(k).payload {
            ValuePayload::Symbol(s) | ValuePayload::Keyword(s) => s == key_sym,
            ValuePayload::String(_) => arena.as_string(k) == Some(key_name),
            _ => false,
        };
        if matched { Some(v) } else { None }
    });
    Ok(found.unwrap_or_else(|| arena.nil()))
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use crate::capability::{CapabilityNode, Vocabulary};
    use crate::env::LexicalScope;
    use crate::stdlib::core_capability;
    use crate::trampoline::{Evaluator, StepOutcome};
    use arrival_core::{ExtensionRegistry, ValueArena, expand_program, read_program};
    use std::sync::Arc;

    fn make_eval() -> (Evaluator, LexicalScope) {
        let mut arena = ValueArena::new();
        let core = CapabilityNode::rust(core_capability());
        let vocab = Vocabulary::assemble(&[core], &mut arena, Arc::new(ExtensionRegistry::new()))
            .expect("assemble core vocab");
        Evaluator::from_vocabulary(&vocab, arena, false)
    }

    fn eval_program(src: &str) -> (Evaluator, StepOutcome) {
        let (mut eval, mut scope) = make_eval();
        let raw = read_program(src, eval.arena_mut()).unwrap();
        let expanded = expand_program(&raw, eval.arena_mut()).unwrap();
        eval.start_turn(&mut scope, &expanded.forms);
        let outcome = eval.step_until_yield(None);
        (eval, outcome)
    }

    fn expect_int(eval: &Evaluator, outcome: StepOutcome) -> i64 {
        match outcome {
            StepOutcome::Done(vals) => {
                let last = *vals.last().expect("expected at least one return value");
                let ex = eval.arena().as_exact(last).expect("expected exact integer");
                assert_eq!(ex.denom(), 1, "expected integer, got {ex}");
                ex.num()
            }
            other => panic!("expected Done, got {other:?}"),
        }
    }

    #[test]
    fn bytecode_fib_24() {
        let (eval, outcome) = eval_program(
            "
            (define (fib n)
              (if (< n 2)
                  n
                  (+ (fib (- n 1)) (fib (- n 2)))))
            (fib 24)
            ",
        );
        assert_eq!(expect_int(&eval, outcome), 46368);
        assert!(eval.bytecode_cache_len() >= 1);
    }

    #[test]
    fn bytecode_tail_rec_sum_50k() {
        let (eval, outcome) = eval_program(
            "
            (define (sum n acc)
              (if (= n 0)
                  acc
                  (sum (- n 1) (+ acc n))))
            (sum 50000 0)
            ",
        );
        assert_eq!(expect_int(&eval, outcome), 1_250_025_000);
        assert!(eval.bytecode_cache_len() >= 1);
    }

    #[test]
    fn bytecode_do_loop_50k() {
        let (eval, outcome) = eval_program(
            "
            (do ((i 0 (+ i 1))
                 (s 0 (+ s i)))
                ((= i 50000) s))
            ",
        );
        assert_eq!(expect_int(&eval, outcome), 1_249_975_000);
        assert!(eval.do_bytecode_cache_len() >= 1);
    }

    #[test]
    fn bytecode_named_let_loop() {
        let (eval, outcome) = eval_program(
            "
            (define (sum-named n)
              (let loop ((i 0) (acc 0))
                (if (= i n)
                    acc
                    (loop (+ i 1) (+ acc i)))))
            (sum-named 10000)
            ",
        );
        assert_eq!(expect_int(&eval, outcome), 49_995_000);
    }

    #[test]
    fn bytecode_exact_rational_overflow_inexact_and_mod_zero() {
        // Exact rational loop (1/7 * 7 == 1)
        let (eval, outcome) = eval_program(
            "
            (define (sum-sevenths n acc)
              (if (= n 0)
                  acc
                  (sum-sevenths (- n 1) (+ acc 1/7))))
            (sum-sevenths 7 0)
            ",
        );
        assert_eq!(expect_int(&eval, outcome), 1);

        // Inexact contagion (+ 1 0.5) => 1.5
        let (eval, outcome) = eval_program(
            "
            (define (add-half x) (+ x 0.5))
            (add-half 1)
            ",
        );
        match outcome {
            StepOutcome::Done(vals) => {
                let v = eval.arena().as_inexact(*vals.last().unwrap()).unwrap();
                assert!((v.value() - 1.5).abs() < 1e-12);
            }
            other => panic!("expected Done, got {other:?}"),
        }

        // Exact i64 overflow door (E-NUMERIC-OVERFLOW)
        let (_, outcome) = eval_program(
            "
            (define (double-n x) (+ x x))
            (double-n 9007199254740991)
            ",
        );
        match outcome {
            StepOutcome::Err(err) => {
                assert_eq!(err.code(), "E-NUMERIC-OVERFLOW");
            }
            other => panic!("expected E-NUMERIC-OVERFLOW, got {other:?}"),
        }

        // Modulo by zero door
        let (_, outcome) = eval_program(
            "
            (define (m a b) (modulo a b))
            (m 10 0)
            ",
        );
        assert!(matches!(outcome, StepOutcome::Err(_)));
    }

    #[test]
    fn bytecode_shadowing_safety() {
        // Local shadowing of `+`
        let (eval, outcome) = eval_program(
            "
            (let ((+ (lambda (a b) (* a b))))
              (define (f x) (+ x 3))
              (f 5))
            ",
        );
        assert_eq!(expect_int(&eval, outcome), 15);

        // Shadowing `fib` inside its own body via `let`
        let (eval, outcome) = eval_program(
            "
            (define (fib n)
              (let ((fib (lambda (x) (+ x 100))))
                (fib n)))
            (fib 7)
            ",
        );
        assert_eq!(expect_int(&eval, outcome), 107);

        // Same-frame shadowing after a call invalidates bytecode cache
        let (eval, outcome) = eval_program(
            "
            (let ()
              (define (f x) (+ x 1))
              (define a (f 10))
              (define + (lambda (x y) 999))
              (+ a (f 10)))
            ",
        );
        assert_eq!(expect_int(&eval, outcome), 999);
    }

    #[test]
    fn bytecode_step_budget_and_yield_time_slice_and_gc_roots() {
        // 1. step_budget exhaustion => E-BUDGET-EXCEEDED
        let (mut eval, mut scope) = make_eval();
        eval.set_step_budget(Some(500));
        let raw = read_program(
            "(do ((i 0 (+ i 1)) (s 0 (+ s i))) ((= i 50000) s))",
            eval.arena_mut(),
        )
        .unwrap();
        let expanded = expand_program(&raw, eval.arena_mut()).unwrap();
        eval.start_turn(&mut scope, &expanded.forms);
        let outcome = eval.step_until_yield(None);
        match outcome {
            StepOutcome::Err(err) => assert_eq!(err.code(), "E-BUDGET-EXCEEDED"),
            other => panic!("expected E-BUDGET-EXCEEDED, got {other:?}"),
        }

        // 2. YieldTimeSlice pause + resume mid-loop + GC root visitation
        let (mut eval, mut scope) = make_eval();
        let raw = read_program(
            "
            (define (sum-with-dict n)
              (do ((i 0 (+ i 1))
                   (acc 0 (+ acc (:v (dict :v i)))))
                  ((= i n) acc)))
            (sum-with-dict 2000)
            ",
            eval.arena_mut(),
        )
        .unwrap();
        let expanded = expand_program(&raw, eval.arena_mut()).unwrap();
        eval.start_turn(&mut scope, &expanded.forms);

        let mut slices = 0usize;
        let mut saw_gc_roots = false;
        let final_outcome = loop {
            if let Some(out) = eval.step_slice(200, None) {
                break out;
            }
            slices += 1;
            let mut root_vals = 0usize;
            let mut root_frames = 0usize;
            eval.visit_gc_roots(|_| root_vals += 1, |_| root_frames += 1);
            if root_vals > 0 && root_frames > 0 {
                saw_gc_roots = true;
            }
            assert!(slices < 200, "loop failed to terminate across slices");
        };
        assert!(slices >= 5, "expected multiple YieldTimeSlice pauses, got {slices}");
        assert!(saw_gc_roots, "expected GC roots while paused mid-bytecode");
        assert_eq!(expect_int(&eval, final_outcome), 1_999_000);
    }

    #[test]
    fn bytecode_multi_function_call_known() {
        let (eval, outcome) = eval_program(
            "
            (define (square x) (* x x))
            (define (sum-sq n acc)
              (if (= n 0)
                  acc
                  (sum-sq (- n 1) (+ acc (square n)))))
            (sum-sq 100 0)
            ",
        );
        // sum_{i=1}^{100} i^2 = 100 * 101 * 201 / 6 = 338350
        assert_eq!(expect_int(&eval, outcome), 338_350);
        let chunks = eval.bytecode_chunks();
        assert!(
            chunks.len() >= 2,
            "expected both `sum-sq` and `square` to compile, got {}",
            chunks.len()
        );
        let has_call_known = chunks
            .iter()
            .any(|c| c.ops.iter().any(|op| matches!(op, super::Op::CallKnown { .. })));
        let has_tail_self = chunks
            .iter()
            .any(|c| c.ops.iter().any(|op| matches!(op, super::Op::TailCallSelf(_))));
        assert!(has_call_known, "expected Op::CallKnown in sum-sq");
        assert!(has_tail_self, "expected Op::TailCallSelf in sum-sq");
    }

    #[test]
    fn bytecode_mutual_tail_recursion_50k() {
        let (eval, outcome) = eval_program(
            "
            (define (my-even? n)
              (if (= n 0) #t (my-odd? (- n 1))))
            (define (my-odd? n)
              (if (= n 0) #f (my-even? (- n 1))))
            (my-even? 50000)
            ",
        );
        match outcome {
            StepOutcome::Done(vals) => {
                assert_eq!(eval.arena().as_bool(*vals.last().unwrap()), Some(true));
            }
            other => panic!("expected Done(#t), got {other:?}"),
        }
        let chunks = eval.bytecode_chunks();
        assert!(chunks.len() >= 2);
        let tail_known_chunks = chunks
            .iter()
            .filter(|c| {
                c.ops
                    .iter()
                    .any(|op| matches!(op, super::Op::TailCallKnown { .. }))
            })
            .count();
        assert!(
            tail_known_chunks >= 2,
            "expected both my-even? and my-odd? to use TailCallKnown, got {tail_known_chunks}"
        );

        // Odd case as well
        let (eval2, outcome2) = eval_program(
            "
            (define (my-even? n)
              (if (= n 0) #t (my-odd? (- n 1))))
            (define (my-odd? n)
              (if (= n 0) #f (my-even? (- n 1))))
            (my-even? 50001)
            ",
        );
        match outcome2 {
            StepOutcome::Done(vals) => {
                assert_eq!(eval2.arena().as_bool(*vals.last().unwrap()), Some(false));
            }
            other => panic!("expected Done(#f), got {other:?}"),
        }
    }

    #[test]
    fn bytecode_flat_captures() {
        let (eval, outcome) = eval_program(
            "
            (let ((k 3) (offset 7))
              (define (f x) (+ (* x k) offset))
              (f 10))
            ",
        );
        assert_eq!(expect_int(&eval, outcome), 37);
        let chunks = eval.bytecode_chunks();
        assert_eq!(chunks.len(), 1);
        let chunk = &chunks[0];
        assert!(
            !chunk.ops.iter().any(|op| matches!(op, super::Op::GetEnv(_))),
            "expected zero Op::GetEnv in flat-captured lambda, ops={:?}",
            chunk.ops
        );
        assert!(
            chunk
                .ops
                .iter()
                .any(|op| matches!(op, super::Op::GetCapture(_))),
            "expected Op::GetCapture for captured `k`, ops={:?}",
            chunk.ops
        );
    }

    #[test]
    fn bytecode_let_const_and_copy_propagation() {
        let (eval, outcome) = eval_program(
            "
            (define (run)
              (let ((step 1) (limit 1000))
                (let loop ((i 0) (acc 0))
                  (let ((j i))
                    (if (= j limit)
                        acc
                        (loop (+ j step) (+ acc j)))))))
            (run)
            ",
        );
        assert_eq!(expect_int(&eval, outcome), 499_500);
        let chunks = eval.bytecode_chunks();
        assert_eq!(chunks.len(), 1);
        let chunk = &chunks[0];
        assert!(
            chunk.ops.contains(&super::Op::AddConst(1)),
            "expected Op::AddConst(1), ops={:?}",
            chunk.ops
        );
        assert!(
            chunk.ops.contains(&super::Op::EqConst(1000)),
            "expected Op::EqConst(1000), ops={:?}",
            chunk.ops
        );
        assert_eq!(
            chunk.num_locals, 2,
            "expected only 2 slots (i and acc), zero redundant slots for step/limit/j"
        );

        // `let*` transitive constant & copy propagation
        let (eval2, outcome2) = eval_program(
            "
            (define (run-star x)
              (let* ((a 5) (b a) (y x))
                (+ y b)))
            (run-star 37)
            ",
        );
        assert_eq!(expect_int(&eval2, outcome2), 42);
        let chunks2 = eval2.bytecode_chunks();
        assert_eq!(chunks2.len(), 1);
        assert!(chunks2[0].ops.contains(&super::Op::AddConst(5)));
        assert_eq!(chunks2[0].num_locals, 1);
    }

    #[test]
    fn bytecode_mutation_safety() {
        // `set!` is a prohibited dynamic in Arrival; verify `(let ((x 1)) (set! x 2) x)`
        // is NOT falsely constant-folded to `1` and properly triggers ProhibitedDynamics.
        let (_, outcome) = eval_program(
            "
            (define (f)
              (let ((x 1))
                (set! x 2)
                x))
            (f)
            ",
        );
        match outcome {
            StepOutcome::Err(arrival_core::ArrivalError::ProhibitedDynamics { .. }) => {}
            other => panic!("expected ProhibitedDynamics for set!, got {other:?}"),
        }
    }

    #[test]
    fn bytecode_call_known_uncompilable_fallback() {
        // `safe-div` uses `guard` so it cannot compile to bytecode; calling it from a
        // compiled function via both non-tail CallKnown and tail TailCallKnown must
        // cleanly suspend to AST trampoline and resume.
        let (eval, outcome) = eval_program(
            "
            (define (safe-val x)
              (guard (e (#t -1))
                (+ x 10)))
            (define (non-tail-caller n)
              (+ (safe-val n) (safe-val (* n 2))))
            (define (tail-caller n)
              (safe-val (+ n 1)))
            (+ (non-tail-caller 5) (tail-caller 3))
            ",
        );
        // non-tail-caller(5) = (5+10) + (10+10) = 35; tail-caller(3) = 4+10 = 14 => 49
        assert_eq!(expect_int(&eval, outcome), 49);
        let chunks = eval.bytecode_chunks();
        let has_call_known = chunks
            .iter()
            .any(|c| c.ops.iter().any(|op| matches!(op, super::Op::CallKnown { .. })));
        let has_tail_call_known = chunks
            .iter()
            .any(|c| c.ops.iter().any(|op| matches!(op, super::Op::TailCallKnown { .. })));
        assert!(has_call_known, "expected CallKnown in non-tail-caller");
        assert!(has_tail_call_known, "expected TailCallKnown in tail-caller");
    }
}
