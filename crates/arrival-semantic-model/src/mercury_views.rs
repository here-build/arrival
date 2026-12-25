use crate::coreform::{CoreForm, CoreFormKind, NodeId};
use crate::manifest::{CapabilityManifest, DoorCategory, RefPolicy, TypeFacts};
use arrival_syntax::Span;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Reason a top-level define survived dead-code shaking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeepReason {
    MainEntry,
    ReferencedByLive,
    EffectfulTopLevel,
    ExportedRoot,
}

/// Shaking decision for a top-level definition (decision, not raw liveness flag).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "action", content = "reason", rename_all = "kebab-case")]
pub enum ShakeDecision {
    Keep(KeepReason),
    Prune,
}

/// Whole-program shake decision plan.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShakePlan {
    pub decisions: BTreeMap<String, ShakeDecision>,
    pub live_form_indices: Vec<usize>,
    pub pruned_names: Vec<String>,
}

/// Asyncness state settled by the lookahead dataflow fixpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Asyncness {
    Sync,
    Async,
}

/// Whole-program asyncness plan (seeded by manifest `is_async` ports, never `TypeFacts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AsyncnessPlan {
    pub program: Asyncness,
    pub by_define: BTreeMap<String, Asyncness>,
    pub by_node: BTreeMap<NodeId, Asyncness>,
}

/// Per-node lowering decision matching the Mercury constitution §4.2 fallback ladder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum LoweringDecision {
    EmitRule {
        symbol: String,
    },
    Eta {
        symbol: String,
        arity: usize,
    },
    RuntimeShim {
        symbol: String,
    },
    Door {
        category: DoorCategory,
        reason: String,
    },
}

/// Truthiness guard decision for conditional/boolean positions (Law T + Law F).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GuardForm {
    /// Condition is provably boolean via `TypeFacts.boolean` — emit bare JS test.
    Bare,
    /// Absent or unproven fact — emit Scheme truthiness guard (`!== false`).
    SchemeTruthGuard,
}

/// Recorded binding declaration site gathered during global lookahead census.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BindingSite {
    pub node_id: NodeId,
    pub original: String,
    pub scope_depth: usize,
    pub span: Span,
}

/// Global lookahead census computed over the shaken program before emitting any byte.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BindingCensus {
    pub bindings: Vec<BindingSite>,
    pub referenced_globals: BTreeSet<String>,
    pub runtime_shims_needed: BTreeSet<String>,
    pub reserved_names: BTreeSet<String>,
}

/// Up-front JS-safe identifier allocations produced by `allocate_names` (zero ad-hoc `fresh()`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AllocatedNames {
    pub by_node: BTreeMap<NodeId, String>,
    pub by_top_level: BTreeMap<String, String>,
}

/// One module `(require ...)` import derived during lookahead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequireImport {
    pub spec: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
}

/// Complete import manifest derived before emitting byte 0 (zero emit-then-scan post-pass).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportPlan {
    pub runtime_shims: Vec<String>,
    pub requires: Vec<RequireImport>,
}

const JS_RESERVED: &[&str] = &[
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "implements",
    "import",
    "in",
    "instanceof",
    "interface",
    "let",
    "new",
    "null",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "undefined",
    "var",
    "void",
    "while",
    "with",
    "yield",
    "NaN",
    "Infinity",
];

