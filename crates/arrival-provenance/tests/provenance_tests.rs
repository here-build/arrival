use arrival_core::{EncodedExtension, ExtTag, ProvTable};
use arrival_provenance::{
    CandidateBox, CollapseDecision, EffectLog, EvidenceTier, FlowBoxType, FlowNodeStatus,
    GroundingVerdict, OrdinalPath, PARALLEL_BRANCH_MARKER, PathSegment, ProvenanceRecord,
    MintRecord, ReadTracker, RecordId, RegionEpoch, RegionId, ResourcePath, SigmaStore,
    TRUTH_ORACLE_DISCLAIMER, TemplateHash, any_path_overlap, backward_cone, binomial_capacity,
    build_slice, check_read_write_guard, collapse_mdl, compare_ordinal_paths,
    coordinate_precedes, coordinates_are_concurrent, fold_region_stream, forward_cone,
    grounding_verdict_from_sigma, grounding_verdict_per_leaf, paths_overlap, revolve_plan,
    serialize_resource_path, strip_branch_track_segments, wireframe_to_flow_graph,
};
use arrival_semantic_model::{
    EmittedWire, Wire, WireConsumer, WireParam, WireframeGraph, WireframeNode, WireframeProgram,
};
use arrival_syntax::Span;
use serde_json::json;
use std::cmp::Ordering;
use std::collections::BTreeMap;

fn sample_span() -> Span {
    [0, 1]
}

fn make_mint(
    tpl: &str,
    coord: Vec<i32>,
    op: &str,
    site_id: Option<u32>,
    args_hash: &str,
    payload: serde_json::Value,
    ext: Option<EncodedExtension>,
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
        args_hash: args_hash.to_string(),
        payload,
        ext,
        raised: false,
        tier,
        stamp_ids: Vec::new(),
    })
}

#[test]
fn ordinal_path_ordering_and_branch_stripping() {
    let a = OrdinalPath(vec![0, 1]);
    let b = OrdinalPath(vec![0, 1, 2]);
    let c = OrdinalPath(vec![0, 2]);
    assert_eq!(compare_ordinal_paths(&a, &b), Ordering::Less);
    assert_eq!(compare_ordinal_paths(&b, &c), Ordering::Less);
    assert_eq!(a.canonical_key(), "[0,1]");

    let branch_0 = OrdinalPath(vec![0, 3, PARALLEL_BRANCH_MARKER, 0, 1]);
    let branch_1 = OrdinalPath(vec![0, 3, PARALLEL_BRANCH_MARKER, 1, 0]);
    assert!(coordinates_are_concurrent(&branch_0, &branch_1));
    assert!(!coordinate_precedes(&branch_0, &branch_1));
    assert!(!coordinate_precedes(&branch_1, &branch_0));
    assert_eq!(strip_branch_track_segments(&branch_0), OrdinalPath(vec![0, 1]));
    assert_eq!(strip_branch_track_segments(&branch_1), OrdinalPath(vec![0, 0]));
    assert!(coordinate_precedes(&a, &c));
}

