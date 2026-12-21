//! Ported provenance algebra property tests, MDL collapse proofs, grounding verdict laws,
//! flow-graph/cone/slice analysis tests, and Griewank–Walther revolve laws.
//!
//! Sources (read-only TS suites):
//! - `packages/arrival/src/provenance/__tests__/provenance-algebra.property.test.ts` (all 11 properties)
//! - `packages/arrival-provenance/src/__tests__/mdl-collapse.test.ts` (all 14 tests)
//! - `packages/arrival-provenance/src/__tests__/verdict.test.ts` (pure verdict & disclaimer laws)
//! - `packages/arrival-provenance/src/__tests__/dx-r2-flowgraph-reflect.test.ts` (`wireframe_to_flow_graph`)
//! - `packages/arrival-provenance/src/__tests__/build-uneval.e2e.test.ts` (`build_slice`)

use arrival_core::{EMPTY_PROVENANCE, ProvSetId, ProvTable};
use arrival_provenance::{
    CandidateBox, CollapseDecision, EvidenceTier, FlowBoxType, FlowEdgeKind, FlowNodeKind,
    FlowNodeStatus, GroundingVerdict, MintRecord, OrdinalPath, ProvenanceRecord, RecordId,
    RegionEpoch, RegionId, SigmaStore, TRUTH_ORACLE_DISCLAIMER, TemplateHash, backward_cone,
    binomial_capacity, build_slice, collapse_mdl, forward_cone, grounding_verdict_from_sigma,
    grounding_verdict_per_leaf, revolve_plan, wireframe_to_flow_graph,
};
use arrival_semantic_model::{
    EmittedWire, Wire, WireConsumer, WireParam, WireframeGraph, WireframeNode, WireframeProgram,
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

/// Deterministic xorshift64 PRNG so property-based tests reproduce without external crates.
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

    /// Generates provenance IDs spanning both inline bitmask (`0..64`) and large (`>= 64`).
    fn gen_prov_set(&mut self, table: &mut ProvTable) -> ProvSetId {
        let len = self.usize_below(7);
        if len == 0 {
            return EMPTY_PROVENANCE;
        }
        let mut members = Vec::with_capacity(len);
        for _ in 0..len {
            let id = if self.usize_below(2) == 0 {
                self.usize_below(64) as u32
            } else {
                64 + self.usize_below(10_000) as u32
            };
            members.push(id);
        }
        table.from_members(members)
    }
}

fn cbox(
    id: &str,
    box_type: FlowBoxType,
    n: f64,
    local_bits: f64,
    boundary_ports: usize,
    distinct_shapes: usize,
    force: Option<CollapseDecision>,
    children: Vec<CandidateBox>,
) -> CandidateBox {
    CandidateBox {
        id: id.to_string(),
        box_type,
        n,
        local_bits,
        boundary_ports,
        distinct_shapes,
        force,
        children,
    }
}

fn gepa_forest(loop_n: f64, fanout_n: f64, fanout_shapes: usize) -> Vec<CandidateBox> {
    vec![cbox(
        "loop",
        FlowBoxType::Loop,
        loop_n,
        6.0,
        0,
        1,
        None,
        vec![cbox(
            "react",
            FlowBoxType::Unfold,
            fanout_n,
            4.0,
            0,
            fanout_shapes,
            None,
            vec![],
        )],
    )]
}

fn make_mint(
    tpl: &str,
    coord: Vec<i32>,
    op: &str,
    site_id: Option<u32>,
    payload: serde_json::Value,
    raised: bool,
    tier: EvidenceTier,
) -> ProvenanceRecord {
    let ordinal_path = OrdinalPath(coord);
    ProvenanceRecord::Mint(MintRecord {
        id: RecordId::new(
            TemplateHash::new(tpl),
            ordinal_path.clone(),
            RegionEpoch::new("ep-1"),
        ),
        coordinate: ordinal_path,
        op: op.to_string(),
        site_id,
        args_hash: format!("h-{tpl}"),
        payload,
        ext: None,
        raised,
        tier,
        stamp_ids: Vec::new(),
    })
}

