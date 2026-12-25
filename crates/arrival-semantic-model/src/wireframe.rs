use crate::coreform::{
    CoreForm, CoreFormKind, DictEntry, LetKind, Literal, NodeId, ParamList, classify_forms,
    free_vars, render_core_form,
};
use crate::manifest::{CapabilityManifest, SymbolProvenanceMeta};
use crate::query_db::FormWireframeSummary;
use arrival_syntax::{ParseSyntaxOptions, Span, parse_syntax};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const FACT_LENGTH_OPS: &[&str] = &["length", "vector-length", "string-length"];

/// Consumer slot fed by a wire inside a `WireframeGraph`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireConsumer {
    pub node: usize,
    pub slot: String,
}

/// Dataflow referent corresponding to one parameter of an `EmittedWire`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum WireParam {
    Slot {
        name: String,
    },
    Node {
        name: String,
        node: usize,
        #[serde(skip_serializing_if = "Option::is_none")]
        slot: Option<String>,
    },
}

/// Structural-fact verb tag attached to single-read value wires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FactVerb {
    Length,
}

/// Optional fact metadata on a value wire (never a second edge species).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WireFact {
    pub kind: String,
    pub verb: FactVerb,
}

impl WireFact {
    pub fn length() -> Self {
        Self {
            kind: "fact".to_string(),
            verb: FactVerb::Length,
        }
    }
}

/// Closed, lambda-lifted pure wire serialized as re-parseable Scheme source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmittedWire {
    pub source: String,
    pub params: Vec<String>,
    pub param_refs: Vec<WireParam>,
    pub span: Span,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fact: Option<WireFact>,
}

/// Wire edge attaching an `EmittedWire` to a target node input slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wire {
    pub consumer: WireConsumer,
    #[serde(flatten)]
    pub emitted: EmittedWire,
}

/// Static structural projection step carried by `WireframeNode::Field`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum WirePathStep {
    Car,
    Cdr,
    Index { index: usize },
    Key { key: String },
}

/// Callable target for `WireframeNode::Closure` when not backed by an inline template.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ClosureRefTarget {
    Define { name: String },
    Port { op: String, role: String },
}

/// Designated node in a prospective wireframe graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum WireframeNode {
    Source {
        op: String,
        span: Span,
        #[serde(skip_serializing_if = "Option::is_none")]
        site_id: Option<String>,
    },
    Sink {
        op: String,
        span: Span,
        #[serde(skip_serializing_if = "Option::is_none")]
        site_id: Option<String>,
    },
    Mux {
        op: String,
        span: Span,
        arms: usize,
    },
    Fan {
        op: String,
        span: Span,
        #[serde(skip_serializing_if = "Option::is_none")]
        site_id: Option<String>,
        length_preserving: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        template: Option<Box<WireframeGraph>>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        element_params: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        element_rest: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        fn_op: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        captures: Vec<String>,
    },
    Binder {
        op: String,
        span: Span,
        cycles: bool,
        params: Vec<String>,
        interior: Box<WireframeGraph>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        captures: Vec<String>,
    },
    Closure {
        span: Span,
        #[serde(skip_serializing_if = "Option::is_none")]
        site_id: Option<String>,
        params: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        rest: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        template: Option<Box<WireframeGraph>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        ref_target: Option<ClosureRefTarget>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        captures: Vec<String>,
    },
    Guard {
        op: String,
        span: Span,
        var: String,
        clauses: usize,
        has_finally: bool,
    },
    Recur {
        span: Span,
    },
    TemplateRef {
        name: String,
        span: Span,
    },
    Opaque {
        op: String,
        span: Span,
        #[serde(skip_serializing_if = "Option::is_none")]
        site_id: Option<String>,
    },
    Field {
        op: String,
        step: WirePathStep,
        span: Span,
    },
    OutPort {
        span: Span,
    },
}

/// Directed prospective template graph.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WireframeGraph {
    pub nodes: Vec<WireframeNode>,
    pub wires: Vec<Wire>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub egress: Option<usize>,
}

/// Template subgraph for a port-reaching top-level `define`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DefineTemplate {
    pub params: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rest: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub captures: Vec<String>,
    pub graph: WireframeGraph,
}

/// Result of partitioning top-level defines into pure prelude vs port-reaching defines.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreludeClassification {
    pub prelude_names: BTreeSet<String>,
    pub port_reaching_names: BTreeSet<String>,
    pub prelude_source: String,
}

/// Recorded wire-locality violation (`FV(body) ⊄ params ∪ prelude ∪ base`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalityViolation {
    pub span: Span,
    pub free_var: String,
    pub wire_source: String,
}

/// Whole-program prospective wireframe output.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireframeProgram {
    pub prelude: PreludeClassification,
    pub templates: BTreeMap<String, DefineTemplate>,
    pub main: WireframeGraph,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locality_errors: Vec<LocalityViolation>,
}

/// Partitions top-level defines into pure prelude (referenced by name inside wires)
/// versus port-reaching defines (lowered to `DefineTemplate` + `TemplateRef`).
pub fn classify_program_prelude(
    forms: &[CoreForm],
    manifest: &CapabilityManifest,
) -> PreludeClassification {
    let mut define_forms: Vec<(&str, &CoreForm)> = Vec::new();
    let mut all_define_names = BTreeSet::new();

    for form in forms {
        if let Some(name) = form.define_name() {
            define_forms.push((name, form));
            all_define_names.insert(name.to_string());
        }
    }

    let mut port_reaching = BTreeSet::new();
    // Seed with defines that directly reference a port (source/sink/fan/opaque) or Door.
    for &(name, form) in &define_forms {
        if form_directly_reaches_port(form, manifest) {
            port_reaching.insert(name.to_string());
        }
    }

    // Transitive closure to fixpoint.
    loop {
        let mut added = false;
        for &(name, form) in &define_forms {
            if port_reaching.contains(name) {
                continue;
            }
            let refs = referenced_symbols_in_form(form);
            if refs.iter().any(|r| port_reaching.contains(r)) {
                port_reaching.insert(name.to_string());
                added = true;
            }
        }
        if !added {
            break;
        }
    }

    let mut prelude_names = BTreeSet::new();
    let mut prelude_sources = Vec::new();
    for &(name, form) in &define_forms {
        if !port_reaching.contains(name) {
            prelude_names.insert(name.to_string());
            prelude_sources.push(render_core_form(form));
        }
    }

    PreludeClassification {
        prelude_names,
        port_reaching_names: port_reaching,
        prelude_source: prelude_sources.join("\n"),
    }
}

/// Computes a lightweight cached per-form wireframe summary for `QueryDb`.
pub fn summarize_form_wireframe(
    form: &CoreForm,
    manifest: &CapabilityManifest,
) -> FormWireframeSummary {
    let mut has_source = false;
    let mut has_sink = false;
    let mut has_fan = false;
    let mut has_opaque = false;
    let mut pure_mux_candidates = 0usize;

    form.visit(&mut |node| match &node.kind {
        CoreFormKind::App { callee, .. } => {
            if let CoreFormKind::Ref { name } = &callee.kind {
                match role_of_symbol(name, manifest) {
                    PortRole::Source => has_source = true,
                    PortRole::Sink => has_sink = true,
                    PortRole::Fan => has_fan = true,
                    PortRole::Opaque => has_opaque = true,
                    PortRole::Pure => {}
                }
            }
        }
        CoreFormKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            let sel_coupled = form_directly_reaches_port(cond, manifest);
            let arms_coupled = form_directly_reaches_port(then_branch, manifest)
                || else_branch
                    .as_deref()
                    .is_some_and(|el| form_directly_reaches_port(el, manifest));
            if !sel_coupled && !arms_coupled {
                pure_mux_candidates += 1;
            }
        }
        CoreFormKind::Door { .. } => has_opaque = true,
        _ => {}
    });

    FormWireframeSummary {
        has_source,
        has_sink,
        has_fan,
        has_opaque,
        pure_mux_candidates,
        port_coupled: has_source || has_sink || has_fan || has_opaque,
    }
}

