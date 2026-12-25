//! Decision D7 Rust `wireframe.rs` parity tests:
//! 1. `let` / `let*` / `letrec` / `letrec*` / `define` `Cut`-edge linkages
//! 2. `{...}` dict literals and `[...]` / `dict` / `list` / `vector` constructors with port calls
//!    + static field-projection sibling pruning
//! 3. Closure `captures` for `lambda`, `define (fn ...)`, `case-lambda`, `fan`, and `named-let`
//! 4. End-to-end `wireframe_to_flow_graph` edge alignment

use arrival_provenance::{
    SigmaStore, backward_cone, forward_cone, wireframe_to_flow_graph,
};
use arrival_semantic_model::{
    CapabilityManifest, SchemeSemanticModel, SymbolContractManifest, WireParam, WireframeGraph,
    WireframeNode, WireframeProgram,
};
use std::collections::BTreeSet;

fn parity_manifest() -> CapabilityManifest {
    let mut m = CapabilityManifest::default_arrival_core();
    for op in ["fetch-a", "fetch-b", "fetch-c", "src-a", "src-b"] {
        m.insert(SymbolContractManifest::source_fn(op, true));
    }
    for op in ["emit!"] {
        m.insert(SymbolContractManifest::sink_fn(op, true));
    }
    m
}

fn build_wf(src: &str) -> WireframeProgram {
    let program = SchemeSemanticModel::new(src, parity_manifest()).wireframe_program();
    assert!(
        program.locality_errors.is_empty(),
        "unexpected locality errors for `{src}`: {:?}",
        program.locality_errors
    );
    program
}

fn find_source(graph: &WireframeGraph, target_op: &str) -> usize {
    graph
        .nodes
        .iter()
        .position(|n| matches!(n, WireframeNode::Source { op, .. } if op == target_op))
        .unwrap_or_else(|| panic!("expected Source({target_op}) in {:?}", graph.nodes))
}

fn find_sink(graph: &WireframeGraph, target_op: &str) -> usize {
    graph
        .nodes
        .iter()
        .position(|n| matches!(n, WireframeNode::Sink { op, .. } if op == target_op))
        .unwrap_or_else(|| panic!("expected Sink({target_op}) in {:?}", graph.nodes))
}

fn flow_edge_set(program: &WireframeProgram) -> BTreeSet<(String, String)> {
    let fg = wireframe_to_flow_graph(program, &SigmaStore::new());
    fg.edges
        .into_iter()
        .map(|e| (e.from, e.to))
        .collect()
}

// ─────────────────────────────────────────────────────────────────────────────
// 1. `let` / `let*` / `letrec` / `define` Cut-edge linkages
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn let_and_let_star_cut_edges_respect_scoping_and_propagate_dependencies() {
    // Simple `let` binding links port result to egress wire.
    let simple = build_wf("(let ((a (fetch-a))) (+ a 1))");
    let src_a = find_source(&simple.main, "fetch-a");
    let out = simple.main.egress.expect("egress");
    assert_eq!(backward_cone(&simple.main, out), BTreeSet::from([src_a]));
    assert_eq!(forward_cone(&simple.main, src_a), BTreeSet::from([out]));

    // `let` evaluates all RHSs in the outer scope: inner `b` captures outer `a` (fetch-a),
    // while inner `a` binds `fetch-b`.
    let parallel_let = build_wf("(let ((a (fetch-a))) (let ((a (fetch-b)) (b a)) (list a b)))");
    let pa = find_source(&parallel_let.main, "fetch-a");
    let pb = find_source(&parallel_let.main, "fetch-b");
    let pout = parallel_let.main.egress.expect("egress");
    assert_eq!(backward_cone(&parallel_let.main, pout), BTreeSet::from([pa, pb]));

    // `let*` evaluates sequentially: inner `b` sees inner `a` (fetch-b), NOT outer `a` (fetch-a).
    let seq_let = build_wf("(let ((a (fetch-a))) (let* ((a (fetch-b)) (b a)) (list a b)))");
    let sb = find_source(&seq_let.main, "fetch-b");
    let sout = seq_let.main.egress.expect("egress");
    assert_eq!(backward_cone(&seq_let.main, sout), BTreeSet::from([sb]));

    // Multi-step `let*` chain: a -> b -> c -> egress.
    let chain = build_wf("(let* ((a (fetch-a)) (b (+ a 1)) (c (fetch-b b))) (list a b c))");
    let ca = find_source(&chain.main, "fetch-a");
    let cb = find_source(&chain.main, "fetch-b");
    let cout = chain.main.egress.expect("egress");
    assert_eq!(backward_cone(&chain.main, cb), BTreeSet::from([ca]));
    assert_eq!(backward_cone(&chain.main, cout), BTreeSet::from([ca, cb]));

    // Flow-graph alignment: static edges connect fetch-a -> fetch-b -> out and fetch-a -> out.
    let edges = flow_edge_set(&chain);
    assert!(edges.contains(&(format!("main:{ca}"), format!("main:{cb}"))));
    assert!(edges.contains(&(format!("main:{cb}"), format!("main:{cout}"))));
    assert!(edges.contains(&(format!("main:{ca}"), format!("main:{cout}"))));
}

