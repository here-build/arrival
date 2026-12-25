use crate::residual::{
    CompilationUnit, Decl, ObjectEntry, ObjectKey, Pattern, Residual, ResidualExpr, ResidualLit,
    SourceOrigin, WitnessEntry, format_import_decl, render_unit_with_witness,
};
use arrival_semantic_model::{
    AllocatedNames, Asyncness, AsyncnessPlan, CapabilityManifest, CoreForm, CoreFormKind,
    DoorCategory, GuardForm, Literal, LoweringDecision, ParamList, SchemeSemanticModel, ShakePlan,
    TypeFacts, is_cxr_name, sanitize_js_ident,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Compilation register controlling Law F strictness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CompileRegister {
    /// Executable output: enforces Law F strictly (unproven `car` -> runtime import,
    /// unproven conditions -> `!== false`).
    Run,
    /// Glass projection: relaxes Law F in favor of clean idiomatic residuals for legibility.
    Read,
}

/// Output of a single lookahead-only Mercury compilation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompileOutput {
    pub code: String,
    pub witness_map: Vec<WitnessEntry>,
    pub imports: Vec<String>,
    pub runtime_refs: Vec<String>,
    pub doors: Vec<String>,
}

const RUNTIME_MODULE: &str = "./runtime.js";

/// Parses `source` against `manifest` and compiles it in one top-down pass.
pub fn compile_source(
    source: &str,
    manifest: CapabilityManifest,
    register: CompileRegister,
) -> CompileOutput {
    let model = SchemeSemanticModel::new(source, manifest);
    compile_model(&model, register)
}

/// Compiles a `SchemeSemanticModel` in one top-down pass with zero post-passes.
///
/// Queries `shake_of`, `asyncness_of`, `allocate_names`, `imports_of`,
/// `lowering_decision_at`, and `guard_form_of` strictly before emitting byte 0.
pub fn compile_model(model: &SchemeSemanticModel, register: CompileRegister) -> CompileOutput {
    let empty_facts = BTreeMap::new();
    compile_model_with_facts(model, register, &empty_facts)
}

/// Compiles a `SchemeSemanticModel` with an optional external `TypeFacts` side table.
///
/// Used when callers supply per-node facts directly (e.g. `non_empty_list` for call-position
/// `(car xs)`), since `SchemeSemanticModel` keeps its internal `type_facts` map private.
pub fn compile_model_with_facts(
    model: &SchemeSemanticModel,
    register: CompileRegister,
    type_facts: &BTreeMap<arrival_semantic_model::NodeId, TypeFacts>,
) -> CompileOutput {
    // 1. Settle ALL structural decisions up front before emitting a single byte.
    let shake = model.shake_of();
    let asyncness = model.asyncness_of();
    let names = model.allocate_names();
    let import_plan = model.imports_of();

    let runtime_refs_set = collect_runtime_refs(model, &shake, &import_plan.runtime_shims, register, type_facts);
    let runtime_refs: Vec<String> = runtime_refs_set.iter().cloned().collect();

    let mut decls = Vec::new();
    let mut imports = Vec::new();

    // 2. Emit imports FIRST (exact lookahead census, zero emit-then-scan post-pass).
    if !runtime_refs.is_empty() {
        let named_js: Vec<String> = runtime_refs.iter().map(|s| sanitize_js_ident(s)).collect();
        imports.push(format_import_decl(RUNTIME_MODULE, &named_js, None));
        decls.push(Decl::Import {
            specifier: RUNTIME_MODULE.to_string(),
            named: named_js,
            namespace: None,
        });
    }

    for req in &import_plan.requires {
        let ns = req.alias.as_deref().map(sanitize_js_ident);
        imports.push(format_import_decl(&req.spec, &[], ns.as_deref()));
        decls.push(Decl::Import {
            specifier: req.spec.clone(),
            named: Vec::new(),
            namespace: ns,
        });
    }

    // 3. Emit live top-level forms top-down in one pass.
    let mut emitter = Emitter::new(model, &asyncness, &names, register, type_facts, &runtime_refs_set);

    // Pre-seed top-level define bindings so mutual references resolve identically.
    for &idx in &shake.live_form_indices {
        if let Some(form) = model.program().forms.get(idx)
            && let Some(raw_name) = form.define_name()
        {
            let js_name = names
                .by_top_level
                .get(raw_name)
                .cloned()
                .unwrap_or_else(|| sanitize_js_ident(raw_name));
            emitter.top_level.insert(raw_name.to_string(), js_name);
        }
    }

    for &idx in &shake.live_form_indices {
        let Some(form) = model.program().forms.get(idx) else {
            continue;
        };
        if matches!(form.kind, CoreFormKind::Require { .. }) {
            // Already emitted in the lookahead import block above.
            continue;
        }
        if let Some(decl) = emitter.emit_top_level(form) {
            decls.push(decl);
        }
    }

    let unit = CompilationUnit { decls };
    let (code, witness_map) = render_unit_with_witness(&unit);

    CompileOutput {
        code,
        witness_map,
        imports,
        runtime_refs,
        doors: emitter.doors,
    }
}

/// Pure lookahead pass over the shaken live forms computing the exact runtime shim set
/// needed by the emitter under `register` and `type_facts` (zero post-emit patching).
fn collect_runtime_refs(
    model: &SchemeSemanticModel,
    shake: &ShakePlan,
    model_shims: &[String],
    register: CompileRegister,
    type_facts: &BTreeMap<arrival_semantic_model::NodeId, TypeFacts>,
) -> BTreeSet<String> {
    let mut refs: BTreeSet<String> = model_shims.iter().cloned().collect();
    let forms = &model.program().forms;

    let mut top_names = BTreeSet::new();
    for &idx in &shake.live_form_indices {
        if let Some(name) = forms.get(idx).and_then(CoreForm::define_name) {
            top_names.insert(name.to_string());
        }
    }

    for &idx in &shake.live_form_indices {
        if let Some(form) = forms.get(idx) {
            scan_needed_shims(form, &top_names, model, register, type_facts, &mut refs);
        }
    }

    refs
}

fn scan_needed_shims(
    form: &CoreForm,
    locals: &BTreeSet<String>,
    model: &SchemeSemanticModel,
    register: CompileRegister,
    type_facts: &BTreeMap<arrival_semantic_model::NodeId, TypeFacts>,
    out: &mut BTreeSet<String>,
) {
    match &form.kind {
        CoreFormKind::Define { value, .. } => {
            scan_needed_shims(value, locals, model, register, type_facts, out);
        }
        CoreFormKind::DefineFn { name, params, body } => {
            let mut inner = locals.clone();
            inner.insert(name.clone());
            for p in params.iter_names() {
                inner.insert(p.to_string());
            }
            for e in body {
                scan_needed_shims(e, &inner, model, register, type_facts, out);
            }
        }
        CoreFormKind::Lambda { params, body } => {
            let mut inner = locals.clone();
            for p in params.iter_names() {
                inner.insert(p.to_string());
            }
            for e in body {
                scan_needed_shims(e, &inner, model, register, type_facts, out);
            }
        }
        CoreFormKind::Let { bindings, body, .. } => {
            let mut inner = locals.clone();
            for b in bindings {
                scan_needed_shims(&b.value, locals, model, register, type_facts, out);
                inner.insert(b.name.clone());
            }
            for e in body {
                scan_needed_shims(e, &inner, model, register, type_facts, out);
            }
        }
        CoreFormKind::NamedLet {
            name,
            bindings,
            body,
        } => {
            let mut inner = locals.clone();
            inner.insert(name.clone());
            for b in bindings {
                scan_needed_shims(&b.value, locals, model, register, type_facts, out);
                inner.insert(b.name.clone());
            }
            for e in body {
                scan_needed_shims(e, &inner, model, register, type_facts, out);
            }
        }
        CoreFormKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            scan_needed_shims(cond, locals, model, register, type_facts, out);
            scan_needed_shims(then_branch, locals, model, register, type_facts, out);
            if let Some(el) = else_branch {
                scan_needed_shims(el, locals, model, register, type_facts, out);
            }
        }
        CoreFormKind::And { args } | CoreFormKind::Or { args } => {
            for a in args {
                scan_needed_shims(a, locals, model, register, type_facts, out);
            }
        }
        CoreFormKind::Begin { body } => {
            for e in body {
                scan_needed_shims(e, locals, model, register, type_facts, out);
            }
        }
        CoreFormKind::App { callee, args } => {
            if let CoreFormKind::Ref { name } = &callee.kind
                && !locals.contains(name)
            {
                if name == "car"
                    && args.len() == 1
                    && !car_is_proven_safe(register, form.id, &args[0], type_facts)
                {
                    out.insert("car".to_string());
                } else if name == "equal?"
                    && args.len() == 2
                    && register == CompileRegister::Run
                    && !equal_is_proven_primitive(&args[0], &args[1], type_facts)
                {
                    out.insert("equal?".to_string());
                } else if !has_inline_call_rule(name)
                    && matches!(
                        model.lowering_decision_at(form.id),
                        Some(
                            LoweringDecision::RuntimeShim { .. }
                                | LoweringDecision::EmitRule { .. }
                        )
                    )
                {
                    out.insert(name.clone());
                }
            } else {
                scan_needed_shims(callee, locals, model, register, type_facts, out);
            }
            for a in args {
                scan_needed_shims(a, locals, model, register, type_facts, out);
            }
        }
        CoreFormKind::Ref { name } => {
            if !locals.contains(name)
                && let Some(LoweringDecision::RuntimeShim { symbol }) =
                    model.lowering_decision_at(form.id)
            {
                out.insert(symbol);
            }
        }
        CoreFormKind::Dict { entries } => {
            for e in entries {
                scan_needed_shims(&e.key, locals, model, register, type_facts, out);
                scan_needed_shims(&e.value, locals, model, register, type_facts, out);
            }
        }
        CoreFormKind::Vector { items } => {
            for item in items {
                scan_needed_shims(item, locals, model, register, type_facts, out);
            }
        }
        CoreFormKind::Quote { .. }
        | CoreFormKind::Lit { .. }
        | CoreFormKind::Require { .. }
        | CoreFormKind::Door { .. } => {}
    }
}

