//! Integration tests for Optimization Stream O3:
//! 1. Haxl-style Parallel Wave Scheduler (`compute_dataflow_waves`)
//! 2. Pure Call Deduplication Groups (`find_dedup_groups`)
//! 3. Incremental Recomputation Planner (`compute_incremental_recompute`)
//! 4. Static Field-Projection Hints (`extract_projection_hints`)

use arrival_provenance::{
    DataflowPlan, DedupGroup, IncrementalPlan, ProjectionHint, compute_dataflow_waves,
    compute_incremental_recompute, extract_projection_hints, find_dedup_groups,
};
use arrival_semantic_model::{
    CapabilityManifest, SchemeSemanticModel, SymbolContractManifest, WireframeGraph, WireframeNode,
    WireframeProgram,
};
use std::collections::{BTreeSet, HashSet};

fn o3_manifest() -> CapabilityManifest {
    let mut m = CapabilityManifest::default_arrival_core();
    for op in [
        "fetch-a",
        "fetch-b",
        "fetch-c",
        "fetch-user",
        "fetch-orders",
        "fetch-flag",
        "fetch-profile",
        "db-write",
        "inspect-opaque",
    ] {
        m.insert(SymbolContractManifest::source_fn(op, true));
    }
    for op in ["emit!", "audit!"] {
        m.insert(SymbolContractManifest::sink_fn(op, true));
    }
    m
}

fn build_wf(src: &str) -> WireframeProgram {
    let program = SchemeSemanticModel::new(src, o3_manifest()).wireframe_program();
    assert!(
        program.locality_errors.is_empty(),
        "unexpected locality errors for `{src}`: {:?}",
        program.locality_errors
    );
    program
}

fn find_nodes_by_op(graph: &WireframeGraph, target_op: &str) -> Vec<usize> {
    graph
        .nodes
        .iter()
        .enumerate()
        .filter_map(|(i, n)| match n {
            WireframeNode::Source { op, .. }
            | WireframeNode::Sink { op, .. }
            | WireframeNode::Opaque { op, .. }
            | WireframeNode::Fan { op, .. }
                if op == target_op =>
            {
                Some(i)
            }
            WireframeNode::TemplateRef { name, .. } if name == target_op => Some(i),
            _ => None,
        })
        .collect()
}

fn find_single(graph: &WireframeGraph, target_op: &str) -> usize {
    let found = find_nodes_by_op(graph, target_op);
    assert_eq!(
        found.len(),
        1,
        "expected exactly 1 node for `{target_op}`, found {:?} in {:?}",
        found,
        graph.nodes
    );
    found[0]
}