/// Computes dead-code shaking decisions over top-level defines using cached per-form
/// references and effectfulness. Pure dead defines are pruned; effectful defines survive.
pub fn shake_program(
    forms: &[CoreForm],
    form_refs: &[BTreeSet<String>],
    form_effectful: &[bool],
    exported_roots: &BTreeSet<String>,
) -> ShakePlan {
    let mut name_to_indices: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut live_indices = BTreeSet::new();
    let mut keep_reasons: BTreeMap<String, KeepReason> = BTreeMap::new();

    for (idx, form) in forms.iter().enumerate() {
        if let Some(name) = form.define_name() {
            name_to_indices
                .entry(name.to_string())
                .or_default()
                .push(idx);
            if exported_roots.contains(name) {
                live_indices.insert(idx);
                keep_reasons.insert(name.to_string(), KeepReason::ExportedRoot);
            } else if form_effectful.get(idx).copied().unwrap_or(false) {
                live_indices.insert(idx);
                keep_reasons.insert(name.to_string(), KeepReason::EffectfulTopLevel);
            }
        } else {
            // Non-define top-level expressions form the program's main entry.
            live_indices.insert(idx);
        }
    }

    // Transitively mark referenced top-level defines live to fixpoint.
    let mut worklist: Vec<usize> = live_indices.iter().copied().collect();
    while let Some(idx) = worklist.pop() {
        if let Some(refs) = form_refs.get(idx) {
            for r in refs {
                if let Some(targets) = name_to_indices.get(r) {
                    for &target_idx in targets {
                        if live_indices.insert(target_idx) {
                            keep_reasons
                                .entry(r.clone())
                                .or_insert(KeepReason::ReferencedByLive);
                            worklist.push(target_idx);
                        }
                    }
                }
            }
        }
    }

    let mut decisions = BTreeMap::new();
    let mut pruned_names = Vec::new();
    for (name, indices) in &name_to_indices {
        if indices.iter().any(|i| live_indices.contains(i)) {
            let reason = keep_reasons
                .get(name)
                .copied()
                .unwrap_or(KeepReason::ReferencedByLive);
            decisions.insert(name.clone(), ShakeDecision::Keep(reason));
        } else {
            decisions.insert(name.clone(), ShakeDecision::Prune);
            pruned_names.push(name.clone());
        }
    }

    ShakePlan {
        decisions,
        live_form_indices: live_indices.into_iter().collect(),
        pruned_names,
    }
}