fn car_is_proven_safe(
    register: CompileRegister,
    app_id: arrival_semantic_model::NodeId,
    arg: &CoreForm,
    type_facts: &BTreeMap<arrival_semantic_model::NodeId, TypeFacts>,
) -> bool {
    if register == CompileRegister::Read {
        return true;
    }
    type_facts.get(&arg.id).is_some_and(|f| f.non_empty_list)
        || type_facts.get(&app_id).is_some_and(|f| f.non_empty_list)
}

fn equal_is_proven_primitive(
    lhs: &CoreForm,
    rhs: &CoreForm,
    type_facts: &BTreeMap<arrival_semantic_model::NodeId, TypeFacts>,
) -> bool {
    let is_prim = |node: &CoreForm| -> bool {
        if matches!(
            &node.kind,
            CoreFormKind::Lit {
                value: Literal::Bool(_)
                    | Literal::Number(_)
                    | Literal::String(_)
                    | Literal::Char(_)
                    | Literal::Keyword(_)
            }
        ) {
            return true;
        }
        type_facts
            .get(&node.id)
            .is_some_and(|f| f.boolean || f.numeric || f.stringy)
    };
    is_prim(lhs) && is_prim(rhs)
}

fn has_inline_call_rule(name: &str) -> bool {
    matches!(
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
    ) || is_cxr_name(name)
        || (name.len() > 1 && name.starts_with(':'))
}

const JS_RESERVED: &[&str] = &[
    "await", "break", "case", "catch", "class", "const", "continue", "debugger", "default",
    "delete", "do", "else", "enum", "export", "extends", "false", "finally", "for", "function",
    "if", "implements", "import", "in", "instanceof", "interface", "let", "new", "null",
    "package", "private", "protected", "public", "return", "static", "super", "switch", "this",
    "throw", "true", "try", "typeof", "undefined", "var", "void", "while", "with", "yield", "NaN",
    "Infinity", "Promise", "Array", "Math", "Error",
];

struct Emitter<'a> {
    model: &'a SchemeSemanticModel,
    asyncness: &'a AsyncnessPlan,
    names: &'a AllocatedNames,
    register: CompileRegister,
    type_facts: &'a BTreeMap<arrival_semantic_model::NodeId, TypeFacts>,
    top_level: BTreeMap<String, String>,
    scopes: Vec<BTreeMap<String, String>>,
    async_locals: BTreeSet<String>,
    reserved: BTreeSet<String>,
    doors: Vec<String>,
    temp_counter: usize,
}

impl<'a> Emitter<'a> {
    fn new(
        model: &'a SchemeSemanticModel,
        asyncness: &'a AsyncnessPlan,
        names: &'a AllocatedNames,
        register: CompileRegister,
        type_facts: &'a BTreeMap<arrival_semantic_model::NodeId, TypeFacts>,
        runtime_refs: &BTreeSet<String>,
    ) -> Self {
        let mut reserved: BTreeSet<String> = JS_RESERVED.iter().map(|s| (*s).to_string()).collect();
        for shim in runtime_refs {
            reserved.insert(sanitize_js_ident(shim));
        }
        Self {
            model,
            asyncness,
            names,
            register,
            type_facts,
            top_level: BTreeMap::new(),
            scopes: Vec::new(),
            async_locals: BTreeSet::new(),
            reserved,
            doors: Vec::new(),
            temp_counter: 0,
        }
    }

    fn is_local(&self, raw: &str) -> bool {
        self.scopes.iter().rev().any(|s| s.contains_key(raw))
    }

    fn lookup_var(&self, raw: &str) -> Option<&str> {
        for scope in self.scopes.iter().rev() {
            if let Some(name) = scope.get(raw) {
                return Some(name.as_str());
            }
        }
        self.top_level.get(raw).map(String::as_str)
    }

    fn is_node_async(&self, node: &CoreForm) -> bool {
        self.asyncness.by_node.get(&node.id) == Some(&Asyncness::Async)
    }

    fn is_define_async(&self, name: &str) -> bool {
        self.asyncness.by_define.get(name) == Some(&Asyncness::Async)
    }

    fn is_callee_name_async(&self, name: &str) -> bool {
        if self.is_local(name) {
            return self.async_locals.contains(name);
        }
        self.model.manifest().lookup(name).is_some_and(|s| s.is_async)
            || self.is_define_async(name)
    }

    fn active_js_names(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for js in self.top_level.values() {
            out.insert(js.clone());
        }
        for scope in &self.scopes {
            for js in scope.values() {
                out.insert(js.clone());
            }
        }
        out
    }

    /// Collects JS identifiers currently bound to a *different* Scheme name in outer scopes,
    /// preventing cross-scope aliasing such as `foo-bar` vs `foo_bar`.
    fn foreign_active_js_names(&self, raw: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for (scheme_name, js) in &self.top_level {
            if scheme_name != raw {
                out.insert(js.clone());
            }
        }
        for scope in &self.scopes {
            for (scheme_name, js) in scope {
                if scheme_name != raw {
                    out.insert(js.clone());
                }
            }
        }
        out
    }

    fn is_cond_boolean(&self, cond: &CoreForm) -> bool {
        if self.register == CompileRegister::Read {
            return true;
        }
        self.model.guard_form_of(cond.id) == GuardForm::Bare
            || self.type_facts.get(&cond.id).is_some_and(|f| f.boolean)
    }

    fn alloc_local(&self, raw: &str, scope_used: &mut BTreeSet<String>) -> String {
        let base = sanitize_js_ident(raw);
        if !self.reserved.contains(&base) && scope_used.insert(base.clone()) {
            return base;
        }
        let mut n = 1usize;
        loop {
            let candidate = format!("{base}${n}");
            if !self.reserved.contains(&candidate) && scope_used.insert(candidate.clone()) {
                return candidate;
            }
            n += 1;
        }
    }

    fn alloc_temp(&mut self, hint: &str) -> String {
        loop {
            let candidate = format!("_{hint}{}", self.temp_counter);
            self.temp_counter += 1;
            if !self.reserved.contains(&candidate) && self.lookup_var(&candidate).is_none() {
                return candidate;
            }
        }
    }

    fn origin(form: &CoreForm) -> SourceOrigin {
        SourceOrigin {
            node_id: form.id,
            source_span: form.span,
        }
    }

    fn emit_door(&mut self, form: &CoreForm, category: DoorCategory, reason: &str, stmt_pos: bool) -> ResidualExpr {
        let cat_str = door_category_label(category);
        let msg = format!("{cat_str}: {reason}");
        self.doors.push(msg.clone());
        let throw_expr = Residual::Throw(Box::new(ResidualExpr::plain(Residual::New {
            callee: Box::new(ResidualExpr::ref_name("Error")),
            args: vec![ResidualExpr::lit_str(msg)],
        })));
        if stmt_pos {
            ResidualExpr::with_origin(throw_expr, form.id, form.span)
        } else {
            // Wrap in an immediately-invoked arrow so untaken branches remain valid expressions.
            ResidualExpr::with_origin(
                Residual::Block(vec![ResidualExpr::plain(throw_expr)]),
                form.id,
                form.span,
            )
        }
    }

    fn emit_top_level(&mut self, form: &CoreForm) -> Option<Decl> {
        match &form.kind {
            CoreFormKind::Require { .. } => None,
            CoreFormKind::Define { name, value } => {
                let js_name = self
                    .top_level
                    .get(name)
                    .cloned()
                    .unwrap_or_else(|| sanitize_js_ident(name));
                let init = self.emit_expr(value);
                Some(Decl::ConstDecl {
                    name: js_name,
                    init,
                    ts_type: None,
                    origin: Some(Self::origin(form)),
                })
            }
            CoreFormKind::DefineFn { name, params, body } => {
                let js_name = self
                    .top_level
                    .get(name)
                    .cloned()
                    .unwrap_or_else(|| sanitize_js_ident(name));
                let is_async = self.is_define_async(name) || self.is_node_async(form);
                let (param_pats, scope) = self.bind_params(params);
                self.scopes.push(scope);
                let body_stmts = self.emit_tail_stmts(body, None);
                self.scopes.pop();
                Some(Decl::FnDecl {
                    name: js_name,
                    params: param_pats,
                    body: body_stmts,
                    is_async,
                    return_type: None,
                    origin: Some(Self::origin(form)),
                })
            }
            CoreFormKind::Door { category, reason } => {
                let expr = self.emit_door(form, *category, reason, true);
                Some(Decl::ExprStmt {
                    expr,
                    origin: Some(Self::origin(form)),
                })
            }
            _ => {
                let expr = self.emit_expr(form);
                Some(Decl::ExprStmt {
                    expr,
                    origin: Some(Self::origin(form)),
                })
            }
        }
    }

