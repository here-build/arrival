//! C3 capability DAG linearization, `RustCapability` / `HostCapabilitySpec` builders,
//! `NativeFn` runtime contracts, and [`Vocabulary`] assembly.
//!
//! Mirrors `packages/arrival/src/common/dag-linearize.ts`: one monotonic C3 MRO walk
//! governs both Rust-authored and host-authored capability packs.

use crate::env::{CompiledResolutionChain, EnvStore, FastOp, FrameId, LexicalScope};
use crate::trampoline::{Evaluator, StepOutcome};
use arrival_core::{
    AExact, ArrivalError, ExtensionRegistry, HostHandle, MacroEnv, NativeProcValue, ProvSetId,
    SymbolId, ValueArena, ValueId, ValuePayload, expand_program_with_env, read_program,
};
use arrival_semantic_model::{CapabilityManifest, DoorMeta, SymbolContractManifest};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

/// A [`ValueId`] whose provenance has been explicitly accounted for before returning from a
/// [`NativeFn`].
///
/// The inner `ValueId` is private so a native function cannot accidentally return a freshly
/// allocated value without either propagating operand provenance via [`EvalContext::merge_prov`]
/// or explicitly opting out via [`StampedValue::unstamped`] (for zero-argument constructors or
/// values that already carry their full provenance).
#[must_use = "StampedValue must be returned in NativeOutcome::Value"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StampedValue(ValueId);

impl StampedValue {
    /// Explicitly mark a value as not requiring additional operand provenance merging
    /// (e.g. zero-argument constructors like `(void)` or `(nothing)`).
    #[inline]
    pub const fn unstamped(id: ValueId) -> Self {
        Self(id)
    }

    #[inline]
    pub const fn value(self) -> ValueId {
        self.0
    }
}

/// Return value produced by a synchronous [`NativeFn`].
#[derive(Debug, Clone)]
pub enum NativeOutcome {
    Value(StampedValue),
    TailCall {
        callee: ValueId,
        args: Vec<ValueId>,
    },
    YieldHostCall {
        host_fn_id: u32,
        args: Vec<ValueId>,
        is_rosetta: bool,
    },
    YieldReadField {
        handle: HostHandle,
        key: SymbolId,
    },
}

/// One `(left, right, verdict)` triple recorded by an order-dependent selector (e.g. `srfi/95` `sort`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostScheduleTriple {
    pub left: Vec<i32>,
    pub right: Vec<i32>,
    pub verdict: i32,
}

/// Per-evaluator buffer accumulating active comparator verdicts and completed `host-schedule` batches.
#[derive(Debug, Clone, Default)]
pub struct HostScheduleBuf {
    active: Vec<HostScheduleTriple>,
    completed: Vec<Vec<HostScheduleTriple>>,
    next_ord: i32,
}

impl HostScheduleBuf {
    pub fn record_verdict(&mut self, verdict: i32) {
        let ord = self.next_ord;
        self.next_ord = self.next_ord.wrapping_add(2);
        self.active.push(HostScheduleTriple {
            left: vec![ord],
            right: vec![ord + 1],
            verdict,
        });
    }

    pub fn flush(&mut self) {
        if !self.active.is_empty() {
            let batch = std::mem::take(&mut self.active);
            self.completed.push(batch);
            self.next_ord = 0;
        }
    }

    pub fn take_completed(&mut self) -> Vec<Vec<HostScheduleTriple>> {
        std::mem::take(&mut self.completed)
    }

    pub fn clear(&mut self) {
        self.active.clear();
        self.completed.clear();
        self.next_ord = 0;
    }
}

/// Borrowed evaluator context passed to a [`NativeFn`].
pub struct EvalContext<'a> {
    pub arena: &'a mut ValueArena,
    pub extensions: &'a ExtensionRegistry,
    pub prov_armed: bool,
    pub emit_meta: bool,
    pub strict: bool,
    pub envs: &'a mut EnvStore,
    pub current_env: FrameId,
    pub host_schedule: &'a mut HostScheduleBuf,
}

impl<'a> EvalContext<'a> {
    /// Scheme truthiness: every value except `#f` is truthy.
    pub fn is_truthy(&self, id: ValueId) -> bool {
        !matches!(self.arena.slot(id).payload, ValuePayload::Bool(false))
    }

    pub fn alloc_exact_i64(&mut self, n: i64) -> Result<ValueId, ArrivalError> {
        Ok(self.arena.alloc_exact(AExact::from_int(n)?))
    }

    /// Invoke a unary `ValueExtension` propagation hook when `operand` carries an extension.
    ///
    /// If the extension is `DropOnDerive` (hook returns `None`), `result` stays un-extended.
    pub fn propagate_unary_ext(&mut self, op: &str, operand: ValueId, result: ValueId) {
        let Some(entry) = self.arena.extension_of(operand).cloned() else {
            return;
        };
        if let Some(derived) = self.extensions.propagate_unary(op, &entry) {
            self.arena.attach_extension(result, derived);
        }
    }

    /// Invoke a binary `ValueExtension` propagation hook when both operands share an extension tag.
    pub fn propagate_binary_ext(&mut self, op: &str, lhs: ValueId, rhs: ValueId, result: ValueId) {
        let (Some(le), Some(re)) = (
            self.arena.extension_of(lhs).cloned(),
            self.arena.extension_of(rhs).cloned(),
        ) else {
            return;
        };
        if let Some(derived) = self.extensions.propagate_binary(op, &le, &re) {
            self.arena.attach_extension(result, derived);
        }
    }