// ─────────────────────────────────────────────────────────────────────────────
// provenance-algebra.property.test.ts (ProvTable algebraic laws & fast paths)
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn prov_algebra_commutative_under_permutations() {
    let mut rng = Rng::new(0xC0FF_EE11_2233_4455);
    let mut table = ProvTable::new();
    for _ in 0..200 {
        let arity = 2 + rng.usize_below(4);
        let args: Vec<ProvSetId> = (0..arity).map(|_| rng.gen_prov_set(&mut table)).collect();
        let original = table.union_many(args.iter().copied());
        let mut keyed: Vec<(u64, ProvSetId)> = args.into_iter().map(|id| (rng.next_u64(), id)).collect();
        keyed.sort_by_key(|(k, _)| *k);
        let permuted = table.union_many(keyed.into_iter().map(|(_, id)| id));
        assert_eq!(permuted, original);
        assert_eq!(table.members(permuted), table.members(original));
    }
}

#[test]
fn prov_algebra_associative() {
    let mut rng = Rng::new(0xA550_C1A7_1000_0001);
    let mut table = ProvTable::new();
    for _ in 0..200 {
        let a = rng.gen_prov_set(&mut table);
        let b = rng.gen_prov_set(&mut table);
        let c = rng.gen_prov_set(&mut table);
        let flat = table.union_many([a, b, c]);
        let ab = table.union(a, b);
        let left_assoc = table.union(ab, c);
        let bc = table.union(b, c);
        let right_assoc = table.union(a, bc);
        assert_eq!(left_assoc, flat);
        assert_eq!(right_assoc, flat);
    }
}

#[test]
fn prov_algebra_idempotent_monotonic_and_empty_identity() {
    let mut rng = Rng::new(0x1DE3_907E_0000_0002);
    let mut table = ProvTable::new();
    for _ in 0..200 {
        let a = rng.gen_prov_set(&mut table);
        let b = rng.gen_prov_set(&mut table);

        // Idempotence.
        assert_eq!(table.union_many([a, a, a]), a);
        // Empty identity (both directions).
        assert_eq!(table.union(a, EMPTY_PROVENANCE), a);
        assert_eq!(table.union(EMPTY_PROVENANCE, a), a);

        // Monotonicity (superset) + monotonic-size (|a ∪ b| <= |a| + |b|).
        let merged = table.union(a, b);
        for id in table.members(a) {
            assert!(table.contains(merged, id));
        }
        for id in table.members(b) {
            assert!(table.contains(merged, id));
        }
        assert!(table.len(merged) <= table.len(a) + table.len(b));
        assert!(table.len(merged) >= table.len(a));
        assert!(table.len(merged) >= table.len(b));
    }
}

#[test]
fn prov_algebra_canonical_fast_paths_empty_singleton_and_interned_dedup() {
    let mut rng = Rng::new(0xFA57_9A74_0000_0003);
    let mut table = ProvTable::new();

    // All-empty inputs return EMPTY_PROVENANCE without allocating.
    for count in 0..=5 {
        let before = table.set_count();
        let res = table.union_many((0..count).map(|_| EMPTY_PROVENANCE));
        assert_eq!(res, EMPTY_PROVENANCE);
        assert_eq!(table.set_count(), before);
    }

    // Identical non-empty sets return canonical handle without allocating.
    for _ in 0..100 {
        let set = rng.gen_prov_set(&mut table);
        if set == EMPTY_PROVENANCE {
            continue;
        }
        let copies = 1 + rng.usize_below(4);
        let before = table.set_count();
        assert_eq!(table.union_many((0..copies).map(|_| set)), set);
        assert_eq!(table.set_count(), before);

        // Value-equal reconstruction interns to the SAME canonical ProvSetId.
        let members = table.members(set);
        let mut reversed = members.clone();
        reversed.reverse();
        reversed.extend_from_slice(&members); // duplicate entries
        let reconstructed = table.from_members(reversed);
        assert_eq!(reconstructed, set);
    }
}