#[test]
fn sigma_store_coordinate_vs_args_hash_divergence_and_hibernation_round_trip() {
    let region = RegionId::new("reg-main");
    let mut store = SigmaStore::new();

    let jev_ext = EncodedExtension {
        type_name: "jev/boolean@1".to_string(),
        tag: ExtTag(7),
        payload: json!({
            "schema": "jev/boolean@1",
            "confidence": 0.94,
            "alternatives": [
                { "value": true, "p": 0.94 },
                { "value": false, "p": 0.06 }
            ]
        }),
    };

    store.append_at(
        &region,
        make_mint(
            "tpl-judge",
            vec![0, 0],
            "judge",
            Some(10),
            "hash-args-1",
            json!(true),
            Some(jev_ext.clone()),
            EvidenceTier::Full,
        ),
        1_000,
    );
    store.append_at(
        &region,
        make_mint(
            "tpl-fetch",
            vec![0, 1],
            "fetch-item",
            Some(11),
            "hash-args-2",
            json!({ "title": "Widget" }),
            None,
            EvidenceTier::Full,
        ),
        2_000,
    );

    // Policy 1: deterministic coordinate lookup succeeds with matching argsHash.
    let hit = store
        .lookup_by_coordinate(&region, "judge", &OrdinalPath(vec![0, 0]), Some("hash-args-1"))
        .expect("matching argsHash should succeed")
        .expect("mint should exist");
    assert_eq!(hit.payload, json!(true));
    assert_eq!(hit.ext.as_ref(), Some(&jev_ext));

    // Policy 1: mismatched argsHash returns ReplayDivergenceError.
    let err = store
        .lookup_by_coordinate(&region, "judge", &OrdinalPath(vec![0, 0]), Some("hash-WRONG"))
        .expect_err("mismatched argsHash must fail");
    assert_eq!(err.op, "judge");
    assert_eq!(err.expected_args_hash, "hash-WRONG");
    assert_eq!(err.actual_args_hash, "hash-args-1");
    assert!(err.to_string().contains("replay divergence"));

    // Policy 1: coordinate lookup ignores TTL (timeless deterministic history).
    assert!(
        store
            .lookup_by_coordinate(&region, "judge", &OrdinalPath(vec![0, 0]), None)
            .unwrap()
            .is_some()
    );

    // Policy 2: content/argsHash lookup honors TTL when provided.
    assert!(store.lookup_by_args_hash("hash-args-1", Some(1_500), Some(1_000)).is_some());
    assert!(store.lookup_by_args_hash("hash-args-1", Some(2_500), Some(1_000)).is_none());
    assert!(store.lookup_by_args_hash("hash-args-1", None, None).is_some());

    // Durable Object hibernation JSON round-trip preserves `MintRecord.ext` and TTL timestamps.
    let wire_json = store.to_json().expect("serialize sigma store");
    let restored = SigmaStore::from_json(&wire_json).expect("deserialize sigma store");

    let restored_mint = restored
        .lookup_by_coordinate(&region, "judge", &OrdinalPath(vec![0, 0]), Some("hash-args-1"))
        .expect("coordinate lookup after restore")
        .expect("restored mint present");
    assert_eq!(restored_mint.ext, Some(jev_ext));
    assert!(restored.lookup_by_args_hash("hash-args-1", Some(1_500), Some(1_000)).is_some());
    assert!(restored.lookup_by_args_hash("hash-args-1", Some(2_500), Some(1_000)).is_none());
}

#[test]
fn fold_region_stream_reconstructs_nested_active_and_completed_tracks() {
    let ep = RegionEpoch::new("ep-1");
    let records = vec![
        ProvenanceRecord::TrackOpen {
            id: RecordId::new("tpl-root", [0], ep.clone()),
            coordinate: OrdinalPath(vec![0]),
            template_hash: TemplateHash::new("tpl-root"),
        },
        ProvenanceRecord::TrackOpen {
            id: RecordId::new("tpl-child", [0, 0], ep.clone()),
            coordinate: OrdinalPath(vec![0, 0]),
            template_hash: TemplateHash::new("tpl-child"),
        },
        make_mint("tpl-child", vec![0, 0, 0], "fetch", Some(1), "h1", json!(42), None, EvidenceTier::Full),
        ProvenanceRecord::Decision {
            id: RecordId::new("tpl-child", [0, 0, 1], ep.clone()),
            coordinate: OrdinalPath(vec![0, 0, 1]),
            arm: 1,
        },
        ProvenanceRecord::TrackClose {
            id: RecordId::new("tpl-child", [0, 0], ep.clone()),
            coordinate: OrdinalPath(vec![0, 0]),
        },
        ProvenanceRecord::HostSchedule {
            id: RecordId::new("tpl-root", [0, 1], ep.clone()),
            coordinate: OrdinalPath(vec![0, 1]),
            order: vec![2, 0, 1],
        },
    ];

    let state = fold_region_stream(&records);
    assert_eq!(state.started, 2);
    assert_eq!(state.completed, 1);
    assert_eq!(state.pending, 1);
    assert_eq!(state.mint_count, 1);
    assert_eq!(state.host_schedules.len(), 1);
    assert_eq!(state.host_schedules[0].order, vec![2, 0, 1]);
    assert_eq!(state.active_tracks.len(), 1);
    assert_eq!(state.active_tracks[0].children.len(), 1);
    assert!(state.active_tracks[0].children[0].completed);
    assert_eq!(state.active_tracks[0].children[0].mint_count, 1);
    assert_eq!(state.active_tracks[0].children[0].decisions, vec![1]);
}