    /// Union operand provenance sets onto `result` when provenance tracking is armed (P10/P11).
    #[must_use = "merge_prov may mint a new ValueId; ignoring the return value drops provenance"]
    pub fn merge_prov(&mut self, operands: &[ValueId], result: ValueId) -> StampedValue {
        if !self.prov_armed {
            return StampedValue(result);
        }
        let mut combined = self.arena.prov(result);
        for &op in operands {
            let p = self.arena.prov(op);
            combined = self.arena.prov.union(combined, p);
        }
        if combined == self.arena.prov(result) {
            StampedValue(result)
        } else {
            StampedValue(self.arena.with_provenance(result, combined))
        }
    }

    #[must_use = "union_prov_ids returns a ProvSetId that must be applied to a value"]
    pub fn union_prov_ids(&mut self, operands: &[ValueId]) -> ProvSetId {
        if !self.prov_armed {
            return arrival_core::EMPTY_PROVENANCE;
        }
        let ids: Vec<ProvSetId> = operands.iter().map(|&v| self.arena.prov(v)).collect();
        self.arena.prov.union_many(ids)
    }
}

/// Rust-implemented native procedure signature.
pub type NativeFn = Arc<
    dyn Fn(&mut EvalContext<'_>, &[ValueId]) -> Result<NativeOutcome, ArrivalError> + Send + Sync,
>;

/// Registered native procedure definition carried by a [`RustCapability`].
#[derive(Clone)]
pub struct NativeDef {
    pub name: String,
    pub func: NativeFn,
    pub min_arity: u16,
    pub max_arity: Option<u16>,
    pub manifest: SymbolContractManifest,
}

impl fmt::Debug for NativeDef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeDef")
            .field("name", &self.name)
            .field("min_arity", &self.min_arity)
            .field("max_arity", &self.max_arity)
            .finish()
    }
}

/// Registered host-implemented procedure specification carried by a [`HostCapabilitySpec`].
#[derive(Debug, Clone)]
pub struct HostFnSpec {
    pub host_fn_id: u32,
    pub name: String,
    pub min_arity: u16,
    pub max_arity: Option<u16>,
    pub is_rosetta: bool,
    pub out_of_time: bool,
    pub prelude_only: bool,
    pub manifest: SymbolContractManifest,
}

impl HostFnSpec {
    pub fn new(
        host_fn_id: u32,
        name: impl Into<String>,
        min_arity: u16,
        max_arity: Option<u16>,
        is_rosetta: bool,
        manifest: SymbolContractManifest,
    ) -> Self {
        Self {
            host_fn_id,
            name: name.into(),
            min_arity,
            max_arity,
            is_rosetta,
            out_of_time: false,
            prelude_only: false,
            manifest,
        }
    }

    pub fn with_out_of_time(mut self, out_of_time: bool) -> Self {
        self.out_of_time = out_of_time;
        self
    }

    pub fn with_prelude_only(mut self, prelude_only: bool) -> Self {
        self.prelude_only = prelude_only;
        self
    }
}

/// Rust-authored capability pack participating in C3 DAG assembly and emitting a
/// [`CapabilityManifest`] for static readers (`arrival-lsp` & `arrival-mercury`).
#[derive(Debug, Clone)]
pub struct RustCapability {
    name: String,
    deps: Vec<CapabilityNode>,
    preludes: Vec<String>,
    natives: Vec<NativeDef>,
    doors: Vec<(String, DoorMeta)>,
    keywords: Vec<String>,
    kernel_keywords: Vec<String>,
}