#[test]
fn prov_algebra_mint_singleton_and_union_contribution() {
    let mut rng = Rng::new(0x3177_0000_0000_0004);
    let mut table = ProvTable::new();
    for _ in 0..150 {
        let id = rng.usize_below(1_000_000) as u32;
        let other = rng.gen_prov_set(&mut table);
        let pt = table.mint(id);
        assert_eq!(table.len(pt), 1);
        assert!(table.contains(pt, id));
        assert_eq!(table.members(pt), vec![id]);
        let merged = table.union(pt, other);
        assert!(table.contains(merged, id));
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// mdl-collapse.test.ts (all 14 correctness, behavior & force override tests)
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn mdl_regression_shared_child_definition_paid_once_under_expanded_parent() {
    let forest = vec![cbox(
        "parent",
        FlowBoxType::Loop,
        4.0,
        1.0,
        0,
        256, // huge structural variance forces parent to expand
        None,
        vec![cbox("child", FlowBoxType::Unfold, 2.0, 200.0, 0, 1, None, vec![])],
    )];
    let res = collapse_mdl(&forest, 1.0);
    assert_eq!(res.decisions.get("parent"), Some(&CollapseDecision::Expanded));
    assert_eq!(res.decisions.get("child"), Some(&CollapseDecision::Collapsed));
    // Naive double-count would be >= 4 * 200 = 800; optimal pays the 200-bit body once.
    assert!(
        res.total_bits < 400.0,
        "expected shared child body paid once (< 400), got {}",
        res.total_bits
    );
}

#[test]
fn mdl_anchor_all_expanded_forest_costs_exactly_raw_bits() {
    let forest = vec![cbox(
        "a",
        FlowBoxType::Loop,
        1.0,
        30.0,
        0,
        1,
        None,
        vec![cbox("b", FlowBoxType::Unfold, 1.0, 20.0, 0, 1, None, vec![])],
    )];
    let res = collapse_mdl(&forest, 1.0);
    assert!(res.decisions.values().all(|d| *d == CollapseDecision::Expanded));
    assert!((res.total_bits - res.raw_bits).abs() < 1e-6);
}

#[test]
fn mdl_total_bits_never_exceeds_raw_bits_without_force() {
    for forest in [
        gepa_forest(50.0, 3.0, 1),
        gepa_forest(1.0, 1.0, 1),
        gepa_forest(50.0, 3.0, 256),
        vec![],
    ] {
        let res = collapse_mdl(&forest, 1.0);
        assert!(res.total_bits <= res.raw_bits + 1e-9);
    }
}

#[test]
fn mdl_threshold_single_box_matches_closed_form_inequality() {
    let ref_bits = 1.0; // scope_count == 1 -> log2(1) == 0 -> fallback 1
    let univ = |n: f64| if n <= 1.0 { 0.0 } else { n.log2() } + 2.865_f64.log2();
    for n in [1.0, 2.0, 3.0, 5.0, 10.0, 50.0] {
        for local_bits in [1.0, 2.0, 4.0, 8.0, 16.0, 64.0] {
            let ref_cost = ref_bits + univ(n); // lambda = 1, ports = 0
            let expected = if ref_cost < (n - 1.0) * local_bits {
                CollapseDecision::Collapsed
            } else {
                CollapseDecision::Expanded
            };
            let res = collapse_mdl(
                &[cbox("x", FlowBoxType::Unfold, n, local_bits, 0, 1, None, vec![])],
                1.0,
            );
            assert_eq!(
                res.decisions.get("x"),
                Some(&expected),
                "mismatch at n={n}, local_bits={local_bits}"
            );
        }
    }
}

#[test]
fn mdl_collapses_gepa_loop_and_fanout_and_stays_robust_across_lambda_sweep() {
    let res = collapse_mdl(&gepa_forest(50.0, 3.0, 1), 1.0);
    assert_eq!(res.decisions.get("loop"), Some(&CollapseDecision::Collapsed));
    assert_eq!(res.decisions.get("react"), Some(&CollapseDecision::Collapsed));

    for lambda in [0.25, 0.5, 1.0, 2.0, 4.0] {
        assert_eq!(
            collapse_mdl(&gepa_forest(50.0, 3.0, 1), lambda)
                .decisions
                .get("loop"),
            Some(&CollapseDecision::Collapsed)
        );
    }

    // Single-iteration loop stays expanded.
    assert_eq!(
        collapse_mdl(
            &[cbox("once", FlowBoxType::Loop, 1.0, 6.0, 0, 1, None, vec![])],
            1.0
        )
        .decisions
        .get("once"),
        Some(&CollapseDecision::Expanded)
    );
}

#[test]
fn mdl_structural_residual_many_distinct_shapes_keeps_box_expanded() {
    assert_eq!(
        collapse_mdl(&gepa_forest(50.0, 3.0, 1), 1.0)
            .decisions
            .get("react"),
        Some(&CollapseDecision::Collapsed)
    );
    assert_eq!(
        collapse_mdl(&gepa_forest(50.0, 3.0, 256), 1.0)
            .decisions
            .get("react"),
        Some(&CollapseDecision::Expanded)
    );
}

#[test]
fn mdl_lambda_zoom_knob_is_monotone_non_increasing() {
    let lambdas = [0.1, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0, 64.0];
    let counts: Vec<usize> = lambdas
        .iter()
        .map(|&lambda| {
            let forest: Vec<CandidateBox> = [3.0, 4.0, 5.0, 6.0]
                .into_iter()
                .enumerate()
                .map(|(i, n)| cbox(&format!("b{i}"), FlowBoxType::Unfold, n, 4.0, 0, 1, None, vec![]))
                .collect();
            collapse_mdl(&forest, lambda)
                .decisions
                .values()
                .filter(|d| **d == CollapseDecision::Collapsed)
                .count()
        })
        .collect();
    for w in counts.windows(2) {
        assert!(w[1] <= w[0], "expected non-increasing collapsed count, got {counts:?}");
    }
    assert!(counts[0] > *counts.last().unwrap());
}

#[test]
fn mdl_nesting_composes_determinism_and_order_independence() {
    let nested = vec![cbox(
        "outer",
        FlowBoxType::Loop,
        40.0,
        5.0,
        0,
        1,
        None,
        vec![cbox("inner", FlowBoxType::Unfold, 2.0, 2.0, 0, 64, None, vec![])],
    )];
    let res = collapse_mdl(&nested, 1.0);
    assert_eq!(res.decisions.get("inner"), Some(&CollapseDecision::Expanded));
    assert_eq!(res.decisions.get("outer"), Some(&CollapseDecision::Collapsed));

    // Order independence over root boxes.
    let fwd = vec![
        cbox("a", FlowBoxType::Loop, 10.0, 6.0, 1, 1, None, vec![]),
        cbox("b", FlowBoxType::Unfold, 4.0, 3.0, 0, 2, None, vec![]),
    ];
    let rev = vec![fwd[1].clone(), fwd[0].clone()];
    let r1 = collapse_mdl(&fwd, 1.0);
    let r2 = collapse_mdl(&rev, 1.0);
    assert!((r1.total_bits - r2.total_bits).abs() < 1e-9);
    assert_eq!(r1.decisions, r2.decisions);
}

#[test]
fn mdl_force_overrides_collapsed_and_expanded() {
    let plain = collapse_mdl(
        &[cbox("x", FlowBoxType::Leaf, 1.0, 6.0, 0, 1, None, vec![])],
        1.0,
    );
    assert_eq!(plain.decisions.get("x"), Some(&CollapseDecision::Expanded));

    let forced_collapsed = collapse_mdl(
        &[cbox(
            "x",
            FlowBoxType::Leaf,
            1.0,
            6.0,
            0,
            1,
            Some(CollapseDecision::Collapsed),
            vec![],
        )],
        1.0,
    );
    assert_eq!(
        forced_collapsed.decisions.get("x"),
        Some(&CollapseDecision::Collapsed)
    );

    let mut forest = gepa_forest(50.0, 3.0, 1);
    forest[0].force = Some(CollapseDecision::Expanded);
    assert_eq!(
        collapse_mdl(&forest, 1.0).decisions.get("loop"),
        Some(&CollapseDecision::Expanded)
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// verdict.test.ts (disclaimer verbatim, per-leaf vs union, degraded tiers)
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn verdict_disclaimer_is_verbatim_and_present_on_every_outcome() {
    let expected = "This seal is a lineage-completeness oracle, not a truth oracle: `signable` means every leaf traces to recorded reads — it will sign a provably-traced fabrication from a lying tool. It never means 'true'.";
    assert_eq!(TRUTH_ORACLE_DISCLAIMER, expected);

    let region = RegionId::new("reg-v");
    let mut sigma = SigmaStore::new();
    let mut table = ProvTable::new();
    sigma.append(
        &region,
        make_mint("t1", vec![0], "evidence-read", Some(1), json!("ok"), false, EvidenceTier::Full),
    );
    sigma.append(
        &region,
        make_mint("t2", vec![1], "summary-read", Some(2), json!("ok"), false, EvidenceTier::Summary),
    );
    let p_full = table.mint(1);
    let p_sum = table.mint(2);
    let val = json!("SRC:a");

    let g = grounding_verdict_from_sigma(&val, p_full, &table, &sigma, &region);
    let u = grounding_verdict_from_sigma(&val, EMPTY_PROVENANCE, &table, &sigma, &region);
    let d = grounding_verdict_from_sigma(&val, p_sum, &table, &sigma, &region);

    assert!(matches!(g, GroundingVerdict::Grounded { disclaimer, .. } if disclaimer == expected));
    assert!(matches!(u, GroundingVerdict::Ungrounded { disclaimer, .. } if disclaimer == expected));
    assert!(matches!(d, GroundingVerdict::Degraded { tier: EvidenceTier::Summary, disclaimer, .. } if disclaimer == expected));
}

#[test]
fn verdict_per_leaf_catches_partial_fabrication_inside_nested_json() {
    let region = RegionId::new("reg-nested");
    let mut sigma = SigmaStore::new();
    let mut table = ProvTable::new();
    sigma.append(
        &region,
        make_mint("t1", vec![0], "evidence-read", Some(10), json!("SRC:beacon"), false, EvidenceTier::Full),
    );
    let p_grounded = table.mint(10);

    // Array + nested object: one leaf grounded, one fabricated (missing entry), one empty provenance.
    let val = json!(["203.0.113.9", { "real": "SRC:beacon", "lie": "fake" }]);
    let mut leaf_prov = BTreeMap::new();
    leaf_prov.insert("$[1].real".to_string(), p_grounded);
    leaf_prov.insert("$[1].lie".to_string(), EMPTY_PROVENANCE);
    // $[0] omitted entirely from leaf_prov.

    match grounding_verdict_per_leaf(&val, &leaf_prov, &table, &sigma, &region) {
        GroundingVerdict::Ungrounded {
            ungrounded_paths,
            leaf_count,
            ..
        } => {
            assert_eq!(leaf_count, 3);
            assert_eq!(ungrounded_paths, vec!["$[0]", "$[1].lie"]);
        }
        other => panic!("expected Ungrounded, got {other:?}"),
    }

    // All three grounded via positional fallback (no explicit site_ids on mints).
    let mut pos_sigma = SigmaStore::new();
    pos_sigma.append(
        &region,
        make_mint("t1", vec![0], "evidence-read", None, json!("a"), false, EvidenceTier::Full),
    );
    let p0 = table.mint(0);
    let ok = grounding_verdict_from_sigma(&json!({"items": []}), p0, &table, &pos_sigma, &region);
    match ok {
        GroundingVerdict::Grounded {
            leaf_count,
            mint_ids,
            ops,
            ..
        } => {
            assert_eq!(leaf_count, 1); // empty array counts as one leaf
            assert_eq!(mint_ids, vec![0]);
            assert_eq!(ops, vec!["evidence-read"]);
        }
        other => panic!("expected Grounded with positional fallback, got {other:?}"),
    }
}

#[test]
fn verdict_degraded_worst_tier_wins_across_mixed_full_summary_stub() {
    let region = RegionId::new("reg-tier");
    let mut sigma = SigmaStore::new();
    let mut table = ProvTable::new();
    sigma.append(
        &region,
        make_mint("t1", vec![0], "full-op", Some(1), json!(1), false, EvidenceTier::Full),
    );
    sigma.append(
        &region,
        make_mint("t2", vec![1], "sum-op", Some(2), json!(2), false, EvidenceTier::Summary),
    );
    sigma.append(
        &region,
        make_mint("t3", vec![2], "stub-op", Some(3), json!(3), false, EvidenceTier::Stub),
    );
    let p_all = table.from_members([1, 2, 3]);
    match grounding_verdict_from_sigma(&json!(1), p_all, &table, &sigma, &region) {
        GroundingVerdict::Degraded { tier, reason, .. } => {
            assert_eq!(tier, EvidenceTier::Stub);
            assert!(reason.contains("stub-op"));
        }
        other => panic!("expected Degraded Stub, got {other:?}"),
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// wireframe_to_flow_graph + cones + build_slice + revolve_plan
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn flow_graph_fuses_raised_degraded_static_and_loopback_edges() {
    let sp = [0, 1];
    let wf = WireframeGraph {
        nodes: vec![
            WireframeNode::Source {
                op: "step-a".to_string(),
                span: sp,
                site_id: Some("10".to_string()),
            },
            WireframeNode::Source {
                op: "step-b".to_string(),
                span: sp,
                site_id: Some("11".to_string()),
            },
            WireframeNode::Sink {
                op: "publish".to_string(),
                span: sp,
                site_id: Some("12".to_string()),
            },
        ],
        wires: vec![
            Wire {
                consumer: WireConsumer {
                    node: 1,
                    slot: "in".to_string(),
                },
                emitted: EmittedWire {
                    source: "(lambda (n0) n0)".to_string(),
                    params: vec!["n0".to_string()],
                    param_refs: vec![WireParam::Node {
                        name: "n0".to_string(),
                        node: 0,
                        slot: None,
                    }],
                    span: sp,
                    fact: None,
                },
            },
            // Synthetic self-loop to verify Loopback classification and cycle-safe layering.
            Wire {
                consumer: WireConsumer {
                    node: 1,
                    slot: "acc".to_string(),
                },
                emitted: EmittedWire {
                    source: "(lambda (n1) n1)".to_string(),
                    params: vec!["n1".to_string()],
                    param_refs: vec![WireParam::Node {
                        name: "n1".to_string(),
                        node: 1,
                        slot: None,
                    }],
                    span: sp,
                    fact: None,
                },
            },
        ],
        egress: Some(2),
    };

    let region = RegionId::new("reg-fg");
    let mut sigma = SigmaStore::new();
    sigma.append(
        &region,
        make_mint("t", vec![0], "step-a", Some(10), json!("a"), false, EvidenceTier::Full),
    );
    sigma.append(
        &region,
        make_mint("t", vec![1], "step-b", Some(11), json!("err"), true, EvidenceTier::Full),
    );

    let fg = wireframe_to_flow_graph(
        &WireframeProgram {
            main: wf.clone(),
            ..Default::default()
        },
        &sigma,
    );
    assert_eq!(fg.nodes[0].kind, FlowNodeKind::Leaf);
    assert_eq!(fg.nodes[0].status, FlowNodeStatus::Executed);
    assert_eq!(fg.nodes[0].layer, Some(0));
    assert_eq!(fg.nodes[1].status, FlowNodeStatus::Raised);
    assert_eq!(fg.nodes[1].layer, Some(1));
    assert_eq!(fg.nodes[2].status, FlowNodeStatus::Static);
    assert_eq!(fg.nodes[2].layer, Some(0));
    assert!(fg.edges.iter().any(|e| e.kind == FlowEdgeKind::Forward && e.from == "main:0" && e.to == "main:1"));
    assert!(fg.edges.iter().any(|e| e.kind == FlowEdgeKind::Loopback && e.from == "main:1" && e.to == "main:1"));

    // Cones terminate cleanly on self-loop and exclude the start node itself.
    assert_eq!(backward_cone(&wf, 1).into_iter().collect::<Vec<_>>(), vec![0]);
    assert!(forward_cone(&wf, 1).is_empty());
}

#[test]
fn build_slice_handles_explicit_output_expr_recursion_and_unicode_spans() {
    let src = r#"
        (define greeting "héllo 🌍")
        (define (fact n) (if (= n 0) 1 (* n (fact (- n 1)))))
        (define (unused x) (+ x 999))
        (define (format-fact n) (string-append greeting (number->string (fact n))))
    "#;
    let slice = build_slice(src, Some("(format-fact 5)")).expect("build slice");
    let expected: BTreeSet<String> = ["greeting", "fact", "format-fact"]
        .into_iter()
        .map(str::to_string)
        .collect();
    assert_eq!(slice.kept_defines, expected);
    assert!(slice.source.contains("héllo 🌍"));
    assert!(slice.source.contains("(format-fact 5)"));
    assert!(!slice.source.contains("unused"));
}

#[test]
fn revolve_plan_laws_monotonicity_ordering_and_saturation() {
    // Edge cases.
    assert_eq!(revolve_plan(0, 0).max_recompute_steps, 0);
    assert_eq!(revolve_plan(1, 3).indices, Vec::<usize>::new());
    assert_eq!(revolve_plan(2, 1).indices, vec![0]);
    assert_eq!(revolve_plan(2, 1).max_recompute_steps, 0);

    // Monotonic non-increasing recompute bound as checkpoint budget grows.
    let n = 64usize;
    let mut prev = usize::MAX;
    for c in 0..=n {
        let sched = revolve_plan(n, c);
        assert!(sched.max_recompute_steps <= sched.naive_recompute_steps);
        assert!(
            sched.max_recompute_steps <= prev,
            "recompute bound rose at c={c}: {} > {prev}",
            sched.max_recompute_steps
        );
        assert!(sched.indices.windows(2).all(|w| w[0] < w[1]));
        assert!(sched.indices.iter().all(|&i| i < n - 1));
        prev = sched.max_recompute_steps;
    }
    assert_eq!(prev, 0);

    // Binomial capacity saturates instead of panicking on huge inputs.
    assert_eq!(binomial_capacity(1000, 1000), u128::MAX);
}