    fn bind_params(&self, params: &ParamList) -> (Vec<Pattern>, BTreeMap<String, String>) {
        let mut scope = BTreeMap::new();
        let mut used = BTreeSet::new();
        let mut pats = Vec::with_capacity(params.params.len() + usize::from(params.rest.is_some()));
        for p in &params.params {
            let foreign = self.foreign_active_js_names(p);
            let mut blocked = used.clone();
            blocked.extend(foreign);
            let js = self.alloc_local(p, &mut blocked);
            used.insert(js.clone());
            scope.insert(p.clone(), js.clone());
            pats.push(Pattern::Binding(js));
        }
        if let Some(rest) = &params.rest {
            let foreign = self.foreign_active_js_names(rest);
            let mut blocked = used.clone();
            blocked.extend(foreign);
            let js = self.alloc_local(rest, &mut blocked);
            used.insert(js.clone());
            scope.insert(rest.clone(), js.clone());
            pats.push(Pattern::RestBinding(js));
        }
        (pats, scope)
    }

    fn emit_body_prefix_stmts(
        &mut self,
        prefix: &[CoreForm],
        out: &mut Vec<ResidualExpr>,
    ) -> (bool, Vec<String>) {
        let has_internal_define = prefix.iter().any(|e| {
            matches!(
                e.kind,
                CoreFormKind::Define { .. } | CoreFormKind::DefineFn { .. }
            )
        });
        if !has_internal_define {
            for expr in prefix {
                out.push(self.emit_expr(expr));
            }
            return (false, Vec::new());
        }
        let mut used = self.active_js_names();
        let mut scope = BTreeMap::new();
        let mut added_async = Vec::new();
        // Pre-register internal `DefineFn` names so sibling functions can mutually recurse.
        for expr in prefix {
            if let CoreFormKind::DefineFn { name, .. } = &expr.kind {
                let js = self.alloc_local(name, &mut used);
                scope.insert(name.clone(), js);
                if self.is_node_async(expr) && self.async_locals.insert(name.clone()) {
                    added_async.push(name.clone());
                }
            }
        }
        self.scopes.push(scope);
        for expr in prefix {
            match &expr.kind {
                CoreFormKind::Define { name, value } => {
                    let val = self.emit_expr(value);
                    let js = self.alloc_local(name, &mut used);
                    if let Some(top) = self.scopes.last_mut() {
                        top.insert(name.clone(), js.clone());
                    }
                    out.push(ResidualExpr::with_origin(
                        Residual::Const {
                            pattern: Pattern::Binding(js),
                            init: Box::new(val),
                        },
                        expr.id,
                        expr.span,
                    ));
                }
                CoreFormKind::DefineFn { name, params, body } => {
                    let js = self
                        .scopes
                        .last()
                        .and_then(|s| s.get(name))
                        .cloned()
                        .unwrap_or_else(|| sanitize_js_ident(name));
                    let is_async = self.is_node_async(expr);
                    let (param_pats, param_scope) = self.bind_params(params);
                    self.scopes.push(param_scope);
                    let fn_body = self.emit_tail_stmts(body, None);
                    self.scopes.pop();
                    out.push(ResidualExpr::with_origin(
                        Residual::Const {
                            pattern: Pattern::Binding(js),
                            init: Box::new(ResidualExpr::plain(Residual::Arrow {
                                params: param_pats,
                                body: Box::new(ResidualExpr::plain(Residual::Block(fn_body))),
                                is_async,
                            })),
                        },
                        expr.id,
                        expr.span,
                    ));
                }
                _ => {
                    out.push(self.emit_expr(expr));
                }
            }
        }
        (true, added_async)
    }

    fn emit_tail_stmts(
        &mut self,
        body: &[CoreForm],
        tco_loop: Option<&(&str, &[String])>,
    ) -> Vec<ResidualExpr> {
        let mut stmts = Vec::new();
        let Some((last, prefix)) = body.split_last() else {
            stmts.push(ResidualExpr::plain(Residual::Return(Box::new(
                ResidualExpr::lit_undefined(),
            ))));
            return stmts;
        };
        let (pushed_scope, added_async) = self.emit_body_prefix_stmts(prefix, &mut stmts);
        self.emit_tail_into(last, tco_loop, &mut stmts);
        if pushed_scope {
            self.scopes.pop();
        }
        for name in added_async {
            self.async_locals.remove(&name);
        }
        stmts
    }