// ─────────────────────────────────────────────────────────────────────────────
// 1. Haxl-style Parallel Wave Scheduler (`compute_dataflow_waves`)
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn independent_let_dict_and_vector_ports_schedule_in_wave_zero() {
    let empty_eff = HashSet::new();

    // Independent `let` bindings -> Wave 0 parallel, dependent downstream call -> Wave 1.
    let prog = build_wf(
        r#"(let ((a (fetch-a))
                 (b (fetch-b)))
             (fetch-c (+ a b)))"#,
    );
    let a = find_single(&prog.main, "fetch-a");
    let b = find_single(&prog.main, "fetch-b");
    let c = find_single(&prog.main, "fetch-c");

    let plan = compute_dataflow_waves(&prog.main, &empty_eff);
    assert_eq!(plan.total_ports, 3);
    assert_eq!(plan.waves.len(), 2);
    assert_eq!(plan.max_parallelism, 2);

    assert_eq!(plan.node_to_wave.get(&a), Some(&0));
    assert_eq!(plan.node_to_wave.get(&b), Some(&0));
    assert_eq!(plan.node_to_wave.get(&c), Some(&1));

    let wave0_ids: BTreeSet<usize> = plan.waves[0].ports.iter().map(|p| p.node_id).collect();
    assert_eq!(wave0_ids, BTreeSet::from([a, b]));
    assert!(!plan.waves[0].has_effectful);

    assert_eq!(plan.waves[1].ports.len(), 1);
    assert_eq!(plan.waves[1].ports[0].node_id, c);
    assert_eq!(plan.waves[1].ports[0].deps, vec![a, b]);

    // Independent ports inside `{...}` dict literal -> all in Wave 0.
    let dict_prog = build_wf(r#"{:a (fetch-a) :b (fetch-b) :c (fetch-c)}"#);
    let dict_plan = compute_dataflow_waves(&dict_prog.main, &empty_eff);
    assert_eq!(dict_plan.waves.len(), 1);
    assert_eq!(dict_plan.waves[0].ports.len(), 3);
    assert_eq!(dict_plan.max_parallelism, 3);

    // Independent ports inside `[...]` vector literal -> all in Wave 0.
    let vec_prog = build_wf(r#"[(fetch-a) (fetch-b)]"#);
    let vec_plan = compute_dataflow_waves(&vec_prog.main, &empty_eff);
    assert_eq!(vec_plan.waves.len(), 1);
    assert_eq!(vec_plan.waves[0].ports.len(), 2);
}

#[test]
fn dependent_chain_through_field_projection_layers_across_waves() {
    let empty_eff = HashSet::new();
    let prog = build_wf(
        r#"(let* ((user (fetch-user "alice"))
                  (uid (dict-ref user :id))
                  (orders (fetch-orders uid)))
             (fetch-profile orders))"#,
    );
    let u = find_single(&prog.main, "fetch-user");
    let o = find_single(&prog.main, "fetch-orders");
    let p = find_single(&prog.main, "fetch-profile");

    let plan = compute_dataflow_waves(&prog.main, &empty_eff);
    assert_eq!(plan.waves.len(), 3);
    assert_eq!(plan.node_to_wave[&u], 0);
    assert_eq!(plan.node_to_wave[&o], 1);
    assert_eq!(plan.node_to_wave[&p], 2);
}

#[test]
fn selector_control_flow_gate_defers_arm_ports_until_after_selector() {
    let empty_eff = HashSet::new();
    let prog = build_wf(r#"(if (fetch-flag) (fetch-a) (fetch-b))"#);
    let flag = find_single(&prog.main, "fetch-flag");
    let a = find_single(&prog.main, "fetch-a");
    let b = find_single(&prog.main, "fetch-b");

    let plan = compute_dataflow_waves(&prog.main, &empty_eff);
    assert_eq!(plan.node_to_wave[&flag], 0);
    assert!(
        plan.node_to_wave[&a] > plan.node_to_wave[&flag],
        "then-arm port must wait for selector"
    );
    assert!(
        plan.node_to_wave[&b] > plan.node_to_wave[&flag],
        "else-arm port must wait for selector"
    );
}

#[test]
fn effectful_ordering_barriers_serialize_effects_while_keeping_pure_reads_parallel() {
    // Two independent pure reads + two effectful sinks:
    // Wave 0: fetch-a, fetch-b (parallel!)
    // Wave 1: emit! (first effect)
    // Wave 2: audit! (second effect, strictly after emit!)
    let prog = build_wf(
        r#"(let ((a (fetch-a))
                 (b (fetch-b)))
             (begin
               (emit! a)
               (audit! b)))"#,
    );
    let a = find_single(&prog.main, "fetch-a");
    let b = find_single(&prog.main, "fetch-b");
    let e1 = find_single(&prog.main, "emit!");
    let e2 = find_single(&prog.main, "audit!");

    let plan = compute_dataflow_waves(&prog.main, &HashSet::new());
    assert_eq!(plan.waves.len(), 3);
    assert_eq!(plan.node_to_wave[&a], 0);
    assert_eq!(plan.node_to_wave[&b], 0);
    assert_eq!(plan.node_to_wave[&e1], 1);
    assert_eq!(plan.node_to_wave[&e2], 2);
    assert!(!plan.waves[0].has_effectful);
    assert!(plan.waves[1].has_effectful);
    assert!(plan.waves[2].has_effectful);

    // Also verify custom `effectful_ops` set serializes `Source`-typed effectful ops.
    let eff_ops = HashSet::from(["db-write".to_string()]);
    let prog2 = build_wf(
        r#"(let ((a (fetch-a))
                 (b (fetch-b)))
             (begin
               (db-write a)
               (db-write b)))"#,
    );
    let pa = find_single(&prog2.main, "fetch-a");
    let pb = find_single(&prog2.main, "fetch-b");
    let writes = find_nodes_by_op(&prog2.main, "db-write");
    assert_eq!(writes.len(), 2);

    let plan2 = compute_dataflow_waves(&prog2.main, &eff_ops);
    assert_eq!(plan2.node_to_wave[&pa], 0);
    assert_eq!(plan2.node_to_wave[&pb], 0);
    assert!(
        plan2.node_to_wave[&writes[0]] < plan2.node_to_wave[&writes[1]],
        "two effectful db-write calls must preserve strict sequential order"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// 2. Pure Call Deduplication Groups (`find_dedup_groups`)
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn pure_duplicate_calls_coalesce_while_effectful_duplicates_do_not() {
    // `(fetch-user "alice")` appears in both branches of `if`, while `(fetch-user "bob")`
    // is distinct and must not join the "alice" group.
    let prog = build_wf(
        r#"(if (fetch-flag)
               (list (fetch-user "alice") (fetch-user "bob"))
               (fetch-user "alice"))"#,
    );
    let groups = find_dedup_groups(&prog.main, &HashSet::new());
    assert_eq!(groups.len(), 1);
    let g = &groups[0];
    assert_eq!(g.op, "fetch-user");
    assert_eq!(g.all_nodes.len(), 2);
    assert_eq!(g.canonical_node, g.all_nodes[0]);
    assert_eq!(g.duplicate_nodes, vec![g.all_nodes[1]]);
    assert_eq!(g.static_args, vec!["(lambda () \"alice\")"]);

    // Effectful duplicates (`emit!` sinks and `db-write` in `effectful_ops`) must NOT coalesce.
    let eff_prog = build_wf(
        r#"(begin
             (emit! "same")
             (emit! "same")
             (db-write "same")
             (db-write "same"))"#,
    );
    let eff_ops = HashSet::from(["db-write".to_string()]);
    let eff_groups = find_dedup_groups(&eff_prog.main, &eff_ops);
    assert!(
        eff_groups.is_empty(),
        "effectful duplicates must never be coalesced, got {:?}",
        eff_groups
    );
}