impl RustCapability {
    pub fn define(name: impl Into<String>) -> RustCapabilityBuilder {
        RustCapabilityBuilder {
            name: name.into(),
            deps: Vec::new(),
            preludes: Vec::new(),
            natives: Vec::new(),
            doors: Vec::new(),
            keywords: Vec::new(),
            kernel_keywords: Vec::new(),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn deps(&self) -> &[CapabilityNode] {
        &self.deps
    }

    pub fn preludes(&self) -> &[String] {
        &self.preludes
    }

    pub fn natives(&self) -> &[NativeDef] {
        &self.natives
    }

    pub fn doors(&self) -> &[(String, DoorMeta)] {
        &self.doors
    }

    pub fn keywords(&self) -> &[String] {
        &self.keywords
    }

    pub fn kernel_keywords(&self) -> &[String] {
        &self.kernel_keywords
    }

    /// Convert this runtime capability definition into a static [`CapabilityManifest`].
    pub fn to_manifest(&self) -> CapabilityManifest {
        let mut manifest = CapabilityManifest::new(&self.name);
        for kw in &self.keywords {
            manifest.insert_keyword(kw.clone());
        }
        for native in &self.natives {
            manifest.insert(native.manifest.clone());
        }
        for (name, door) in &self.doors {
            manifest.insert(SymbolContractManifest::door_symbol(name.clone(), door.clone()));
        }
        manifest
    }
}

/// Fluent builder for [`RustCapability`].
pub struct RustCapabilityBuilder {
    name: String,
    deps: Vec<CapabilityNode>,
    preludes: Vec<String>,
    natives: Vec<NativeDef>,
    doors: Vec<(String, DoorMeta)>,
    keywords: Vec<String>,
    kernel_keywords: Vec<String>,
}

impl RustCapabilityBuilder {
    pub fn deps(mut self, deps: impl IntoIterator<Item = CapabilityNode>) -> Self {
        self.deps.extend(deps);
        self
    }

    pub fn dep(mut self, dep: CapabilityNode) -> Self {
        self.deps.push(dep);
        self
    }

    pub fn prelude(mut self, source: impl Into<String>) -> Self {
        self.preludes.push(source.into());
        self
    }

    pub fn keyword(mut self, kw: impl Into<String>) -> Self {
        self.keywords.push(kw.into());
        self
    }

    pub fn kernel_keyword(mut self, kw: impl Into<String>) -> Self {
        let kw = kw.into();
        if !self.keywords.iter().any(|existing| existing == &kw) {
            self.keywords.push(kw.clone());
        }
        self.kernel_keywords.push(kw);
        self
    }

    pub fn native(
        mut self,
        name: impl Into<String>,
        min_arity: u16,
        max_arity: Option<u16>,
        manifest: SymbolContractManifest,
        func: NativeFn,
    ) -> Self {
        self.natives.push(NativeDef {
            name: name.into(),
            func,
            min_arity,
            max_arity,
            manifest,
        });
        self
    }

    pub fn native_pure(
        self,
        name: impl Into<String>,
        min_arity: u16,
        max_arity: Option<u16>,
        func: NativeFn,
    ) -> Self {
        let name = name.into();
        let manifest = SymbolContractManifest::pure_fn(name.clone(), true);
        self.native(name, min_arity, max_arity, manifest, func)
    }

    pub fn door(mut self, name: impl Into<String>, meta: DoorMeta) -> Self {
        self.doors.push((name.into(), meta));
        self
    }

    pub fn build(self) -> RustCapability {
        RustCapability {
            name: self.name,
            deps: self.deps,
            preludes: self.preludes,
            natives: self.natives,
            doors: self.doors,
            keywords: self.keywords,
            kernel_keywords: self.kernel_keywords,
        }
    }
}

/// Host/TS-authored `EnvCapability` pack participating in the exact same C3 DAG as
/// [`RustCapability`].
#[derive(Debug, Clone)]
pub struct HostCapabilitySpec {
    pub name: String,
    pub deps: Vec<CapabilityNode>,
    pub preludes: Vec<String>,
    pub host_fns: Vec<HostFnSpec>,
    pub doors: Vec<(String, DoorMeta)>,
    pub keywords: Vec<String>,
}

impl HostCapabilitySpec {
    pub fn define(name: impl Into<String>) -> HostCapabilityBuilder {
        HostCapabilityBuilder {
            name: name.into(),
            deps: Vec::new(),
            preludes: Vec::new(),
            host_fns: Vec::new(),
            doors: Vec::new(),
            keywords: Vec::new(),
        }
    }

    pub fn to_manifest(&self) -> CapabilityManifest {
        let mut manifest = CapabilityManifest::new(&self.name);
        for kw in &self.keywords {
            manifest.insert_keyword(kw.clone());
        }
        for hf in &self.host_fns {
            if !hf.prelude_only {
                manifest.insert(hf.manifest.clone());
            }
        }
        for (name, door) in &self.doors {
            manifest.insert(SymbolContractManifest::door_symbol(name.clone(), door.clone()));
        }
        manifest
    }
}

/// Fluent builder for [`HostCapabilitySpec`].
pub struct HostCapabilityBuilder {
    name: String,
    deps: Vec<CapabilityNode>,
    preludes: Vec<String>,
    host_fns: Vec<HostFnSpec>,
    doors: Vec<(String, DoorMeta)>,
    keywords: Vec<String>,
}

impl HostCapabilityBuilder {
    pub fn deps(mut self, deps: impl IntoIterator<Item = CapabilityNode>) -> Self {
        self.deps.extend(deps);
        self
    }

    pub fn dep(mut self, dep: CapabilityNode) -> Self {
        self.deps.push(dep);
        self
    }

    pub fn prelude(mut self, source: impl Into<String>) -> Self {
        self.preludes.push(source.into());
        self
    }

    pub fn host_fn(mut self, spec: HostFnSpec) -> Self {
        self.host_fns.push(spec);
        self
    }

    pub fn door(mut self, name: impl Into<String>, meta: DoorMeta) -> Self {
        self.doors.push((name.into(), meta));
        self
    }

    pub fn keyword(mut self, kw: impl Into<String>) -> Self {
        self.keywords.push(kw.into());
        self
    }

    pub fn build(self) -> HostCapabilitySpec {
        HostCapabilitySpec {
            name: self.name,
            deps: self.deps,
            preludes: self.preludes,
            host_fns: self.host_fns,
            doors: self.doors,
            keywords: self.keywords,
        }
    }
}

/// Unified DAG node mixing Rust-native and TS/host capability packs.
#[derive(Debug, Clone)]
pub enum CapabilityNode {
    Rust(Arc<RustCapability>),
    Host(Arc<HostCapabilitySpec>),
}

impl CapabilityNode {
    pub fn rust(cap: RustCapability) -> Self {
        Self::Rust(Arc::new(cap))
    }

    pub fn host(spec: HostCapabilitySpec) -> Self {
        Self::Host(Arc::new(spec))
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Rust(c) => c.name(),
            Self::Host(h) => &h.name,
        }
    }

    pub fn deps(&self) -> &[CapabilityNode] {
        match self {
            Self::Rust(c) => c.deps(),
            Self::Host(h) => &h.deps,
        }
    }

    pub fn preludes(&self) -> &[String] {
        match self {
            Self::Rust(c) => c.preludes(),
            Self::Host(h) => &h.preludes,
        }
    }

    /// Identity equality for diamond deduplication (`Arc::ptr_eq`).
    pub fn same_identity(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Rust(a), Self::Rust(b)) => Arc::ptr_eq(a, b),
            (Self::Host(a), Self::Host(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }

    pub fn to_manifest(&self) -> CapabilityManifest {
        match self {
            Self::Rust(c) => c.to_manifest(),
            Self::Host(h) => h.to_manifest(),
        }
    }
}

/// Result of [`c3_linearize`]: highest-precedence-first order + deduplicated node map.
#[derive(Debug, Clone)]
pub struct LinearizedDag<N> {
    pub order: Vec<String>,
    pub by_name: HashMap<String, N>,
}

/// Monotonic C3 (Python MRO) DAG linearization matching `dag-linearize.ts`.
///
/// Performs a 3-color DFS closure walk checking identity deduplication and cycles,
/// then computes the C3 merge (highest precedence first).
///
/// # Errors
/// - `E-CAP-CONFLICT` when two distinct nodes share the same name.
/// - `E-CAP-CYCLE` when a dependency cycle exists.
/// - `E-CAP-LINEARIZE` when no consistent C3 linearization exists.
pub fn c3_linearize<N: Clone>(
    roots: &[N],
    name_of: impl Fn(&N) -> &str,
    deps_of: impl Fn(&N) -> &[N],
    identity_eq: impl Fn(&N, &N) -> bool,
) -> Result<LinearizedDag<N>, ArrivalError> {
    const GRAY: u8 = 1;
    const BLACK: u8 = 2;

    let mut by_name: HashMap<String, N> = HashMap::new();
    let mut color: HashMap<String, u8> = HashMap::new();
    let mut stack: Vec<String> = Vec::new();

    #[allow(clippy::too_many_arguments)]
    fn visit<N: Clone>(
        node: &N,
        name_of: &impl Fn(&N) -> &str,
        deps_of: &impl Fn(&N) -> &[N],
        identity_eq: &impl Fn(&N, &N) -> bool,
        by_name: &mut HashMap<String, N>,
        color: &mut HashMap<String, u8>,
        stack: &mut Vec<String>,
    ) -> Result<(), ArrivalError> {
        let name = name_of(node);
        if let Some(existing) = by_name.get(name)
            && !identity_eq(existing, node)
        {
            return Err(ArrivalError::door_with_code(
                "E-CAP-CONFLICT",
                format!("capability name collision for '{name}' with distinct identities"),
            ));
        }
        match color.get(name).copied() {
            Some(BLACK) => return Ok(()),
            Some(GRAY) => {
                let from = stack.iter().position(|s| s == name).unwrap_or(0);
                let mut cycle: Vec<&str> = stack[from..].iter().map(String::as_str).collect();
                cycle.push(name);
                return Err(ArrivalError::door_with_code(
                    "E-CAP-CYCLE",
                    format!("capability dependency cycle detected: {}", cycle.join(" -> ")),
                ));
            }
            _ => {}
        }
        color.insert(name.to_owned(), GRAY);
        stack.push(name.to_owned());
        by_name.insert(name.to_owned(), node.clone());
        for dep in deps_of(node) {
            visit(dep, name_of, deps_of, identity_eq, by_name, color, stack)?;
        }
        stack.pop();
        color.insert(name.to_owned(), BLACK);
        Ok(())
    }

    for root in roots {
        visit(
            root,
            &name_of,
            &deps_of,
            &identity_eq,
            &mut by_name,
            &mut color,
            &mut stack,
        )?;
    }

    fn find_good_head(work: &[Vec<String>]) -> Option<String> {
        for list in work {
            let candidate = &list[0];
            let in_some_tail = work
                .iter()
                .any(|other| other[1..].iter().any(|item| item == candidate));
            if !in_some_tail {
                return Some(candidate.clone());
            }
        }
        None
    }

    fn merge(lists: Vec<Vec<String>>, owner: &str) -> Result<Vec<String>, ArrivalError> {
        let mut out = Vec::new();
        let mut work: Vec<Vec<String>> = lists.into_iter().filter(|l| !l.is_empty()).collect();
        while !work.is_empty() {
            let Some(head) = find_good_head(&work) else {
                let mut blocked: Vec<String> = Vec::new();
                for list in &work {
                    if !blocked.contains(&list[0]) {
                        blocked.push(list[0].clone());
                    }
                }
                return Err(ArrivalError::door_with_code(
                    "E-CAP-LINEARIZE",
                    format!(
                        "inconsistent C3 capability linearization for '{owner}' (blocked heads: {})",
                        blocked.join(", ")
                    ),
                ));
            };
            out.push(head.clone());
            let mut i = work.len();
            while i > 0 {
                i -= 1;
                if work[i][0] == head {
                    work[i].remove(0);
                }
                if work[i].is_empty() {
                    work.remove(i);
                }
            }
        }
        Ok(out)
    }

    fn dedupe_stable(names: Vec<String>) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut out = Vec::with_capacity(names.len());
        for n in names {
            if seen.insert(n.clone()) {
                out.push(n);
            }
        }
        out
    }

    fn lin<N: Clone>(
        name: &str,
        by_name: &HashMap<String, N>,
        name_of: &impl Fn(&N) -> &str,
        deps_of: &impl Fn(&N) -> &[N],
        memo: &mut HashMap<String, Vec<String>>,
    ) -> Result<Vec<String>, ArrivalError> {
        if let Some(cached) = memo.get(name) {
            return Ok(cached.clone());
        }
        let node = by_name
            .get(name)
            .ok_or_else(|| ArrivalError::door_with_code("E-CAP-MISSING", format!("missing node '{name}'")))?;
        let deps = dedupe_stable(deps_of(node).iter().map(|d| name_of(d).to_owned()).collect());
        let mut lists = Vec::with_capacity(deps.len() + 1);
        for d in &deps {
            lists.push(lin(d, by_name, name_of, deps_of, memo)?);
        }
        lists.push(deps);
        let merged = merge(lists, name)?;
        let mut result = Vec::with_capacity(1 + merged.len());
        result.push(name.to_owned());
        result.extend(merged);
        memo.insert(name.to_owned(), result.clone());
        Ok(result)
    }

    let mut memo: HashMap<String, Vec<String>> = HashMap::new();
    let root_names = dedupe_stable(roots.iter().map(|r| name_of(r).to_owned()).collect());
    let mut strict_deps = HashSet::new();
    for rn in &root_names {
        let mro = lin(rn, &by_name, &name_of, &deps_of, &mut memo)?;
        for dep in mro.into_iter().skip(1) {
            strict_deps.insert(dep);
        }
    }
    let filtered_roots: Vec<String> = root_names
        .iter()
        .filter(|n| !strict_deps.contains(*n))
        .cloned()
        .collect();
    let effective_roots = if filtered_roots.is_empty() {
        root_names
    } else {
        filtered_roots
    };

    let mut top_lists = Vec::with_capacity(effective_roots.len() + 1);
    for rn in &effective_roots {
        top_lists.push(lin(rn, &by_name, &name_of, &deps_of, &mut memo)?);
    }
    top_lists.push(effective_roots);
    let top = merge(top_lists, "<dag-root>")?;
    Ok(LinearizedDag {
        order: dedupe_stable(top),
        by_name,
    })
}

/// Convenience wrapper for linearizing [`CapabilityNode`] DAGs.
pub fn c3_linearize_capabilities(
    roots: &[CapabilityNode],
) -> Result<LinearizedDag<CapabilityNode>, ArrivalError> {
    c3_linearize(
        roots,
        CapabilityNode::name,
        CapabilityNode::deps,
        CapabilityNode::same_identity,
    )
}

/// Assembled vocabulary combining C3-linearized Rust and host capabilities, evaluated
/// preludes, and a sealed [`CompiledResolutionChain`].
#[derive(Debug, Clone)]
pub struct Vocabulary {
    chain: Arc<CompiledResolutionChain>,
    extensions: Arc<ExtensionRegistry>,
}

/// Deterministic FNV-1a 64-bit hash accumulator (identical across native & `wasm32`).
struct Fnv1a(u64);

impl Fnv1a {
    const OFFSET: u64 = 0xcbf29ce484222325;
    const PRIME: u64 = 0x00000100000001b3;

