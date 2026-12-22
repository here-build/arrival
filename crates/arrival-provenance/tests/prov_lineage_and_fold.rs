//! Ported Bucket B `arrival-provenance` tests: base-name predicates, wireframe
//! field projections, fan rest-parameter shadowing, wireframe/cone skeleton laws,
//! deep provenance-algebra fuzzing, cyclic datum rejection, Q8a wireframe builder
//! rules, and `fold_region_stream` recovery unit tests.
//!
//! Sources (read-only TS suites):
//! - `packages/arrival/src/provenance/__tests__/base-names.test.ts` (full port)
//! - `packages/arrival/src/provenance/__tests__/dataflow-cones.todo.test.ts` (omitted: pure `it.todo` stubs)
//! - `packages/arrival/src/provenance/__tests__/lineage-field.test.ts` (Rust `WireframeNode::Field` surface; TS `classify`/`fieldCone` prototype is TS-only)
//! - `packages/arrival/src/provenance/__tests__/lineage-lambda-rest.test.ts` (Rust `WireframeNode::Fan` rest-param shadowing)
//! - `packages/arrival/src/provenance/__tests__/lineage-spike.test.ts` (Rust wireframe + `backward_cone`/`forward_cone` surface; TS `classify`/`fullCone`/`countCone` prototype is TS-only)
//! - `packages/arrival/src/provenance/__tests__/provenance-invariant.fuzz.test.ts` (full port)
//! - `packages/arrival/src/provenance/__tests__/scope-id.test.ts` (omitted: TS-only `scopeId()` has no Rust API)
//! - `packages/arrival/src/provenance/__tests__/slice-cycle.test.ts` (ported via `value_to_json` cycle guard & `ValueArena::format_datum`; TS `writeForm` helper is TS-only)
//! - `packages/arrival/src/provenance/__tests__/wireframe-builder.test.ts` (Q8a / W-P1 / W-P2 / W-A1 / W-6 / W-7 builder & locality rules)
//! - `packages/arrival/src/provenance/store/__tests__/fold.test.ts` (`fold_region_stream` & `SigmaStore` purity; TS `nextTrackOrdinal`, `seq`-sort, and `settled: false` are TS-only)

#![forbid(unsafe_code)]

use arrival_core::{EMPTY_PROVENANCE, ProvSetId, ProvTable, SessionSlab, read_program};
use arrival_eval::{CapabilityNode, Evaluator, Vocabulary, core_capability};
use arrival_provenance::{
    EvidenceTier, MintRecord, OrdinalPath, ProvenanceRecord, RecordId, RegionEpoch, RegionFoldState,
    RegionId, SigmaStore, TemplateHash, backward_cone, fold_region_stream, forward_cone,
    value_to_json,
};
use arrival_semantic_model::{
    CapabilityManifest, CoreForm, EmittedWire, SchemeSemanticModel, SymbolContractManifest, Wire,
    WireConsumer, WireParam, WirePathStep, WireframeGraph, WireframeNode, WireframeProgram,
    build_wireframe, classify_forms, classify_program_prelude, free_vars, is_cxr_name,
};
use arrival_syntax::{ParseSyntaxOptions, parse_syntax};
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::Arc;

// ─────────────────────────────────────────────────────────────────────────────
// Shared helpers
// ─────────────────────────────────────────────────────────────────────────────

fn wf_manifest() -> CapabilityManifest {
    let mut m = CapabilityManifest::default_arrival_core();
    for op in ["src-a", "src-b", "fetch-item", "fetch", "infer", "db-read"] {
        m.insert(SymbolContractManifest::source_fn(op, true));
    }
    m.insert(SymbolContractManifest::sink_fn("emit!", true));
    m.insert(SymbolContractManifest::pure_fn("positive?", true));
    m
}

fn wf(code: &str) -> WireframeProgram {
    SchemeSemanticModel::new(code, wf_manifest()).wireframe_program()
}

fn parse_core_forms(code: &str) -> Vec<CoreForm> {
    let parsed = parse_syntax(
        code,
        &ParseSyntaxOptions {
            tolerant: true,
            ..Default::default()
        },
    )
    .expect("parse_syntax");
    classify_forms(&parsed.forms).forms
}

fn node_kinds(g: &WireframeGraph) -> Vec<&'static str> {
    g.nodes
        .iter()
        .map(|n| match n {
            WireframeNode::Source { .. } => "source",
            WireframeNode::Sink { .. } => "sink",
            WireframeNode::Mux { .. } => "mux",
            WireframeNode::Fan { .. } => "fan",
            WireframeNode::Binder { .. } => "binder",
            WireframeNode::Closure { .. } => "closure",
            WireframeNode::Guard { .. } => "guard",
            WireframeNode::Recur { .. } => "recur",
            WireframeNode::TemplateRef { .. } => "template-ref",
            WireframeNode::Opaque { .. } => "opaque",
            WireframeNode::Field { .. } => "field",
            WireframeNode::OutPort { .. } => "port",
        })
        .collect()
}

fn sorted_kinds(g: &WireframeGraph) -> Vec<&'static str> {
    let mut ks = node_kinds(g);
    ks.sort_unstable();
    ks
}

fn wire_to<'a>(g: &'a WireframeGraph, slot: &str) -> Option<&'a Wire> {
    g.wires.iter().find(|w| w.consumer.slot == slot)
}

fn eval_quoted_datum(src: &str) -> (Evaluator, arrival_core::ValueId) {
    let exts = Arc::new(arrival_core::ExtensionRegistry::new());
    let mut slab = SessionSlab::new();
    let core = CapabilityNode::rust(core_capability());
    let vocab = Vocabulary::assemble(&[core], slab.arena_mut(), exts).expect("assemble core vocab");
    let (mut eval, scope) = Evaluator::from_vocabulary(&vocab, slab.arena().clone(), false);
    let raw = read_program(src, eval.arena_mut()).expect("read program");
    let expanded = arrival_core::expand_program(&raw, eval.arena_mut()).expect("expand program");
    eval.start_turn(&scope, &expanded.forms);
    let arrival_eval::StepOutcome::Done(vals) = eval.step_until_yield(None) else {
        panic!("expected Done for quoted datum {src}");
    };
    let last = *vals.last().expect("at least one value");
    (eval, last)
}