#[test]
fn revolve_plan_matches_exact_griewank_walther_bounds() {
    // Binomial capacity sanity (including values that overflow f64 intermediates if naive).
    assert_eq!(binomial_capacity(0, 5), 1);
    assert_eq!(binomial_capacity(3, 2), 10);
    assert_eq!(binomial_capacity(22, 37), 8_964_377_427_999_630);

    // c = 0 -> naive quadratic cost n*(n-1)/2, no checkpoints.
    let s0 = revolve_plan(10, 0);
    assert!(s0.indices.is_empty());
    assert_eq!(s0.naive_recompute_steps, 45);
    assert_eq!(s0.max_recompute_steps, 45);

    // c >= n - 1 -> zero recomputes, checkpoints at 0..n-2.
    let s_full = revolve_plan(6, 5);
    assert_eq!(s_full.indices, vec![0, 1, 2, 3, 4]);
    assert_eq!(s_full.max_recompute_steps, 0);
    assert_eq!(s_full.naive_recompute_steps, 15);

    // O(n log n) regime when c = ceil(log2 n): much smaller than naive n*(n-1)/2.
    let n = 1024usize;
    let c = 10usize;
    let s_log = revolve_plan(n, c);
    assert_eq!(s_log.indices.len(), c);
    assert!(s_log.indices.windows(2).all(|w| w[0] < w[1]));
    assert!(s_log.indices.iter().all(|&i| i < n - 1));
    assert_eq!(s_log.naive_recompute_steps, n * (n - 1) / 2);
    // Exact Griewank-Walther check for (1024, 10):
    // β(10, 4) = C(14, 10) = 1001 < 1024 <= β(10, 5) = C(15, 10) = 3003
    // r = 5, max = 5 * 1024 - β(11, 4) = 5120 - C(15, 4) = 5120 - 1365 = 3755
    assert_eq!(s_log.max_recompute_steps, 3755);
    assert!(s_log.max_recompute_steps < s_log.naive_recompute_steps / 100);
}