    fn emit_tail_into(
        &mut self,
        expr: &CoreForm,
        tco_loop: Option<&(&str, &[String])>,
        out: &mut Vec<ResidualExpr>,
    ) {
        match &expr.kind {
            CoreFormKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let test = self.emit_test(cond);
                let mut cons = Vec::new();
                self.emit_tail_into(then_branch, tco_loop, &mut cons);
                let mut alt = Vec::new();
                if let Some(el) = else_branch {
                    self.emit_tail_into(el, tco_loop, &mut alt);
                } else {
                    alt.push(ResidualExpr::plain(Residual::Return(Box::new(
                        ResidualExpr::lit_undefined(),
                    ))));
                }
                out.push(ResidualExpr::with_origin(
                    Residual::IfStmt {
                        test: Box::new(test),
                        consequent: cons,
                        alternate: Some(alt),
                    },
                    expr.id,
                    expr.span,
                ));
            }
            CoreFormKind::Begin { body } => {
                if let Some((last, prefix)) = body.split_last() {
                    for p in prefix {
                        out.push(self.emit_expr(p));
                    }
                    self.emit_tail_into(last, tco_loop, out);
                } else {
                    out.push(ResidualExpr::plain(Residual::Return(Box::new(
                        ResidualExpr::lit_undefined(),
                    ))));
                }
            }
            CoreFormKind::Let {
                let_kind,
                bindings,
                body,
            } => {
                let mut scope = BTreeMap::new();
                // Seed `used` with active JS identifiers in enclosing scopes so flattened `const`
                // declarations never redeclare an outer variable or trigger TDZ/sequential capture.
                let mut used = self.active_js_names();
                match let_kind {
                    arrival_semantic_model::LetKind::Let => {
                        let mut emitted = Vec::with_capacity(bindings.len());
                        for b in bindings {
                            let val = self.emit_expr(&b.value);
                            let js = self.binding_js_name(b, &mut used);
                            emitted.push((b.name.clone(), js, val, b.value.id, b.span));
                        }
                        for (raw, js, val, nid, span) in emitted {
                            scope.insert(raw, js.clone());
                            out.push(ResidualExpr::with_origin(
                                Residual::Const {
                                    pattern: Pattern::Binding(js),
                                    init: Box::new(val),
                                },
                                nid,
                                span,
                            ));
                        }
                        self.scopes.push(scope);
                        if let Some((last, prefix)) = body.split_last() {
                            let (pushed, added_async) = self.emit_body_prefix_stmts(prefix, out);
                            self.emit_tail_into(last, tco_loop, out);
                            if pushed {
                                self.scopes.pop();
                            }
                            for name in added_async {
                                self.async_locals.remove(&name);
                            }
                        }
                        self.scopes.pop();
                    }
                    _ => {
                        self.scopes.push(scope);
                        for b in bindings {
                            let js = self.binding_js_name(b, &mut used);
                            let val = self.emit_expr(&b.value);
                            if let Some(top) = self.scopes.last_mut() {
                                top.insert(b.name.clone(), js.clone());
                            }
                            out.push(ResidualExpr::with_origin(
                                Residual::Const {
                                    pattern: Pattern::Binding(js),
                                    init: Box::new(val),
                                },
                                b.value.id,
                                b.span,
                            ));
                        }
                        if let Some((last, prefix)) = body.split_last() {
                            let (pushed, added_async) = self.emit_body_prefix_stmts(prefix, out);
                            self.emit_tail_into(last, tco_loop, out);
                            if pushed {
                                self.scopes.pop();
                            }
                            for name in added_async {
                                self.async_locals.remove(&name);
                            }
                        }
                        self.scopes.pop();
                    }
                }
            }
            CoreFormKind::NamedLet {
                name,
                bindings,
                body,
            } if is_self_tail_only(name, body) => {
                self.emit_named_let_tco_stmts(expr, name, bindings, body, out);
            }
            CoreFormKind::App { callee, args } => {
                if let Some((loop_name, loop_vars)) = tco_loop
                    && let CoreFormKind::Ref { name } = &callee.kind
                    && name == loop_name
                    && args.len() == loop_vars.len()
                {
                    let emitted_args: Vec<ResidualExpr> =
                        args.iter().map(|a| self.emit_expr(a)).collect();
                    if loop_vars.len() == 1 {
                        out.push(ResidualExpr::with_origin(
                            Residual::Assign {
                                pattern: Pattern::Binding(loop_vars[0].clone()),
                                value: Box::new(
                                    emitted_args
                                        .into_iter()
                                        .next()
                                        .unwrap_or_else(ResidualExpr::lit_undefined),
                                ),
                            },
                            expr.id,
                            expr.span,
                        ));
                    } else if loop_vars.len() > 1 {
                        let lhs = Pattern::ArrayPattern(
                            loop_vars.iter().cloned().map(Pattern::Binding).collect(),
                        );
                        out.push(ResidualExpr::with_origin(
                            Residual::Assign {
                                pattern: lhs,
                                value: Box::new(ResidualExpr::plain(Residual::ArrayLit(
                                    emitted_args,
                                ))),
                            },
                            expr.id,
                            expr.span,
                        ));
                    }
                    out.push(ResidualExpr::plain(Residual::Continue));
                    return;
                }
                let val = self.emit_expr(expr);
                out.push(ResidualExpr::plain(Residual::Return(Box::new(val))));
            }
            CoreFormKind::Door { category, reason } => {
                out.push(self.emit_door(expr, *category, reason, true));
            }
            _ => {
                let val = self.emit_expr(expr);
                out.push(ResidualExpr::plain(Residual::Return(Box::new(val))));
            }
        }
    }

    fn emit_named_let_tco_stmts(
        &mut self,
        form: &CoreForm,
        name: &str,
        bindings: &[arrival_semantic_model::Binding],
        body: &[CoreForm],
        out: &mut Vec<ResidualExpr>,
    ) {
        let mut used = BTreeSet::new();
        let mut init_stmts = Vec::with_capacity(bindings.len());
        let mut scope = BTreeMap::new();
        let mut loop_vars = Vec::with_capacity(bindings.len());

        // Evaluate initializers in the enclosing scope before pushing loop bindings.
        for b in bindings {
            let init_val = self.emit_expr(&b.value);
            let js = self.binding_js_name(b, &mut used);
            scope.insert(b.name.clone(), js.clone());
            loop_vars.push(js.clone());
            init_stmts.push(ResidualExpr::with_origin(
                Residual::Let {
                    pattern: Pattern::Binding(js),
                    init: Box::new(init_val),
                },
                b.value.id,
                b.span,
            ));
        }
        out.extend(init_stmts);

        self.scopes.push(scope);
        let loop_ctx = (name, loop_vars.as_slice());
        let loop_body = self.emit_tail_stmts(body, Some(&loop_ctx));
        self.scopes.pop();

        out.push(ResidualExpr::with_origin(
            Residual::While {
                test: Box::new(ResidualExpr::lit_bool(true)),
                body: loop_body,
            },
            form.id,
            form.span,
        ));
    }

    fn binding_js_name(
        &self,
        binding: &arrival_semantic_model::Binding,
        used: &mut BTreeSet<String>,
    ) -> String {
        if let Some(allocated) = self.names.by_node.get(&binding.value.id)
            && !self.reserved.contains(allocated)
            && used.insert(allocated.clone())
        {
            return allocated.clone();
        }
        self.alloc_local(&binding.name, used)
    }

    fn emit_test(&mut self, cond: &CoreForm) -> ResidualExpr {
        let raw = self.emit_expr(cond);
        if self.is_cond_boolean(cond) {
            raw
        } else {
            ResidualExpr::with_origin(
                Residual::Bin {
                    op: "!==".to_string(),
                    left: Box::new(raw),
                    right: Box::new(ResidualExpr::lit_bool(false)),
                },
                cond.id,
                cond.span,
            )
        }
    }

    fn emit_expr(&mut self, form: &CoreForm) -> ResidualExpr {
        match &form.kind {
            CoreFormKind::Lit { value } => self.emit_lit(form, value),
            CoreFormKind::Ref { name } => self.emit_ref(form, name),
            CoreFormKind::Quote { datum, .. } => self.emit_quote(form, datum),
            CoreFormKind::Vector { items } => {
                let emitted = items.iter().map(|i| self.emit_expr(i)).collect();
                ResidualExpr::with_origin(Residual::ArrayLit(emitted), form.id, form.span)
            }
            CoreFormKind::Dict { entries } => {
                let out_entries = entries
                    .iter()
                    .map(|e| {
                        let key = match &e.key.kind {
                            CoreFormKind::Lit {
                                value: Literal::Keyword(k),
                            } => {
                                let bare = k.strip_prefix(':').unwrap_or(k);
                                if is_js_ident(bare) {
                                    ObjectKey::Ident(bare.to_string())
                                } else {
                                    ObjectKey::String(bare.to_string())
                                }
                            }
                            CoreFormKind::Lit {
                                value: Literal::String(s),
                            } => {
                                if is_js_ident(s) {
                                    ObjectKey::Ident(s.clone())
                                } else {
                                    ObjectKey::String(s.clone())
                                }
                            }
                            _ => ObjectKey::Computed(Box::new(self.emit_expr(&e.key))),
                        };
                        ObjectEntry {
                            key,
                            value: self.emit_expr(&e.value),
                        }
                    })
                    .collect();
                ResidualExpr::with_origin(Residual::ObjectLit(out_entries), form.id, form.span)
            }
            CoreFormKind::Lambda { params, body } => {
                let is_async = self.is_node_async(form);
                let (param_pats, scope) = self.bind_params(params);
                self.scopes.push(scope);
                let body_expr = if body.len() == 1 && is_simple_expr(&body[0]) {
                    self.emit_expr(&body[0])
                } else {
                    ResidualExpr::plain(Residual::Block(self.emit_tail_stmts(body, None)))
                };
                self.scopes.pop();
                ResidualExpr::with_origin(
                    Residual::Arrow {
                        params: param_pats,
                        body: Box::new(body_expr),
                        is_async,
                    },
                    form.id,
                    form.span,
                )
            }
            CoreFormKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let test = self.emit_test(cond);
                let cons = self.emit_expr(then_branch);
                let alt = else_branch
                    .as_deref()
                    .map(|el| self.emit_expr(el))
                    .unwrap_or_else(ResidualExpr::lit_undefined);
                ResidualExpr::with_origin(
                    Residual::Cond {
                        test: Box::new(test),
                        consequent: Box::new(cons),
                        alternate: Box::new(alt),
                    },
                    form.id,
                    form.span,
                )
            }
            CoreFormKind::And { args } => self.emit_and(form, args),
            CoreFormKind::Or { args } => self.emit_or(form, args),
            CoreFormKind::Let { .. } => {
                let is_async = self.is_node_async(form);
                let mut stmts = Vec::new();
                self.emit_tail_into(form, None, &mut stmts);
                self.wrap_iife(form, stmts, is_async)
            }
            CoreFormKind::NamedLet {
                name,
                bindings,
                body,
            } => {
                let is_async = self.is_node_async(form);
                if is_self_tail_only(name, body) {
                    let mut stmts = Vec::new();
                    self.emit_named_let_tco_stmts(form, name, bindings, body, &mut stmts);
                    self.wrap_iife(form, stmts, is_async)
                } else {
                    // Non-tail self-recursion falls back to a local recursive function.
                    let mut used = BTreeSet::new();
                    let fn_js = self.alloc_local(name, &mut used);
                    let mut param_names = Vec::with_capacity(bindings.len());
                    let mut init_args = Vec::with_capacity(bindings.len());
                    let mut scope = BTreeMap::new();
                    scope.insert(name.clone(), fn_js.clone());
                    for b in bindings {
                        init_args.push(self.emit_expr(&b.value));
                        let pjs = self.binding_js_name(b, &mut used);
                        scope.insert(b.name.clone(), pjs.clone());
                        param_names.push(Pattern::Binding(pjs));
                    }
                    self.scopes.push(scope);
                    let added_async = is_async && self.async_locals.insert(name.clone());
                    let fn_body = self.emit_tail_stmts(body, None);
                    if added_async {
                        self.async_locals.remove(name);
                    }
                    self.scopes.pop();
                    let call_expr = ResidualExpr::plain(Residual::Call {
                        callee: Box::new(ResidualExpr::ref_name(fn_js.clone())),
                        args: init_args,
                    });
                    let ret_expr = if is_async {
                        ResidualExpr::plain(Residual::Await(Box::new(call_expr)))
                    } else {
                        call_expr
                    };
                    let stmts = vec![
                        ResidualExpr::plain(Residual::Const {
                            pattern: Pattern::Binding(fn_js),
                            init: Box::new(ResidualExpr::plain(Residual::Arrow {
                                params: param_names,
                                body: Box::new(ResidualExpr::plain(Residual::Block(fn_body))),
                                is_async,
                            })),
                        }),
                        ResidualExpr::plain(Residual::Return(Box::new(ret_expr))),
                    ];
                    self.wrap_iife(form, stmts, is_async)
                }
            }
            CoreFormKind::Begin { body } => {
                if body.is_empty() {
                    return ResidualExpr::with_origin(
                        Residual::Lit(ResidualLit::Undefined),
                        form.id,
                        form.span,
                    );
                }
                if body.len() == 1 {
                    return self.emit_expr(&body[0]);
                }
                let is_async = self.is_node_async(form);
                let stmts = self.emit_tail_stmts(body, None);
                self.wrap_iife(form, stmts, is_async)
            }
            CoreFormKind::App { callee, args } => self.emit_app(form, callee, args),
            CoreFormKind::Door { category, reason } => {
                self.emit_door(form, *category, reason, false)
            }
            CoreFormKind::Define { .. } | CoreFormKind::DefineFn { .. } => {
                let decl_expr = ResidualExpr::lit_undefined();
                ResidualExpr::with_origin(decl_expr.kind, form.id, form.span)
            }
            CoreFormKind::Require { .. } => {
                ResidualExpr::with_origin(Residual::Lit(ResidualLit::Undefined), form.id, form.span)
            }
        }
    }

    fn wrap_iife(&mut self, form: &CoreForm, stmts: Vec<ResidualExpr>, is_async: bool) -> ResidualExpr {
        let call = ResidualExpr::with_origin(
            Residual::Call {
                callee: Box::new(ResidualExpr::plain(Residual::Arrow {
                    params: Vec::new(),
                    body: Box::new(ResidualExpr::plain(Residual::Block(stmts))),
                    is_async,
                })),
                args: Vec::new(),
            },
            form.id,
            form.span,
        );
        if is_async {
            ResidualExpr::with_origin(Residual::Await(Box::new(call)), form.id, form.span)
        } else {
            call
        }
    }

    fn emit_lit(&self, form: &CoreForm, value: &Literal) -> ResidualExpr {
        let kind = match value {
            Literal::Bool(b) => Residual::Lit(ResidualLit::Bool(*b)),
            Literal::Number(n) => {
                let norm = normalize_number_lit(n);
                if let Some((num, den)) = norm.split_once('/') {
                    Residual::Bin {
                        op: "/".to_string(),
                        left: Box::new(ResidualExpr::lit_num(num)),
                        right: Box::new(ResidualExpr::lit_num(den)),
                    }
                } else {
                    Residual::Lit(ResidualLit::Number(norm))
                }
            }
            Literal::String(s) | Literal::Char(s) => Residual::Lit(ResidualLit::String(s.clone())),
            Literal::Keyword(k) => {
                let bare = k.strip_prefix(':').unwrap_or(k);
                Residual::Lit(ResidualLit::String(bare.to_string()))
            }
            Literal::Nil => Residual::ArrayLit(Vec::new()),
        };
        ResidualExpr::with_origin(kind, form.id, form.span)
    }

    fn emit_ref(&mut self, form: &CoreForm, name: &str) -> ResidualExpr {
        if let Some(js) = self.lookup_var(name) {
            return ResidualExpr::with_origin(Residual::Ref(js.to_string()), form.id, form.span);
        }
        // Keyword accessor used in value position: `:foo` -> `(obj) => obj["foo"]`
        if name.len() > 1 && name.starts_with(':') {
            let key = &name[1..];
            let obj_param = "obj".to_string();
            return ResidualExpr::with_origin(
                Residual::Arrow {
                    params: vec![Pattern::Binding(obj_param.clone())],
                    body: Box::new(ResidualExpr::plain(Residual::Index {
                        target: Box::new(ResidualExpr::ref_name(obj_param)),
                        index: Box::new(ResidualExpr::lit_str(key)),
                    })),
                    is_async: false,
                },
                form.id,
                form.span,
            );
        }
        // Consult semantic model lowering decision for value-position symbols.
        if let Some(decision) = self.model.lowering_decision_at(form.id) {
            return match decision {
                LoweringDecision::Door { category, reason } => {
                    self.emit_door(form, category, &reason, false)
                }
                LoweringDecision::Eta { symbol, arity } => {
                    self.emit_eta(form, &symbol, arity)
                }
                LoweringDecision::RuntimeShim { symbol } => ResidualExpr::with_origin(
                    Residual::RuntimeRef(sanitize_js_ident(&symbol)),
                    form.id,
                    form.span,
                ),
                LoweringDecision::EmitRule { symbol } => ResidualExpr::with_origin(
                    Residual::Ref(sanitize_js_ident(&symbol)),
                    form.id,
                    form.span,
                ),
            };
        }
        ResidualExpr::with_origin(Residual::Ref(sanitize_js_ident(name)), form.id, form.span)
    }

    fn emit_eta(&mut self, form: &CoreForm, symbol: &str, arity: usize) -> ResidualExpr {
        let param_names: Vec<String> = (0..arity)
            .map(|i| {
                if arity == 1 {
                    "x".to_string()
                } else {
                    format!("a{i}")
                }
            })
            .collect();
        let params: Vec<Pattern> = param_names.iter().cloned().map(Pattern::Binding).collect();
        let args: Vec<ResidualExpr> = param_names.iter().map(ResidualExpr::ref_name).collect();
        let body = match (symbol, args.len()) {
            ("car", 1) => ResidualExpr::plain(Residual::Index {
                target: Box::new(args[0].clone()),
                index: Box::new(ResidualExpr::lit_num("0")),
            }),
            ("cdr", 1) => ResidualExpr::plain(Residual::Method {
                receiver: Box::new(args[0].clone()),
                name: "slice".to_string(),
                args: vec![ResidualExpr::lit_num("1")],
            }),
            _ => self.emit_named_call(form, symbol, args, false),
        };
        ResidualExpr::with_origin(
            Residual::Arrow {
                params,
                body: Box::new(body),
                is_async: false,
            },
            form.id,
            form.span,
        )
    }

    fn emit_quote(&self, form: &CoreForm, datum: &str) -> ResidualExpr {
        let trimmed = datum.trim();
        if trimmed == "()" || trimmed.is_empty() {
            return ResidualExpr::with_origin(Residual::ArrayLit(Vec::new()), form.id, form.span);
        }
        if let Ok(nodes) = arrival_syntax::parse_sexprs(trimmed)
            && nodes.len() == 1
        {
            return ResidualExpr::with_origin(
                lower_quoted_node(&nodes[0]).kind,
                form.id,
                form.span,
            );
        }
        let kind = if trimmed == "#t" || trimmed == "#true" {
            Residual::Lit(ResidualLit::Bool(true))
        } else if trimmed == "#f" || trimmed == "#false" {
            Residual::Lit(ResidualLit::Bool(false))
        } else if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
            Residual::Lit(ResidualLit::String(trimmed[1..trimmed.len() - 1].to_string()))
        } else if trimmed.parse::<f64>().is_ok() {
            Residual::Lit(ResidualLit::Number(trimmed.to_string()))
        } else {
            Residual::Lit(ResidualLit::String(trimmed.to_string()))
        };
        ResidualExpr::with_origin(kind, form.id, form.span)
    }

    fn emit_and(&mut self, form: &CoreForm, args: &[CoreForm]) -> ResidualExpr {
        if args.is_empty() {
            return ResidualExpr::with_origin(
                Residual::Lit(ResidualLit::Bool(true)),
                form.id,
                form.span,
            );
        }
        if args.len() == 1 {
            return self.emit_expr(&args[0]);
        }
        let all_bool = args[..args.len() - 1].iter().all(|a| self.is_cond_boolean(a));
        if all_bool {
            let mut acc = self.emit_expr(&args[0]);
            for a in &args[1..] {
                let rhs = self.emit_expr(a);
                acc = ResidualExpr::plain(Residual::Bin {
                    op: "&&".to_string(),
                    left: Box::new(acc),
                    right: Box::new(rhs),
                });
            }
            return ResidualExpr::with_origin(acc.kind, form.id, form.span);
        }
        // Law T (Run register, unproven): only `false` is falsy.
        let mut acc = self.emit_expr(args.last().expect("args non-empty"));
        for a in args[..args.len() - 1].iter().rev() {
            let lhs = self.emit_expr(a);
            acc = ResidualExpr::plain(Residual::Cond {
                test: Box::new(ResidualExpr::plain(Residual::Bin {
                    op: "!==".to_string(),
                    left: Box::new(lhs),
                    right: Box::new(ResidualExpr::lit_bool(false)),
                })),
                consequent: Box::new(acc),
                alternate: Box::new(ResidualExpr::lit_bool(false)),
            });
        }
        ResidualExpr::with_origin(acc.kind, form.id, form.span)
    }

    fn emit_or(&mut self, form: &CoreForm, args: &[CoreForm]) -> ResidualExpr {
        if args.is_empty() {
            return ResidualExpr::with_origin(
                Residual::Lit(ResidualLit::Bool(false)),
                form.id,
                form.span,
            );
        }
        if args.len() == 1 {
            return self.emit_expr(&args[0]);
        }
        let all_bool = args[..args.len() - 1].iter().all(|a| self.is_cond_boolean(a));
        if all_bool {
            let mut acc = self.emit_expr(&args[0]);
            for a in &args[1..] {
                let rhs = self.emit_expr(a);
                acc = ResidualExpr::plain(Residual::Bin {
                    op: "||".to_string(),
                    left: Box::new(acc),
                    right: Box::new(rhs),
                });
            }
            return ResidualExpr::with_origin(acc.kind, form.id, form.span);
        }
        // Law T (Run register, unproven): preserve truthy value without double-evaluating effectful operands.
        let is_async = self.is_node_async(form);
        let mut acc = self.emit_expr(args.last().expect("args non-empty"));
        for a in args[..args.len() - 1].iter().rev() {
            let lhs = self.emit_expr(a);
            if matches!(lhs.kind, Residual::Ref(_) | Residual::Lit(_)) {
                acc = ResidualExpr::plain(Residual::Cond {
                    test: Box::new(ResidualExpr::plain(Residual::Bin {
                        op: "!==".to_string(),
                        left: Box::new(lhs.clone()),
                        right: Box::new(ResidualExpr::lit_bool(false)),
                    })),
                    consequent: Box::new(lhs),
                    alternate: Box::new(acc),
                });
            } else {
                let tmp = self.alloc_temp("or");
                let stmts = vec![
                    ResidualExpr::plain(Residual::Const {
                        pattern: Pattern::Binding(tmp.clone()),
                        init: Box::new(lhs),
                    }),
                    ResidualExpr::plain(Residual::Return(Box::new(ResidualExpr::plain(
                        Residual::Cond {
                            test: Box::new(ResidualExpr::plain(Residual::Bin {
                                op: "!==".to_string(),
                                left: Box::new(ResidualExpr::ref_name(tmp.clone())),
                                right: Box::new(ResidualExpr::lit_bool(false)),
                            })),
                            consequent: Box::new(ResidualExpr::ref_name(tmp)),
                            alternate: Box::new(acc),
                        },
                    )))),
                ];
                acc = self.wrap_iife(form, stmts, is_async);
            }
        }
        ResidualExpr::with_origin(acc.kind, form.id, form.span)
    }

    fn emit_app(&mut self, form: &CoreForm, callee: &CoreForm, args: &[CoreForm]) -> ResidualExpr {
        // Keyword accessor call: `(:key obj)` -> `obj["key"]`, `(:key obj default)` -> `obj["key"] ?? default`.
        if let CoreFormKind::Lit {
            value: Literal::Keyword(kw),
        } = &callee.kind
        {
            let key = kw.strip_prefix(':').unwrap_or(kw);
            if let Some(obj_form) = args.first() {
                let obj = self.emit_expr(obj_form);
                let access = ResidualExpr::with_origin(
                    Residual::Index {
                        target: Box::new(obj),
                        index: Box::new(ResidualExpr::lit_str(key)),
                    },
                    form.id,
                    form.span,
                );
                return if let Some(def_form) = args.get(1) {
                    let def = self.emit_expr(def_form);
                    ResidualExpr::with_origin(
                        Residual::Bin {
                            op: "??".to_string(),
                            left: Box::new(access),
                            right: Box::new(def),
                        },
                        form.id,
                        form.span,
                    )
                } else {
                    access
                };
            }
        }

        if let CoreFormKind::Ref { name } = &callee.kind {
            // Local/top-level user binding shadows any builtin of the same name.
            if let Some(js_name) = self.lookup_var(name).map(str::to_string) {
                let is_async = self.is_callee_name_async(name);
                let emitted_args = args.iter().map(|a| self.emit_expr(a)).collect();
                let call = ResidualExpr::with_origin(
                    Residual::Call {
                        callee: Box::new(ResidualExpr::ref_name(js_name)),
                        args: emitted_args,
                    },
                    form.id,
                    form.span,
                );
                return if is_async {
                    ResidualExpr::with_origin(Residual::Await(Box::new(call)), form.id, form.span)
                } else {
                    call
                };
            }

            // Declared door symbols emit `throw new Error(...)` at evaluation position.
            if let Some(LoweringDecision::Door { category, reason }) =
                self.model.lowering_decision_at(form.id)
            {
                return self.emit_door(form, category, &reason, false);
            }

            // Keyword accessor written as Ref (defensive if classified as Ref).
            if name.len() > 1 && name.starts_with(':') {
                let key = &name[1..];
                if let Some(obj_form) = args.first() {
                    let obj = self.emit_expr(obj_form);
                    let access = ResidualExpr::with_origin(
                        Residual::Index {
                            target: Box::new(obj),
                            index: Box::new(ResidualExpr::lit_str(key)),
                        },
                        form.id,
                        form.span,
                    );
                    return if let Some(def_form) = args.get(1) {
                        let def = self.emit_expr(def_form);
                        ResidualExpr::with_origin(
                            Residual::Bin {
                                op: "??".to_string(),
                                left: Box::new(access),
                                right: Box::new(def),
                            },
                            form.id,
                            form.span,
                        )
                    } else {
                        access
                    };
                }
            }

            // Special law-gated `(car xs)` lowering (Law F / Read register).
            if name == "car" && args.len() == 1 {
                let xs = self.emit_expr(&args[0]);
                return if car_is_proven_safe(self.register, form.id, &args[0], self.type_facts) {
                    ResidualExpr::with_origin(
                        Residual::Index {
                            target: Box::new(xs),
                            index: Box::new(ResidualExpr::lit_num("0")),
                        },
                        form.id,
                        form.span,
                    )
                } else {
                    ResidualExpr::with_origin(
                        Residual::Call {
                            callee: Box::new(ResidualExpr::runtime_ref("car")),
                            args: vec![xs],
                        },
                        form.id,
                        form.span,
                    )
                };
            }

            // `(not x)` follows Law T (bare `!x` when boolean/Read, `x === false` when unproven Run).
            if name == "not" && args.len() == 1 {
                let inner = self.emit_expr(&args[0]);
                let kind = if self.is_cond_boolean(&args[0]) {
                    Residual::Un {
                        op: "!".to_string(),
                        operand: Box::new(inner),
                    }
                } else {
                    Residual::Bin {
                        op: "===".to_string(),
                        left: Box::new(inner),
                        right: Box::new(ResidualExpr::lit_bool(false)),
                    }
                };
                return ResidualExpr::with_origin(kind, form.id, form.span);
            }

            // `(map f xs)` with async callback emits `await Promise.all(xs.map(f))`.
            if name == "map" && args.len() >= 2 {
                let fn_is_async = self.is_expr_callable_async(&args[0]);
                let f = self.emit_expr(&args[0]);
                let mapped = if args.len() == 2 {
                    let xs = self.emit_expr(&args[1]);
                    ResidualExpr::with_origin(
                        Residual::Method {
                            receiver: Box::new(xs),
                            name: "map".to_string(),
                            args: vec![f],
                        },
                        form.id,
                        form.span,
                    )
                } else {
                    let first = self.emit_expr(&args[1]);
                    let rest: Vec<ResidualExpr> = args[2..].iter().map(|a| self.emit_expr(a)).collect();
                    let min_len_args: Vec<ResidualExpr> = std::iter::once(&first)
                        .chain(rest.iter())
                        .map(|list| {
                            ResidualExpr::plain(Residual::Member {
                                target: Box::new(list.clone()),
                                name: "length".to_string(),
                            })
                        })
                        .collect();
                    let min_len = ResidualExpr::plain(Residual::Method {
                        receiver: Box::new(ResidualExpr::ref_name("Math")),
                        name: "min".to_string(),
                        args: min_len_args,
                    });
                    let sliced_first = ResidualExpr::plain(Residual::Method {
                        receiver: Box::new(first),
                        name: "slice".to_string(),
                        args: vec![ResidualExpr::lit_num("0"), min_len],
                    });
                    let item = self.alloc_temp("item");
                    let idx = self.alloc_temp("i");
                    let mut call_args = vec![ResidualExpr::ref_name(item.clone())];
                    for list in rest {
                        call_args.push(ResidualExpr::plain(Residual::Index {
                            target: Box::new(list),
                            index: Box::new(ResidualExpr::ref_name(idx.clone())),
                        }));
                    }
                    let cb = ResidualExpr::plain(Residual::Arrow {
                        params: vec![Pattern::Binding(item), Pattern::Binding(idx)],
                        body: Box::new(ResidualExpr::plain(Residual::Call {
                            callee: Box::new(f),
                            args: call_args,
                        })),
                        is_async: false,
                    });
                    ResidualExpr::with_origin(
                        Residual::Method {
                            receiver: Box::new(sliced_first),
                            name: "map".to_string(),
                            args: vec![cb],
                        },
                        form.id,
                        form.span,
                    )
                };
                return if fn_is_async {
                    ResidualExpr::with_origin(
                        Residual::Await(Box::new(ResidualExpr::plain(Residual::Method {
                            receiver: Box::new(ResidualExpr::ref_name("Promise")),
                            name: "all".to_string(),
                            args: vec![mapped],
                        }))),
                        form.id,
                        form.span,
                    )
                } else {
                    mapped
                };
            }

            // Structural `equal?` in Run register routes to `equalP` unless operands are proven primitive.
            if name == "equal?" && args.len() == 2 {
                let lhs = self.emit_expr(&args[0]);
                let rhs = self.emit_expr(&args[1]);
                if self.register == CompileRegister::Run
                    && !equal_is_proven_primitive(&args[0], &args[1], self.type_facts)
                {
                    return ResidualExpr::with_origin(
                        Residual::Call {
                            callee: Box::new(ResidualExpr::runtime_ref(sanitize_js_ident("equal?"))),
                            args: vec![lhs, rhs],
                        },
                        form.id,
                        form.span,
                    );
                }
                return ResidualExpr::with_origin(
                    Residual::Bin {
                        op: "===".to_string(),
                        left: Box::new(lhs),
                        right: Box::new(rhs),
                    },
                    form.id,
                    form.span,
                );
            }

            let emitted_args: Vec<ResidualExpr> = args.iter().map(|a| self.emit_expr(a)).collect();
            let is_async = self.is_callee_name_async(name);
            return self.emit_named_call(form, name, emitted_args, is_async);
        }

        // General expression callee.
        let callee_expr = self.emit_expr(callee);
        let emitted_args = args.iter().map(|a| self.emit_expr(a)).collect();
        let call = ResidualExpr::with_origin(
            Residual::Call {
                callee: Box::new(callee_expr),
                args: emitted_args,
            },
            form.id,
            form.span,
        );
        if self.is_node_async(callee) && !matches!(callee.kind, CoreFormKind::Lambda { .. }) {
            ResidualExpr::with_origin(Residual::Await(Box::new(call)), form.id, form.span)
        } else {
            call
        }
    }

    fn is_expr_callable_async(&self, expr: &CoreForm) -> bool {
        match &expr.kind {
            CoreFormKind::Lambda { .. } => self.is_node_async(expr),
            CoreFormKind::Ref { name } => self.is_callee_name_async(name),
            _ => false,
        }
    }

    fn emit_named_call(
        &self,
        form: &CoreForm,
        name: &str,
        args: Vec<ResidualExpr>,
        is_async: bool,
    ) -> ResidualExpr {
        let orig = |kind| ResidualExpr::with_origin(kind, form.id, form.span);

        let kind = match name {
            "+" => fold_bin("+", args, || ResidualExpr::lit_num("0")).kind,
            "*" => fold_bin("*", args, || ResidualExpr::lit_num("1")).kind,
            "-" => match args.len() {
                0 => Residual::Lit(ResidualLit::Number("0".to_string())),
                1 => Residual::Un {
                    op: "-".to_string(),
                    operand: Box::new(args[0].clone()),
                },
                _ => fold_bin("-", args, || ResidualExpr::lit_num("0")).kind,
            },
            "/" => match args.len() {
                0 => Residual::Lit(ResidualLit::Number("1".to_string())),
                1 => Residual::Bin {
                    op: "/".to_string(),
                    left: Box::new(ResidualExpr::lit_num("1")),
                    right: Box::new(args[0].clone()),
                },
                _ => fold_bin("/", args, || ResidualExpr::lit_num("1")).kind,
            },
            "quotient" if args.len() == 2 => Residual::Method {
                receiver: Box::new(ResidualExpr::ref_name("Math")),
                name: "trunc".to_string(),
                args: vec![ResidualExpr::plain(Residual::Bin {
                    op: "/".to_string(),
                    left: Box::new(args[0].clone()),
                    right: Box::new(args[1].clone()),
                })],
            },
            "remainder" if args.len() == 2 => Residual::Bin {
                op: "%".to_string(),
                left: Box::new(args[0].clone()),
                right: Box::new(args[1].clone()),
            },
            "modulo" if args.len() == 2 => Residual::Bin {
                op: "%".to_string(),
                left: Box::new(ResidualExpr::plain(Residual::Bin {
                    op: "+".to_string(),
                    left: Box::new(ResidualExpr::plain(Residual::Bin {
                        op: "%".to_string(),
                        left: Box::new(args[0].clone()),
                        right: Box::new(args[1].clone()),
                    })),
                    right: Box::new(args[1].clone()),
                })),
                right: Box::new(args[1].clone()),
            },
            "=" | "eq?" | "eqv?" | "equal?" if args.len() == 2 => Residual::Bin {
                op: "===".to_string(),
                left: Box::new(args[0].clone()),
                right: Box::new(args[1].clone()),
            },
            "<" | ">" | "<=" | ">=" if args.len() == 2 => Residual::Bin {
                op: name.to_string(),
                left: Box::new(args[0].clone()),
                right: Box::new(args[1].clone()),
            },
            "=" | "<" | ">" | "<=" | ">=" if args.len() >= 3 => {
                let op = if name == "=" { "===" } else { name };
                let mut pairs = args.windows(2).map(|w| {
                    ResidualExpr::plain(Residual::Bin {
                        op: op.to_string(),
                        left: Box::new(w[0].clone()),
                        right: Box::new(w[1].clone()),
                    })
                });
                let first = pairs.next().unwrap();
                pairs
                    .fold(first, |acc, next| {
                        ResidualExpr::plain(Residual::Bin {
                            op: "&&".to_string(),
                            left: Box::new(acc),
                            right: Box::new(next),
                        })
                    })
                    .kind
            }
            "string-append" => fold_bin("+", args, || ResidualExpr::lit_str("")).kind,
            "cdr" if args.len() == 1 => Residual::Method {
                receiver: Box::new(args[0].clone()),
                name: "slice".to_string(),
                args: vec![ResidualExpr::lit_num("1")],
            },
            "cons" if args.len() == 2 => Residual::ArrayLit(vec![
                args[0].clone(),
                ResidualExpr::plain(Residual::Spread(Box::new(args[1].clone()))),
            ]),
            "append" => Residual::ArrayLit(
                args.into_iter()
                    .map(|a| ResidualExpr::plain(Residual::Spread(Box::new(a))))
                    .collect(),
            ),
            "list" | "vector" => Residual::ArrayLit(args),
            "dict" => {
                let mut entries = Vec::with_capacity(args.len() / 2);
                let mut iter = args.into_iter();
                while let Some(k) = iter.next() {
                    if let Some(v) = iter.next() {
                        let key = match k.kind {
                            Residual::Lit(ResidualLit::String(s)) => {
                                if is_js_ident(&s) {
                                    ObjectKey::Ident(s)
                                } else {
                                    ObjectKey::String(s)
                                }
                            }
                            _ => ObjectKey::Computed(Box::new(k)),
                        };
                        entries.push(ObjectEntry { key, value: v });
                    }
                }
                Residual::ObjectLit(entries)
            }
            "filter" if args.len() == 2 => Residual::Method {
                receiver: Box::new(args[1].clone()),
                name: "filter".to_string(),
                args: vec![args[0].clone()],
            },
            "for-each" if args.len() == 2 => Residual::Method {
                receiver: Box::new(args[1].clone()),
                name: "forEach".to_string(),
                args: vec![args[0].clone()],
            },
            "length" | "vector-length" | "string-length" if args.len() == 1 => Residual::Member {
                target: Box::new(args[0].clone()),
                name: "length".to_string(),
            },
            "list-ref" | "vector-ref" if args.len() == 2 => Residual::Index {
                target: Box::new(args[0].clone()),
                index: Box::new(args[1].clone()),
            },
            "dict-ref" if args.len() == 2 => Residual::Index {
                target: Box::new(args[0].clone()),
                index: Box::new(args[1].clone()),
            },
            "dict-ref" if args.len() == 3 => Residual::Bin {
                op: "??".to_string(),
                left: Box::new(ResidualExpr::plain(Residual::Index {
                    target: Box::new(args[0].clone()),
                    index: Box::new(args[1].clone()),
                })),
                right: Box::new(args[2].clone()),
            },
            "null?" | "empty?" if args.len() == 1 => Residual::Bin {
                op: "===".to_string(),
                left: Box::new(ResidualExpr::plain(Residual::Member {
                    target: Box::new(args[0].clone()),
                    name: "length".to_string(),
                })),
                right: Box::new(ResidualExpr::lit_num("0")),
            },
            "pair?" if args.len() == 1 => Residual::Bin {
                op: "&&".to_string(),
                left: Box::new(ResidualExpr::plain(Residual::Method {
                    receiver: Box::new(ResidualExpr::ref_name("Array")),
                    name: "isArray".to_string(),
                    args: vec![args[0].clone()],
                })),
                right: Box::new(ResidualExpr::plain(Residual::Bin {
                    op: ">".to_string(),
                    left: Box::new(ResidualExpr::plain(Residual::Member {
                        target: Box::new(args[0].clone()),
                        name: "length".to_string(),
                    })),
                    right: Box::new(ResidualExpr::lit_num("0")),
                })),
            },
            "list?" | "vector?" if args.len() == 1 => Residual::Method {
                receiver: Box::new(ResidualExpr::ref_name("Array")),
                name: "isArray".to_string(),
                args: vec![args[0].clone()],
            },
            "number?" if args.len() == 1 => typeof_eq(&args[0], "number"),
            "string?" | "symbol?" if args.len() == 1 => typeof_eq(&args[0], "string"),
            "boolean?" if args.len() == 1 => typeof_eq(&args[0], "boolean"),
            "dict?" if args.len() == 1 => Residual::Bin {
                op: "&&".to_string(),
                left: Box::new(ResidualExpr::plain(Residual::Bin {
                    op: "&&".to_string(),
                    left: Box::new(ResidualExpr::plain(typeof_eq(&args[0], "object"))),
                    right: Box::new(ResidualExpr::plain(Residual::Bin {
                        op: "!==".to_string(),
                        left: Box::new(args[0].clone()),
                        right: Box::new(ResidualExpr::plain(Residual::Lit(ResidualLit::Null))),
                    })),
                })),
                right: Box::new(ResidualExpr::plain(Residual::Un {
                    op: "!".to_string(),
                    operand: Box::new(ResidualExpr::plain(Residual::Method {
                        receiver: Box::new(ResidualExpr::ref_name("Array")),
                        name: "isArray".to_string(),
                        args: vec![args[0].clone()],
                    })),
                })),
            },
            "zero?" if args.len() == 1 => Residual::Bin {
                op: "===".to_string(),
                left: Box::new(args[0].clone()),
                right: Box::new(ResidualExpr::lit_num("0")),
            },
            other if is_cxr_name(other) && args.len() == 1 => lower_cxr(other, args[0].clone()).kind,
            other => {
                let is_shim = matches!(
                    self.model.lowering_decision_at(form.id),
                    Some(LoweringDecision::RuntimeShim { .. })
                ) || (!has_inline_call_rule(other)
                    && matches!(
                        self.model.lowering_decision_at(form.id),
                        Some(LoweringDecision::EmitRule { .. })
                    ));
                let callee = if is_shim {
                    ResidualExpr::runtime_ref(sanitize_js_ident(other))
                } else {
                    ResidualExpr::ref_name(sanitize_js_ident(other))
                };
                Residual::Call {
                    callee: Box::new(callee),
                    args,
                }
            }
        };

        let expr = orig(kind);
        if is_async {
            orig(Residual::Await(Box::new(expr)))
        } else {
            expr
        }
    }
}