/// Computes the `{Sync, Async}` dataflow fixpoint across top-level defines and AST nodes,
/// seeded exclusively by `manifest` async/effect declarations (Law W).
pub fn compute_asyncness(forms: &[CoreForm], manifest: &CapabilityManifest) -> AsyncnessPlan {
    let mut define_async: BTreeMap<String, Asyncness> = BTreeMap::new();
    for form in forms {
        if let Some(name) = form.define_name() {
            define_async.insert(name.to_string(), Asyncness::Sync);
        }
    }

    // Fixpoint over top-level defines (declared bottom = Sync).
    loop {
        let mut changed = false;
        for form in forms {
            let Some(name) = form.define_name() else {
                continue;
            };
            if define_async.get(name) == Some(&Asyncness::Async) {
                continue;
            }
            if expr_reaches_async(form, manifest, &define_async) {
                define_async.insert(name.to_string(), Asyncness::Async);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let mut by_node = BTreeMap::new();
    let mut program = Asyncness::Sync;
    let empty_bound = BTreeSet::new();
    for form in forms {
        let a = annotate_async_nodes(form, &empty_bound, manifest, &define_async, &mut by_node);
        if a == Asyncness::Async && form.define_name().is_none() {
            program = Asyncness::Async;
        }
    }

    AsyncnessPlan {
        program,
        by_define: define_async,
        by_node,
    }
}

fn expr_reaches_async(
    form: &CoreForm,
    manifest: &CapabilityManifest,
    define_async: &BTreeMap<String, Asyncness>,
) -> bool {
    let mut bound = BTreeSet::new();
    expr_reaches_async_scoped(form, &mut bound, manifest, define_async)
}

fn expr_reaches_async_scoped(
    form: &CoreForm,
    bound: &mut BTreeSet<String>,
    manifest: &CapabilityManifest,
    define_async: &BTreeMap<String, Asyncness>,
) -> bool {
    match &form.kind {
        CoreFormKind::Define { value, .. } => {
            expr_reaches_async_scoped(value, bound, manifest, define_async)
        }
        CoreFormKind::DefineFn { params, body, .. } | CoreFormKind::Lambda { params, body } => {
            let mut inner = bound.clone();
            for p in &params.params {
                inner.insert(p.clone());
            }
            if let Some(r) = &params.rest {
                inner.insert(r.clone());
            }
            for expr in body {
                if let Some(name) = expr.define_name() {
                    inner.insert(name.to_string());
                }
            }
            body.iter()
                .any(|e| expr_reaches_async_scoped(e, &mut inner, manifest, define_async))
        }
        CoreFormKind::Let { bindings, body, .. } => {
            let mut inner = bound.clone();
            for b in bindings {
                if expr_reaches_async_scoped(&b.value, &mut inner, manifest, define_async) {
                    return true;
                }
                inner.insert(b.name.clone());
            }
            body.iter()
                .any(|e| expr_reaches_async_scoped(e, &mut inner, manifest, define_async))
        }
        CoreFormKind::NamedLet {
            name,
            bindings,
            body,
        } => {
            let mut inner = bound.clone();
            inner.insert(name.clone());
            for b in bindings {
                if expr_reaches_async_scoped(&b.value, bound, manifest, define_async) {
                    return true;
                }
                inner.insert(b.name.clone());
            }
            body.iter()
                .any(|e| expr_reaches_async_scoped(e, &mut inner, manifest, define_async))
        }
        CoreFormKind::Begin { body } => body
            .iter()
            .any(|e| expr_reaches_async_scoped(e, bound, manifest, define_async)),
        CoreFormKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            expr_reaches_async_scoped(cond, bound, manifest, define_async)
                || expr_reaches_async_scoped(then_branch, bound, manifest, define_async)
                || else_branch
                    .as_ref()
                    .is_some_and(|el| expr_reaches_async_scoped(el, bound, manifest, define_async))
        }
        CoreFormKind::And { args } | CoreFormKind::Or { args } => args
            .iter()
            .any(|a| expr_reaches_async_scoped(a, bound, manifest, define_async)),
        CoreFormKind::App { callee, args } => {
            expr_reaches_async_scoped(callee, bound, manifest, define_async)
                || args
                    .iter()
                    .any(|a| expr_reaches_async_scoped(a, bound, manifest, define_async))
        }
        CoreFormKind::Ref { name } => {
            !bound.contains(name)
                && (manifest.lookup(name).is_some_and(|s| s.is_async)
                    || define_async.get(name) == Some(&Asyncness::Async))
        }
        CoreFormKind::Dict { entries } => entries.iter().any(|e| {
            expr_reaches_async_scoped(&e.key, bound, manifest, define_async)
                || expr_reaches_async_scoped(&e.value, bound, manifest, define_async)
        }),
        CoreFormKind::Vector { items } => items
            .iter()
            .any(|i| expr_reaches_async_scoped(i, bound, manifest, define_async)),
        CoreFormKind::Quote { .. }
        | CoreFormKind::Lit { .. }
        | CoreFormKind::Require { .. }
        | CoreFormKind::Door { .. } => false,
    }
}

fn annotate_async_nodes(
    form: &CoreForm,
    bound: &BTreeSet<String>,
    manifest: &CapabilityManifest,
    define_async: &BTreeMap<String, Asyncness>,
    out: &mut BTreeMap<NodeId, Asyncness>,
) -> Asyncness {
    let mut is_async = false;
    match &form.kind {
        CoreFormKind::Define { value, .. } => {
            is_async |=
                annotate_async_nodes(value, bound, manifest, define_async, out) == Asyncness::Async;
        }
        CoreFormKind::DefineFn { params, body, .. } | CoreFormKind::Lambda { params, body } => {
            let mut inner = bound.clone();
            for p in &params.params {
                inner.insert(p.clone());
            }
            if let Some(r) = &params.rest {
                inner.insert(r.clone());
            }
            for expr in body {
                if let Some(name) = expr.define_name() {
                    inner.insert(name.to_string());
                }
            }
            for expr in body {
                is_async |= annotate_async_nodes(expr, &inner, manifest, define_async, out)
                    == Asyncness::Async;
            }
        }
        CoreFormKind::Begin { body } => {
            for expr in body {
                is_async |= annotate_async_nodes(expr, bound, manifest, define_async, out)
                    == Asyncness::Async;
            }
        }
        CoreFormKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            is_async |=
                annotate_async_nodes(cond, bound, manifest, define_async, out) == Asyncness::Async;
            is_async |= annotate_async_nodes(then_branch, bound, manifest, define_async, out)
                == Asyncness::Async;
            if let Some(el) = else_branch {
                is_async |= annotate_async_nodes(el, bound, manifest, define_async, out)
                    == Asyncness::Async;
            }
        }
        CoreFormKind::And { args } | CoreFormKind::Or { args } => {
            for arg in args {
                is_async |= annotate_async_nodes(arg, bound, manifest, define_async, out)
                    == Asyncness::Async;
            }
        }
        CoreFormKind::Let { bindings, body, .. } => {
            let mut inner = bound.clone();
            for b in bindings {
                is_async |= annotate_async_nodes(&b.value, &inner, manifest, define_async, out)
                    == Asyncness::Async;
                inner.insert(b.name.clone());
            }
            for expr in body {
                is_async |= annotate_async_nodes(expr, &inner, manifest, define_async, out)
                    == Asyncness::Async;
            }
        }
        CoreFormKind::NamedLet {
            name,
            bindings,
            body,
        } => {
            let mut inner = bound.clone();
            inner.insert(name.clone());
            for b in bindings {
                is_async |= annotate_async_nodes(&b.value, bound, manifest, define_async, out)
                    == Asyncness::Async;
                inner.insert(b.name.clone());
            }
            for expr in body {
                is_async |= annotate_async_nodes(expr, &inner, manifest, define_async, out)
                    == Asyncness::Async;
            }
        }
        CoreFormKind::App { callee, args } => {
            if let CoreFormKind::Ref { name } = &callee.kind
                && !bound.contains(name)
                && (manifest.lookup(name).is_some_and(|s| s.is_async)
                    || define_async.get(name) == Some(&Asyncness::Async))
            {
                is_async = true;
            }
            is_async |= annotate_async_nodes(callee, bound, manifest, define_async, out)
                == Asyncness::Async;
            for arg in args {
                is_async |= annotate_async_nodes(arg, bound, manifest, define_async, out)
                    == Asyncness::Async;
            }
        }
        CoreFormKind::Ref { name } => {
            if !bound.contains(name)
                && (manifest.lookup(name).is_some_and(|s| s.is_async)
                    || define_async.get(name) == Some(&Asyncness::Async))
            {
                is_async = true;
            }
        }
        CoreFormKind::Dict { entries } => {
            for e in entries {
                is_async |= annotate_async_nodes(&e.key, bound, manifest, define_async, out)
                    == Asyncness::Async;
                is_async |= annotate_async_nodes(&e.value, bound, manifest, define_async, out)
                    == Asyncness::Async;
            }
        }
        CoreFormKind::Vector { items } => {
            for item in items {
                is_async |= annotate_async_nodes(item, bound, manifest, define_async, out)
                    == Asyncness::Async;
            }
        }
        CoreFormKind::Quote { .. }
        | CoreFormKind::Lit { .. }
        | CoreFormKind::Require { .. }
        | CoreFormKind::Door { .. } => {}
    }

    let state = if is_async {
        Asyncness::Async
    } else {
        Asyncness::Sync
    };
    out.insert(form.id, state);
    state
}

/// Closed set of symbols lowered inline by Mercury without a `./runtime.js` shim.
fn has_mercury_inline_rule(name: &str) -> bool {
    if matches!(
        name,
        "+" | "-"
            | "*"
            | "/"
            | "quotient"
            | "modulo"
            | "remainder"
            | "="
            | "<"
            | ">"
            | "<="
            | ">="
            | "eq?"
            | "eqv?"
            | "equal?"
            | "not"
            | "car"
            | "cdr"
            | "cons"
            | "append"
            | "list"
            | "vector"
            | "dict"
            | "map"
            | "filter"
            | "for-each"
            | "string-append"
            | "length"
            | "vector-length"
            | "string-length"
            | "list-ref"
            | "vector-ref"
            | "dict-ref"
            | "null?"
            | "empty?"
            | "pair?"
            | "list?"
            | "number?"
            | "string?"
            | "boolean?"
            | "vector?"
            | "dict?"
            | "symbol?"
            | "zero?"
    ) || (name.len() > 1 && name.starts_with(':'))
    {
        return true;
    }
    let bytes = name.as_bytes();
    bytes.len() >= 4
        && bytes.len() <= 6
        && bytes[0] == b'c'
        && bytes[bytes.len() - 1] == b'r'
        && bytes[1..bytes.len() - 1]
            .iter()
            .all(|&b| b == b'a' || b == b'd')
}

/// Truthiness guard decision for a node driven strictly by `TypeFacts` (Law F).
pub fn guard_form_at(facts: Option<&TypeFacts>) -> GuardForm {
    if facts.is_some_and(|f| f.boolean) {
        GuardForm::Bare
    } else {
        GuardForm::SchemeTruthGuard
    }
}

/// Lowers a single `CoreForm` site to its decision rung (`EmitRule | Eta | RuntimeShim | Door`).
pub fn lowering_decision_for(
    node: &CoreForm,
    manifest: &CapabilityManifest,
    facts: Option<&TypeFacts>,
) -> Option<LoweringDecision> {
    match &node.kind {
        CoreFormKind::Door { category, reason } => Some(LoweringDecision::Door {
            category: *category,
            reason: reason.clone(),
        }),
        CoreFormKind::App { callee, .. } => {
            let CoreFormKind::Ref { name } = &callee.kind else {
                return None;
            };
            let sym = manifest.lookup(name)?;
            if let Some(door) = &sym.door {
                return Some(LoweringDecision::Door {
                    category: door.category,
                    reason: door.reason.clone(),
                });
            }
            if sym.has_emit_rule && has_mercury_inline_rule(name) {
                Some(LoweringDecision::EmitRule {
                    symbol: name.clone(),
                })
            } else {
                Some(LoweringDecision::RuntimeShim {
                    symbol: name.clone(),
                })
            }
        }
        CoreFormKind::Ref { name } => {
            let sym = manifest.lookup(name)?;
            if let Some(door) = &sym.door {
                return Some(LoweringDecision::Door {
                    category: door.category,
                    reason: door.reason.clone(),
                });
            }
            match sym.ref_policy {
                RefPolicy::Door => Some(LoweringDecision::Door {
                    category: DoorCategory::UnsupportedForm,
                    reason: format!("`{name}` cannot be used in value position"),
                }),
                RefPolicy::Eta => {
                    // Law F: eta-expansion in value position requires instantiated callable facts.
                    if let Some(arity) = facts
                        .and_then(|f| f.callable.as_ref())
                        .and_then(|c| c.arity)
                    {
                        Some(LoweringDecision::Eta {
                            symbol: name.clone(),
                            arity,
                        })
                    } else {
                        Some(LoweringDecision::RuntimeShim {
                            symbol: name.clone(),
                        })
                    }
                }
                RefPolicy::Shim => Some(LoweringDecision::RuntimeShim {
                    symbol: name.clone(),
                }),
            }
        }
        _ => None,
    }
}

/// Global lookahead census over the shaken live forms.
pub fn binding_census(
    forms: &[CoreForm],
    shake: &ShakePlan,
    manifest: &CapabilityManifest,
    type_facts: &BTreeMap<NodeId, TypeFacts>,
) -> BindingCensus {
    let mut census = BindingCensus::default();
    for &kw in JS_RESERVED {
        census.reserved_names.insert(kw.to_string());
    }

    let mut top_names = BTreeSet::new();
    for &idx in &shake.live_form_indices {
        if let Some(name) = forms.get(idx).and_then(CoreForm::define_name) {
            top_names.insert(name.to_string());
        }
    }

    for &idx in &shake.live_form_indices {
        if let Some(form) = forms.get(idx) {
            collect_census(
                form,
                0,
                &top_names,
                manifest,
                type_facts,
                &mut census,
            );
        }
    }

    census
}

fn collect_census(
    form: &CoreForm,
    depth: usize,
    locals: &BTreeSet<String>,
    manifest: &CapabilityManifest,
    type_facts: &BTreeMap<NodeId, TypeFacts>,
    census: &mut BindingCensus,
) {
    match &form.kind {
        CoreFormKind::Define { name, value } => {
            census.bindings.push(BindingSite {
                node_id: form.id,
                original: name.clone(),
                scope_depth: depth,
                span: form.span,
            });
            collect_census(value, depth, locals, manifest, type_facts, census);
        }
        CoreFormKind::DefineFn { name, params, body } => {
            census.bindings.push(BindingSite {
                node_id: form.id,
                original: name.clone(),
                scope_depth: depth,
                span: form.span,
            });
            let mut inner = locals.clone();
            inner.insert(name.clone());
            for p in params.iter_names() {
                inner.insert(p.to_string());
                census.bindings.push(BindingSite {
                    node_id: form.id,
                    original: p.to_string(),
                    scope_depth: depth + 1,
                    span: form.span,
                });
            }
            for expr in body {
                collect_census(expr, depth + 1, &inner, manifest, type_facts, census);
            }
        }
        CoreFormKind::Lambda { params, body } => {
            let mut inner = locals.clone();
            for p in params.iter_names() {
                inner.insert(p.to_string());
                census.bindings.push(BindingSite {
                    node_id: form.id,
                    original: p.to_string(),
                    scope_depth: depth + 1,
                    span: form.span,
                });
            }
            for expr in body {
                collect_census(expr, depth + 1, &inner, manifest, type_facts, census);
            }
        }
        CoreFormKind::Let { bindings, body, .. } => {
            let mut inner = locals.clone();
            for b in bindings {
                collect_census(&b.value, depth, locals, manifest, type_facts, census);
                inner.insert(b.name.clone());
                census.bindings.push(BindingSite {
                    node_id: b.value.id,
                    original: b.name.clone(),
                    scope_depth: depth + 1,
                    span: b.span,
                });
            }
            for expr in body {
                collect_census(expr, depth + 1, &inner, manifest, type_facts, census);
            }
        }
        CoreFormKind::NamedLet {
            name,
            bindings,
            body,
        } => {
            let mut inner = locals.clone();
            inner.insert(name.clone());
            census.bindings.push(BindingSite {
                node_id: form.id,
                original: name.clone(),
                scope_depth: depth + 1,
                span: form.span,
            });
            for b in bindings {
                collect_census(&b.value, depth, locals, manifest, type_facts, census);
                inner.insert(b.name.clone());
                census.bindings.push(BindingSite {
                    node_id: b.value.id,
                    original: b.name.clone(),
                    scope_depth: depth + 1,
                    span: b.span,
                });
            }
            for expr in body {
                collect_census(expr, depth + 1, &inner, manifest, type_facts, census);
            }
        }
        CoreFormKind::App { callee, args } => {
            if let CoreFormKind::Ref { name } = &callee.kind
                && !locals.contains(name)
                && let Some(LoweringDecision::RuntimeShim { symbol }) =
                    lowering_decision_for(form, manifest, type_facts.get(&form.id))
            {
                census.runtime_shims_needed.insert(symbol);
            }
            // Do not re-visit callee Ref as a value-position symbol if it's already handled as call head.
            if let CoreFormKind::Ref { name } = &callee.kind {
                if !locals.contains(name) && manifest.lookup(name).is_some() {
                    census.referenced_globals.insert(name.clone());
                }
            } else {
                collect_census(callee, depth, locals, manifest, type_facts, census);
            }
            for arg in args {
                collect_census(arg, depth, locals, manifest, type_facts, census);
            }
        }
        CoreFormKind::Ref { name } => {
            if !locals.contains(name) && manifest.lookup(name).is_some() {
                census.referenced_globals.insert(name.clone());
                if let Some(LoweringDecision::RuntimeShim { symbol }) =
                    lowering_decision_for(form, manifest, type_facts.get(&form.id))
                {
                    census.runtime_shims_needed.insert(symbol);
                }
            }
        }
        CoreFormKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_census(cond, depth, locals, manifest, type_facts, census);
            collect_census(then_branch, depth, locals, manifest, type_facts, census);
            if let Some(el) = else_branch {
                collect_census(el, depth, locals, manifest, type_facts, census);
            }
        }
        CoreFormKind::And { args } | CoreFormKind::Or { args } => {
            for arg in args {
                collect_census(arg, depth, locals, manifest, type_facts, census);
            }
        }
        CoreFormKind::Begin { body } => {
            for expr in body {
                collect_census(expr, depth, locals, manifest, type_facts, census);
            }
        }
        CoreFormKind::Dict { entries } => {
            for e in entries {
                collect_census(&e.key, depth, locals, manifest, type_facts, census);
                collect_census(&e.value, depth, locals, manifest, type_facts, census);
            }
        }
        CoreFormKind::Vector { items } => {
            for item in items {
                collect_census(item, depth, locals, manifest, type_facts, census);
            }
        }
        CoreFormKind::Quote { .. }
        | CoreFormKind::Lit { .. }
        | CoreFormKind::Require { .. }
        | CoreFormKind::Door { .. } => {}
    }
}