    fn new() -> Self {
        Self(Self::OFFSET)
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(Self::PRIME);
        }
    }

    fn write_str(&mut self, s: &str) {
        self.write_bytes(s.as_bytes());
        self.write_bytes(&[0xFF]);
    }

    fn finish(self) -> u64 {
        self.0
    }
}

fn fast_op_for_capability(cap_name: &str, native_name: &str) -> FastOp {
    match cap_name {
        "scheme/core"
        | "scheme/r7rs/numeric"
        | "scheme/lists"
        | "scheme/r7rs/booleans"
        | "scheme/r7rs/equality" => match native_name {
            "+" => FastOp::Add,
            "-" => FastOp::Sub,
            "*" => FastOp::Mul,
            "modulo" => FastOp::Modulo,
            "=" => FastOp::NumEq,
            "<" => FastOp::NumLt,
            "<=" => FastOp::NumLe,
            ">" => FastOp::NumGt,
            ">=" => FastOp::NumGe,
            "zero?" => FastOp::ZeroP,
            "even?" => FastOp::EvenP,
            "odd?" => FastOp::OddP,
            "null?" => FastOp::NullP,
            "pair?" => FastOp::PairP,
            "car" => FastOp::Car,
            "cdr" => FastOp::Cdr,
            "cons" => FastOp::Cons,
            "not" => FastOp::Not,
            "eq?" => FastOp::EqP,
            _ => FastOp::None,
        },
        _ => FastOp::None,
    }
}