fn lower_quoted_node(node: &arrival_syntax::Node) -> ResidualExpr {
    match node {
        arrival_syntax::Node::Atom(a) => {
            if a.is_str.unwrap_or(false) {
                let s = a.decoded.clone().unwrap_or_else(|| a.atom.clone());
                return ResidualExpr::lit_str(s);
            }
            let text = a.atom.as_str();
            match text {
                "#t" | "#true" => ResidualExpr::lit_bool(true),
                "#f" | "#false" => ResidualExpr::lit_bool(false),
                _ if text.len() > 1 && text.starts_with(':') => ResidualExpr::lit_str(&text[1..]),
                _ => {
                    let norm = normalize_number_lit(text);
                    if let Some((num, den)) = norm.split_once('/')
                        && num.parse::<f64>().is_ok()
                        && den.parse::<f64>().is_ok()
                    {
                        ResidualExpr::plain(Residual::Bin {
                            op: "/".to_string(),
                            left: Box::new(ResidualExpr::lit_num(num)),
                            right: Box::new(ResidualExpr::lit_num(den)),
                        })
                    } else if norm.parse::<f64>().is_ok()
                        || norm.starts_with("0x")
                        || norm.starts_with("0b")
                        || norm.starts_with("0o")
                    {
                        ResidualExpr::lit_num(norm)
                    } else {
                        ResidualExpr::lit_str(text)
                    }
                }
            }
        }
        arrival_syntax::Node::List(l) => {
            let items = l.list.iter().map(lower_quoted_node).collect();
            ResidualExpr::plain(Residual::ArrayLit(items))
        }
    }
}