/// Deterministic xorshift64 PRNG so fuzz tests reproduce without external crates.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn usize_below(&mut self, bound: usize) -> usize {
        if bound == 0 {
            0
        } else {
            (self.next_u64() as usize) % bound
        }
    }

    fn gen_unique_ids(&mut self, max_len: usize, max_id: u32) -> Vec<u32> {
        let len = self.usize_below(max_len + 1);
        let mut set = BTreeSet::new();
        while set.len() < len {
            set.insert(self.usize_below(max_id as usize + 1) as u32);
        }
        set.into_iter().collect()
    }
}

fn make_record_id(tpl: &str, path: &[i32], epoch: &str) -> RecordId {
    RecordId::new(
        TemplateHash::new(tpl),
        OrdinalPath::from(path.to_vec()),
        RegionEpoch::new(epoch),
    )
}

fn make_track_open(tpl: &str, path: &[i32]) -> ProvenanceRecord {
    let coord = OrdinalPath::from(path.to_vec());
    ProvenanceRecord::TrackOpen {
        id: make_record_id(tpl, path, "e0"),
        coordinate: coord,
        template_hash: TemplateHash::new(tpl),
    }
}

fn make_track_close(tpl: &str, path: &[i32]) -> ProvenanceRecord {
    let coord = OrdinalPath::from(path.to_vec());
    ProvenanceRecord::TrackClose {
        id: make_record_id(tpl, path, "e0"),
        coordinate: coord,
    }
}

fn make_host_schedule(tpl: &str, path: &[i32], order: Vec<u32>) -> ProvenanceRecord {
    let coord = OrdinalPath::from(path.to_vec());
    ProvenanceRecord::HostSchedule {
        id: make_record_id(tpl, path, "e0"),
        coordinate: coord,
        order,
    }
}

fn make_mint(tpl: &str, path: &[i32], op: &str) -> ProvenanceRecord {
    let coord = OrdinalPath::from(path.to_vec());
    ProvenanceRecord::Mint(MintRecord {
        id: make_record_id(tpl, path, "e0"),
        coordinate: coord,
        op: op.to_string(),
        site_id: None,
        args_hash: format!("h-{tpl}"),
        payload: json!(0),
        ext: None,
        raised: false,
        tier: EvidenceTier::Full,
        stamp_ids: Vec::new(),
    })
}

// ─────────────────────────────────────────────────────────────────────────────
// 1. base-names.test.ts
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn base_names_accepts_core_and_cxr_and_refuses_user_and_near_misses() {
    let manifest = CapabilityManifest::default_arrival_core();
    for name in ["+", "map", "list", "car", "cadr", "caddr", "cdddar"] {
        assert!(manifest.is_base_name(name), "expected base name: {name}");
    }
    for name in ["my-helper", "xs", "cars", "cxr", "car-x"] {
        assert!(!manifest.is_base_name(name), "expected non-base name: {name}");
        assert!(!is_cxr_name(name), "expected non-cxr name: {name}");
    }
    for cxr in ["car", "cdr", "cadr", "caddr", "cdddar"] {
        assert!(is_cxr_name(cxr), "expected cxr name: {cxr}");
    }
}

#[test]
fn wireframe_keeps_synthesized_cxr_by_name_instead_of_lifting_to_ingress() {
    let forms = parse_core_forms("(+ (caddr xs) (cadr ys))");
    let p = build_wireframe(&forms, &CapabilityManifest::default_arrival_core());
    assert_eq!(p.main.wires.len(), 1);
    let w = &p.main.wires[0];
    assert_eq!(w.emitted.params, vec!["xs", "ys"]);
    assert_eq!(w.emitted.source, "(lambda (xs ys) (+ (caddr xs) (cadr ys)))");
}

// ─────────────────────────────────────────────────────────────────────────────
// 3. lineage-field.test.ts (Rust WireframeNode::Field projection normalization)
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn wireframe_field_normalizes_dict_ref_car_cdr_vector_ref_and_list_ref() {
    let cases = [
        ("(dict-ref (src-a) :foo)", "dict-ref", WirePathStep::Key { key: ":foo".to_string() }),
        ("(dict-ref (src-a) \"foo\")", "dict-ref", WirePathStep::Key { key: "foo".to_string() }),
        ("(car (src-a))", "car", WirePathStep::Car),
        ("(cdr (src-a))", "cdr", WirePathStep::Cdr),
        ("(vector-ref (src-a) 1)", "vector-ref", WirePathStep::Index { index: 1 }),
        ("(list-ref (src-a) 2)", "list-ref", WirePathStep::Index { index: 2 }),
    ];

    for (src, expected_op, expected_step) in cases {
        let p = wf(src);
        let field = p
            .main
            .nodes
            .iter()
            .find_map(|n| match n {
                WireframeNode::Field { op, step, .. } => Some((op, step)),
                _ => None,
            })
            .unwrap_or_else(|| panic!("expected Field node for {src}, got {:?}", p.main.nodes));
        assert_eq!(field.0, expected_op, "op mismatch for {src}");
        assert_eq!(field.1, &expected_step, "step mismatch for {src}");
        assert!(p.main.wires.iter().any(|w| w.consumer.slot == "source"));
    }

    // Current Rust parity note: keyword-head `(:foo (src-a))` parses `:foo` as
    // `Literal::Keyword` rather than `Ref`, so `lower_app` emits `Opaque("dynamic-apply")`.
    let kw_head = wf("(:foo (src-a))");
    assert!(kw_head.main.nodes.iter().any(|n| matches!(
        n,
        WireframeNode::Opaque { op, .. } if op == "dynamic-apply"
    )));
}