/// Allocates JS-safe collision-free identifiers up front from the global lookahead census
/// using `$1`, `$2`, ... suffixes (zero ad-hoc `fresh()` during emission).
pub fn allocate_names(census: &BindingCensus) -> AllocatedNames {
    let mut used: BTreeSet<String> = census.reserved_names.clone();
    // Reserve sanitized runtime shim names so user bindings never shadow imports.
    for shim in &census.runtime_shims_needed {
        used.insert(sanitize_js_ident(shim));
    }

    let mut by_node = BTreeMap::new();
    let mut by_top_level = BTreeMap::new();

    for site in &census.bindings {
        let base = sanitize_js_ident(&site.original);
        let allocated = resolve_collision(&base, &mut used);
        if site.scope_depth == 0 {
            by_top_level
                .entry(site.original.clone())
                .or_insert_with(|| allocated.clone());
        }
        by_node.entry(site.node_id).or_insert(allocated);
    }

    AllocatedNames {
        by_node,
        by_top_level,
    }
}

/// Derives the complete `ImportPlan` purely by lookahead over the shaken tree.
pub fn compute_imports(forms: &[CoreForm], shake: &ShakePlan, census: &BindingCensus) -> ImportPlan {
    let mut requires = Vec::new();
    for &idx in &shake.live_form_indices {
        if let Some(form) = forms.get(idx) {
            form.visit(&mut |node| {
                if let CoreFormKind::Require { spec, alias } = &node.kind {
                    requires.push(RequireImport {
                        spec: spec.clone(),
                        alias: alias.clone(),
                    });
                }
            });
        }
    }

    ImportPlan {
        runtime_shims: census.runtime_shims_needed.iter().cloned().collect(),
        requires,
    }
}