impl Vocabulary {
    /// Linearize `roots`, bind all native/host/door symbols, evaluate preludes in
    /// dependency-first order, and seal the resulting [`CompiledResolutionChain`].
    pub fn assemble(
        roots: &[CapabilityNode],
        arena: &mut ValueArena,
        extensions: Arc<ExtensionRegistry>,
    ) -> Result<Self, ArrivalError> {
        let dag = c3_linearize_capabilities(roots)?;
        let mut bindings: HashMap<SymbolId, ValueId> = HashMap::new();
        let mut manifest = CapabilityManifest::new("vocabulary");
        let mut doors: HashMap<SymbolId, DoorMeta> = HashMap::new();
        let mut natives: Vec<NativeDef> = Vec::new();
        let mut fast_ops: Vec<FastOp> = Vec::new();
        let mut host_fns: HashMap<u32, HostFnSpec> = HashMap::new();
        let mut preludes: Vec<String> = Vec::new();
        let mut hasher = Fnv1a::new();

        // Apply lowest-to-highest precedence so higher-precedence capabilities win overrides.
        for cap_name in dag.order.iter().rev() {
            let node = &dag.by_name[cap_name];
            hasher.write_str(cap_name);
            manifest.merge(&node.to_manifest());

            match node {
                CapabilityNode::Rust(rc) => {
                    for kw in rc.kernel_keywords() {
                        hasher.write_str("K");
                        hasher.write_str(kw);
                        let sym = arena.intern_symbol(kw);
                        let kw_val = arena.alloc_kernel_keyword_id(sym);
                        bindings.insert(sym, kw_val);
                        doors.remove(&sym);
                    }
                    for native in rc.natives() {
                        hasher.write_str("N");
                        hasher.write_str(&native.name);
                        let sym = arena.intern_symbol(&native.name);
                        let proc_id = u32::try_from(natives.len())
                            .map_err(|_| ArrivalError::budget_exceeded("native proc pool overflow"))?;
                        fast_ops.push(fast_op_for_capability(cap_name, &native.name));
                        natives.push(native.clone());
                        let proc_val = arena.alloc_native_proc(NativeProcValue {
                            name: sym,
                            proc_id,
                            min_arity: native.min_arity,
                            max_arity: native.max_arity,
                        });
                        bindings.insert(sym, proc_val);
                        doors.remove(&sym);
                    }
                    for (door_name, meta) in rc.doors() {
                        hasher.write_str("D");
                        hasher.write_str(door_name);
                        let sym = arena.intern_symbol(door_name);
                        doors.insert(sym, meta.clone());
                        bindings.remove(&sym);
                    }
                }
                CapabilityNode::Host(hc) => {
                    for hf in &hc.host_fns {
                        hasher.write_str("H");
                        hasher.write_str(&hf.name);
                        hasher.write_bytes(&hf.host_fn_id.to_le_bytes());
                        host_fns.insert(hf.host_fn_id, hf.clone());
                        if !hf.prelude_only {
                            let sym = arena.intern_symbol(&hf.name);
                            let proc_val = arena.alloc_host_proc(HostHandle {
                                realm_id: 0,
                                handle_id: hf.host_fn_id,
                                origin_id: hf.host_fn_id,
                            });
                            bindings.insert(sym, proc_val);
                            doors.remove(&sym);
                        }
                    }
                    for (door_name, meta) in &hc.doors {
                        hasher.write_str("D");
                        hasher.write_str(door_name);
                        let sym = arena.intern_symbol(door_name);
                        doors.insert(sym, meta.clone());
                        bindings.remove(&sym);
                    }
                }
            }

            for src in node.preludes() {
                hasher.write_str("P");
                hasher.write_str(src);
                preludes.push(src.clone());
            }
        }

        let content_hash = hasher.finish();

        // Seed provisional chain so preludes can evaluate against all bound natives/hosts.
        let provisional = Arc::new(
            CompiledResolutionChain::new(
                bindings.clone(),
                dag.order.clone(),
                content_hash,
                manifest.clone(),
                doors.clone(),
                natives.clone(),
                host_fns.clone(),
            )
            .with_fast_ops(fast_ops.clone()),
        );

        let mut prelude_envs_snapshot: Option<(EnvStore, FrameId)> = None;
        let mut prelude_macros = MacroEnv::new();

        if !preludes.is_empty() {
            let mut envs = EnvStore::new();
            let prelude_root = envs.alloc_root_from_chain(&provisional);
            let mut current_frame = prelude_root;

            let owned_arena = std::mem::take(arena);
            let mut eval = Evaluator::with_state(
                owned_arena,
                envs,
                Arc::clone(&provisional),
                Arc::clone(&extensions),
                false,
            );

            for src in &preludes {
                let raw_forms = match read_program(src, eval.arena_mut()) {
                    Ok(f) => f,
                    Err(e) => {
                        *arena = eval.into_arena();
                        return Err(e);
                    }
                };
                let expanded =
                    match expand_program_with_env(&raw_forms, eval.arena_mut(), &mut prelude_macros)
                    {
                        Ok(ex) => ex,
                        Err(e) => {
                            *arena = eval.into_arena();
                            return Err(e);
                        }
                    };
                let turn_frame = eval.envs_mut().alloc_frame(Some(current_frame));
                eval.eval_forms_in_frame(&expanded.forms, turn_frame);
                match eval.step_until_yield(None) {
                    StepOutcome::Done(_) => {
                        current_frame = eval.current_turn_frame();
                        eval.envs_mut().seal(current_frame);
                    }
                    StepOutcome::Err(err) => {
                        *arena = eval.into_arena();
                        return Err(err);
                    }
                    StepOutcome::YieldHostCall { host_fn_id, .. } => {
                        *arena = eval.into_arena();
                        return Err(ArrivalError::door_with_code(
                            "E-PRELUDE-YIELD",
                            format!(
                                "capability prelude attempted to call async host fn {host_fn_id}"
                            ),
                        ));
                    }
                    StepOutcome::YieldHostProcCall {
                        realm_id,
                        handle_id,
                        ..
                    } => {
                        *arena = eval.into_arena();
                        return Err(ArrivalError::door_with_code(
                            "E-PRELUDE-YIELD",
                            format!(
                                "capability prelude attempted to call host proc {realm_id}:{handle_id}"
                            ),
                        ));
                    }
                    StepOutcome::YieldReadField { key, .. } => {
                        *arena = eval.into_arena();
                        return Err(ArrivalError::door_with_code(
                            "E-PRELUDE-YIELD",
                            format!("capability prelude attempted to read host field '{key}'"),
                        ));
                    }
                    StepOutcome::YieldReadFieldsBatch { .. }
                    | StepOutcome::YieldReadMultiFieldsBatch { .. } => {
                        *arena = eval.into_arena();
                        return Err(ArrivalError::door_with_code(
                            "E-PRELUDE-YIELD",
                            "capability prelude attempted to batch-read host fields",
                        ));
                    }
                }
            }

            let (returned_arena, returned_envs) = eval.into_arena_and_envs();
            *arena = returned_arena;

            // Collect bindings produced by prelude defines back into the flat chain.
            let mut chain_frames = Vec::new();
            let mut cursor = Some(current_frame);
            while let Some(fid) = cursor {
                if fid == prelude_root {
                    break;
                }
                chain_frames.push(fid);
                cursor = returned_envs.frame(fid).parent();
            }
            for fid in chain_frames.into_iter().rev() {
                for (sym, cell) in returned_envs.frame(fid).bindings_iter() {
                    if let crate::env::BindingCell::Bound(val) = cell {
                        bindings.insert(sym, val);
                    }
                }
            }
            prelude_envs_snapshot = Some((returned_envs, current_frame));
        }

        let mut built_chain = CompiledResolutionChain::new(
            bindings,
            dag.order,
            content_hash,
            manifest,
            doors,
            natives,
            host_fns,
        )
        .with_fast_ops(fast_ops)
        .with_prelude_macros(prelude_macros);
        if let Some((p_envs, top_frame)) = prelude_envs_snapshot {
            built_chain = built_chain.with_prelude_envs(p_envs, top_frame);
        }
        let final_chain = Arc::new(built_chain);

        Ok(Self {
            chain: final_chain,
            extensions,
        })
    }