/// Builds the whole-program `WireframeProgram` with pure-selector mux collapse,
/// `let`/`define` cut-edge linkages, container literal port extraction, closure capture
/// propagation, and wire-locality verification (`FV(body) ⊆ params ∪ prelude ∪ base`).
pub fn build_wireframe(forms: &[CoreForm], manifest: &CapabilityManifest) -> WireframeProgram {
    let prelude = classify_program_prelude(forms, manifest);

    let mut template_sigs: BTreeMap<String, ParamList> = BTreeMap::new();
    let mut value_define_names: BTreeSet<String> = BTreeSet::new();
    for form in forms {
        match &form.kind {
            CoreFormKind::DefineFn { name, params, .. }
                if prelude.port_reaching_names.contains(name) =>
            {
                template_sigs.insert(name.clone(), params.clone());
            }
            CoreFormKind::Define { name, .. } if prelude.port_reaching_names.contains(name) => {
                value_define_names.insert(name.clone());
            }
            _ => {}
        }
    }

    let build_one_template = |form: &CoreForm,
                              params: &ParamList,
                              body: &[CoreForm],
                              define_captures: &BTreeMap<String, Vec<String>>|
     -> WireframeGraph {
        let mut builder =
            GraphBuilder::new(manifest, &prelude, &template_sigs, define_captures);
        for v in &value_define_names {
            builder.locals.insert(v.clone());
            builder.bindings.insert(v.clone(), BindingValue::OuterPort);
        }
        for p in params.iter_names() {
            builder.locals.insert(p.to_string());
            builder.bindings.insert(p.to_string(), BindingValue::Param);
        }
        let template_expr = body_to_expr(body, form.span);
        builder.finish_expr(&template_expr, None)
    };

    // Pass 1: build every template graph and collect direct value-define captures + callees.
    let empty_captures: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut define_captures: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut callees_of: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut templates = BTreeMap::new();

    for form in forms {
        if let CoreFormKind::DefineFn { name, params, body } = &form.kind
            && prelude.port_reaching_names.contains(name)
        {
            let graph = build_one_template(form, params, body, &empty_captures);
            let formals: BTreeSet<String> = params.iter_names().map(str::to_string).collect();
            let caps: Vec<String> = capture_names(&graph, &formals)
                .into_iter()
                .filter(|c| value_define_names.contains(c))
                .collect();
            let mut callees = BTreeSet::new();
            collect_template_callees(&graph, &mut callees);
            callees_of.insert(name.clone(), callees);
            define_captures.insert(name.clone(), caps.clone());
            templates.insert(
                name.clone(),
                DefineTemplate {
                    params: params.params.clone(),
                    rest: params.rest.clone(),
                    captures: caps,
                    graph,
                },
            );
        }
    }

    // Transitive fixpoint over template call graph so forward calls & mutual/self recursion
    // propagate captured top-level value defines.
    let any_captures = define_captures.values().any(|c| !c.is_empty());
    if any_captures {
        let mut changed = true;
        while changed {
            changed = false;
            let names: Vec<String> = template_sigs.keys().cloned().collect();
            for name in names {
                let mut cur = define_captures.get(&name).cloned().unwrap_or_default();
                let mut cur_set: BTreeSet<String> = cur.iter().cloned().collect();
                if let Some(callees) = callees_of.get(&name) {
                    for callee in callees {
                        if let Some(callee_caps) = define_captures.get(callee) {
                            for cap in callee_caps {
                                if cur_set.insert(cap.clone()) {
                                    cur.push(cap.clone());
                                    changed = true;
                                }
                            }
                        }
                    }
                }
                define_captures.insert(name, cur);
            }
        }

        // Pass 2: rebuild templates with transitive captures populated so nested TemplateRef /
        // Closure(Define) nodes wire `capture:*` edges.
        templates.clear();
        for form in forms {
            if let CoreFormKind::DefineFn { name, params, body } = &form.kind
                && prelude.port_reaching_names.contains(name)
            {
                let graph = build_one_template(form, params, body, &define_captures);
                let caps = define_captures.get(name).cloned().unwrap_or_default();
                templates.insert(
                    name.clone(),
                    DefineTemplate {
                        params: params.params.clone(),
                        rest: params.rest.clone(),
                        captures: caps,
                        graph,
                    },
                );
            }
        }
    }

    // Main graph covers non-define forms plus any port-reaching value defines.
    let mut main_exprs: Vec<&CoreForm> = Vec::new();
    for form in forms {
        match &form.kind {
            CoreFormKind::DefineFn { .. } => {}
            CoreFormKind::Define { name, .. } => {
                if prelude.port_reaching_names.contains(name) {
                    main_exprs.push(form);
                }
            }
            _ => main_exprs.push(form),
        }
    }

    let mut main_builder =
        GraphBuilder::new(manifest, &prelude, &template_sigs, &define_captures);
    let main = main_builder.finish_sequence(&main_exprs);

    let mut program = WireframeProgram {
        prelude,
        templates,
        main,
        locality_errors: Vec::new(),
    };
    program.locality_errors = verify_wire_locality(&program, manifest);
    program
}

/// Verifies the wire-locality law across every emitted wire in `program`:
/// `FV(body) ⊆ params ∪ prelude_names ∪ manifest base names`.
pub fn verify_wire_locality(
    program: &WireframeProgram,
    manifest: &CapabilityManifest,
) -> Vec<LocalityViolation> {
    let mut violations = Vec::new();
    check_graph_locality(&program.main, &program.prelude.prelude_names, manifest, &mut violations);
    for template in program.templates.values() {
        check_graph_locality(
            &template.graph,
            &program.prelude.prelude_names,
            manifest,
            &mut violations,
        );
    }
    violations
}