fn lower_cxr(name: &str, mut target: ResidualExpr) -> ResidualExpr {
    let ops = &name.as_bytes()[1..name.len() - 1];
    let mut i = ops.len();
    while i > 0 {
        // Collapse trailing run of `d`s directly into `[d_count]` (if preceded by `a`)
        // or `.slice(d_count)`.
        let mut d_count = 0usize;
        while i > 0 && ops[i - 1] == b'd' {
            d_count += 1;
            i -= 1;
        }
        if i > 0 && ops[i - 1] == b'a' {
            i -= 1;
            target = ResidualExpr::plain(Residual::Index {
                target: Box::new(target),
                index: Box::new(ResidualExpr::lit_num(d_count.to_string())),
            });
        } else if d_count > 0 {
            target = ResidualExpr::plain(Residual::Method {
                receiver: Box::new(target),
                name: "slice".to_string(),
                args: vec![ResidualExpr::lit_num(d_count.to_string())],
            });
        }
    }
    target
}

fn fold_bin(
    op: &str,
    args: Vec<ResidualExpr>,
    identity: impl FnOnce() -> ResidualExpr,
) -> ResidualExpr {
    let mut iter = args.into_iter();
    let Some(mut acc) = iter.next() else {
        return identity();
    };
    for rhs in iter {
        acc = ResidualExpr::plain(Residual::Bin {
            op: op.to_string(),
            left: Box::new(acc),
            right: Box::new(rhs),
        });
    }
    acc
}