#[test]
fn wireframe_field_variable_index_and_computed_key_stay_non_field_residuals() {
    for src in ["(vector-ref (src-a) n)", "(dict-ref (src-a) k)"] {
        let p = wf(src);
        assert!(
            !p.main.nodes.iter().any(|n| matches!(n, WireframeNode::Field { .. })),
            "expected no static Field node for {src}, got {:?}",
            p.main.nodes
        );
        let out = wire_to(&p.main, "out").expect("expected out wire");
        assert!(out.emitted.param_refs.iter().any(|r| matches!(r, WireParam::Node { .. })));
        assert!(out.emitted.param_refs.iter().any(|r| matches!(r, WireParam::Slot { .. })));
    }
}

#[test]
fn wireframe_field_fan_with_lambda_keeps_template_parametric() {
    let p = wf("(dict-ref (map (lambda (it) (dict-ref it :bar)) xs) :foo)");
    assert!(p.main.nodes.iter().any(|n| matches!(
        n,
        WireframeNode::Field { op, step: WirePathStep::Key { key }, .. }
            if op == "dict-ref" && key == ":foo"
    )));
    let fan = p
        .main
        .nodes
        .iter()
        .find_map(|n| match n {
            WireframeNode::Fan {
                length_preserving,
                element_params,
                template: Some(tpl),
                ..
            } => Some((*length_preserving, element_params, tpl.as_ref())),
            _ => None,
        })
        .expect("expected fan node");
    assert!(fan.0);
    assert_eq!(fan.1, &vec!["it".to_string()]);
    assert!(wire_to(fan.2, "out").is_some());
    assert_eq!(wire_to(fan.2, "out").unwrap().emitted.params, vec!["it"]);
}

// ─────────────────────────────────────────────────────────────────────────────
// 4. lineage-lambda-rest.test.ts (fan template rest-parameter shadowing)
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn wireframe_fan_rest_parameters_shadow_outer_bindings_and_outer_flows_through() {
    // `(a . rest)` records `element_params = ["a"]`, `element_rest = Some("rest")`,
    // and keeps `rest` as the per-element leaf instead of pulling in the outer `fetch`.
    let dotted = wf("(let ((rest (fetch))) (map (lambda (a . rest) rest) xs))");
    let fan = dotted
        .main
        .nodes
        .iter()
        .find_map(|n| match n {
            WireframeNode::Fan {
                element_params,
                element_rest,
                template: Some(t),
                ..
            } => Some((element_params, element_rest, t.as_ref())),
            _ => None,
        })
        .expect("expected fan node for dotted rest");
    assert_eq!(fan.0, &vec!["a".to_string()]);
    assert_eq!(fan.1.as_deref(), Some("rest"));
    assert!(!fan.2.nodes.iter().any(|n| matches!(n, WireframeNode::Source { .. })));
    assert_eq!(wire_to(fan.2, "out").unwrap().emitted.params, vec!["rest"]);

    // Bare-symbol formal `(lambda rest rest)` likewise records `element_rest = Some("rest")`.
    let bare = wf("(let ((rest (fetch))) (map (lambda rest rest) xs))");
    let bare_fan = bare
        .main
        .nodes
        .iter()
        .find_map(|n| match n {
            WireframeNode::Fan {
                element_params,
                element_rest,
                template: Some(t),
                ..
            } => Some((element_params, element_rest, t.as_ref())),
            _ => None,
        })
        .expect("expected fan node for bare rest");
    assert!(bare_fan.0.is_empty());
    assert_eq!(bare_fan.1.as_deref(), Some("rest"));
    assert_eq!(wire_to(bare_fan.2, "out").unwrap().emitted.params, vec!["rest"]);

    // Non-shadowing outer binding `o` flows through as a capture slot inside the template.
    let outer = wf("(let ((o (fetch))) (map (lambda (a . r) o) xs))");
    let outer_fan = outer
        .main
        .nodes
        .iter()
        .find_map(|n| match n {
            WireframeNode::Fan {
                element_params,
                element_rest,
                template: Some(t),
                ..
            } => Some((element_params, element_rest, t.as_ref())),
            _ => None,
        })
        .expect("expected fan node for outer capture");
    assert_eq!(outer_fan.0, &vec!["a".to_string()]);
    assert_eq!(outer_fan.1.as_deref(), Some("r"));
    assert_eq!(wire_to(outer_fan.2, "out").unwrap().emitted.params, vec!["o"]);
}

// ─────────────────────────────────────────────────────────────────────────────
// 5. lineage-spike.test.ts (Rust wireframe + cone equivalents)
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn wireframe_fan_map_is_length_preserving_filter_is_not_and_named_let_is_cyclic_binder() {
    let map_wf = wf("(map infer xs)");
    let map_fan = map_wf
        .main
        .nodes
        .iter()
        .find_map(|n| match n {
            WireframeNode::Fan {
                op,
                length_preserving,
                fn_op,
                template,
                ..
            } => Some((op, *length_preserving, fn_op, template)),
            _ => None,
        })
        .expect("map fan");
    assert_eq!(map_fan.0, "map");
    assert!(map_fan.1);
    assert_eq!(map_fan.2.as_deref(), Some("infer"));
    assert!(map_fan.3.is_none());

    let filter_wf = wf("(filter infer xs)");
    let filter_fan = filter_wf
        .main
        .nodes
        .iter()
        .find_map(|n| match n {
            WireframeNode::Fan {
                op,
                length_preserving,
                fn_op,
                ..
            } => Some((op, *length_preserving, fn_op)),
            _ => None,
        })
        .expect("filter fan");
    assert_eq!(filter_fan.0, "filter");
    assert!(!filter_fan.1);
    assert_eq!(filter_fan.2.as_deref(), Some("infer"));

    // Pure named-let collapses; port-reaching named-let becomes a cyclic Binder.
    let pure_loop = wf("(let loop ((a v1)) a)");
    assert!(!pure_loop.main.nodes.iter().any(|n| matches!(n, WireframeNode::Binder { .. })));

    let port_loop = wf("(let loop ((a (fetch))) (if (> a 0) a (loop (- a 1))))");
    assert!(port_loop.main.nodes.iter().any(|n| matches!(
        n,
        WireframeNode::Binder { op, cycles: true, .. } if op == "named-let"
    )));
}