    /// Fast incremental layering of extra independent capability roots (e.g. host capabilities
    /// or `arrival/overridable`) on top of an already-evaluated base template snapshot.
    ///
    /// Returns `Ok(None)` if any extra root overrides a symbol already bound in `base_chain`
    /// or introduces a door conflicting with a base binding, signaling the caller to fall back
    /// to full [`Vocabulary::assemble`].
    pub fn extend_from_base(
        extra_roots: &[CapabilityNode],
        arena: &mut ValueArena,
        envs: &mut EnvStore,
        base_chain: &CompiledResolutionChain,
        base_top_frame: FrameId,
        extensions: Arc<ExtensionRegistry>,
    ) -> Result<Option<(CompiledResolutionChain, FrameId)>, ArrivalError> {
        let extra_dag = c3_linearize_capabilities(extra_roots)?;
        let base_order_set: HashSet<&str> = base_chain.order().iter().map(String::as_str).collect();
        for name in &extra_dag.order {
            if base_order_set.contains(name.as_str()) {
                return Err(ArrivalError::door_with_code(
                    "E-CAP-CONFLICT",
                    format!("capability name collision for '{name}' with distinct identities"),
                ));
            }
        }

        let mut bindings = base_chain.bindings().clone();
        let mut manifest = base_chain.manifest().clone();
        let mut doors = base_chain.doors().clone();
        let mut natives = base_chain.natives().to_vec();
        let mut fast_ops = base_chain.fast_ops().to_vec();
        let mut host_fns = base_chain.host_fns().clone();
        let mut preludes: Vec<String> = Vec::new();
        let mut added_bindings: Vec<(SymbolId, ValueId)> = Vec::new();
        let mut hasher = Fnv1a::new();
        hasher.write_bytes(&base_chain.content_hash().to_le_bytes());

        for cap_name in extra_dag.order.iter().rev() {
            let node = &extra_dag.by_name[cap_name];
            hasher.write_str(cap_name);
            manifest.merge(&node.to_manifest());

            match node {
                CapabilityNode::Rust(rc) => {
                    for kw in rc.kernel_keywords() {
                        hasher.write_str("K");
                        hasher.write_str(kw);
                        let sym = arena.intern_symbol(kw);
                        let kw_val = arena.alloc_kernel_keyword_id(sym);
                        bindings.insert(sym, kw_val);
                        doors.remove(&sym);
                    }
                    for native in rc.natives() {
                        if let Some(sym) = arena.lookup_symbol(&native.name)
                            && (bindings.contains_key(&sym) || doors.contains_key(&sym))
                        {
                            return Ok(None);
                        }
                        hasher.write_str("N");
                        hasher.write_str(&native.name);
                        let sym = arena.intern_symbol(&native.name);
                        let proc_id = u32::try_from(natives.len())
                            .map_err(|_| ArrivalError::budget_exceeded("native proc pool overflow"))?;
                        fast_ops.push(fast_op_for_capability(cap_name, &native.name));
                        natives.push(native.clone());
                        let proc_val = arena.alloc_native_proc(NativeProcValue {
                            name: sym,
                            proc_id,
                            min_arity: native.min_arity,
                            max_arity: native.max_arity,
                        });
                        bindings.insert(sym, proc_val);
                        added_bindings.push((sym, proc_val));
                    }
                    for (door_name, meta) in rc.doors() {
                        if let Some(sym) = arena.lookup_symbol(door_name)
                            && bindings.contains_key(&sym)
                        {
                            return Ok(None);
                        }
                        hasher.write_str("D");
                        hasher.write_str(door_name);
                        let sym = arena.intern_symbol(door_name);
                        doors.insert(sym, meta.clone());
                    }
                }
                CapabilityNode::Host(hc) => {
                    for hf in &hc.host_fns {
                        if !hf.prelude_only
                            && let Some(sym) = arena.lookup_symbol(&hf.name)
                            && (bindings.contains_key(&sym) || doors.contains_key(&sym))
                        {
                            return Ok(None);
                        }
                        hasher.write_str("H");
                        hasher.write_str(&hf.name);
                        hasher.write_bytes(&hf.host_fn_id.to_le_bytes());
                        host_fns.insert(hf.host_fn_id, hf.clone());
                        if !hf.prelude_only {
                            let sym = arena.intern_symbol(&hf.name);
                            let proc_val = arena.alloc_host_proc(HostHandle {
                                realm_id: 0,
                                handle_id: hf.host_fn_id,
                                origin_id: hf.host_fn_id,
                            });
                            bindings.insert(sym, proc_val);
                            added_bindings.push((sym, proc_val));
                        }
                    }
                    for (door_name, meta) in &hc.doors {
                        if let Some(sym) = arena.lookup_symbol(door_name)
                            && bindings.contains_key(&sym)
                        {
                            return Ok(None);
                        }
                        hasher.write_str("D");
                        hasher.write_str(door_name);
                        let sym = arena.intern_symbol(door_name);
                        doors.insert(sym, meta.clone());
                    }
                }
            }

            for src in node.preludes() {
                hasher.write_str("P");
                hasher.write_str(src);
                preludes.push(src.clone());
            }
        }

        let mut order = extra_dag.order;
        order.extend_from_slice(base_chain.order());
        let content_hash = hasher.finish();

        // Bind newly added host/native symbols in a sealed child frame atop the template frame.
        let mut current_frame = base_top_frame;
        if !added_bindings.is_empty() {
            let ext_frame = envs.alloc_frame(Some(current_frame));
            for (sym, val) in added_bindings {
                let _ = envs.bind_once_raw(ext_frame, sym, val);
            }
            envs.seal(ext_frame);
            current_frame = ext_frame;
        }

        let mut prelude_macros = base_chain.prelude_macros().clone();

        if !preludes.is_empty() {
            let provisional = Arc::new(
                CompiledResolutionChain::new(
                    bindings.clone(),
                    order.clone(),
                    content_hash,
                    manifest.clone(),
                    doors.clone(),
                    natives.clone(),
                    host_fns.clone(),
                )
                .with_fast_ops(fast_ops.clone()),
            );

            let owned_arena = std::mem::take(arena);
            let owned_envs = std::mem::take(envs);
            let prelude_anchor = current_frame;
            let mut eval = Evaluator::with_state(
                owned_arena,
                owned_envs,
                Arc::clone(&provisional),
                extensions,
                false,
            );

            for src in &preludes {
                let raw_forms = match read_program(src, eval.arena_mut()) {
                    Ok(f) => f,
                    Err(e) => {
                        let (a, ev) = eval.into_arena_and_envs();
                        *arena = a;
                        *envs = ev;
                        return Err(e);
                    }
                };
                let expanded =
                    match expand_program_with_env(&raw_forms, eval.arena_mut(), &mut prelude_macros)
                    {
                        Ok(ex) => ex,
                        Err(e) => {
                            let (a, ev) = eval.into_arena_and_envs();
                            *arena = a;
                            *envs = ev;
                            return Err(e);
                        }
                    };
                let turn_frame = eval.envs_mut().alloc_frame(Some(current_frame));
                eval.eval_forms_in_frame(&expanded.forms, turn_frame);
                match eval.step_until_yield(None) {
                    StepOutcome::Done(_) => {
                        current_frame = eval.current_turn_frame();
                        eval.envs_mut().seal(current_frame);
                    }
                    StepOutcome::Err(err) => {
                        let (a, ev) = eval.into_arena_and_envs();
                        *arena = a;
                        *envs = ev;
                        return Err(err);
                    }
                    StepOutcome::YieldHostCall { host_fn_id, .. } => {
                        let (a, ev) = eval.into_arena_and_envs();
                        *arena = a;
                        *envs = ev;
                        return Err(ArrivalError::door_with_code(
                            "E-PRELUDE-YIELD",
                            format!(
                                "capability prelude attempted to call async host fn {host_fn_id}"
                            ),
                        ));
                    }
                    StepOutcome::YieldHostProcCall {
                        realm_id,
                        handle_id,
                        ..
                    } => {
                        let (a, ev) = eval.into_arena_and_envs();
                        *arena = a;
                        *envs = ev;
                        return Err(ArrivalError::door_with_code(
                            "E-PRELUDE-YIELD",
                            format!(
                                "capability prelude attempted to call host proc {realm_id}:{handle_id}"
                            ),
                        ));
                    }
                    StepOutcome::YieldReadField { key, .. } => {
                        let (a, ev) = eval.into_arena_and_envs();
                        *arena = a;
                        *envs = ev;
                        return Err(ArrivalError::door_with_code(
                            "E-PRELUDE-YIELD",
                            format!("capability prelude attempted to read host field '{key}'"),
                        ));
                    }
                    StepOutcome::YieldReadFieldsBatch { .. }
                    | StepOutcome::YieldReadMultiFieldsBatch { .. } => {
                        let (a, ev) = eval.into_arena_and_envs();
                        *arena = a;
                        *envs = ev;
                        return Err(ArrivalError::door_with_code(
                            "E-PRELUDE-YIELD",
                            "capability prelude attempted to batch-read host fields",
                        ));
                    }
                }
            }

            let (returned_arena, returned_envs) = eval.into_arena_and_envs();
            *arena = returned_arena;
            *envs = returned_envs;

            let mut chain_frames = Vec::new();
            let mut cursor = Some(current_frame);
            while let Some(fid) = cursor {
                if fid == prelude_anchor {
                    break;
                }
                chain_frames.push(fid);
                cursor = envs.frame(fid).parent();
            }
            for fid in chain_frames.into_iter().rev() {
                for (sym, cell) in envs.frame(fid).bindings_iter() {
                    if let crate::env::BindingCell::Bound(val) = cell {
                        bindings.insert(sym, val);
                    }
                }
            }
        }

        let final_chain = CompiledResolutionChain::new(
            bindings,
            order,
            content_hash,
            manifest,
            doors,
            natives,
            host_fns,
        )
        .with_fast_ops(fast_ops)
        .with_prelude_envs(envs.clone(), current_frame)
        .with_prelude_macros(prelude_macros);

        Ok(Some((final_chain, current_frame)))
    }

    pub fn chain(&self) -> &Arc<CompiledResolutionChain> {
        &self.chain
    }

    pub fn extensions(&self) -> &Arc<ExtensionRegistry> {
        &self.extensions
    }

    pub fn manifest(&self) -> &CapabilityManifest {
        self.chain.manifest()
    }

    pub fn order(&self) -> &[String] {
        self.chain.order()
    }

    pub fn content_hash(&self) -> u64 {
        self.chain.content_hash()
    }

    pub fn new_session(&self, envs: &mut EnvStore) -> LexicalScope {
        LexicalScope::new(Arc::clone(&self.chain), envs)
    }
}