#[test]
fn let_bound_port_selector_emits_mux_and_shadowing_prunes_dead_outer_port() {
    // `let`-bound port result used as `if` selector keeps the conditional as a `Mux`
    // wired to `Source("fetch-a")`.
    let mux_prog = build_wf("(let ((flag (fetch-a))) (if flag 1 2))");
    let src_a = find_source(&mux_prog.main, "fetch-a");
    let mux_idx = mux_prog
        .main
        .nodes
        .iter()
        .position(|n| matches!(n, WireframeNode::Mux { op, .. } if op == "if"))
        .expect("expected Mux for let-coupled selector");
    let out = mux_prog.main.egress.expect("egress");
    assert_eq!(backward_cone(&mux_prog.main, mux_idx), BTreeSet::from([src_a]));
    assert_eq!(backward_cone(&mux_prog.main, out), BTreeSet::from([src_a, mux_idx]));

    // Pure binding alongside a port binding substitutes cleanly without dangling slots.
    let pure_and_port = build_wf("(let ((k 10) (a (fetch-a))) (+ k a))");
    let pa = find_source(&pure_and_port.main, "fetch-a");
    let pout = pure_and_port.main.egress.expect("egress");
    assert_eq!(backward_cone(&pure_and_port.main, pout), BTreeSet::from([pa]));

    // Shadowing an outer port binding with a pure inner binding breaks the dependency.
    let shadowed = build_wf("(let ((a (fetch-a))) (let ((a 42)) (+ a 1)))");
    let sout = shadowed.main.egress.expect("egress");
    assert!(backward_cone(&shadowed.main, sout).is_empty());
}

#[test]
fn top_level_value_defines_link_cut_edges_to_consumers_and_flow_graph() {
    let prog = build_wf("(define a (fetch-a))\n(define b (+ a 1))\n(emit! b)");
    let src_a = find_source(&prog.main, "fetch-a");
    let sink = find_sink(&prog.main, "emit!");
    assert_eq!(prog.main.egress, None);
    assert_eq!(backward_cone(&prog.main, sink), BTreeSet::from([src_a]));

    let edges = flow_edge_set(&prog);
    assert!(edges.contains(&(format!("main:{src_a}"), format!("main:{sink}"))));
}

#[test]
fn letrec_propagates_mutual_sibling_captures_and_cut_edges() {
    let prog = build_wf(
        "(letrec ((even-f (lambda (n) (if (= n 0) (fetch-a 0) (odd-f (- n 1)))))
                  (odd-f  (lambda (n) (if (= n 0) (fetch-b 0) (even-f (- n 1))))))
           (even-f 2))",
    );
    let closures: Vec<(usize, &Vec<String>)> = prog
        .main
        .nodes
        .iter()
        .enumerate()
        .filter_map(|(i, n)| match n {
            WireframeNode::Closure { captures, .. } => Some((i, captures)),
            _ => None,
        })
        .collect();
    assert_eq!(closures.len(), 2, "expected two mutually recursive Closure nodes");
    assert!(closures[0].1.contains(&"odd-f".to_string()));
    assert!(closures[1].1.contains(&"even-f".to_string()));

    let c0 = closures[0].0;
    let c1 = closures[1].0;
    let out = prog.main.egress.expect("egress");
    assert_eq!(backward_cone(&prog.main, out), BTreeSet::from([c0, c1]));
    assert!(prog.main.wires.iter().any(|w| {
        w.consumer.node == c0
            && w.consumer.slot == "capture:odd-f"
            && w.emitted
                .param_refs
                .iter()
                .any(|p| matches!(p, WireParam::Node { node, .. } if *node == c1))
    }));
    assert!(prog.main.wires.iter().any(|w| {
        w.consumer.node == c1
            && w.consumer.slot == "capture:even-f"
            && w.emitted
                .param_refs
                .iter()
                .any(|p| matches!(p, WireParam::Node { node, .. } if *node == c0))
    }));
}