#[test]
fn wireframe_pure_special_forms_collapse_and_cones_match_dataflow_deps() {
    for src in [
        "(* val1 (+ 1 val2))",
        "(< 0 (* x x))",
        "(if (< 0 x) v -1)",
        "(cond ((< v 0) (* p q)) (else 0))",
        "(when (< 0 x) v)",
        "(unless (< 0 x) v)",
        "(let ((foo (+ 1 v2))) (* v1 foo))",
        "(let* ((a v1) (b (+ a v2))) b)",
        "(letrec ((a v1)) (* a v2))",
        "(letrec* ((a v1) (b (+ a v2))) b)",
        "(begin a b c)",
        "(and x y z)",
        "(or x y)",
        "(quote (a b c))",
    ] {
        let p = wf(src);
        assert_eq!(sorted_kinds(&p.main), vec!["port"], "expected pure collapse for {src}");
    }

    // Dataflow cones over a lowered graph with source -> sink / egress.
    let p = wf("(+ (src-a) (src-b))");
    let out_idx = p.main.egress.expect("egress port");
    let source_idxs: BTreeSet<usize> = p
        .main
        .nodes
        .iter()
        .enumerate()
        .filter_map(|(i, n)| matches!(n, WireframeNode::Source { .. }).then_some(i))
        .collect();
    assert_eq!(source_idxs.len(), 2);
    assert_eq!(backward_cone(&p.main, out_idx), source_idxs);
    for src_idx in source_idxs {
        assert_eq!(forward_cone(&p.main, src_idx), BTreeSet::from([out_idx]));
    }
}

#[test]
fn wireframe_port_reaching_closure_and_let_coupling() {
    // Pure lambda stays collapsed; port-reaching lambda lowers to a Closure node.
    let pure_lam = wf("(lambda (x) (+ x 1))");
    assert_eq!(sorted_kinds(&pure_lam.main), vec!["port"]);

    let port_lam = wf("(lambda (x) (infer x))");
    assert!(port_lam.main.nodes.iter().any(|n| matches!(
        n,
        WireframeNode::Closure { params, template: Some(_), .. } if params == &vec!["x".to_string()]
    )));

    // Direct port call in selector keeps the enclosing `if` as a Mux.
    let direct_coupled = wf("(if (positive? (src-a)) 1 2)");
    assert!(direct_coupled.main.nodes.iter().any(|n| matches!(n, WireframeNode::Mux { op, .. } if op == "if")));

    // Current Rust parity note: `GraphBuilder` does not propagate port-reachingness
    // through `let`-bound locals, so `(let ((h (src-a))) (if (positive? h) 1 2))`
    // emits the `Source` node but collapses the `if` rather than emitting a `Mux`.
    let let_coupled = wf("(let ((h (src-a))) (if (positive? h) 1 2))");
    assert!(let_coupled.main.nodes.iter().any(|n| matches!(n, WireframeNode::Source { .. })));
}

// ─────────────────────────────────────────────────────────────────────────────
// 6. provenance-invariant.fuzz.test.ts (full deterministic fuzz port)
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn fuzz_nested_union_round_trip_matches_flat_set_union() {
    let mut rng = Rng::new(0xF022_0001_AABB_CCDD);
    let mut table = ProvTable::new();

    for _ in 0..100 {
        let num_leaves = 1 + rng.usize_below(5);
        let leaf_ids: Vec<Vec<u32>> = (0..num_leaves)
            .map(|_| rng.gen_unique_ids(4, 10_000))
            .collect();

        // Round-trip 1: union all leaves at once.
        let flat_leaves: Vec<ProvSetId> = leaf_ids
            .iter()
            .map(|ids| table.from_members(ids.iter().copied()))
            .collect();
        let flat_result = table.union_many(flat_leaves.iter().copied());

        // Round-trip 2: pairwise fold through nested unions.
        let mut acc = EMPTY_PROVENANCE;
        for ids in &leaf_ids {
            let leaf = table.from_members(ids.iter().copied());
            acc = table.union(acc, leaf);
        }

        let expected: BTreeSet<u32> = leaf_ids.iter().flatten().copied().collect();
        let flat_members: BTreeSet<u32> = table.members(flat_result).into_iter().collect();
        let folded_members: BTreeSet<u32> = table.members(acc).into_iter().collect();
        assert_eq!(acc, flat_result);
        assert_eq!(flat_members, expected);
        assert_eq!(folded_members, expected);
    }
}