#[test]
fn resource_path_wildcard_algebra_and_read_write_guard() {
    let empty = ResourcePath::new(vec![]);
    let db_projects = ResourcePath::from_literals(["db", "projects"]);
    let db_proj_42 = ResourcePath::from_literals(["db", "projects", "42"]);
    let db_proj_any = ResourcePath::new(vec![
        PathSegment::Literal("db".into()),
        PathSegment::Literal("projects".into()),
        PathSegment::Wildcard,
    ]);
    let db_users_42 = ResourcePath::from_literals(["db", "users", "42"]);

    assert!(!paths_overlap(&empty, &db_projects));
    assert!(paths_overlap(&db_projects, &db_proj_42));
    assert!(paths_overlap(&db_proj_42, &db_projects));
    assert!(paths_overlap(&db_proj_any, &db_proj_42));
    assert!(!paths_overlap(&db_proj_any, &db_users_42));
    assert!(any_path_overlap(&[db_users_42.clone(), db_proj_any.clone()], &[db_proj_42.clone()]));
    assert_eq!(serialize_resource_path(&empty), "[]");
    assert_eq!(serialize_resource_path(&db_proj_any), r#""db"/"projects"/*"#);

    // EffectLog deterministic burst drain (coordinate order, skips fired, poison rule).
    let mut log = EffectLog::new();
    let mut reads = ReadTracker::new();

    // Motivating read BEFORE enqueue (clock = 1, effect enqueued at clock = 1).
    reads.record(db_proj_42.clone(), Some(OrdinalPath(vec![0, 0])));
    log.enqueue(
        "write-project",
        json!({ "id": "42" }),
        false,
        reads.clock(),
        vec![db_proj_any.clone()],
        Some(OrdinalPath(vec![0, 1])),
    );
    log.enqueue(
        "already-fired",
        json!({}),
        true,
        reads.clock(),
        vec![db_proj_any.clone()],
        Some(OrdinalPath(vec![0, 2])),
    );
    log.enqueue(
        "write-earlier-coord",
        json!({ "id": "1" }),
        false,
        reads.clock(),
        vec![db_users_42.clone()],
        Some(OrdinalPath(vec![0, 0, 5])),
    );

    // Clean so far: read precedes effect.
    assert!(check_read_write_guard(log.entries(), reads.log()).is_ok());

    // Deterministic drain visits [0,0,5] before [0,1] and skips fired.
    let mut drained = Vec::new();
    let count = log
        .drain(|e| {
            drained.push(e.verb_name.clone());
            Ok(())
        })
        .expect("drain succeeds");
    assert_eq!(count, 2);
    assert_eq!(drained, vec!["write-earlier-coord", "write-project"]);

    // Subsequent overlapping read triggers ReadYourDeferredWriteError.
    reads.record(db_proj_42.clone(), Some(OrdinalPath(vec![0, 3])));
    let guard_err = check_read_write_guard(log.entries(), reads.log())
        .expect_err("read after overlapping deferred write must fail");
    assert_eq!(guard_err.verb_name, "write-project");
    assert_eq!(guard_err.read_clock, 2);

    // Concurrent P18 sibling read also rejected.
    let mut conc_log = EffectLog::new();
    conc_log.enqueue(
        "branch-write",
        json!({}),
        false,
        0,
        vec![db_proj_42.clone()],
        Some(OrdinalPath(vec![0, 1, PARALLEL_BRANCH_MARKER, 0, 0])),
    );
    let mut conc_reads = ReadTracker::new();
    conc_reads.record(
        db_proj_42,
        Some(OrdinalPath(vec![0, 1, PARALLEL_BRANCH_MARKER, 1, 0])),
    );
    assert!(check_read_write_guard(conc_log.entries(), conc_reads.log()).is_err());
}

#[test]
fn grounding_verdict_grounded_ungrounded_and_degraded_stub() {
    let region = RegionId::new("reg-verdict");
    let mut sigma = SigmaStore::new();
    let mut prov_table = ProvTable::new();

    sigma.append(
        &region,
        make_mint("t1", vec![0], "evidence-read", Some(1), "a1", json!("ok"), None, EvidenceTier::Full),
    );
    sigma.append(
        &region,
        make_mint("t2", vec![1], "evicted-read", Some(2), "a2", json!(null), None, EvidenceTier::Stub),
    );

    let p_full = prov_table.mint(1);
    let p_stub = prov_table.mint(2);
    let p_empty = arrival_core::EMPTY_PROVENANCE;
    let p_missing = prov_table.mint(999);

    let val = json!({ "status": "ok", "count": 3 });

    // Grounded case.
    match grounding_verdict_from_sigma(&val, p_full, &prov_table, &sigma, &region) {
        GroundingVerdict::Grounded {
            leaf_count,
            mint_ids,
            ops,
            disclaimer,
        } => {
            assert_eq!(leaf_count, 2);
            assert_eq!(mint_ids, vec![1]);
            assert_eq!(ops, vec!["evidence-read"]);
            assert_eq!(disclaimer, TRUTH_ORACLE_DISCLAIMER);
        }
        other => panic!("expected Grounded, got {other:?}"),
    }

    // Ungrounded literal (empty provenance).
    match grounding_verdict_from_sigma(&val, p_empty, &prov_table, &sigma, &region) {
        GroundingVerdict::Ungrounded {
            ungrounded_paths,
            leaf_count,
            ..
        } => {
            assert_eq!(leaf_count, 2);
            assert_eq!(ungrounded_paths.len(), 2);
        }
        other => panic!("expected Ungrounded, got {other:?}"),
    }

    // Ungrounded partial fabrication via per-leaf provenance map.
    let mut leaf_prov = BTreeMap::new();
    leaf_prov.insert("$.status".to_string(), p_full);
    leaf_prov.insert("$.count".to_string(), p_missing);
    match grounding_verdict_per_leaf(&val, &leaf_prov, &prov_table, &sigma, &region) {
        GroundingVerdict::Ungrounded { ungrounded_paths, .. } => {
            assert_eq!(ungrounded_paths, vec!["$.count"]);
        }
        other => panic!("expected Ungrounded partial leaf, got {other:?}"),
    }

    // Degraded stub-tier mint.
    match grounding_verdict_from_sigma(&val, p_stub, &prov_table, &sigma, &region) {
        GroundingVerdict::Degraded { tier, reason, .. } => {
            assert_eq!(tier, EvidenceTier::Stub);
            assert!(reason.contains("evicted-read"));
        }
        other => panic!("expected Degraded, got {other:?}"),
    }
}

#[test]
fn wireframe_to_flow_graph_cones_mdl_collapse_and_build_slice() {
    let sp = sample_span();
    let wf = WireframeGraph {
        nodes: vec![
            WireframeNode::Source {
                op: "fetch-item".to_string(),
                span: sp,
                site_id: Some("10".to_string()),
            },
            WireframeNode::Source {
                op: "score-item".to_string(),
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
                    slot: "item".to_string(),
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
            Wire {
                consumer: WireConsumer {
                    node: 2,
                    slot: "score".to_string(),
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

    // Causal cones over WireframeGraph.
    assert_eq!(backward_cone(&wf, 2).into_iter().collect::<Vec<_>>(), vec![0, 1]);
    assert_eq!(forward_cone(&wf, 0).into_iter().collect::<Vec<_>>(), vec![1, 2]);
    assert!(backward_cone(&wf, 0).is_empty());
    assert!(forward_cone(&wf, 2).is_empty());

    let mut sigma = SigmaStore::new();
    let region = RegionId::new("reg-flow");
    sigma.append(
        &region,
        make_mint("t", vec![0], "fetch-item", Some(10), "h0", json!({}), None, EvidenceTier::Full),
    );
    sigma.append(
        &region,
        make_mint("t", vec![1], "fetch-item", Some(10), "h1", json!({}), None, EvidenceTier::Full),
    );
    sigma.append(
        &region,
        make_mint("t", vec![2], "score-item", Some(11), "h2", json!(9), None, EvidenceTier::Summary),
    );

    let program = WireframeProgram {
        main: wf,
        ..Default::default()
    };
    let fg = wireframe_to_flow_graph(&program, &sigma);
    assert_eq!(fg.nodes.len(), 3);
    assert_eq!(fg.edges.len(), 2);
    assert_eq!(fg.nodes[0].mint_count, 2);
    assert_eq!(fg.nodes[0].status, FlowNodeStatus::Executed);
    assert_eq!(fg.nodes[0].layer, Some(0));
    assert_eq!(fg.nodes[1].mint_count, 1);
    assert_eq!(fg.nodes[1].status, FlowNodeStatus::Degraded);
    assert_eq!(fg.nodes[1].layer, Some(1));
    assert_eq!(fg.nodes[2].mint_count, 0);
    assert_eq!(fg.nodes[2].status, FlowNodeStatus::Static);
    assert_eq!(fg.nodes[2].layer, Some(2));
    assert!(fg.total_bits <= fg.raw_bits);

    // Direct MDL collapse check: large repetition collapses at low lambda, expands at high lambda.
    let forest = vec![CandidateBox {
        id: "loop@1:1".to_string(),
        box_type: FlowBoxType::Loop,
        n: 20.0,
        local_bits: 12.0,
        boundary_ports: 1,
        distinct_shapes: 1,
        force: None,
        children: vec![],
    }];
    let collapsed = collapse_mdl(&forest, 0.5);
    assert_eq!(collapsed.decisions.get("loop@1:1"), Some(&CollapseDecision::Collapsed));
    assert!(collapsed.total_bits <= collapsed.raw_bits);
    let expanded = collapse_mdl(&forest, 1000.0);
    assert_eq!(expanded.decisions.get("loop@1:1"), Some(&CollapseDecision::Expanded));

    // `uneval` reverse-chain slicer keeps only transitive defines needed for output.
    let src = r#"
        (define (helper x) (+ x 1))
        (define (unused y) (* y 99))
        (define (pipeline z) (helper (* z 2)))
        (define dead-val 123)
        (pipeline 5)
    "#;
    let slice = build_slice(src, None).expect("build slice");
    assert!(slice.kept_defines.contains("pipeline"));
    assert!(slice.kept_defines.contains("helper"));
    assert!(!slice.kept_defines.contains("unused"));
    assert!(!slice.kept_defines.contains("dead-val"));
    assert!(slice.source.contains("(define (helper x) (+ x 1))"));
    assert!(slice.source.contains("(define (pipeline z) (helper (* z 2)))"));
    assert!(slice.source.contains("(pipeline 5)"));
    assert!(!slice.source.contains("unused"));
}