// ─────────────────────────────────────────────────────────────────────────────
// 2. `{...}` dict literals & `[...]` / `dict` / `list` / `vector` constructors
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn dict_vector_and_list_literals_extract_nested_port_calls_with_edges() {
    for src in [
        "{:a (fetch-a) :b (fetch-b)}",
        "(dict :a (fetch-a) :b (fetch-b))",
        "[(fetch-a) (fetch-b)]",
        "(vector (fetch-a) (fetch-b))",
        "(list (fetch-a) (fetch-b))",
    ] {
        let prog = build_wf(src);
        let sa = find_source(&prog.main, "fetch-a");
        let sb = find_source(&prog.main, "fetch-b");
        let out = prog.main.egress.expect("egress");
        assert_eq!(
            backward_cone(&prog.main, out),
            BTreeSet::from([sa, sb]),
            "cone mismatch for {src}"
        );
        let edges = flow_edge_set(&prog);
        assert!(edges.contains(&(format!("main:{sa}"), format!("main:{out}"))));
        assert!(edges.contains(&(format!("main:{sb}"), format!("main:{out}"))));
    }

    // Deeply nested dict + vector + list container literal.
    let nested = build_wf("{:a [(fetch-a) {:inner (fetch-b)}] :b (list (fetch-c))}");
    let sa = find_source(&nested.main, "fetch-a");
    let sb = find_source(&nested.main, "fetch-b");
    let sc = find_source(&nested.main, "fetch-c");
    let out = nested.main.egress.expect("egress");
    assert_eq!(backward_cone(&nested.main, out), BTreeSet::from([sa, sb, sc]));

    // Quoted `#(...)` datum vector in R7RS is NOT evaluated and does not create port nodes.
    let quoted_vec = build_wf("#((fetch-a) (fetch-b))");
    assert!(
        !quoted_vec
            .main
            .nodes
            .iter()
            .any(|n| matches!(n, WireframeNode::Source { .. }))
    );
}