fn typeof_eq(expr: &ResidualExpr, ty: &str) -> Residual {
    Residual::Bin {
        op: "===".to_string(),
        left: Box::new(ResidualExpr::plain(Residual::Un {
            op: "typeof".to_string(),
            operand: Box::new(expr.clone()),
        })),
        right: Box::new(ResidualExpr::lit_str(ty)),
    }
}

fn normalize_number_lit(n: &str) -> String {
    if let Some(rest) = n.strip_prefix("#x").or_else(|| n.strip_prefix("#X")) {
        format!("0x{rest}")
    } else if let Some(rest) = n.strip_prefix("#b").or_else(|| n.strip_prefix("#B")) {
        format!("0b{rest}")
    } else if let Some(rest) = n.strip_prefix("#o").or_else(|| n.strip_prefix("#O")) {
        format!("0o{rest}")
    } else {
        n.to_string()
    }
}

fn is_js_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_' || first == '$')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
        && !JS_RESERVED.contains(&s)
}

fn is_simple_expr(form: &CoreForm) -> bool {
    !matches!(
        form.kind,
        CoreFormKind::Let { .. }
            | CoreFormKind::NamedLet { .. }
            | CoreFormKind::Begin { .. }
            | CoreFormKind::Door { .. }
    )
}

fn door_category_label(cat: DoorCategory) -> &'static str {
    match cat {
        DoorCategory::ProhibitedDynamics => "prohibited-dynamics",
        DoorCategory::NotImplemented => "not-implemented",
        DoorCategory::MissingConfiguration => "missing-configuration",
        DoorCategory::UnsupportedForm => "unsupported-form",
        DoorCategory::Opaque => "opaque",
    }
}