fn resolve_collision(base: &str, used: &mut BTreeSet<String>) -> String {
    if used.insert(base.to_string()) {
        return base.to_string();
    }
    let mut n = 1usize;
    loop {
        let candidate = format!("{base}${n}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        n += 1;
    }
}

/// Converts a Scheme identifier into a valid JS identifier candidate.
pub fn sanitize_js_ident(raw: &str) -> String {
    if raw.is_empty() {
        return "_empty".to_string();
    }
    let mut working = raw.replace("->", "-to-");
    let is_predicate = working.ends_with('?') && working.len() > 1;
    if is_predicate {
        working.pop();
    }

    let mut out = String::with_capacity(working.len() + 4);
    let mut capitalize_next = false;

    for ch in working.chars() {
        match ch {
            '-' | '_' => {
                capitalize_next = true;
            }
            '+' => out.push_str("Plus"),
            '*' => out.push_str("Star"),
            '/' => out.push_str("Slash"),
            '=' => out.push_str("Eq"),
            '<' => out.push_str("Lt"),
            '>' => out.push_str("Gt"),
            '!' => out.push_str("Bang"),
            '?' => out.push_str("P"),
            c if c.is_ascii_alphanumeric() || c == '$' => {
                if capitalize_next {
                    out.push(c.to_ascii_uppercase());
                    capitalize_next = false;
                } else {
                    out.push(c);
                }
            }
            _ => {
                out.push('_');
                capitalize_next = false;
            }
        }
    }

    if out.is_empty() {
        out.push('_');
    }

    if is_predicate {
        let mut chars = out.chars();
        let prefixed = match chars.next() {
            Some(first) => format!("is{}{}", first.to_ascii_uppercase(), chars.as_str()),
            None => "is".to_string(),
        };
        out = prefixed;
    }

    if out.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        out.insert(0, '_');
    }

    out
}