fn check_graph_locality(
    graph: &WireframeGraph,
    prelude_names: &BTreeSet<String>,
    manifest: &CapabilityManifest,
    out: &mut Vec<LocalityViolation>,
) {
    for wire in &graph.wires {
        let Ok(parsed) = parse_syntax(
            &wire.emitted.source,
            &ParseSyntaxOptions {
                tolerant: true,
                ..Default::default()
            },
        ) else {
            out.push(LocalityViolation {
                span: wire.emitted.span,
                free_var: "<unparseable-wire>".to_string(),
                wire_source: wire.emitted.source.clone(),
            });
            continue;
        };
        let core = classify_forms(&parsed.forms);
        let Some(first) = core.forms.first() else {
            continue;
        };
        let fvs = free_vars(first, &BTreeSet::new());
        for fv in fvs {
            if !prelude_names.contains(&fv) && !manifest.is_base_name(&fv) {
                out.push(LocalityViolation {
                    span: wire.emitted.span,
                    free_var: fv,
                    wire_source: wire.emitted.source.clone(),
                });
            }
        }
    }

    for node in &graph.nodes {
        match node {
            WireframeNode::Fan {
                template: Some(t), ..
            }
            | WireframeNode::Closure {
                template: Some(t), ..
            } => check_graph_locality(t, prelude_names, manifest, out),
            WireframeNode::Binder { interior, .. } => {
                check_graph_locality(interior, prelude_names, manifest, out)
            }
            _ => {}
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PortRole {
    Pure,
    Source,
    Sink,
    Fan,
    Opaque,
}

fn role_of_symbol(name: &str, manifest: &CapabilityManifest) -> PortRole {
    let Some(sym) = manifest.lookup(name) else {
        return PortRole::Pure;
    };
    if sym.door.is_some() {
        return PortRole::Opaque;
    }
    let meta: &SymbolProvenanceMeta = &sym.provenance;
    if meta.is_fan() {
        PortRole::Fan
    } else if meta.is_sink() {
        PortRole::Sink
    } else if meta.is_source() {
        PortRole::Source
    } else if meta.effectful || meta.out_of_time {
        PortRole::Opaque
    } else {
        PortRole::Pure
    }
}

fn form_directly_reaches_port(form: &CoreForm, manifest: &CapabilityManifest) -> bool {
    let mut hits = false;
    form.visit(&mut |node| {
        if hits {
            return;
        }
        match &node.kind {
            CoreFormKind::App { callee, .. } => {
                if let CoreFormKind::Ref { name } = &callee.kind
                    && role_of_symbol(name, manifest) != PortRole::Pure
                {
                    hits = true;
                }
            }
            CoreFormKind::Door { .. } => hits = true,
            _ => {}
        }
    });
    hits
}

fn referenced_symbols_in_form(form: &CoreForm) -> BTreeSet<String> {
    let mut refs = BTreeSet::new();
    form.visit(&mut |node| {
        if let CoreFormKind::Ref { name } = &node.kind {
            refs.insert(name.clone());
        }
    });
    refs
}

fn body_to_expr(body: &[CoreForm], span: Span) -> CoreForm {
    if body.len() == 1 {
        body[0].clone()
    } else {
        CoreForm {
            id: body.first().map_or(crate::coreform::NodeId(0), |f| f.id),
            span,
            kind: CoreFormKind::Begin {
                body: body.to_vec(),
            },
        }
    }
}

#[derive(Debug, Clone)]
enum BindingValue {
    /// Bound to a parameter (lambda / define-fn / named-let param) or opaque local.
    Param,
    /// Bound to an outer port-reaching variable captured across a closure/fan/binder/template boundary.
    OuterPort,
    /// Bound directly to a cut node in the current graph.
    Cut(usize),
    /// Bound to a pure expression referencing one or more cut nodes in the current graph.
    Residual {
        wire_expr: CoreForm,
        node_cuts: Vec<(String, usize)>,
    },
    /// Bound to a pure expression with no port dependencies.
    PureExpr(CoreForm),
}

struct PendingCapture {
    node: usize,
    names: Vec<String>,
    bindings: BTreeMap<String, BindingValue>,
    locals: BTreeSet<String>,
    span: Span,
}

enum Lowered {
    Cut(usize),
    Pure,
    /// Pure expression wrapping one or more lowered cut sub-expressions.
    /// `wire_expr` has each cut sub-expression replaced by a synthetic `Ref` named in `node_cuts`.
    Residual {
        wire_expr: CoreForm,
        node_cuts: Vec<(String, usize)>,
    },
}

struct GraphBuilder<'a> {
    manifest: &'a CapabilityManifest,
    prelude: &'a PreludeClassification,
    template_sigs: &'a BTreeMap<String, ParamList>,
    define_captures: &'a BTreeMap<String, Vec<String>>,
    nodes: Vec<WireframeNode>,
    wires: Vec<Wire>,
    locals: BTreeSet<String>,
    bindings: BTreeMap<String, BindingValue>,
    pending_captures: Vec<PendingCapture>,
    active_loop: Option<String>,
}

impl<'a> GraphBuilder<'a> {
    fn new(
        manifest: &'a CapabilityManifest,
        prelude: &'a PreludeClassification,
        template_sigs: &'a BTreeMap<String, ParamList>,
        define_captures: &'a BTreeMap<String, Vec<String>>,
    ) -> Self {
        Self {
            manifest,
            prelude,
            template_sigs,
            define_captures,
            nodes: Vec::new(),
            wires: Vec::new(),
            locals: BTreeSet::new(),
            bindings: BTreeMap::new(),
            pending_captures: Vec::new(),
            active_loop: None,
        }
    }

    /// Creates a child builder for a private interior (`Closure`, `Fan`, `Binder`),
    /// downgrading outer graph-local `Cut`/`Residual` bindings to `OuterPort` so
    /// references inside the interior become `Slot` params detected as `captures`.
    fn child_builder(&self) -> Self {
        let mut inner = Self::new(
            self.manifest,
            self.prelude,
            self.template_sigs,
            self.define_captures,
        );
        inner.locals = self.locals.clone();
        for (name, val) in &self.bindings {
            let downgraded = match val {
                BindingValue::Cut(_)
                | BindingValue::Residual { .. }
                | BindingValue::OuterPort => BindingValue::OuterPort,
                BindingValue::Param | BindingValue::PureExpr(_) => BindingValue::Param,
            };
            inner.bindings.insert(name.clone(), downgraded);
        }
        inner
    }

    fn push_node(&mut self, node: WireframeNode) -> usize {
        let idx = self.nodes.len();
        self.nodes.push(node);
        idx
    }

    fn flush_pending_captures(&mut self) {
        let pending = std::mem::take(&mut self.pending_captures);
        for cap in pending {
            let saved_bindings = std::mem::replace(&mut self.bindings, cap.bindings);
            let saved_locals = std::mem::replace(&mut self.locals, cap.locals);
            for name in cap.names {
                let ref_expr = CoreForm {
                    id: NodeId(0),
                    span: cap.span,
                    kind: CoreFormKind::Ref { name: name.clone() },
                };
                self.wire_slot(cap.node, &format!("capture:{name}"), &ref_expr);
            }
            self.bindings = saved_bindings;
            self.locals = saved_locals;
        }
    }

    fn emit_wire(&mut self, consumer: WireConsumer, expr: &CoreForm, node_cuts: &[(String, usize)]) {
        let substituted = substitute_pure_exprs(expr, &self.bindings, &BTreeSet::new());
        let mut params = Vec::new();
        let mut param_refs = Vec::new();
        let mut seen = BTreeSet::new();

        // Any cut sub-expression becomes an explicit node parameter.
        for (name, node_id) in node_cuts {
            if seen.insert(name.clone()) {
                params.push(name.clone());
                param_refs.push(WireParam::Node {
                    name: name.clone(),
                    node: *node_id,
                    slot: None,
                });
            }
        }

        // Remaining free lexical variables (not prelude, not base — unless shadowed by a local)
        // become slot parameters.
        let body_fvs = free_vars(&substituted, &BTreeSet::new());
        for fv in body_fvs {
            if !self.locals.contains(&fv)
                && (self.prelude.prelude_names.contains(&fv) || self.manifest.is_base_name(&fv))
            {
                continue;
            }
            if seen.insert(fv.clone()) {
                params.push(fv.clone());
                param_refs.push(WireParam::Slot { name: fv });
            }
        }

        let fact = detect_fact_tag(&substituted, &self.locals);
        let body_src = render_core_form(&substituted);
        let source = format!("(lambda ({}) {body_src})", params.join(" "));

        self.wires.push(Wire {
            consumer,
            emitted: EmittedWire {
                source,
                params,
                param_refs,
                span: expr.span,
                fact,
            },
        });
    }

    fn emit_cut_wire(&mut self, consumer: WireConsumer, node_idx: usize, span: Span) {
        let pname = format!("n{node_idx}");
        let source = format!("(lambda ({pname}) {pname})");
        self.wires.push(Wire {
            consumer,
            emitted: EmittedWire {
                source,
                params: vec![pname.clone()],
                param_refs: vec![WireParam::Node {
                    name: pname,
                    node: node_idx,
                    slot: None,
                }],
                span,
                fact: None,
            },
        });
    }

    fn finish_expr(&mut self, expr: &CoreForm, out_span: Option<Span>) -> WireframeGraph {
        let span = out_span.unwrap_or(expr.span);
        let result = self.lower(expr);
        let egress = match result {
            Lowered::Cut(node_idx) => {
                if matches!(self.nodes[node_idx], WireframeNode::Sink { .. }) {
                    None
                } else {
                    let out_idx = self.push_node(WireframeNode::OutPort { span });
                    self.emit_cut_wire(
                        WireConsumer {
                            node: out_idx,
                            slot: "out".to_string(),
                        },
                        node_idx,
                        span,
                    );
                    Some(out_idx)
                }
            }
            Lowered::Residual {
                wire_expr,
                node_cuts,
            } => {
                let out_idx = self.push_node(WireframeNode::OutPort { span });
                self.emit_wire(
                    WireConsumer {
                        node: out_idx,
                        slot: "out".to_string(),
                    },
                    &wire_expr,
                    &node_cuts,
                );
                Some(out_idx)
            }
            Lowered::Pure => {
                let out_idx = self.push_node(WireframeNode::OutPort { span });
                self.emit_wire(
                    WireConsumer {
                        node: out_idx,
                        slot: "out".to_string(),
                    },
                    expr,
                    &[],
                );
                Some(out_idx)
            }
        };

        self.flush_pending_captures();

        WireframeGraph {
            nodes: std::mem::take(&mut self.nodes),
            wires: std::mem::take(&mut self.wires),
            egress,
        }
    }

    fn finish_sequence(&mut self, exprs: &[&CoreForm]) -> WireframeGraph {
        let Some((&last, init)) = exprs.split_last() else {
            return WireframeGraph::default();
        };
        for expr in init {
            if let CoreFormKind::Define { name, value } = &expr.kind {
                let binding_val = self.lower_to_binding(value);
                self.locals.insert(name.clone());
                self.bindings.insert(name.clone(), binding_val);
            } else {
                let _ = self.lower(expr);
            }
        }
        match &last.kind {
            CoreFormKind::Define { value, .. } => self.finish_expr(value, Some(last.span)),
            _ => self.finish_expr(last, Some(last.span)),
        }
    }

    fn lower_to_binding(&mut self, value: &CoreForm) -> BindingValue {
        match self.lower(value) {
            Lowered::Cut(idx) => BindingValue::Cut(idx),
            Lowered::Residual {
                wire_expr,
                node_cuts,
            } => BindingValue::Residual {
                wire_expr,
                node_cuts,
            },
            Lowered::Pure => {
                let substituted = substitute_pure_exprs(value, &self.bindings, &BTreeSet::new());
                BindingValue::PureExpr(substituted)
            }
        }
    }

    fn lower_subexpr(
        &mut self,
        sub: &CoreForm,
        node_cuts: &mut Vec<(String, usize)>,
    ) -> (CoreForm, bool) {
        match self.lower(sub) {
            Lowered::Cut(cut_idx) => {
                let pname = format!("n{cut_idx}");
                node_cuts.push((pname.clone(), cut_idx));
                (
                    CoreForm {
                        id: sub.id,
                        span: sub.span,
                        kind: CoreFormKind::Ref { name: pname },
                    },
                    true,
                )
            }
            Lowered::Residual {
                wire_expr,
                node_cuts: sub_cuts,
            } => {
                node_cuts.extend(sub_cuts);
                (wire_expr, true)
            }
            Lowered::Pure => (sub.clone(), false),
        }
    }

    fn reaches_port(&self, expr: &CoreForm) -> bool {
        self.reaches_port_with_shadow(expr, &BTreeSet::new())
    }

    fn reaches_port_with_shadow(&self, expr: &CoreForm, shadowed: &BTreeSet<String>) -> bool {
        match &expr.kind {
            CoreFormKind::Door { .. } => true,
            CoreFormKind::Ref { name } => {
                if shadowed.contains(name) {
                    return false;
                }
                match self.bindings.get(name) {
                    Some(
                        BindingValue::Cut(_)
                        | BindingValue::Residual { .. }
                        | BindingValue::OuterPort,
                    ) => true,
                    Some(BindingValue::Param | BindingValue::PureExpr(_)) => false,
                    None => {
                        role_of_symbol(name, self.manifest) != PortRole::Pure
                            || self.prelude.port_reaching_names.contains(name)
                    }
                }
            }
            CoreFormKind::App { callee, args } => {
                if let CoreFormKind::Ref { name } = &callee.kind
                    && !shadowed.contains(name)
                {
                    if self.active_loop.as_deref() == Some(name.as_str()) {
                        return true;
                    }
                    if name == "case-lambda" && !self.locals.contains(name) {
                        return args.iter().any(|clause| {
                            if let Some((params, body)) = extract_case_lambda_clause(clause) {
                                let mut inner = shadowed.clone();
                                for p in params.iter_names() {
                                    inner.insert(p.to_string());
                                }
                                body.iter()
                                    .any(|b| self.reaches_port_with_shadow(b, &inner))
                            } else {
                                self.reaches_port_with_shadow(clause, shadowed)
                            }
                        });
                    }
                    if !self.locals.contains(name)
                        && (role_of_symbol(name, self.manifest) != PortRole::Pure
                            || self.prelude.port_reaching_names.contains(name))
                    {
                        return true;
                    }
                }
                self.reaches_port_with_shadow(callee, shadowed)
                    || args
                        .iter()
                        .any(|a| self.reaches_port_with_shadow(a, shadowed))
            }
            CoreFormKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.reaches_port_with_shadow(cond, shadowed)
                    || self.reaches_port_with_shadow(then_branch, shadowed)
                    || else_branch
                        .as_deref()
                        .is_some_and(|el| self.reaches_port_with_shadow(el, shadowed))
            }
            CoreFormKind::And { args } | CoreFormKind::Or { args } => args
                .iter()
                .any(|a| self.reaches_port_with_shadow(a, shadowed)),
            CoreFormKind::Lambda { params, body }
            | CoreFormKind::DefineFn { params, body, .. } => {
                let mut inner = shadowed.clone();
                for p in params.iter_names() {
                    inner.insert(p.to_string());
                }
                body.iter()
                    .any(|b| self.reaches_port_with_shadow(b, &inner))
            }
            CoreFormKind::Let {
                let_kind,
                bindings,
                body,
            } => match let_kind {
                LetKind::Let => {
                    if bindings
                        .iter()
                        .any(|b| self.reaches_port_with_shadow(&b.value, shadowed))
                    {
                        return true;
                    }
                    let mut inner = shadowed.clone();
                    for b in bindings {
                        inner.insert(b.name.clone());
                    }
                    body.iter()
                        .any(|e| self.reaches_port_with_shadow(e, &inner))
                }
                LetKind::LetStar => {
                    let mut inner = shadowed.clone();
                    for b in bindings {
                        if self.reaches_port_with_shadow(&b.value, &inner) {
                            return true;
                        }
                        inner.insert(b.name.clone());
                    }
                    body.iter()
                        .any(|e| self.reaches_port_with_shadow(e, &inner))
                }
                LetKind::LetRec | LetKind::LetRecStar => {
                    let mut inner = shadowed.clone();
                    for b in bindings {
                        inner.insert(b.name.clone());
                    }
                    bindings
                        .iter()
                        .any(|b| self.reaches_port_with_shadow(&b.value, &inner))
                        || body
                            .iter()
                            .any(|e| self.reaches_port_with_shadow(e, &inner))
                }
            },
            CoreFormKind::NamedLet {
                name,
                bindings,
                body,
            } => {
                if bindings
                    .iter()
                    .any(|b| self.reaches_port_with_shadow(&b.value, shadowed))
                {
                    return true;
                }
                let mut inner = shadowed.clone();
                inner.insert(name.clone());
                for b in bindings {
                    inner.insert(b.name.clone());
                }
                body.iter()
                    .any(|e| self.reaches_port_with_shadow(e, &inner))
            }
            CoreFormKind::Begin { body } => body
                .iter()
                .any(|e| self.reaches_port_with_shadow(e, shadowed)),
            CoreFormKind::Define { value, .. } => self.reaches_port_with_shadow(value, shadowed),
            CoreFormKind::Dict { entries } => entries.iter().any(|e| {
                self.reaches_port_with_shadow(&e.key, shadowed)
                    || self.reaches_port_with_shadow(&e.value, shadowed)
            }),
            CoreFormKind::Vector { items } => items
                .iter()
                .any(|i| self.reaches_port_with_shadow(i, shadowed)),
            CoreFormKind::Lit { .. }
            | CoreFormKind::Quote { .. }
            | CoreFormKind::Require { .. } => false,
        }
    }

    fn lower(&mut self, expr: &CoreForm) -> Lowered {
        match &expr.kind {
            CoreFormKind::Door { .. } => {
                let idx = self.push_node(WireframeNode::Opaque {
                    op: "door".to_string(),
                    span: expr.span,
                    site_id: None,
                });
                Lowered::Cut(idx)
            }
            CoreFormKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let sel_reaches = self.reaches_port(cond);
                let then_reaches = self.reaches_port(then_branch);
                let else_reaches = else_branch
                    .as_deref()
                    .is_some_and(|el| self.reaches_port(el));

                // Pure-selector mux collapse: when selector and arms are cut-free,
                // keep the entire conditional inside the surrounding wire (no Mux node).
                if !sel_reaches && !then_reaches && !else_reaches {
                    return Lowered::Pure;
                }

                let arms = if else_branch.is_some() { 2 } else { 1 };
                let mux_idx = self.push_node(WireframeNode::Mux {
                    op: "if".to_string(),
                    span: expr.span,
                    arms,
                });
                self.wire_slot(mux_idx, "selector", cond);
                self.wire_slot(mux_idx, "arm0", then_branch);
                if let Some(el) = else_branch {
                    self.wire_slot(mux_idx, "arm1", el);
                }
                Lowered::Cut(mux_idx)
            }
            CoreFormKind::And { args } | CoreFormKind::Or { args } => {
                if !args.iter().any(|a| self.reaches_port(a)) {
                    return Lowered::Pure;
                }
                let op = if matches!(expr.kind, CoreFormKind::And { .. }) {
                    "and"
                } else {
                    "or"
                };
                let mux_idx = self.push_node(WireframeNode::Mux {
                    op: op.to_string(),
                    span: expr.span,
                    arms: args.len().saturating_sub(1),
                });
                if let Some((first, rest)) = args.split_first() {
                    self.wire_slot(mux_idx, "selector", first);
                    for (i, arm) in rest.iter().enumerate() {
                        self.wire_slot(mux_idx, &format!("arm{i}"), arm);
                    }
                }
                Lowered::Cut(mux_idx)
            }
            CoreFormKind::NamedLet {
                name,
                bindings,
                body,
            } => {
                if !self.reaches_port(expr) {
                    return Lowered::Pure;
                }
                let params: Vec<String> = bindings.iter().map(|b| b.name.clone()).collect();
                let mut inner = self.child_builder();
                inner.locals.remove(name);
                inner.bindings.remove(name);
                for p in &params {
                    inner.locals.insert(p.clone());
                    inner.bindings.insert(p.clone(), BindingValue::Param);
                }
                inner.active_loop = Some(name.clone());
                let body_expr = body_to_expr(body, expr.span);
                let interior = inner.finish_expr(&body_expr, Some(expr.span));
                let formal_set: BTreeSet<String> = params.iter().cloned().collect();
                let captures = capture_names(&interior, &formal_set);

                let binder_idx = self.push_node(WireframeNode::Binder {
                    op: "named-let".to_string(),
                    span: expr.span,
                    cycles: true,
                    params,
                    interior: Box::new(interior),
                    captures: captures.clone(),
                });
                for (i, b) in bindings.iter().enumerate() {
                    self.wire_slot(binder_idx, &format!("arg{i}"), &b.value);
                }
                if !captures.is_empty() {
                    self.pending_captures.push(PendingCapture {
                        node: binder_idx,
                        names: captures,
                        bindings: self.bindings.clone(),
                        locals: self.locals.clone(),
                        span: expr.span,
                    });
                }
                Lowered::Cut(binder_idx)
            }
            CoreFormKind::Lambda { params, body } => {
                self.lower_lambda(params, body, expr.span)
            }
            CoreFormKind::App { callee, args } => self.lower_app(callee, args, expr),
            CoreFormKind::Let {
                let_kind,
                bindings,
                body,
            } => {
                if !self.reaches_port(expr) {
                    return Lowered::Pure;
                }
                let saved_locals = self.locals.clone();
                let saved_bindings = self.bindings.clone();

                match let_kind {
                    LetKind::Let => {
                        let lowered_vals: Vec<(String, BindingValue)> = bindings
                            .iter()
                            .map(|b| (b.name.clone(), self.lower_to_binding(&b.value)))
                            .collect();
                        for (name, val) in lowered_vals {
                            self.locals.insert(name.clone());
                            self.bindings.insert(name, val);
                        }
                    }
                    LetKind::LetStar => {
                        for b in bindings {
                            let val = self.lower_to_binding(&b.value);
                            self.locals.insert(b.name.clone());
                            self.bindings.insert(b.name.clone(), val);
                        }
                    }
                    LetKind::LetRec | LetKind::LetRecStar => {
                        // Compute transitive port-reachingness across mutually recursive siblings.
                        let sibling_names: BTreeSet<String> =
                            bindings.iter().map(|b| b.name.clone()).collect();
                        let mut port_siblings: BTreeSet<String> = BTreeSet::new();
                        for b in bindings {
                            if self.reaches_port_with_shadow(&b.value, &sibling_names) {
                                port_siblings.insert(b.name.clone());
                            }
                        }
                        loop {
                            let mut changed = false;
                            for b in bindings {
                                if port_siblings.contains(&b.name) {
                                    continue;
                                }
                                let fvs = free_vars(&b.value, &BTreeSet::new());
                                if fvs.iter().any(|fv| port_siblings.contains(fv)) {
                                    port_siblings.insert(b.name.clone());
                                    changed = true;
                                }
                            }
                            if !changed {
                                break;
                            }
                        }

                        // Pre-populate all sibling bindings so captures see port-reaching siblings.
                        for b in bindings {
                            self.locals.insert(b.name.clone());
                            let pre = if port_siblings.contains(&b.name) {
                                BindingValue::OuterPort
                            } else {
                                BindingValue::Param
                            };
                            self.bindings.insert(b.name.clone(), pre);
                        }

                        let pending_start = self.pending_captures.len();
                        for b in bindings {
                            let val = match self.lower(&b.value) {
                                Lowered::Cut(idx) => BindingValue::Cut(idx),
                                Lowered::Residual {
                                    wire_expr,
                                    node_cuts,
                                } => BindingValue::Residual {
                                    wire_expr,
                                    node_cuts,
                                },
                                Lowered::Pure => {
                                    let fvs = free_vars(&b.value, &BTreeSet::new());
                                    if fvs.iter().any(|fv| sibling_names.contains(fv)) {
                                        // Pure recursive sibling: avoid infinite substitution.
                                        BindingValue::Param
                                    } else {
                                        let substituted = substitute_pure_exprs(
                                            &b.value,
                                            &self.bindings,
                                            &BTreeSet::new(),
                                        );
                                        BindingValue::PureExpr(substituted)
                                    }
                                }
                            };
                            self.bindings.insert(b.name.clone(), val);
                        }

                        // Update capture snapshots created during sibling lowering so
                        // mutually-recursive / forward sibling captures wire to their Cut nodes.
                        let final_bindings = self.bindings.clone();
                        let final_locals = self.locals.clone();
                        for cap in &mut self.pending_captures[pending_start..] {
                            cap.bindings = final_bindings.clone();
                            cap.locals = final_locals.clone();
                        }
                    }
                }

                let mut last = Lowered::Pure;
                for form in body {
                    last = self.lower(form);
                }
                self.locals = saved_locals;
                self.bindings = saved_bindings;
                last
            }
            CoreFormKind::Begin { body } => {
                if !self.reaches_port(expr) {
                    return Lowered::Pure;
                }
                let mut last = Lowered::Pure;
                for form in body {
                    last = self.lower(form);
                }
                last
            }
            CoreFormKind::Define { name, value } => {
                let binding_val = self.lower_to_binding(value);
                self.locals.insert(name.clone());
                let res = binding_to_lowered(&binding_val);
                self.bindings.insert(name.clone(), binding_val);
                res
            }
            CoreFormKind::DefineFn { name, params, body } => {
                let lam_form = CoreForm {
                    id: expr.id,
                    span: expr.span,
                    kind: CoreFormKind::Lambda {
                        params: params.clone(),
                        body: body.clone(),
                    },
                };
                let lowered = self.lower_lambda(params, body, expr.span);
                let binding_val = match &lowered {
                    Lowered::Cut(idx) => BindingValue::Cut(*idx),
                    Lowered::Residual {
                        wire_expr,
                        node_cuts,
                    } => BindingValue::Residual {
                        wire_expr: wire_expr.clone(),
                        node_cuts: node_cuts.clone(),
                    },
                    Lowered::Pure => BindingValue::PureExpr(lam_form),
                };
                self.locals.insert(name.clone());
                self.bindings.insert(name.clone(), binding_val);
                lowered
            }
            CoreFormKind::Dict { entries } => {
                let mut node_cuts: Vec<(String, usize)> = Vec::new();
                let mut rewritten_entries: Vec<DictEntry> = Vec::with_capacity(entries.len());
                let mut any_changed = false;
                for entry in entries {
                    let (rk, k_changed) = self.lower_subexpr(&entry.key, &mut node_cuts);
                    let (rv, v_changed) = self.lower_subexpr(&entry.value, &mut node_cuts);
                    any_changed |= k_changed || v_changed;
                    rewritten_entries.push(DictEntry { key: rk, value: rv });
                }
                if node_cuts.is_empty() && !any_changed {
                    Lowered::Pure
                } else {
                    Lowered::Residual {
                        wire_expr: CoreForm {
                            id: expr.id,
                            span: expr.span,
                            kind: CoreFormKind::Dict {
                                entries: rewritten_entries,
                            },
                        },
                        node_cuts,
                    }
                }
            }
            CoreFormKind::Vector { items } => {
                let mut node_cuts: Vec<(String, usize)> = Vec::new();
                let mut rewritten_items: Vec<CoreForm> = Vec::with_capacity(items.len());
                let mut any_changed = false;
                for item in items {
                    let (ri, changed) = self.lower_subexpr(item, &mut node_cuts);
                    any_changed |= changed;
                    rewritten_items.push(ri);
                }
                if node_cuts.is_empty() && !any_changed {
                    Lowered::Pure
                } else {
                    Lowered::Residual {
                        wire_expr: CoreForm {
                            id: expr.id,
                            span: expr.span,
                            kind: CoreFormKind::Vector {
                                items: rewritten_items,
                            },
                        },
                        node_cuts,
                    }
                }
            }
            CoreFormKind::Ref { name } => match self.bindings.get(name) {
                Some(BindingValue::Cut(idx)) => Lowered::Cut(*idx),
                Some(BindingValue::Residual {
                    wire_expr,
                    node_cuts,
                }) => Lowered::Residual {
                    wire_expr: wire_expr.clone(),
                    node_cuts: node_cuts.clone(),
                },
                Some(
                    BindingValue::Param
                    | BindingValue::OuterPort
                    | BindingValue::PureExpr(_),
                ) => Lowered::Pure,
                None => {
                    if let Some(sig) = self.template_sigs.get(name) {
                        let captures = self
                            .define_captures
                            .get(name)
                            .cloned()
                            .unwrap_or_default();
                        let idx = self.push_node(WireframeNode::Closure {
                            span: expr.span,
                            site_id: None,
                            params: sig.params.clone(),
                            rest: sig.rest.clone(),
                            template: None,
                            ref_target: Some(ClosureRefTarget::Define { name: name.clone() }),
                            captures: captures.clone(),
                        });
                        if !captures.is_empty() {
                            self.pending_captures.push(PendingCapture {
                                node: idx,
                                names: captures,
                                bindings: self.bindings.clone(),
                                locals: self.locals.clone(),
                                span: expr.span,
                            });
                        }
                        Lowered::Cut(idx)
                    } else {
                        let role = role_of_symbol(name, self.manifest);
                        if role != PortRole::Pure {
                            let role_str = match role {
                                PortRole::Source => "source",
                                PortRole::Sink => "sink",
                                PortRole::Fan => "fan",
                                PortRole::Opaque => "opaque",
                                PortRole::Pure => unreachable!(),
                            };
                            let idx = self.push_node(WireframeNode::Closure {
                                span: expr.span,
                                site_id: None,
                                params: Vec::new(),
                                rest: None,
                                template: None,
                                ref_target: Some(ClosureRefTarget::Port {
                                    op: name.clone(),
                                    role: role_str.to_string(),
                                }),
                                captures: Vec::new(),
                            });
                            Lowered::Cut(idx)
                        } else {
                            Lowered::Pure
                        }
                    }
                }
            },
            CoreFormKind::Lit { .. }
            | CoreFormKind::Quote { .. }
            | CoreFormKind::Require { .. } => Lowered::Pure,
        }
    }

    fn lower_lambda(&mut self, params: &ParamList, body: &[CoreForm], span: Span) -> Lowered {
        let mut formal_set: BTreeSet<String> = BTreeSet::new();
        for p in params.iter_names() {
            formal_set.insert(p.to_string());
        }
        let body_expr = body_to_expr(body, span);
        if !self.reaches_port_with_shadow(&body_expr, &formal_set) {
            return Lowered::Pure;
        }
        let mut inner = self.child_builder();
        for p in params.iter_names() {
            inner.locals.insert(p.to_string());
            inner.bindings.insert(p.to_string(), BindingValue::Param);
        }
        let template = inner.finish_expr(&body_expr, Some(span));
        let captures = capture_names(&template, &formal_set);
        let idx = self.push_node(WireframeNode::Closure {
            span,
            site_id: None,
            params: params.params.clone(),
            rest: params.rest.clone(),
            template: Some(Box::new(template)),
            ref_target: None,
            captures: captures.clone(),
        });
        if !captures.is_empty() {
            self.pending_captures.push(PendingCapture {
                node: idx,
                names: captures,
                bindings: self.bindings.clone(),
                locals: self.locals.clone(),
                span,
            });
        }
        Lowered::Cut(idx)
    }

    fn lower_case_lambda(&mut self, clauses: &[CoreForm], full: &CoreForm) -> Lowered {
        let mut parsed: Vec<(ParamList, &[CoreForm])> = Vec::with_capacity(clauses.len());
        let mut any_reaches = false;
        for clause in clauses {
            let Some((params, body)) = extract_case_lambda_clause(clause) else {
                return Lowered::Pure;
            };
            let formal_set: BTreeSet<String> = params.iter_names().map(str::to_string).collect();
            if body
                .iter()
                .any(|b| self.reaches_port_with_shadow(b, &formal_set))
            {
                any_reaches = true;
            }
            parsed.push((params, body));
        }
        if !any_reaches {
            return Lowered::Pure;
        }

        let mut inner = self.child_builder();
        let mux_idx = inner.push_node(WireframeNode::Mux {
            op: "case-lambda".to_string(),
            span: full.span,
            arms: parsed.len(),
        });
        let mut all_captures: Vec<String> = Vec::new();
        let mut seen_captures: BTreeSet<String> = BTreeSet::new();

        for (i, (params, body)) in parsed.iter().enumerate() {
            let saved_bindings = inner.bindings.clone();
            let saved_locals = inner.locals.clone();
            let formal_set: BTreeSet<String> = params.iter_names().map(str::to_string).collect();
            for p in &formal_set {
                inner.locals.insert(p.clone());
                inner.bindings.insert(p.clone(), BindingValue::Param);
            }
            let wire_start = inner.wires.len();
            let body_expr = body_to_expr(body, full.span);
            inner.wire_slot(mux_idx, &format!("arm{i}"), &body_expr);
            for w in &inner.wires[wire_start..] {
                for pref in &w.emitted.param_refs {
                    if let WireParam::Slot { name } = pref
                        && !formal_set.contains(name)
                        && seen_captures.insert(name.clone())
                    {
                        all_captures.push(name.clone());
                    }
                }
            }
            inner.bindings = saved_bindings;
            inner.locals = saved_locals;
        }

        let out_idx = inner.push_node(WireframeNode::OutPort { span: full.span });
        inner.emit_cut_wire(
            WireConsumer {
                node: out_idx,
                slot: "out".to_string(),
            },
            mux_idx,
            full.span,
        );
        inner.flush_pending_captures();
        let template = WireframeGraph {
            nodes: std::mem::take(&mut inner.nodes),
            wires: std::mem::take(&mut inner.wires),
            egress: Some(out_idx),
        };

        let (rep_params, rep_rest) = parsed
            .first()
            .map(|(p, _)| (p.params.clone(), p.rest.clone()))
            .unwrap_or_default();

        let idx = self.push_node(WireframeNode::Closure {
            span: full.span,
            site_id: None,
            params: rep_params,
            rest: rep_rest,
            template: Some(Box::new(template)),
            ref_target: None,
            captures: all_captures.clone(),
        });
        if !all_captures.is_empty() {
            self.pending_captures.push(PendingCapture {
                node: idx,
                names: all_captures,
                bindings: self.bindings.clone(),
                locals: self.locals.clone(),
                span: full.span,
            });
        }
        Lowered::Cut(idx)
    }

    fn try_static_field_projection(
        &mut self,
        step: &WirePathStep,
        target: &CoreForm,
        op: &str,
        span: Span,
    ) -> Option<usize> {
        match (step, &target.kind) {
            (WirePathStep::Key { key }, CoreFormKind::Dict { entries }) => {
                let target_key = key.strip_prefix(':').unwrap_or(key);
                let mut static_keys: Vec<&str> = Vec::with_capacity(entries.len());
                for entry in entries {
                    let k = match &entry.key.kind {
                        CoreFormKind::Lit {
                            value: Literal::Keyword(s),
                        }
                        | CoreFormKind::Lit {
                            value: Literal::String(s),
                        } => s.strip_prefix(':').unwrap_or(s.as_str()),
                        _ => return None,
                    };
                    static_keys.push(k);
                }
                let match_idx = static_keys.iter().rposition(|&k| k == target_key)?;
                let field_idx = self.push_node(WireframeNode::Field {
                    op: op.to_string(),
                    step: step.clone(),
                    span,
                });
                for (i, entry) in entries.iter().enumerate() {
                    if i != match_idx {
                        let _ = self.lower(&entry.value);
                    }
                }
                self.wire_slot(field_idx, "source", &entries[match_idx].value);
                Some(field_idx)
            }
            (WirePathStep::Index { index }, CoreFormKind::Vector { items })
                if *index < items.len() =>
            {
                let field_idx = self.push_node(WireframeNode::Field {
                    op: op.to_string(),
                    step: step.clone(),
                    span,
                });
                for (i, item) in items.iter().enumerate() {
                    if i != *index {
                        let _ = self.lower(item);
                    }
                }
                self.wire_slot(field_idx, "source", &items[*index]);
                Some(field_idx)
            }
            (step, CoreFormKind::App { callee, args }) => {
                let CoreFormKind::Ref { name: ctor } = &callee.kind else {
                    return None;
                };
                if self.locals.contains(ctor) {
                    return None;
                }
                match (ctor.as_str(), step) {
                    ("cons", WirePathStep::Car) if args.len() == 2 => {
                        let field_idx = self.push_node(WireframeNode::Field {
                            op: op.to_string(),
                            step: step.clone(),
                            span,
                        });
                        let _ = self.lower(&args[1]);
                        self.wire_slot(field_idx, "source", &args[0]);
                        Some(field_idx)
                    }
                    ("cons", WirePathStep::Cdr) if args.len() == 2 => {
                        let field_idx = self.push_node(WireframeNode::Field {
                            op: op.to_string(),
                            step: step.clone(),
                            span,
                        });
                        let _ = self.lower(&args[0]);
                        self.wire_slot(field_idx, "source", &args[1]);
                        Some(field_idx)
                    }
                    ("list", WirePathStep::Car) if !args.is_empty() => {
                        let field_idx = self.push_node(WireframeNode::Field {
                            op: op.to_string(),
                            step: step.clone(),
                            span,
                        });
                        for arg in &args[1..] {
                            let _ = self.lower(arg);
                        }
                        self.wire_slot(field_idx, "source", &args[0]);
                        Some(field_idx)
                    }
                    ("list", WirePathStep::Index { index }) if *index < args.len() => {
                        let field_idx = self.push_node(WireframeNode::Field {
                            op: op.to_string(),
                            step: step.clone(),
                            span,
                        });
                        for (i, arg) in args.iter().enumerate() {
                            if i != *index {
                                let _ = self.lower(arg);
                            }
                        }
                        self.wire_slot(field_idx, "source", &args[*index]);
                        Some(field_idx)
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn lower_app(&mut self, callee: &CoreForm, args: &[CoreForm], full: &CoreForm) -> Lowered {
        let CoreFormKind::Ref { name } = &callee.kind else {
            if !self.reaches_port(full) {
                return Lowered::Pure;
            }
            if matches!(callee.kind, CoreFormKind::Lit { .. }) {
                let idx = self.push_node(WireframeNode::Opaque {
                    op: "dynamic-apply".to_string(),
                    span: full.span,
                    site_id: None,
                });
                for (i, arg) in args.iter().enumerate() {
                    self.wire_slot(idx, &format!("arg{i}"), arg);
                }
                return Lowered::Cut(idx);
            }
            let mut node_cuts: Vec<(String, usize)> = Vec::new();
            let (rewritten_callee, callee_changed) = self.lower_subexpr(callee, &mut node_cuts);
            let mut rewritten_args: Vec<CoreForm> = Vec::with_capacity(args.len());
            let mut any_changed = callee_changed;
            for arg in args {
                let (ra, changed) = self.lower_subexpr(arg, &mut node_cuts);
                any_changed |= changed;
                rewritten_args.push(ra);
            }
            return if node_cuts.is_empty() && !any_changed {
                Lowered::Pure
            } else {
                Lowered::Residual {
                    wire_expr: CoreForm {
                        id: full.id,
                        span: full.span,
                        kind: CoreFormKind::App {
                            callee: Box::new(rewritten_callee),
                            args: rewritten_args,
                        },
                    },
                    node_cuts,
                }
            };
        };

        // Loop backedge `recur` inside a `named-let` interior.
        if self.active_loop.as_deref() == Some(name.as_str()) {
            let recur_idx = self.push_node(WireframeNode::Recur { span: full.span });
            for (i, arg) in args.iter().enumerate() {
                self.wire_slot(recur_idx, &format!("arg{i}"), arg);
            }
            return Lowered::Cut(recur_idx);
        }

        // `case-lambda` multi-arity closure form.
        if name == "case-lambda" && !self.locals.contains(name) {
            return self.lower_case_lambda(args, full);
        }

        // Local binding holding a Cut/Residual callable (e.g. local closure or aliased port).
        if let Some(BindingValue::Cut(_) | BindingValue::Residual { .. }) = self.bindings.get(name)
        {
            let mut node_cuts: Vec<(String, usize)> = Vec::new();
            let (rewritten_callee, _) = self.lower_subexpr(callee, &mut node_cuts);
            let mut rewritten_args: Vec<CoreForm> = Vec::with_capacity(args.len());
            for arg in args {
                let (ra, _) = self.lower_subexpr(arg, &mut node_cuts);
                rewritten_args.push(ra);
            }
            return Lowered::Residual {
                wire_expr: CoreForm {
                    id: full.id,
                    span: full.span,
                    kind: CoreFormKind::App {
                        callee: Box::new(rewritten_callee),
                        args: rewritten_args,
                    },
                },
                node_cuts,
            };
        }

        if !self.locals.contains(name) {
            // Static structural field projection over a port-reaching expression.
            if let Some(step) = projection_step(name, args)
                && args.first().is_some_and(|a| self.reaches_port(a))
            {
                if let Some(field_idx) =
                    self.try_static_field_projection(&step, &args[0], name, full.span)
                {
                    return Lowered::Cut(field_idx);
                }
                let field_idx = self.push_node(WireframeNode::Field {
                    op: name.clone(),
                    step,
                    span: full.span,
                });
                self.wire_slot(field_idx, "source", &args[0]);
                return Lowered::Cut(field_idx);
            }

            // Call to a port-reaching top-level define -> TemplateRef (+ capture wires).
            if self.prelude.port_reaching_names.contains(name) {
                let tref_idx = self.push_node(WireframeNode::TemplateRef {
                    name: name.clone(),
                    span: full.span,
                });
                for (i, arg) in args.iter().enumerate() {
                    self.wire_slot(tref_idx, &format!("arg{i}"), arg);
                }
                if let Some(caps) = self.define_captures.get(name)
                    && !caps.is_empty()
                {
                    self.pending_captures.push(PendingCapture {
                        node: tref_idx,
                        names: caps.clone(),
                        bindings: self.bindings.clone(),
                        locals: self.locals.clone(),
                        span: full.span,
                    });
                }
                return Lowered::Cut(tref_idx);
            }

            match role_of_symbol(name, self.manifest) {
                PortRole::Source => {
                    let idx = self.push_node(WireframeNode::Source {
                        op: name.clone(),
                        span: full.span,
                        site_id: None,
                    });
                    for (i, arg) in args.iter().enumerate() {
                        self.wire_slot(idx, &format!("arg{i}"), arg);
                    }
                    return Lowered::Cut(idx);
                }
                PortRole::Sink => {
                    let idx = self.push_node(WireframeNode::Sink {
                        op: name.clone(),
                        span: full.span,
                        site_id: None,
                    });
                    for (i, arg) in args.iter().enumerate() {
                        self.wire_slot(idx, &format!("arg{i}"), arg);
                    }
                    return Lowered::Cut(idx);
                }
                PortRole::Fan => {
                    let (template, element_params, element_rest, fn_op, captures) =
                        if let Some(cb) = args.first() {
                            match &cb.kind {
                                CoreFormKind::Lambda { params, body } => {
                                    let mut inner = self.child_builder();
                                    let mut formal_set = BTreeSet::new();
                                    for p in params.iter_names() {
                                        inner.locals.insert(p.to_string());
                                        inner
                                            .bindings
                                            .insert(p.to_string(), BindingValue::Param);
                                        formal_set.insert(p.to_string());
                                    }
                                    let body_expr = body_to_expr(body, cb.span);
                                    let tpl = inner.finish_expr(&body_expr, Some(cb.span));
                                    let caps = capture_names(&tpl, &formal_set);
                                    (
                                        Some(Box::new(tpl)),
                                        params.params.clone(),
                                        params.rest.clone(),
                                        None,
                                        caps,
                                    )
                                }
                                CoreFormKind::Ref { name: fn_name } => {
                                    (None, Vec::new(), None, Some(fn_name.clone()), Vec::new())
                                }
                                _ => (None, Vec::new(), None, None, Vec::new()),
                            }
                        } else {
                            (None, Vec::new(), None, None, Vec::new())
                        };

                    let fan_idx = self.push_node(WireframeNode::Fan {
                        op: name.clone(),
                        span: full.span,
                        site_id: None,
                        length_preserving: name == "map",
                        template,
                        element_params,
                        element_rest,
                        fn_op,
                        captures: captures.clone(),
                    });
                    for (i, arg) in args.iter().skip(1).enumerate() {
                        let slot = if i == 0 {
                            "source".to_string()
                        } else {
                            format!("source{i}")
                        };
                        self.wire_slot(fan_idx, &slot, arg);
                    }
                    if !captures.is_empty() {
                        self.pending_captures.push(PendingCapture {
                            node: fan_idx,
                            names: captures,
                            bindings: self.bindings.clone(),
                            locals: self.locals.clone(),
                            span: full.span,
                        });
                    }
                    return Lowered::Cut(fan_idx);
                }
                PortRole::Opaque => {
                    let idx = self.push_node(WireframeNode::Opaque {
                        op: name.clone(),
                        span: full.span,
                        site_id: None,
                    });
                    for (i, arg) in args.iter().enumerate() {
                        self.wire_slot(idx, &format!("arg{i}"), arg);
                    }
                    return Lowered::Cut(idx);
                }
                PortRole::Pure => {}
            }
        }

        // Pure op (or local pure function): only cut if any argument itself reaches a port,
        // preserving the outer pure expression as a residual wire over the cut inputs.
        if args.iter().any(|a| self.reaches_port(a)) {
            let mut node_cuts: Vec<(String, usize)> = Vec::new();
            let mut rewritten_args: Vec<CoreForm> = Vec::with_capacity(args.len());
            for arg in args {
                let (ra, _) = self.lower_subexpr(arg, &mut node_cuts);
                rewritten_args.push(ra);
            }
            if node_cuts.is_empty() {
                Lowered::Pure
            } else {
                Lowered::Residual {
                    wire_expr: CoreForm {
                        id: full.id,
                        span: full.span,
                        kind: CoreFormKind::App {
                            callee: Box::new(callee.clone()),
                            args: rewritten_args,
                        },
                    },
                    node_cuts,
                }
            }
        } else {
            Lowered::Pure
        }
    }

    fn wire_slot(&mut self, consumer_node: usize, slot: &str, expr: &CoreForm) {
        let consumer = WireConsumer {
            node: consumer_node,
            slot: slot.to_string(),
        };
        match self.lower(expr) {
            Lowered::Cut(cut_idx) => self.emit_cut_wire(consumer, cut_idx, expr.span),
            Lowered::Residual {
                wire_expr,
                node_cuts,
            } => self.emit_wire(consumer, &wire_expr, &node_cuts),
            Lowered::Pure => self.emit_wire(consumer, expr, &[]),
        }
    }
}

fn binding_to_lowered(val: &BindingValue) -> Lowered {
    match val {
        BindingValue::Cut(idx) => Lowered::Cut(*idx),
        BindingValue::Residual {
            wire_expr,
            node_cuts,
        } => Lowered::Residual {
            wire_expr: wire_expr.clone(),
            node_cuts: node_cuts.clone(),
        },
        BindingValue::Param | BindingValue::OuterPort | BindingValue::PureExpr(_) => Lowered::Pure,
    }
}

fn capture_names(graph: &WireframeGraph, formals: &BTreeSet<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for wire in &graph.wires {
        for param_ref in &wire.emitted.param_refs {
            if let WireParam::Slot { name } = param_ref
                && !formals.contains(name)
                && seen.insert(name.clone())
            {
                out.push(name.clone());
            }
        }
    }
    out
}

fn collect_template_callees(graph: &WireframeGraph, out: &mut BTreeSet<String>) {
    for node in &graph.nodes {
        match node {
            WireframeNode::TemplateRef { name, .. } => {
                out.insert(name.clone());
            }
            WireframeNode::Closure {
                ref_target,
                template,
                ..
            } => {
                if let Some(ClosureRefTarget::Define { name }) = ref_target {
                    out.insert(name.clone());
                }
                if let Some(t) = template {
                    collect_template_callees(t, out);
                }
            }
            WireframeNode::Fan {
                template: Some(t), ..
            } => collect_template_callees(t, out),
            WireframeNode::Binder { interior, .. } => collect_template_callees(interior, out),
            _ => {}
        }
    }
}

fn extract_case_lambda_clause(clause: &CoreForm) -> Option<(ParamList, &[CoreForm])> {
    let CoreFormKind::App { callee, args } = &clause.kind else {
        return None;
    };
    if args.is_empty() {
        return None;
    }
    let params = match &callee.kind {
        CoreFormKind::Lit {
            value: Literal::Nil,
        } => ParamList::empty(),
        CoreFormKind::Ref { name } => ParamList {
            params: Vec::new(),
            rest: Some(name.clone()),
        },
        CoreFormKind::Vector { items } => {
            let mut ps = Vec::new();
            for item in items {
                if let CoreFormKind::Ref { name } = &item.kind {
                    ps.push(name.clone());
                }
            }
            ParamList {
                params: ps,
                rest: None,
            }
        }
        CoreFormKind::App {
            callee: first,
            args: rest_formals,
        } => {
            let mut ps = Vec::new();
            let mut rest = None;
            let mut expect_rest = false;
            if let CoreFormKind::Ref { name } = &first.kind {
                ps.push(name.clone());
            }
            for f in rest_formals {
                if let CoreFormKind::Ref { name } = &f.kind {
                    if name == "." {
                        expect_rest = true;
                    } else if expect_rest {
                        rest = Some(name.clone());
                        expect_rest = false;
                    } else {
                        ps.push(name.clone());
                    }
                }
            }
            ParamList { params: ps, rest }
        }
        _ => return None,
    };
    Some((params, args.as_slice()))
}

fn substitute_pure_exprs(
    form: &CoreForm,
    bindings: &BTreeMap<String, BindingValue>,
    shadowed: &BTreeSet<String>,
) -> CoreForm {
    let has_pure = bindings
        .values()
        .any(|v| matches!(v, BindingValue::PureExpr(_)));
    if !has_pure {
        return form.clone();
    }
    match &form.kind {
        CoreFormKind::Ref { name } => {
            if !shadowed.contains(name)
                && let Some(BindingValue::PureExpr(rhs)) = bindings.get(name)
            {
                return rhs.clone();
            }
            form.clone()
        }
        CoreFormKind::App { callee, args } => CoreForm {
            id: form.id,
            span: form.span,
            kind: CoreFormKind::App {
                callee: Box::new(substitute_pure_exprs(callee, bindings, shadowed)),
                args: args
                    .iter()
                    .map(|a| substitute_pure_exprs(a, bindings, shadowed))
                    .collect(),
            },
        },
        CoreFormKind::If {
            cond,
            then_branch,
            else_branch,
        } => CoreForm {
            id: form.id,
            span: form.span,
            kind: CoreFormKind::If {
                cond: Box::new(substitute_pure_exprs(cond, bindings, shadowed)),
                then_branch: Box::new(substitute_pure_exprs(then_branch, bindings, shadowed)),
                else_branch: else_branch
                    .as_deref()
                    .map(|el| Box::new(substitute_pure_exprs(el, bindings, shadowed))),
            },
        },
        CoreFormKind::And { args } => CoreForm {
            id: form.id,
            span: form.span,
            kind: CoreFormKind::And {
                args: args
                    .iter()
                    .map(|a| substitute_pure_exprs(a, bindings, shadowed))
                    .collect(),
            },
        },
        CoreFormKind::Or { args } => CoreForm {
            id: form.id,
            span: form.span,
            kind: CoreFormKind::Or {
                args: args
                    .iter()
                    .map(|a| substitute_pure_exprs(a, bindings, shadowed))
                    .collect(),
            },
        },
        CoreFormKind::Begin { body } => CoreForm {
            id: form.id,
            span: form.span,
            kind: CoreFormKind::Begin {
                body: body
                    .iter()
                    .map(|e| substitute_pure_exprs(e, bindings, shadowed))
                    .collect(),
            },
        },
        CoreFormKind::Dict { entries } => CoreForm {
            id: form.id,
            span: form.span,
            kind: CoreFormKind::Dict {
                entries: entries
                    .iter()
                    .map(|e| DictEntry {
                        key: substitute_pure_exprs(&e.key, bindings, shadowed),
                        value: substitute_pure_exprs(&e.value, bindings, shadowed),
                    })
                    .collect(),
            },
        },
        CoreFormKind::Vector { items } => CoreForm {
            id: form.id,
            span: form.span,
            kind: CoreFormKind::Vector {
                items: items
                    .iter()
                    .map(|i| substitute_pure_exprs(i, bindings, shadowed))
                    .collect(),
            },
        },
        CoreFormKind::Lambda { params, body } => {
            let mut inner = shadowed.clone();
            for p in params.iter_names() {
                inner.insert(p.to_string());
            }
            CoreForm {
                id: form.id,
                span: form.span,
                kind: CoreFormKind::Lambda {
                    params: params.clone(),
                    body: body
                        .iter()
                        .map(|e| substitute_pure_exprs(e, bindings, &inner))
                        .collect(),
                },
            }
        }
        CoreFormKind::Let {
            let_kind,
            bindings: lbinds,
            body,
        } => {
            let mut inner = shadowed.clone();
            let new_binds: Vec<crate::coreform::Binding> = match let_kind {
                LetKind::Let => {
                    let nb = lbinds
                        .iter()
                        .map(|b| crate::coreform::Binding {
                            name: b.name.clone(),
                            value: substitute_pure_exprs(&b.value, bindings, shadowed),
                            span: b.span,
                        })
                        .collect();
                    for b in lbinds {
                        inner.insert(b.name.clone());
                    }
                    nb
                }
                LetKind::LetStar => lbinds
                    .iter()
                    .map(|b| {
                        let v = substitute_pure_exprs(&b.value, bindings, &inner);
                        inner.insert(b.name.clone());
                        crate::coreform::Binding {
                            name: b.name.clone(),
                            value: v,
                            span: b.span,
                        }
                    })
                    .collect(),
                LetKind::LetRec | LetKind::LetRecStar => {
                    for b in lbinds {
                        inner.insert(b.name.clone());
                    }
                    lbinds
                        .iter()
                        .map(|b| crate::coreform::Binding {
                            name: b.name.clone(),
                            value: substitute_pure_exprs(&b.value, bindings, &inner),
                            span: b.span,
                        })
                        .collect()
                }
            };
            CoreForm {
                id: form.id,
                span: form.span,
                kind: CoreFormKind::Let {
                    let_kind: *let_kind,
                    bindings: new_binds,
                    body: body
                        .iter()
                        .map(|e| substitute_pure_exprs(e, bindings, &inner))
                        .collect(),
                },
            }
        }
        CoreFormKind::NamedLet {
            name,
            bindings: lbinds,
            body,
        } => {
            let new_binds = lbinds
                .iter()
                .map(|b| crate::coreform::Binding {
                    name: b.name.clone(),
                    value: substitute_pure_exprs(&b.value, bindings, shadowed),
                    span: b.span,
                })
                .collect();
            let mut inner = shadowed.clone();
            inner.insert(name.clone());
            for b in lbinds {
                inner.insert(b.name.clone());
            }
            CoreForm {
                id: form.id,
                span: form.span,
                kind: CoreFormKind::NamedLet {
                    name: name.clone(),
                    bindings: new_binds,
                    body: body
                        .iter()
                        .map(|e| substitute_pure_exprs(e, bindings, &inner))
                        .collect(),
                },
            }
        }
        CoreFormKind::Define { name, value } => CoreForm {
            id: form.id,
            span: form.span,
            kind: CoreFormKind::Define {
                name: name.clone(),
                value: Box::new(substitute_pure_exprs(value, bindings, shadowed)),
            },
        },
        CoreFormKind::DefineFn { name, params, body } => {
            let mut inner = shadowed.clone();
            for p in params.iter_names() {
                inner.insert(p.to_string());
            }
            CoreForm {
                id: form.id,
                span: form.span,
                kind: CoreFormKind::DefineFn {
                    name: name.clone(),
                    params: params.clone(),
                    body: body
                        .iter()
                        .map(|e| substitute_pure_exprs(e, bindings, &inner))
                        .collect(),
                },
            }
        }
        CoreFormKind::Lit { .. }
        | CoreFormKind::Quote { .. }
        | CoreFormKind::Require { .. }
        | CoreFormKind::Door { .. } => form.clone(),
    }
}

fn projection_step(op: &str, args: &[CoreForm]) -> Option<WirePathStep> {
    match op {
        "car" if args.len() == 1 => Some(WirePathStep::Car),
        "cdr" if args.len() == 1 => Some(WirePathStep::Cdr),
        "list-ref" | "vector-ref" if args.len() == 2 => {
            if let CoreFormKind::Lit {
                value: Literal::Number(n),
            } = &args[1].kind
            {
                n.parse::<usize>()
                    .ok()
                    .map(|index| WirePathStep::Index { index })
            } else {
                None
            }
        }
        "dict-ref" if args.len() == 2 => match &args[1].kind {
            CoreFormKind::Lit {
                value: Literal::Keyword(k),
            }
            | CoreFormKind::Lit {
                value: Literal::String(k),
            } => Some(WirePathStep::Key { key: k.clone() }),
            _ => None,
        },
        _ if op.starts_with(':') && op.len() > 1 && args.len() == 1 => {
            Some(WirePathStep::Key { key: op.to_string() })
        }
        _ => None,
    }
}

fn detect_fact_tag(expr: &CoreForm, locals: &BTreeSet<String>) -> Option<WireFact> {
    let CoreFormKind::App { callee, args } = &expr.kind else {
        return None;
    };
    if args.len() != 1 {
        return None;
    }
    let CoreFormKind::Ref { name: op } = &callee.kind else {
        return None;
    };
    if !FACT_LENGTH_OPS.contains(&op.as_str()) || locals.contains(op.as_str()) {
        return None;
    }
    Some(WireFact::length())
}