#[test]
fn pure_duplicates_sharing_same_upstream_cut_node_coalesce() {
    let prog = build_wf(
        r#"(let ((u (fetch-user "alice")))
             (list (fetch-orders u) (fetch-orders u)))"#,
    );
    let groups = find_dedup_groups(&prog.main, &HashSet::new());
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].op, "fetch-orders");
    assert_eq!(groups[0].all_nodes.len(), 2);
}

// ─────────────────────────────────────────────────────────────────────────────
// 3. Incremental Recomputation Planner (`compute_incremental_recompute`)
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn incremental_recompute_on_diamond_dag_isolates_changed_branch() {
    // Diamond DAG with 2 independent branches joining at OutPort:
    //   branch A: fetch-a -> fetch-orders (a_down) --\
    //                                                 +--> OutPort (join)
    //   branch B: fetch-b -> fetch-profile (b_down) -/
    let prog = build_wf(
        r#"(let* ((a (fetch-a))
                  (a-down (fetch-orders a))
                  (b (fetch-b))
                  (b-down (fetch-profile b)))
             (list a-down b-down))"#,
    );
    let a = find_single(&prog.main, "fetch-a");
    let a_down = find_single(&prog.main, "fetch-orders");
    let b = find_single(&prog.main, "fetch-b");
    let b_down = find_single(&prog.main, "fetch-profile");
    let join = prog.main.egress.expect("egress join node");

    // Changing branch A marks ONLY branch A (a, a_down) + join in `recompute_nodes`,
    // keeping branch B (b, b_down) in `reusable_nodes`.
    let plan = compute_incremental_recompute(&prog.main, &[a]);
    assert_eq!(plan.changed_nodes, BTreeSet::from([a]));
    assert_eq!(plan.recompute_nodes, BTreeSet::from([a, a_down, join]));
    assert_eq!(plan.reusable_nodes, BTreeSet::from([b, b_down]));
    assert!(plan.egress_affected);

    // Recompute order must respect topological dependencies: a before a_down before join.
    let pos = |id: usize| {
        plan.recompute_order
            .iter()
            .position(|&x| x == id)
            .expect("node in recompute_order")
    };
    assert!(pos(a) < pos(a_down));
    assert!(pos(a_down) < pos(join));

    // No changes -> everything reusable, egress unaffected.
    let clean = compute_incremental_recompute(&prog.main, &[]);
    assert!(clean.recompute_nodes.is_empty());
    assert_eq!(clean.reusable_nodes.len(), prog.main.nodes.len());
    assert!(!clean.egress_affected);
}