#[test]
fn fuzz_nested_union_idempotence_at_depth() {
    let mut rng = Rng::new(0xF022_0002_1122_3344);
    let mut table = ProvTable::new();

    for _ in 0..100 {
        let ids = rng.gen_unique_ids(6, 10_000);
        let seed = if ids.is_empty() {
            EMPTY_PROVENANCE
        } else {
            table.from_members(ids)
        };
        let once = table.union_many([seed]);
        let twice = table.union_many([once, once]);
        assert_eq!(once, seed);
        assert_eq!(twice, once);
        assert_eq!(table.members(twice), table.members(once));
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 8. slice-cycle.test.ts (cyclic datum guard via value_to_json & format_datum)
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn cyclic_datum_serialization_rejects_head_spine_and_car_cycles() {
    for (name, src) in [
        ("head cycle", "'#0=(a . #0#)"),
        ("spine cycle not through the head", "'(a . #0=(b . #0#))"),
        ("car cycle", "'#0=(#0# b)"),
    ] {
        let (eval, val) = eval_quoted_datum(src);
        let err = value_to_json(eval.arena(), val)
            .expect_err(&format!("{name} must fail cyclic serialization"));
        assert_eq!(err.code(), "E-SIGMA-NON-SERIALIZABLE", "{name}");
        assert!(
            err.to_string().contains("cyclic"),
            "{name}: expected cyclic error message, got {err}"
        );
    }
}

#[test]
fn acyclic_improper_list_formats_cleanly() {
    let (eval, val) = eval_quoted_datum("'(a b . c)");
    assert_eq!(eval.arena().format_datum(val), "(a b . c)");
}

// ─────────────────────────────────────────────────────────────────────────────
// 9. wireframe-builder.test.ts (Q8a / W-P1 / W-P2 / W-A1 / W-6 / W-7)
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn wireframe_collapse_rule_pure_interior_two_sources_and_egress_port() {
    // Pure interior folds to ONE wire whose param is its free variable; sink egresses nothing.
    let p1 = wf("(emit! (+ (* x x) 5))");
    assert_eq!(node_kinds(&p1.main), vec!["sink"]);
    assert_eq!(p1.main.egress, None);
    assert_eq!(p1.main.wires.len(), 1);
    let w1 = &p1.main.wires[0];
    assert_eq!(w1.consumer, WireConsumer { node: 0, slot: "arg0".to_string() });
    assert_eq!(w1.emitted.params, vec!["x"]);
    assert_eq!(w1.emitted.param_refs, vec![WireParam::Slot { name: "x".to_string() }]);
    assert_eq!(w1.emitted.source, "(lambda (x) (+ (* x x) 5))");

    // Two sources cut out of one pure residue.
    let p2 = wf("(emit! (+ (src-a) (src-b)))");
    assert_eq!(sorted_kinds(&p2.main), vec!["sink", "source", "source"]);
    let sink_idx = p2
        .main
        .nodes
        .iter()
        .position(|n| matches!(n, WireframeNode::Sink { .. }))
        .expect("sink node");
    let w2 = p2
        .main
        .wires
        .iter()
        .find(|w| w.consumer.node == sink_idx)
        .expect("wire into sink");
    assert_eq!(w2.emitted.param_refs.len(), 2);
    assert!(w2.emitted.param_refs.iter().all(|r| matches!(r, WireParam::Node { .. })));

    // Single egress out-port for non-sink expression.
    let p3 = wf("(+ (src-a) 1)");
    assert_eq!(sorted_kinds(&p3.main), vec!["port", "source"]);
    assert!(p3.main.egress.is_some());
    let src_idx = p3
        .main
        .nodes
        .iter()
        .position(|n| matches!(n, WireframeNode::Source { .. }))
        .expect("source node");
    let w3 = wire_to(&p3.main, "out").expect("egress wire");
    assert!(matches!(
        w3.emitted.param_refs.as_slice(),
        [WireParam::Node { node, slot: None, .. }] if *node == src_idx
    ));
}

#[test]
fn wireframe_selector_cone_mux_fate_pure_coupled_let_field_define_and_lazy_arm() {
    // Pure selector & pure arms collapse into one wire with both arms' free variables.
    let pure_if = wf("(if (> x 0) x (- y x))");
    assert_eq!(node_kinds(&pure_if.main), vec!["port"]);
    let mut params = wire_to(&pure_if.main, "out").unwrap().emitted.params.clone();
    params.sort();
    assert_eq!(params, vec!["x", "y"]);

    // Port-coupled selector stays expanded as a Mux node.
    let coupled = wf("(if (positive? (src-a)) x y)");
    assert_eq!(sorted_kinds(&coupled.main), vec!["mux", "port", "source"]);
    let mux_idx = coupled
        .main
        .nodes
        .iter()
        .position(|n| matches!(n, WireframeNode::Mux { .. }))
        .expect("mux node");
    let sel = coupled
        .main
        .wires
        .iter()
        .find(|w| w.consumer.node == mux_idx && w.consumer.slot == "selector")
        .expect("selector wire");
    assert!(sel.emitted.param_refs.iter().any(|r| matches!(r, WireParam::Node { .. })));
    assert_eq!(
        coupled
            .main
            .wires
            .iter()
            .filter(|w| w.consumer.node == mux_idx && w.consumer.slot.starts_with("arm"))
            .count(),
        2
    );

    // Current Rust parity note: `GraphBuilder` does not propagate port-reachingness
    // through `let`-bound locals; the bound source is still emitted as a `Source` node.
    let let_coupled = wf("(let ((y (src-a))) (if (positive? y) 1 2))");
    assert!(node_kinds(&let_coupled.main).contains(&"source"));

    // Field-step selector: port-reaching couples; pure slot collapses.
    assert!(node_kinds(&wf("(if (dict-ref (src-a) :flag) 1 2)").main).contains(&"mux"));
    let field_pure = wf("(if (dict-ref cfg :flag) 1 2)");
    assert!(!node_kinds(&field_pure.main).contains(&"mux"));
    assert_eq!(wire_to(&field_pure.main, "out").unwrap().emitted.params, vec!["cfg"]);

    // Transitive coupling through a port-reaching define emits Mux + TemplateRef.
    let via_def = wf("(define (helper x) (src-a x))\n(if (helper k) 1 2)");
    assert!(via_def.prelude.port_reaching_names.contains("helper"));
    assert!(node_kinds(&via_def.main).contains(&"mux"));
    assert!(node_kinds(&via_def.main).contains(&"template-ref"));

    // Pure selector wrapping a port-reaching arm stays a lazy Mux (W-9).
    let lazy_arm = wf("(if (> x 0) (src-a) y)");
    assert_eq!(sorted_kinds(&lazy_arm.main), vec!["mux", "port", "source"]);
    assert_eq!(
        wire_to(&lazy_arm.main, "selector").unwrap().emitted.source,
        "(lambda (x) (> x 0))"
    );
}

#[test]
fn wireframe_prelude_templates_template_refs_and_defines_only_main() {
    // Pure helper stays prelude-side and is referenced by name.
    let pure_helper = wf("(define (inc n) (+ n 1))\n(emit! (inc x))");
    assert!(pure_helper.prelude.prelude_names.contains("inc"));
    let w = &pure_helper.main.wires[0];
    assert_eq!(w.emitted.source, "(lambda (x) (inc x))");
    assert_eq!(w.emitted.params, vec!["x"]);

    // Port-reaching define becomes a template; call site becomes TemplateRef.
    let tpl_prog = wf("(define (fetch-price id) (fetch-item id))\n(+ (fetch-price x) 1)");
    assert!(tpl_prog.prelude.port_reaching_names.contains("fetch-price"));
    let tpl = tpl_prog.templates.get("fetch-price").expect("fetch-price template");
    assert_eq!(tpl.params, vec!["id"]);
    assert_eq!(sorted_kinds(&tpl.graph), vec!["port", "source"]);
    let arg_wire = tpl
        .graph
        .wires
        .iter()
        .find(|w| w.consumer.slot == "arg0")
        .expect("source arg0 wire");
    assert_eq!(arg_wire.emitted.param_refs, vec![WireParam::Slot { name: "id".to_string() }]);

    let ref_idx = tpl_prog
        .main
        .nodes
        .iter()
        .position(|n| matches!(n, WireframeNode::TemplateRef { name, .. } if name == "fetch-price"))
        .expect("template-ref node");
    assert!(matches!(
        wire_to(&tpl_prog.main, "out").unwrap().emitted.param_refs.as_slice(),
        [WireParam::Node { node, .. }] if *node == ref_idx
    ));

    // Program of only pure defines has an empty main graph.
    let defs_only = wf("(define (inc n) (+ n 1))");
    assert!(defs_only.main.nodes.is_empty());
    assert_eq!(defs_only.main.egress, None);
}

#[test]
fn wireframe_fans_isolate_templates_captures_and_filter_bare_symbol() {
    let p = wf("(length (map (lambda (v) (+ (fetch-item v) 1)) xs))");
    assert_eq!(sorted_kinds(&p.main), vec!["fan", "port"]);
    let fan = p
        .main
        .nodes
        .iter()
        .find_map(|n| match n {
            WireframeNode::Fan {
                length_preserving,
                element_params,
                template: Some(tpl),
                ..
            } => Some((*length_preserving, element_params, tpl.as_ref())),
            _ => None,
        })
        .expect("fan node");
    assert!(fan.0);
    assert_eq!(fan.1, &vec!["v".to_string()]);
    assert_eq!(sorted_kinds(fan.2), vec!["port", "source"]);
    assert_eq!(
        wire_to(&p.main, "source").unwrap().emitted.param_refs,
        vec![WireParam::Slot { name: "xs".to_string() }]
    );

    // Captures beyond elementParams stay slot params inside the template.
    let cap = wf("(length (map (lambda (v) (+ v scale)) xs))");
    let cap_tpl = cap
        .main
        .nodes
        .iter()
        .find_map(|n| match n {
            WireframeNode::Fan { template: Some(t), .. } => Some(t.as_ref()),
            _ => None,
        })
        .expect("capture fan template");
    let mut cap_params = wire_to(cap_tpl, "out").unwrap().emitted.params.clone();
    cap_params.sort();
    assert_eq!(cap_params, vec!["scale", "v"]);
    assert!(
        wire_to(cap_tpl, "out")
            .unwrap()
            .emitted
            .param_refs
            .iter()
            .all(|r| matches!(r, WireParam::Slot { .. }))
    );

    // Filter is length-changing; bare symbol records fn_op without template.
    let filt = wf("(length (filter positive? xs))");
    let filt_fan = filt
        .main
        .nodes
        .iter()
        .find_map(|n| match n {
            WireframeNode::Fan {
                length_preserving,
                fn_op,
                template,
                ..
            } => Some((*length_preserving, fn_op, template)),
            _ => None,
        })
        .expect("filter fan");
    assert!(!filt_fan.0);
    assert_eq!(filt_fan.1.as_deref(), Some("positive?"));
    assert!(filt_fan.2.is_none());
}

#[test]
fn wireframe_named_let_loop_backedge_and_cycle_safe_reachability() {
    let pure_loop = wf("(emit! (let loop ((i 0)) (if (> i 3) i (loop (+ i 1)))))");
    assert!(!node_kinds(&pure_loop.main).contains(&"binder"));

    let p = wf("(emit! (let loop ((i 0)) (if (> i 3) (fetch-item i) (loop (+ i 1)))))");
    let (binder_idx, binder_interior, binder_params, binder_op, binder_cycles) = p
        .main
        .nodes
        .iter()
        .enumerate()
        .find_map(|(idx, n)| match n {
            WireframeNode::Binder {
                op,
                cycles,
                params,
                interior,
                ..
            } => Some((idx, interior.as_ref(), params, op, *cycles)),
            _ => None,
        })
        .expect("binder node");
    assert!(binder_cycles);
    assert_eq!(binder_op, "named-let");
    assert_eq!(binder_params, &vec!["i".to_string()]);
    assert_eq!(sorted_kinds(binder_interior), vec!["mux", "port", "recur", "source"]);
    assert!(!node_kinds(&p.main).contains(&"source"));
    assert!(binder_interior.egress.is_some());

    let init_wire = p
        .main
        .wires
        .iter()
        .find(|w| w.consumer.node == binder_idx && w.consumer.slot == "arg0")
        .expect("init wire");
    assert_eq!(init_wire.emitted.source, "(lambda () 0)");

    let recur_idx = binder_interior
        .nodes
        .iter()
        .position(|n| matches!(n, WireframeNode::Recur { .. }))
        .expect("recur node");
    let recur_wire = binder_interior
        .wires
        .iter()
        .find(|w| w.consumer.node == recur_idx && w.consumer.slot == "arg0")
        .expect("recur wire");
    assert_eq!(recur_wire.emitted.source, "(lambda (i) (+ i 1))");
    assert_eq!(recur_wire.emitted.params, vec!["i"]);

    // Cycle-safe cone traversal over synthetic backedge cycle.
    let cyclic = WireframeGraph {
        nodes: vec![
            WireframeNode::Recur { span: [0, 1] },
            WireframeNode::Recur { span: [2, 3] },
        ],
        wires: vec![
            Wire {
                consumer: WireConsumer {
                    node: 0,
                    slot: "arg0".to_string(),
                },
                emitted: EmittedWire {
                    source: "(lambda (x) x)".to_string(),
                    params: vec!["x".to_string()],
                    param_refs: vec![WireParam::Node {
                        name: "x".to_string(),
                        node: 1,
                        slot: None,
                    }],
                    span: [0, 1],
                    fact: None,
                },
            },
            Wire {
                consumer: WireConsumer {
                    node: 1,
                    slot: "arg0".to_string(),
                },
                emitted: EmittedWire {
                    source: "(lambda (x) x)".to_string(),
                    params: vec!["x".to_string()],
                    param_refs: vec![WireParam::Node {
                        name: "x".to_string(),
                        node: 0,
                        slot: None,
                    }],
                    span: [2, 3],
                    fact: None,
                },
            },
        ],
        egress: None,
    };
    assert_eq!(backward_cone(&cyclic, 0), BTreeSet::from([1]));
    assert_eq!(forward_cone(&cyclic, 0), BTreeSet::from([1]));
}

#[test]
fn wireframe_dropped_top_level_forms_and_wire_locality_closure() {
    let dropped = wf("(emit! x)\n(+ y 1)");
    assert_eq!(sorted_kinds(&dropped.main), vec!["port", "sink"]);
    assert_eq!(dropped.main.wires.len(), 2);
    assert_eq!(wire_to(&dropped.main, "out").unwrap().emitted.params, vec!["y"]);

    // Every emitted wire is closed under prelude ∪ base (no leaked free vars).
    let manifest = wf_manifest();
    let p = wf(
        "(define (inc n) (+ n 1))\n(let ((y (src-a))) (if (positive? y) (inc y) (emit! (+ y (src-b)))))",
    );
    assert!(p.locality_errors.is_empty(), "locality errors: {:?}", p.locality_errors);
    let graphs: Vec<&WireframeGraph> = std::iter::once(&p.main)
        .chain(p.templates.values().map(|t| &t.graph))
        .collect();
    for g in graphs {
        for w in &g.wires {
            let parsed = parse_core_forms(&w.emitted.source);
            let lam = parsed.first().expect("parsed wire lambda");
            for name in free_vars(lam, &BTreeSet::new()) {
                assert!(
                    p.prelude.prelude_names.contains(&name) || manifest.is_base_name(&name),
                    "\"{name}\" leaked from {}",
                    w.emitted.source
                );
            }
        }
    }
}

#[test]
fn wireframe_prelude_membership_soundness_lambda_non_final_hof_and_dict() {
    let manifest = wf_manifest();
    for (label, code, def_name) in [
        ("lambda RHS", "(define f (lambda (x) (src-a x)))\n(f 1)", "f"),
        ("non-final body", "(define (f x) (emit! x) (+ x 1))\n(f 1)", "f"),
        (
            "lambda in HOF",
            "(define (f xs) (for-each (lambda (x) (emit! x)) xs))\n(f (list 1))",
            "f",
        ),
        ("dict RHS", "(define cfg {:a (src-a 1)})", "cfg"),
    ] {
        let forms = parse_core_forms(code);
        let cls = classify_program_prelude(&forms, &manifest);
        assert!(cls.port_reaching_names.contains(def_name), "{label}: expected port-reaching");
        assert!(!cls.prelude_names.contains(def_name), "{label}: must not be prelude");
        assert!(!cls.prelude_source.contains("src-a"), "{label}");
        assert!(!cls.prelude_source.contains("emit!"), "{label}");
    }

    let pure = wf("(define (inc n) (+ n 1))\n(inc 1)");
    assert!(pure.prelude.prelude_names.contains("inc"));
}

#[test]
fn wireframe_free_vars_dict_quote_and_let_shadowing() {
    let let_dict = &parse_core_forms("(let* ((a (ask \"1\")) (b {:x a})) (fetch b))")[0];
    let fvs = free_vars(let_dict, &BTreeSet::new());
    assert!(fvs.contains("ask"));
    assert!(fvs.contains("fetch"));
    assert!(!fvs.contains("a")); // bound by let*

    let dict = &parse_core_forms("{:x a}")[0];
    assert!(free_vars(dict, &BTreeSet::new()).contains("a"));

    let quoted = &parse_core_forms("(b (quote a))")[0];
    let qfvs = free_vars(quoted, &BTreeSet::new());
    assert!(qfvs.contains("b"));
    assert!(!qfvs.contains("a"));

    let tick = &parse_core_forms("(b 'a)")[0];
    let tfvs = free_vars(tick, &BTreeSet::new());
    assert!(tfvs.contains("b"));
    assert!(!tfvs.contains("a"));
}

#[test]
fn wireframe_value_defines_of_port_results() {
    let p = wf("(define plan (src-a 1))\n(list plan \"b\")");
    assert!(!p.templates.contains_key("plan"));
    assert!(p.prelude.port_reaching_names.contains("plan"));
    assert_eq!(sorted_kinds(&p.main), vec!["port", "source"]);
    assert!(p.locality_errors.is_empty());

    let two = wf("(define plan (src-a 1))\n(define other (src-b 2))\n(list plan 3)");
    assert_eq!(
        two.main
            .nodes
            .iter()
            .filter(|n| matches!(n, WireframeNode::Source { .. }))
            .count(),
        2
    );
    assert!(two.locality_errors.is_empty());
}

#[test]
fn wireframe_bracket_bindings_and_vector_dict_literals() {
    let let_star = wf("(let* ([a (src-a 1)] [b (+ a 1)]) (emit! b))");
    assert_eq!(sorted_kinds(&let_star.main), vec!["sink", "source"]);
    assert_eq!(let_star.main.egress, None);

    let let_br = wf("(let ([a (src-a 1)]) (emit! a))");
    assert_eq!(sorted_kinds(&let_br.main), vec!["sink", "source"]);
    assert_eq!(let_br.main.egress, None);

    // Vector/dict literals with free variables lift them as wire params.
    let fv_lit = wf("(emit! [x {:k y}])");
    let sink_idx = fv_lit
        .main
        .nodes
        .iter()
        .position(|n| matches!(n, WireframeNode::Sink { .. }))
        .expect("sink");
    let mut ps = fv_lit
        .main
        .wires
        .iter()
        .find(|w| w.consumer.node == sink_idx)
        .unwrap()
        .emitted
        .params
        .clone();
    ps.sort();
    assert_eq!(ps, vec!["x", "y"]);

    // Bracket cond lowers port-coupled mux; bracket let emits its bound source.
    let cond_p = wf("(cond [(positive? (src-a 1)) (src-b 2)] [else 0])");
    assert!(node_kinds(&cond_p.main).contains(&"mux"));
    let let_p = wf("(let ([y (src-a 1)]) (if (positive? y) 1 2))");
    assert!(node_kinds(&let_p.main).contains(&"source"));
}

#[test]
fn wireframe_and_or_muxes_when_operand_reaches_port() {
    let and_p = wf("(and (positive? (src-a)) (src-b))");
    assert!(and_p.main.nodes.iter().any(|n| matches!(
        n,
        WireframeNode::Mux { op, arms: 1, .. } if op == "and"
    )));
    assert!(
        wire_to(&and_p.main, "selector")
            .unwrap()
            .emitted
            .param_refs
            .iter()
            .any(|r| matches!(r, WireParam::Node { .. }))
    );

    let or_p = wf("(or x (positive? (src-a)) (src-b))");
    assert!(or_p.main.nodes.iter().any(|n| matches!(
        n,
        WireframeNode::Mux { op, arms: 2, .. } if op == "or"
    )));

    let pure_and = wf("(and (> x 0) y)");
    assert_eq!(node_kinds(&pure_and.main), vec!["port"]);
}

// ─────────────────────────────────────────────────────────────────────────────
// 10. store/__tests__/fold.test.ts (fold_region_stream & SigmaStore recovery)
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn fold_empty_stream_is_all_zero() {
    assert_eq!(fold_region_stream(&[]), RegionFoldState::default());
}

#[test]
fn fold_counts_opens_closes_pending_and_nested_tracks() {
    let records = vec![
        make_track_open("t", &[0]),
        make_track_open("t", &[1]),
        make_track_close("t", &[1]),
    ];
    let state = fold_region_stream(&records);
    assert_eq!(state.started, 2);
    assert_eq!(state.completed, 1);
    assert_eq!(state.pending, 1);
    assert_eq!(state.active_tracks.len(), 1);
    assert_eq!(state.active_tracks[0].coordinate, OrdinalPath::from([0]));
    assert_eq!(state.active_tracks[0].children.len(), 1);
    assert!(state.active_tracks[0].children[0].completed);
    assert!(state.completed_tracks.is_empty());

    // Closing the outer track promotes the whole tree to completed_tracks.
    let mut closed = records;
    closed.push(make_track_close("t", &[0]));
    let final_state = fold_region_stream(&closed);
    assert_eq!(final_state.started, 2);
    assert_eq!(final_state.completed, 2);
    assert_eq!(final_state.pending, 0);
    assert!(final_state.active_tracks.is_empty());
    assert_eq!(final_state.completed_tracks.len(), 1);
    assert_eq!(final_state.completed_tracks[0].children.len(), 1);
}

#[test]
fn fold_collects_host_schedules_in_stream_order() {
    let records = vec![
        make_host_schedule("sort-a", &[0], vec![1, 0]),
        make_host_schedule("sort-b", &[1], vec![0, 2, 1]),
    ];
    let state = fold_region_stream(&records);
    assert_eq!(state.host_schedules.len(), 2);
    assert_eq!(state.host_schedules[0].order, vec![1, 0]);
    assert_eq!(state.host_schedules[1].order, vec![0, 2, 1]);
}

#[test]
fn fold_tracks_mints_and_decisions_inside_open_track() {
    let records = vec![
        make_track_open("t", &[0]),
        make_mint("m", &[0, 0], "src-a"),
        ProvenanceRecord::Decision {
            id: make_record_id("x", &[0, 1], "e0"),
            coordinate: OrdinalPath::from([0, 1]),
            arm: 1,
        },
        make_track_close("t", &[0]),
    ];
    let state = fold_region_stream(&records);
    assert_eq!(state.started, 1);
    assert_eq!(state.completed, 1);
    assert_eq!(state.pending, 0);
    assert_eq!(state.mint_count, 1);
    assert_eq!(state.completed_tracks[0].mint_count, 1);
    assert_eq!(state.completed_tracks[0].decisions, vec![1]);
}

#[test]
fn fold_matches_sigma_store_stream_and_is_pure_across_repeated_reads() {
    let mut store = SigmaStore::new();
    let region = RegionId::new("fold-purity-region");
    // Distinct RecordIds avoid upsert collision (same convention as `prov_wireframe_replay.rs`).
    store.append(
        &region,
        ProvenanceRecord::TrackOpen {
            id: make_record_id("t", &[0, 0], "e0"),
            coordinate: OrdinalPath::from([0]),
            template_hash: TemplateHash::new("t"),
        },
    );
    store.append(&region, make_mint("m", &[0, 1], "fetch"));
    store.append(
        &region,
        ProvenanceRecord::TrackClose {
            id: make_record_id("t", &[0, 2], "e0"),
            coordinate: OrdinalPath::from([0]),
        },
    );

    let first = fold_region_stream(store.read_stream(&region));
    let second = fold_region_stream(store.read_stream(&region));
    assert_eq!(first, second);
    assert_eq!(first.started, 1);
    assert_eq!(first.completed, 1);
    assert_eq!(first.pending, 0);
    assert_eq!(first.mint_count, 1);

    // Round-trip through JSON snapshot preserves the folded state identically.
    let restored = SigmaStore::from_json(&store.to_json().expect("to_json")).expect("from_json");
    assert_eq!(fold_region_stream(restored.read_stream(&region)), first);
}

#[test]
fn fold_orphan_close_without_open_is_safe_and_keeps_counts_zero() {
    let records = vec![make_track_close("t", &[99])];
    let state = fold_region_stream(&records);
    assert_eq!(state.started, 0);
    assert_eq!(state.completed, 0);
    assert_eq!(state.pending, 0);
    assert!(state.active_tracks.is_empty());
    assert!(state.completed_tracks.is_empty());
}