#[test]
fn static_field_projection_prunes_discarded_dict_vector_and_cons_siblings() {
    for src in [
        "(dict-ref {:a (fetch-a) :b (fetch-b)} :a)",
        "(dict-ref (dict :a (fetch-a) :b (fetch-b)) :a)",
        "(vector-ref [(fetch-a) (fetch-b)] 0)",
        "(vector-ref (vector (fetch-a) (fetch-b)) 0)",
        "(car (cons (fetch-a) (fetch-b)))",
        "(list-ref (list (fetch-a) (fetch-b)) 0)",
    ] {
        let prog = build_wf(src);
        let sa = find_source(&prog.main, "fetch-a");
        let sb = find_source(&prog.main, "fetch-b");
        let field_idx = prog
            .main
            .nodes
            .iter()
            .position(|n| matches!(n, WireframeNode::Field { .. }))
            .unwrap_or_else(|| panic!("expected Field node for {src}"));
        let out = prog.main.egress.expect("egress");
        let cone = backward_cone(&prog.main, out);
        assert!(cone.contains(&field_idx), "missing field in cone for {src}");
        assert!(cone.contains(&sa), "missing fetch-a in cone for {src}");
        assert!(
            !cone.contains(&sb),
            "sibling fetch-b should be pruned from cone for {src}, got {cone:?}"
        );
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 3. Closure `captures` (`lambda`, `define (fn ...)`, `case-lambda`, `fan`)
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn lambda_captures_propagate_port_dependencies_when_returned_or_called() {
    // Returned closure capturing outer port binding.
    let returned = build_wf("(let ((a (fetch-a))) (lambda (x) (+ a x)))");
    let sa = find_source(&returned.main, "fetch-a");
    let (cls_idx, cls_caps) = returned
        .main
        .nodes
        .iter()
        .enumerate()
        .find_map(|(i, n)| match n {
            WireframeNode::Closure { captures, .. } => Some((i, captures)),
            _ => None,
        })
        .expect("expected Closure node");
    assert_eq!(cls_caps, &vec!["a".to_string()]);
    assert_eq!(backward_cone(&returned.main, cls_idx), BTreeSet::from([sa]));
    let out = returned.main.egress.expect("egress");
    assert_eq!(backward_cone(&returned.main, out), BTreeSet::from([sa, cls_idx]));

    // Called closure propagates captured port dependency to call site & flow graph.
    let called = build_wf("(let ((a (fetch-a))) (let ((f (lambda (x) (+ a x)))) (f 10)))");
    let ca = find_source(&called.main, "fetch-a");
    let c_cls = called
        .main
        .nodes
        .iter()
        .position(|n| matches!(n, WireframeNode::Closure { captures, .. } if captures == &vec!["a".to_string()]))
        .expect("expected Closure capturing `a`");
    let cout = called.main.egress.expect("egress");
    assert_eq!(backward_cone(&called.main, cout), BTreeSet::from([ca, c_cls]));
    let edges = flow_edge_set(&called);
    assert!(edges.contains(&(format!("main:{ca}"), format!("main:{c_cls}"))));
    assert!(edges.contains(&(format!("main:{c_cls}"), format!("main:{cout}"))));

    // Nested closure: inner captures `a` and `x`, outer captures `a` and wires it to `fetch-a`.
    let nested = build_wf("(let ((a (fetch-a))) (lambda (x) (lambda (y) (+ a x y))))");
    let na = find_source(&nested.main, "fetch-a");
    let (outer_cls, outer_caps, outer_tpl) = nested
        .main
        .nodes
        .iter()
        .enumerate()
        .find_map(|(i, n)| match n {
            WireframeNode::Closure {
                captures,
                template: Some(tpl),
                ..
            } => Some((i, captures, tpl.as_ref())),
            _ => None,
        })
        .expect("outer closure");
    assert_eq!(outer_caps, &vec!["a".to_string()]);
    assert_eq!(backward_cone(&nested.main, outer_cls), BTreeSet::from([na]));
    let inner_caps = outer_tpl
        .nodes
        .iter()
        .find_map(|n| match n {
            WireframeNode::Closure { captures, .. } => Some(captures),
            _ => None,
        })
        .expect("inner closure");
    assert!(inner_caps.contains(&"a".to_string()));
    assert!(inner_caps.contains(&"x".to_string()));
}

#[test]
fn define_fn_captures_propagate_transitively_and_wire_template_ref() {
    let prog = build_wf(
        "(define base (fetch-a))
         (define (add-base x) (+ base x))
         (define (wrap y) (add-base y))
         (wrap 10)",
    );
    let add_tpl = prog.templates.get("add-base").expect("add-base template");
    assert_eq!(add_tpl.captures, vec!["base".to_string()]);

    let wrap_tpl = prog.templates.get("wrap").expect("wrap template");
    assert_eq!(wrap_tpl.captures, vec!["base".to_string()]);

    let sa = find_source(&prog.main, "fetch-a");
    let tref = prog
        .main
        .nodes
        .iter()
        .position(|n| matches!(n, WireframeNode::TemplateRef { name, .. } if name == "wrap"))
        .expect("TemplateRef(wrap)");
    let out = prog.main.egress.expect("egress");
    assert_eq!(backward_cone(&prog.main, tref), BTreeSet::from([sa]));
    assert_eq!(backward_cone(&prog.main, out), BTreeSet::from([sa, tref]));

    let edges = flow_edge_set(&prog);
    assert!(edges.contains(&(format!("main:{sa}"), format!("main:{tref}"))));
    assert!(edges.contains(&(format!("main:{tref}"), format!("main:{out}"))));
}

#[test]
fn internal_define_fn_and_case_lambda_record_captures_and_propagate_ports() {
    // Internal `(define (fn x) ...)` inside a `let`.
    let internal = build_wf(
        "(let ((a (fetch-a)))
           (define (add-a x) (+ a x))
           (add-a 5))",
    );
    let ia = find_source(&internal.main, "fetch-a");
    let icls = internal
        .main
        .nodes
        .iter()
        .position(|n| matches!(n, WireframeNode::Closure { captures, .. } if captures == &vec!["a".to_string()]))
        .expect("internal define-fn Closure");
    let iout = internal.main.egress.expect("egress");
    assert_eq!(backward_cone(&internal.main, iout), BTreeSet::from([ia, icls]));

    // `case-lambda` capturing outer port binding.
    let case_lam = build_wf(
        "(let ((a (fetch-a)))
           (let ((f (case-lambda
                      ((x) (+ a x))
                      ((x y) (+ a x y)))))
             (f 10)))",
    );
    let ca = find_source(&case_lam.main, "fetch-a");
    let ccls = case_lam
        .main
        .nodes
        .iter()
        .position(|n| matches!(n, WireframeNode::Closure { captures, .. } if captures == &vec!["a".to_string()]))
        .expect("case-lambda Closure capturing `a`");
    let cout = case_lam.main.egress.expect("egress");
    assert_eq!(backward_cone(&case_lam.main, ccls), BTreeSet::from([ca]));
    assert_eq!(backward_cone(&case_lam.main, cout), BTreeSet::from([ca, ccls]));

    // `Fan` (`map`) capturing outer port binding wires `capture:scale` to `fetch-a`.
    let fan_cap = build_wf("(let ((scale (fetch-a))) (map (lambda (v) (* v scale)) xs))");
    let fa = find_source(&fan_cap.main, "fetch-a");
    let fan_idx = fan_cap
        .main
        .nodes
        .iter()
        .position(|n| matches!(n, WireframeNode::Fan { captures, .. } if captures == &vec!["scale".to_string()]))
        .expect("Fan capturing `scale`");
    let fout = fan_cap.main.egress.expect("egress");
    assert_eq!(backward_cone(&fan_cap.main, fan_idx), BTreeSet::from([fa]));
    assert_eq!(backward_cone(&fan_cap.main, fout), BTreeSet::from([fa, fan_idx]));
}