// ─────────────────────────────────────────────────────────────────────────────
// 4. Static Field-Projection Hints (`extract_projection_hints`)
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn projection_hints_extract_exact_fields_and_fall_back_to_full_for_opaque_consumers() {
    // Only `(dict-ref r :active)` and `(dict-ref r :tenant)` consume `r` -> `Fields(["active", "tenant"])`.
    let projected = build_wf(
        r#"(let ((r (fetch-user "alice")))
             (list (dict-ref r :active) (dict-ref r :tenant)))"#,
    );
    let r_node = find_single(&projected.main, "fetch-user");
    let hints = extract_projection_hints(&projected.main);
    assert_eq!(
        hints.get(&r_node),
        Some(&ProjectionHint::Fields(vec![
            "active".to_string(),
            "tenant".to_string(),
        ]))
    );

    // Passing `r` to an opaque consumer alongside `(dict-ref r :active)` -> `ProjectionHint::Full`.
    let escaped = build_wf(
        r#"(let ((r (fetch-user "alice")))
             (list (dict-ref r :active) (inspect-opaque r)))"#,
    );
    let r_escaped = find_single(&escaped.main, "fetch-user");
    let escaped_hints = extract_projection_hints(&escaped.main);
    assert_eq!(escaped_hints.get(&r_escaped), Some(&ProjectionHint::Full));

    // `dict-ref` with string key + duplicate keyword key deduplicates and sorts cleanly.
    let dict_ref_prog = build_wf(
        r#"(let ((r (fetch-user "alice")))
             (list (dict-ref r :role) (dict-ref r "email") (dict-ref r :role)))"#,
    );
    let r_dr = find_single(&dict_ref_prog.main, "fetch-user");
    let dr_hints = extract_projection_hints(&dict_ref_prog.main);
    assert_eq!(
        dr_hints.get(&r_dr),
        Some(&ProjectionHint::Fields(vec![
            "email".to_string(),
            "role".to_string(),
        ]))
    );
}

#[test]
fn dataflow_plan_types_round_trip_through_serde_json() {
    let prog = build_wf(
        r#"(let ((r (fetch-user "alice")))
             (list (dict-ref r :active) (dict-ref r :tenant) (fetch-user "alice")))"#,
    );
    let plan: DataflowPlan = compute_dataflow_waves(&prog.main, &HashSet::new());
    let dedup: Vec<DedupGroup> = find_dedup_groups(&prog.main, &HashSet::new());
    let inc: IncrementalPlan = compute_incremental_recompute(&prog.main, &[0]);
    let hints = extract_projection_hints(&prog.main);

    let plan_rt: DataflowPlan =
        serde_json::from_str(&serde_json::to_string(&plan).unwrap()).unwrap();
    let dedup_rt: Vec<DedupGroup> =
        serde_json::from_str(&serde_json::to_string(&dedup).unwrap()).unwrap();
    let inc_rt: IncrementalPlan =
        serde_json::from_str(&serde_json::to_string(&inc).unwrap()).unwrap();
    let hints_rt: std::collections::BTreeMap<usize, ProjectionHint> =
        serde_json::from_str(&serde_json::to_string(&hints).unwrap()).unwrap();

    assert_eq!(plan, plan_rt);
    assert_eq!(dedup, dedup_rt);
    assert_eq!(inc, inc_rt);
    assert_eq!(hints, hints_rt);
}