/// Checks whether every reference to `name` in `body` appears strictly in tail position.
fn is_self_tail_only(name: &str, body: &[CoreForm]) -> bool {
    let Some((last, prefix)) = body.split_last() else {
        return true;
    };
    for expr in prefix {
        if mentions_var(name, expr) {
            return false;
        }
    }
    check_tail_only(name, last)
}

fn check_tail_only(name: &str, expr: &CoreForm) -> bool {
    match &expr.kind {
        CoreFormKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            !mentions_var(name, cond)
                && check_tail_only(name, then_branch)
                && else_branch
                    .as_deref()
                    .is_none_or(|el| check_tail_only(name, el))
        }
        CoreFormKind::Begin { body } => is_self_tail_only(name, body),
        CoreFormKind::Let { bindings, body, .. } => {
            if bindings.iter().any(|b| mentions_var(name, &b.value)) {
                return false;
            }
            if bindings.iter().any(|b| b.name == name) {
                return true;
            }
            is_self_tail_only(name, body)
        }
        CoreFormKind::App { callee, args } => {
            if args.iter().any(|a| mentions_var(name, a)) {
                return false;
            }
            match &callee.kind {
                CoreFormKind::Ref { name: c } if c == name => true,
                _ => !mentions_var(name, callee),
            }
        }
        _ => !mentions_var(name, expr),
    }
}

fn mentions_var(name: &str, expr: &CoreForm) -> bool {
    match &expr.kind {
        CoreFormKind::Ref { name: r } => r == name,
        CoreFormKind::Define { value, .. } => mentions_var(name, value),
        CoreFormKind::DefineFn {
            name: fn_name,
            params,
            body,
        } => {
            if fn_name == name || params.contains(name) {
                false
            } else {
                body.iter().any(|e| mentions_var(name, e))
            }
        }
        CoreFormKind::Lambda { params, body } => {
            if params.contains(name) {
                false
            } else {
                body.iter().any(|e| mentions_var(name, e))
            }
        }
        CoreFormKind::Let { bindings, body, .. } => {
            if bindings.iter().any(|b| mentions_var(name, &b.value)) {
                return true;
            }
            if bindings.iter().any(|b| b.name == name) {
                return false;
            }
            body.iter().any(|e| mentions_var(name, e))
        }
        CoreFormKind::NamedLet {
            name: n,
            bindings,
            body,
        } => {
            if bindings.iter().any(|b| mentions_var(name, &b.value)) {
                return true;
            }
            if n == name || bindings.iter().any(|b| b.name == name) {
                return false;
            }
            body.iter().any(|e| mentions_var(name, e))
        }
        CoreFormKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            mentions_var(name, cond)
                || mentions_var(name, then_branch)
                || else_branch.as_deref().is_some_and(|e| mentions_var(name, e))
        }
        CoreFormKind::And { args } | CoreFormKind::Or { args } => {
            args.iter().any(|a| mentions_var(name, a))
        }
        CoreFormKind::Begin { body } => body.iter().any(|e| mentions_var(name, e)),
        CoreFormKind::App { callee, args } => {
            mentions_var(name, callee) || args.iter().any(|a| mentions_var(name, a))
        }
        CoreFormKind::Dict { entries } => entries
            .iter()
            .any(|e| mentions_var(name, &e.key) || mentions_var(name, &e.value)),
        CoreFormKind::Vector { items } => items.iter().any(|i| mentions_var(name, i)),
        CoreFormKind::Quote { .. }
        | CoreFormKind::Lit { .. }
        | CoreFormKind::Require { .. }
        | CoreFormKind::Door { .. } => false,
    }
}
