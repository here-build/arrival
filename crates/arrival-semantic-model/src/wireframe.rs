use crate::coreform::{
    CoreForm, CoreFormKind, Literal, classify_forms, free_vars, render_core_form,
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

/// Builds the whole-program `WireframeProgram` with pure-selector mux collapse and
/// wire-locality verification (`FV(body) ⊆ params ∪ prelude ∪ base`).
pub fn build_wireframe(forms: &[CoreForm], manifest: &CapabilityManifest) -> WireframeProgram {
    let prelude = classify_program_prelude(forms, manifest);
    let mut templates = BTreeMap::new();

    for form in forms {
        if let CoreFormKind::DefineFn { name, params, body } = &form.kind
            && prelude.port_reaching_names.contains(name)
        {
            let mut builder = GraphBuilder::new(manifest, &prelude);
            for p in params.iter_names() {
                builder.locals.insert(p.to_string());
            }
            let template_expr = body_to_expr(body, form.span);
            let graph = builder.finish_expr(&template_expr, None);
            templates.insert(
                name.clone(),
                DefineTemplate {
                    params: params.params.clone(),
                    rest: params.rest.clone(),
                    captures: Vec::new(),
                    graph,
                },
            );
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

    let mut main_builder = GraphBuilder::new(manifest, &prelude);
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
    nodes: Vec<WireframeNode>,
    wires: Vec<Wire>,
    locals: BTreeSet<String>,
    active_loop: Option<String>,
}

impl<'a> GraphBuilder<'a> {
    fn new(manifest: &'a CapabilityManifest, prelude: &'a PreludeClassification) -> Self {
        Self {
            manifest,
            prelude,
            nodes: Vec::new(),
            wires: Vec::new(),
            locals: BTreeSet::new(),
            active_loop: None,
        }
    }

    fn push_node(&mut self, node: WireframeNode) -> usize {
        let idx = self.nodes.len();
        self.nodes.push(node);
        idx
    }

    fn emit_wire(&mut self, consumer: WireConsumer, expr: &CoreForm, node_cuts: &[(String, usize)]) {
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
        let body_fvs = free_vars(expr, &BTreeSet::new());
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

        let fact = detect_fact_tag(expr, &self.locals);
        let body_src = render_core_form(expr);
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
                let _ = self.lower(value);
                self.locals.insert(name.clone());
            } else {
                let _ = self.lower(expr);
            }
        }
        match &last.kind {
            CoreFormKind::Define { value, .. } => self.finish_expr(value, Some(last.span)),
            _ => self.finish_expr(last, Some(last.span)),
        }
    }

    fn reaches_port(&self, expr: &CoreForm) -> bool {
        let mut reaches = false;
        expr.visit(&mut |node| {
            if reaches {
                return;
            }
            match &node.kind {
                CoreFormKind::App { callee, .. } => {
                    if let CoreFormKind::Ref { name } = &callee.kind
                        && (role_of_symbol(name, self.manifest) != PortRole::Pure
                            || self.prelude.port_reaching_names.contains(name))
                    {
                        reaches = true;
                    }
                }
                CoreFormKind::Door { .. } => reaches = true,
                _ => {}
            }
        });
        reaches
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
                let mut inner = GraphBuilder::new(self.manifest, self.prelude);
                inner.locals = self.locals.clone();
                for p in &params {
                    inner.locals.insert(p.clone());
                }
                inner.active_loop = Some(name.clone());
                let body_expr = body_to_expr(body, expr.span);
                let interior = inner.finish_expr(&body_expr, Some(expr.span));

                let binder_idx = self.push_node(WireframeNode::Binder {
                    op: "named-let".to_string(),
                    span: expr.span,
                    cycles: true,
                    params,
                    interior: Box::new(interior),
                    captures: Vec::new(),
                });
                for (i, b) in bindings.iter().enumerate() {
                    self.wire_slot(binder_idx, &format!("arg{i}"), &b.value);
                }
                Lowered::Cut(binder_idx)
            }
            CoreFormKind::Lambda { params, body } => {
                let body_expr = body_to_expr(body, expr.span);
                if !self.reaches_port(&body_expr) {
                    return Lowered::Pure;
                }
                let mut inner = GraphBuilder::new(self.manifest, self.prelude);
                inner.locals = self.locals.clone();
                for p in params.iter_names() {
                    inner.locals.insert(p.to_string());
                }
                let template = inner.finish_expr(&body_expr, Some(expr.span));
                let idx = self.push_node(WireframeNode::Closure {
                    span: expr.span,
                    site_id: None,
                    params: params.params.clone(),
                    rest: params.rest.clone(),
                    template: Some(Box::new(template)),
                    ref_target: None,
                    captures: Vec::new(),
                });
                Lowered::Cut(idx)
            }
            CoreFormKind::App { callee, args } => self.lower_app(callee, args, expr),
            CoreFormKind::Let { bindings, body, .. } => {
                if !self.reaches_port(expr) {
                    return Lowered::Pure;
                }
                let saved = self.locals.clone();
                for b in bindings {
                    let _ = self.lower(&b.value);
                    self.locals.insert(b.name.clone());
                }
                let mut last = Lowered::Pure;
                for form in body {
                    last = self.lower(form);
                }
                self.locals = saved;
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
                let lowered = self.lower(value);
                self.locals.insert(name.clone());
                lowered
            }
            CoreFormKind::Lit { .. }
            | CoreFormKind::Ref { .. }
            | CoreFormKind::Quote { .. }
            | CoreFormKind::Require { .. }
            | CoreFormKind::Dict { .. }
            | CoreFormKind::Vector { .. }
            | CoreFormKind::DefineFn { .. } => Lowered::Pure,
        }
    }

    fn lower_app(&mut self, callee: &CoreForm, args: &[CoreForm], full: &CoreForm) -> Lowered {
        let CoreFormKind::Ref { name } = &callee.kind else {
            return if self.reaches_port(full) {
                let idx = self.push_node(WireframeNode::Opaque {
                    op: "dynamic-apply".to_string(),
                    span: full.span,
                    site_id: None,
                });
                for (i, arg) in args.iter().enumerate() {
                    self.wire_slot(idx, &format!("arg{i}"), arg);
                }
                Lowered::Cut(idx)
            } else {
                Lowered::Pure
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

        // Static structural field projection over a port-reaching expression.
        if let Some(step) = projection_step(name, args)
            && args.first().is_some_and(|a| self.reaches_port(a))
        {
            let field_idx = self.push_node(WireframeNode::Field {
                op: name.clone(),
                step,
                span: full.span,
            });
            self.wire_slot(field_idx, "source", &args[0]);
            return Lowered::Cut(field_idx);
        }

        // Call to a port-reaching top-level define -> TemplateRef.
        if self.prelude.port_reaching_names.contains(name) {
            let tref_idx = self.push_node(WireframeNode::TemplateRef {
                name: name.clone(),
                span: full.span,
            });
            for (i, arg) in args.iter().enumerate() {
                self.wire_slot(tref_idx, &format!("arg{i}"), arg);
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
                Lowered::Cut(idx)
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
                Lowered::Cut(idx)
            }
            PortRole::Fan => {
                let (template, element_params, element_rest, fn_op) =
                    if let Some(cb) = args.first() {
                        match &cb.kind {
                            CoreFormKind::Lambda { params, body } => {
                                let mut inner = GraphBuilder::new(self.manifest, self.prelude);
                                inner.locals = self.locals.clone();
                                for p in params.iter_names() {
                                    inner.locals.insert(p.to_string());
                                }
                                let body_expr = body_to_expr(body, cb.span);
                                let tpl = inner.finish_expr(&body_expr, Some(cb.span));
                                (
                                    Some(Box::new(tpl)),
                                    params.params.clone(),
                                    params.rest.clone(),
                                    None,
                                )
                            }
                            CoreFormKind::Ref { name: fn_name } => {
                                (None, Vec::new(), None, Some(fn_name.clone()))
                            }
                            _ => (None, Vec::new(), None, None),
                        }
                    } else {
                        (None, Vec::new(), None, None)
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
                    captures: Vec::new(),
                });
                for (i, arg) in args.iter().skip(1).enumerate() {
                    let slot = if i == 0 {
                        "source".to_string()
                    } else {
                        format!("source{i}")
                    };
                    self.wire_slot(fan_idx, &slot, arg);
                }
                Lowered::Cut(fan_idx)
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
                Lowered::Cut(idx)
            }
            PortRole::Pure => {
                // Pure op: only cut if any argument itself reaches a port, preserving
                // the outer pure expression as a residual wire over the cut inputs.
                if args.iter().any(|a| self.reaches_port(a)) {
                    let mut node_cuts: Vec<(String, usize)> = Vec::new();
                    let mut rewritten_args: Vec<CoreForm> = Vec::with_capacity(args.len());
                    for arg in args {
                        match self.lower(arg) {
                            Lowered::Cut(cut_idx) => {
                                let pname = format!("n{cut_idx}");
                                node_cuts.push((pname.clone(), cut_idx));
                                rewritten_args.push(CoreForm {
                                    id: arg.id,
                                    span: arg.span,
                                    kind: CoreFormKind::Ref { name: pname },
                                });
                            }
                            Lowered::Residual {
                                wire_expr,
                                node_cuts: sub_cuts,
                            } => {
                                node_cuts.extend(sub_cuts);
                                rewritten_args.push(wire_expr);
                            }
                            Lowered::Pure => rewritten_args.push(arg.clone()),
                        }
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
