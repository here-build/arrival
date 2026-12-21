//! Ported wireframe, fact-wire, soundness, region-events, aggregation, opaque-quarantine,
//! offload snapshot, and `γ` mux/replay laws.
//!
//! Sources (read-only TS suites):
//! - `packages/arrival/src/provenance/__tests__/wireframe-hash.test.ts`
//! - `packages/arrival/src/provenance/__tests__/wireframe-fact-wires.test.ts`
//! - `packages/arrival/src/provenance/__tests__/wireframe-soundness.test.ts`
//! - `packages/arrival/src/provenance/__tests__/region-events.test.ts`
//! - `packages/arrival/src/provenance/__tests__/mux-arm.law.test.ts`
//! - `packages/arrival/src/provenance/__tests__/opaque-quarantine.law.test.ts`
//! - `packages/arrival/src/provenance/__tests__/aggregation.law.test.ts`
//! - `packages/arrival/src/provenance/__tests__/offload.law.test.ts`
//! - `packages/arrival/src/provenance/__tests__/replay.law.test.ts`

use arrival_core::{
    AExact, EncodedExtension, ExtTag, ExtensionRegistry, SessionSlab, WireScratchArena,
    expand_program, read_program,
};
use arrival_eval::{
    CapabilityNode, Evaluator, HostCapabilitySpec, HostFnSpec, Vocabulary, core_capability,
};
use arrival_provenance::{
    EvidenceTier, GammaError, MintRecord, OrdinalPath, PARALLEL_BRANCH_MARKER, PlaybackSession,
    ProvenanceRecord, RecordId, RegionEpoch, RegionId, ResumeOutcome, SigmaStore, TemplateHash,
    backward_cone, fold_region_stream, forward_cone, hash_host_args, hermetic_apply_wire,
    hermetic_apply_wire_json, replay_with_playback, resume_exec, value_to_json,
};
use arrival_semantic_model::{
    CapabilityManifest, EmittedWire, FactVerb, SchemeSemanticModel, SymbolContractManifest,
    Wire, WireConsumer, WireParam, WireframeGraph, WireframeNode, hash_value,
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

fn wf_manifest() -> CapabilityManifest {
    let mut m = CapabilityManifest::default_arrival_core();
    for op in ["src-a", "src-b", "src-c", "src-d", "fetch-item", "fetch-list", "mcp/tool"] {
        m.insert(SymbolContractManifest::source_fn(op, true));
    }
    for op in ["emit!", "meta-reactivity/added"] {
        m.insert(SymbolContractManifest::sink_fn(op, true));
    }
    m
}

fn build_replay_vocab(exts: Arc<ExtensionRegistry>) -> (SessionSlab, Vocabulary) {
    let mut slab = SessionSlab::new();
    let core = CapabilityNode::rust(core_capability());
    let ports = CapabilityNode::host(
        HostCapabilitySpec::define("replay-law-ports")
            .host_fn(HostFnSpec::new(
                1,
                "src-a",
                0,
                Some(1),
                false,
                SymbolContractManifest::source_fn("src-a", true),
            ))
            .host_fn(HostFnSpec::new(
                2,
                "src-b",
                0,
                Some(1),
                false,
                SymbolContractManifest::source_fn("src-b", true),
            ))
            .host_fn(HostFnSpec::new(
                3,
                "src-c",
                0,
                Some(1),
                false,
                SymbolContractManifest::source_fn("src-c", true),
            ))
            .host_fn(HostFnSpec::new(
                4,
                "src-d",
                0,
                Some(1),
                false,
                SymbolContractManifest::source_fn("src-d", true),
            ))
            .build(),
    );
    let vocab = Vocabulary::assemble(&[core, ports], slab.arena_mut(), exts)
        .expect("assemble replay law vocabulary");
    (slab, vocab)
}

fn start_eval(vocab: &Vocabulary, slab: &SessionSlab, src: &str) -> Evaluator {
    let (mut eval, scope) = Evaluator::from_vocabulary(vocab, slab.arena().clone(), false);
    let raw = read_program(src, eval.arena_mut()).expect("read program");
    let expanded = expand_program(&raw, eval.arena_mut()).expect("expand program");
    eval.start_turn(&scope, &expanded.forms);
    eval
}

fn strip_spans(graph: &WireframeGraph) -> serde_json::Value {
    let mut v = serde_json::to_value(graph).expect("serialize wireframe graph");
    fn scrub(val: &mut serde_json::Value) {
        match val {
            serde_json::Value::Object(map) => {
                map.remove("span");
                for child in map.values_mut() {
                    scrub(child);
                }
            }
            serde_json::Value::Array(items) => {
                for child in items {
                    scrub(child);
                }
            }
            _ => {}
        }
    }
    scrub(&mut v);
    v
}

fn hash_graph_stripped(graph: &WireframeGraph) -> u64 {
    hash_value(&strip_spans(graph))
}

fn count_opaque_nodes(graph: &WireframeGraph) -> usize {
    graph
        .nodes
        .iter()
        .map(|n| match n {
            WireframeNode::Opaque { .. } => 1,
            WireframeNode::Fan {
                template: Some(t), ..
            }
            | WireframeNode::Closure {
                template: Some(t), ..
            } => count_opaque_nodes(t),
            WireframeNode::Binder { interior, .. } => count_opaque_nodes(interior),
            _ => 0,
        })
        .sum()
}

// ─────────────────────────────────────────────────────────────────────────────
// wireframe-hash.test.ts
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn wireframe_hash_deterministic_dedups_identical_fans_and_is_not_alpha_invariant() {
    let code = "(+ (src-a) (emit! (src-b)))";
    let p1 = SchemeSemanticModel::new(code, wf_manifest()).wireframe_program();
    let p2 = SchemeSemanticModel::new(code, wf_manifest()).wireframe_program();
    assert!(!p1.main.nodes.is_empty());
    assert_eq!(hash_graph_stripped(&p1.main), hash_graph_stripped(&p2.main));

    // Structurally different graphs hash differently.
    let pa = SchemeSemanticModel::new("(emit! (src-a))", wf_manifest()).wireframe_program();
    let pb = SchemeSemanticModel::new("(emit! (src-b))", wf_manifest()).wireframe_program();
    assert_ne!(hash_graph_stripped(&pa.main), hash_graph_stripped(&pb.main));

    // Two identical `map` fan bodies at different sites share one stripped template hash
    // while keeping distinct site spans.
    let two_fans = SchemeSemanticModel::new(
        "(list (map (lambda (v) (src-a v)) xs) (map (lambda (v) (src-a v)) ys))",
        wf_manifest(),
    )
    .wireframe_program();
    let fans: Vec<_> = two_fans
        .main
        .nodes
        .iter()
        .filter_map(|n| match n {
            WireframeNode::Fan {
                span,
                template: Some(tpl),
                ..
            } => Some((*span, tpl.as_ref())),
            _ => None,
        })
        .collect();
    assert_eq!(fans.len(), 2);
    assert_eq!(hash_graph_stripped(fans[0].1), hash_graph_stripped(fans[1].1));
    assert_ne!(fans[0].0, fans[1].0);

    // Conservative non-α-invariance: `v` vs `w` hash differently.
    let alpha_a = SchemeSemanticModel::new("(map (lambda (v) (src-a v)) xs)", wf_manifest())
        .wireframe_program();
    let alpha_b = SchemeSemanticModel::new("(map (lambda (w) (src-a w)) xs)", wf_manifest())
        .wireframe_program();
    let tpl_a = alpha_a.main.nodes.iter().find_map(|n| match n {
        WireframeNode::Fan { template: Some(t), .. } => Some(t.as_ref()),
        _ => None,
    }).expect("fan template a");
    let tpl_b = alpha_b.main.nodes.iter().find_map(|n| match n {
        WireframeNode::Fan { template: Some(t), .. } => Some(t.as_ref()),
        _ => None,
    }).expect("fan template b");
    assert_ne!(hash_graph_stripped(tpl_a), hash_graph_stripped(tpl_b));
}

#[test]
fn wireframe_root_ordinals_follow_program_order_and_separate_identical_calls() {
    let wf = SchemeSemanticModel::new("(list (src-a) (src-a))", wf_manifest()).wireframe_program();
    let source_idxs: Vec<usize> = wf
        .main
        .nodes
        .iter()
        .enumerate()
        .filter_map(|(i, n)| matches!(n, WireframeNode::Source { .. }).then_some(i))
        .collect();
    assert_eq!(source_idxs.len(), 2);
    assert!(source_idxs[0] < source_idxs[1]);
    let p0 = OrdinalPath::from([source_idxs[0] as i32]);
    let p1 = OrdinalPath::from([source_idxs[1] as i32]);
    assert_ne!(p0, p1);
}

// ─────────────────────────────────────────────────────────────────────────────
// wireframe-fact-wires.test.ts
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn fact_wires_tag_length_over_plain_slot() {
    let wf = SchemeSemanticModel::new("(length xs)", wf_manifest()).wireframe_program();
    let out_wire = wf
        .main
        .wires
        .iter()
        .find(|w| w.consumer.slot == "out")
        .expect("expected out wire for (length xs)");
    assert_eq!(
        out_wire.emitted.fact.as_ref().map(|f| f.verb),
        Some(FactVerb::Length)
    );
}

#[test]
fn fact_wires_tag_length_vector_length_string_length_and_append() {
    for src in [
        "(length (map (lambda (v) (+ (fetch-item v) 1)) xs))",
        "(vector-length (map f xs))",
        "(string-length (map f xs))",
        "(length (append xs ys))",
    ] {
        let wf = SchemeSemanticModel::new(src, wf_manifest()).wireframe_program();
        let out_wire = wf
            .main
            .wires
            .iter()
            .find(|w| w.consumer.slot == "out")
            .unwrap_or_else(|| panic!("expected out wire for {src}"));
        assert_eq!(
            out_wire.emitted.fact.as_ref().map(|f| f.verb),
            Some(FactVerb::Length),
            "expected FactVerb::Length on {src}, got wire {out_wire:?}"
        );
    }
}

#[test]
fn fact_wires_do_not_tag_compound_expr_shadowed_length_or_port_reaching_length() {
    // Wire computes more than just the fact.
    let wf_plus =
        SchemeSemanticModel::new("(+ 1 (length xs))", wf_manifest()).wireframe_program();
    assert!(
        wf_plus
            .main
            .wires
            .iter()
            .all(|w| w.emitted.fact.is_none())
    );

    // Let-shadowed `length`.
    let wf_let = SchemeSemanticModel::new(
        "(let ((length (lambda (z) 42))) (length xs))",
        wf_manifest(),
    )
    .wireframe_program();
    assert!(wf_let.main.wires.iter().all(|w| w.emitted.fact.is_none()));

    // Port-reaching define named `length` cuts to TemplateRef instead of tagging.
    let wf_def = SchemeSemanticModel::new(
        "(define (length x) (fetch-item x))\n(length xs)",
        wf_manifest(),
    )
    .wireframe_program();
    assert!(wf_def.prelude.port_reaching_names.contains("length"));
    assert!(
        wf_def
            .main
            .nodes
            .iter()
            .any(|n| matches!(n, WireframeNode::TemplateRef { name, .. } if name == "length"))
    );
    assert!(wf_def.main.wires.iter().all(|w| w.emitted.fact.is_none()));
}

#[test]
fn fact_wires_do_not_tag_lambda_parameter_shadowed_length() {
    let wf = SchemeSemanticModel::new(
        "(map (lambda (length) (length xs)) container)",
        wf_manifest(),
    )
    .wireframe_program();
    let tpl = wf
        .main
        .nodes
        .iter()
        .find_map(|n| match n {
            WireframeNode::Fan { template: Some(t), .. } => Some(t.as_ref()),
            _ => None,
        })
        .expect("expected fan template");
    let out_wire = tpl
        .wires
        .iter()
        .find(|w| w.consumer.slot == "out")
        .expect("expected out wire in fan template");
    assert_eq!(out_wire.emitted.fact, None);
}

#[test]
fn cones_terminate_cleanly_on_synthetic_index_cycle() {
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
                    fact: Some(arrival_semantic_model::WireFact::length()),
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
    assert_eq!(backward_cone(&cyclic, 0).into_iter().collect::<Vec<_>>(), vec![1]);
    assert_eq!(forward_cone(&cyclic, 0).into_iter().collect::<Vec<_>>(), vec![1]);
}

// ─────────────────────────────────────────────────────────────────────────────
// wireframe-soundness.test.ts + opaque-quarantine.law.test.ts
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn wireframe_soundness_value_defines_brackets_do_and_recursive_mux() {
    for src in [
        "(define plan (src-a 1))\n(list plan \"b\")",
        "(define inbox (:threads (mcp/tool \"gmail\" \"search\" :query \"in:inbox\")))\n(meta-reactivity/added :identity :id inbox)\ninbox",
        "(let* ([a (src-a 1)] [b (+ a 1)]) (list a b))",
        "[1 (src-a 2)]",
        "{:a (src-a 2) :b 3}",
        "(do ((i 0 (+ i 1)) (acc (list) (cons (src-a i) acc))) ((= i 2) (cons i acc)))",
    ] {
        let wf = SchemeSemanticModel::new(src, wf_manifest()).wireframe_program();
        assert!(
            wf.locality_errors.is_empty(),
            "locality errors for {src}: {:?}",
            wf.locality_errors
        );
    }

    // Recursive port-reaching define keeps its `if` as a Mux node and references itself via TemplateRef.
    let rec = SchemeSemanticModel::new(
        "(define (walk n) (if (= n 0) (src-a 0) (walk (- n 1))))\n(walk 3)",
        wf_manifest(),
    )
    .wireframe_program();
    let walk_tpl = rec.templates.get("walk").expect("walk template");
    assert!(
        walk_tpl
            .graph
            .nodes
            .iter()
            .any(|n| matches!(n, WireframeNode::Mux { op, .. } if op == "if"))
    );
    assert!(
        walk_tpl
            .graph
            .nodes
            .iter()
            .any(|n| matches!(n, WireframeNode::TemplateRef { name, .. } if name == "walk"))
    );

    // Pure conditional define belongs to prelude, not templates.
    let pure = SchemeSemanticModel::new(
        "(define (g n) (if (= n 0) (+ n 1) 1))\n(g 1)",
        wf_manifest(),
    )
    .wireframe_program();
    assert!(!pure.templates.contains_key("g"));
    assert!(pure.prelude.prelude_names.contains("g"));
}

#[test]
fn opaque_quarantine_corpus_count_is_zero() {
    let corpus = [
        "(+ 1 2)",
        "(src-a 1)",
        "(ext-call a b)",
        "(if (ext-call a) (+ 1 2) (ext-call b c))",
        "(let loop ((a v1)) a)",
    ];
    let total: usize = corpus
        .iter()
        .map(|src| {
            let wf = SchemeSemanticModel::new(src, wf_manifest()).wireframe_program();
            count_opaque_nodes(&wf.main)
        })
        .sum();
    assert_eq!(total, 0);
}

// ─────────────────────────────────────────────────────────────────────────────
// region-events.test.ts + aggregation.law.test.ts + offload.law.test.ts
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn region_events_track_open_close_distinct_ids_and_host_schedule_fold() {
    let ep = RegionEpoch::new("e0");
    let region = RegionId::new("region-events");
    let mut store = SigmaStore::new();

    // Two track pairs produce four distinct RecordIds (no upsert collision).
    let recs = vec![
        ProvenanceRecord::TrackOpen {
            id: RecordId::new("th-track", [0, 0], ep.clone()),
            coordinate: OrdinalPath::from([0, 0]),
            template_hash: TemplateHash::new("th-track"),
        },
        ProvenanceRecord::TrackClose {
            id: RecordId::new("th-track", [0, 1], ep.clone()),
            coordinate: OrdinalPath::from([0, 0]),
        },
        ProvenanceRecord::TrackOpen {
            id: RecordId::new("th-track", [0, 2], ep.clone()),
            coordinate: OrdinalPath::from([0, 1]),
            template_hash: TemplateHash::new("th-track"),
        },
        ProvenanceRecord::TrackClose {
            id: RecordId::new("th-track", [0, 3], ep.clone()),
            coordinate: OrdinalPath::from([0, 1]),
        },
        ProvenanceRecord::HostSchedule {
            id: RecordId::new("th-track", [0, 4], ep.clone()),
            coordinate: OrdinalPath::from([0, 2]),
            order: vec![1, 0, 2],
        },
    ];
    let keys: BTreeSet<_> = recs.iter().map(|r| r.record_id().canonical_key()).collect();
    assert_eq!(keys.len(), 5);

    for r in recs {
        store.append(&region, r);
    }
    let state = fold_region_stream(store.read_stream(&region));
    assert_eq!(state.started, 2);
    assert_eq!(state.completed, 2);
    assert_eq!(state.pending, 0);
    assert_eq!(state.completed_tracks.len(), 2);
    assert_eq!(state.host_schedules.len(), 1);
    assert_eq!(state.host_schedules[0].order, vec![1, 0, 2]);

    // Never-aggregating mints/decisions/schedules preserve distinct payloads across upsert.
    let mint_a = ProvenanceRecord::Mint(MintRecord {
        id: RecordId::new("th-m", [1, 0], ep.clone()),
        coordinate: OrdinalPath::from([1, 0]),
        op: "src-a".to_string(),
        site_id: Some(1),
        args_hash: "h1".to_string(),
        payload: json!(10),
        ext: Some(EncodedExtension {
            type_name: "demo/ext@1".to_string(),
            tag: ExtTag(3),
            payload: json!({"v": 10}),
        }),
        raised: false,
        tier: EvidenceTier::Full,
        stamp_ids: Vec::new(),
    });
    let mint_b = ProvenanceRecord::Mint(MintRecord {
        id: RecordId::new("th-m", [1, 1], ep.clone()),
        coordinate: OrdinalPath::from([1, 1]),
        op: "src-a".to_string(),
        site_id: Some(1),
        args_hash: "h2".to_string(),
        payload: json!(20),
        ext: None,
        raised: false,
        tier: EvidenceTier::Full,
        stamp_ids: Vec::new(),
    });
    store.append(&region, mint_a.clone());
    store.append(&region, mint_b);
    // Re-appending mint_a with same RecordId is idempotent upsert.
    store.append(&region, mint_a);
    assert_eq!(store.region_mints(&region).count(), 2);

    // Offload snapshot round-trip preserves every record kind & extension payload.
    let snapshot = store.to_json().expect("serialize sigma");
    let restored = SigmaStore::from_json(&snapshot).expect("restore sigma");
    assert_eq!(restored.read_stream(&region), store.read_stream(&region));

    // P18 concurrent segment helper sanity alongside region stream.
    let b0 = OrdinalPath::from([0, 2, PARALLEL_BRANCH_MARKER, 0, 0]);
    let b1 = OrdinalPath::from([0, 2, PARALLEL_BRANCH_MARKER, 1, 0]);
    assert!(arrival_provenance::coordinates_are_concurrent(&b0, &b1));
}

// ─────────────────────────────────────────────────────────────────────────────
// mux-arm.law.test.ts + replay.law.test.ts (end-to-end Evaluator + γ replay)
// ─────────────────────────────────────────────────────────────────────────────

fn record_live(
    vocab: &Vocabulary,
    slab: &SessionSlab,
    exts: &ExtensionRegistry,
    region: &RegionId,
    src: &str,
    mut respond: impl FnMut(&str, &[serde_json::Value]) -> i64,
) -> (SigmaStore, serde_json::Value, usize) {
    let mut eval = start_eval(vocab, slab, src);
    let mut sigma = SigmaStore::new();
    let mut session = PlaybackSession::new(region.clone());
    let mut calls = 0usize;

    loop {
        match resume_exec(&mut eval, vocab.chain(), &sigma, exts, &mut session)
            .expect("resume_exec step")
        {
            ResumeOutcome::Done(done) => {
                let last = done.values.last().copied().unwrap_or_else(|| eval.arena().void());
                let json = value_to_json(eval.arena(), last).expect("value_to_json");
                return (sigma, json, calls);
            }
            ResumeOutcome::LiveHostCall(call) => {
                calls += 1;
                let n = respond(&call.op, &call.args_json);
                let val = eval.arena_mut().alloc_exact(AExact::from_int(n).unwrap());
                session
                    .commit_live_call(&mut eval, &mut sigma, exts, call, val, EvidenceTier::Full)
                    .expect("commit_live_call");
            }
            ResumeOutcome::YieldReadField { key, .. } => {
                panic!("unexpected YieldReadField({key})");
            }
        }
    }
}

#[test]
fn mux_arm_law_if_when_unless_cond_and_short_circuit_replay_identically() {
    let exts = Arc::new(ExtensionRegistry::new());
    let (slab, vocab) = build_replay_vocab(Arc::clone(&exts));
    let programs = [
        ("(if (positive? (src-a)) (src-b) (src-c))", json!(200), json!(300)),
        ("(if (positive? (src-a)) (src-b))", json!(200), json!(null)),
        ("(when (positive? (src-a)) (src-b))", json!(200), json!(null)),
        ("(unless (positive? (src-a)) (src-b))", json!(null), json!(200)),
        (
            "(cond ((positive? (src-a)) (src-b)) ((positive? (src-d)) (src-c)) (else 0))",
            json!(200),
            json!(300),
        ),
        ("(and (positive? (src-a)) (src-b))", json!(200), json!(false)),
        ("(or (positive? (src-a)) (src-b))", json!(true), json!(200)),
    ];

    for (idx, (code, expected_pos, expected_neg)) in programs.iter().enumerate() {
        for (sel, expected) in [(5i64, expected_pos), (-5i64, expected_neg)] {
            let region = RegionId::new(format!("mux-{idx}-{sel}"));
            let (sigma, live_val, live_calls) = record_live(
                &vocab,
                &slab,
                &exts,
                &region,
                code,
                |op, _| match op {
                    "src-a" => sel,
                    "src-b" => 200,
                    "src-c" => 300,
                    "src-d" => 5,
                    _ => unreachable!("unexpected op {op}"),
                },
            );
            assert_eq!(live_val, *expected, "live mismatch for {code} sel={sel}");

            let mut eval_replay = start_eval(&vocab, &slab, code);
            let mut session = PlaybackSession::new(region);
            let replayed = replay_with_playback(
                &mut eval_replay,
                vocab.chain(),
                &sigma,
                &exts,
                &mut session,
            )
            .expect("strict replay");
            assert_eq!(replayed.replayed_count, live_calls);
            assert_eq!(replayed.live_count, 0);
            let last = replayed
                .values
                .last()
                .copied()
                .unwrap_or_else(|| eval_replay.arena().void());
            let replayed_json = value_to_json(eval_replay.arena(), last).expect("replay json");
            assert_eq!(replayed_json, *expected, "replay mismatch for {code} sel={sel}");
        }
    }
}

#[test]
fn replay_records_and_replays_raised_host_errors_with_guard() {
    let exts = Arc::new(ExtensionRegistry::new());
    let (slab, vocab) = build_replay_vocab(Arc::clone(&exts));
    let region = RegionId::new("reg-raised");
    let code = r#"(guard (err (else "caught")) (src-a 1))"#;

    let mut eval = start_eval(&vocab, &slab, code);
    let mut sigma = SigmaStore::new();
    let mut session = PlaybackSession::new(region.clone());

    let ResumeOutcome::LiveHostCall(call) =
        resume_exec(&mut eval, vocab.chain(), &sigma, &exts, &mut session).unwrap()
    else {
        panic!("expected LiveHostCall");
    };
    let rec = session
        .commit_live_error(
            &mut eval,
            &mut sigma,
            call,
            arrival_core::ArrivalError::door_with_code("E-HOST-BOOM", "simulated outage"),
        )
        .expect("commit_live_error");
    assert!(rec.raised);

    let ResumeOutcome::Done(done) =
        resume_exec(&mut eval, vocab.chain(), &sigma, &exts, &mut session).unwrap()
    else {
        panic!("expected Done after guard catches error");
    };
    assert_eq!(value_to_json(eval.arena(), done.values[0]).unwrap(), json!("caught"));

    // Cold strict replay re-raises the recorded error into the guard handler.
    let mut eval_rep = start_eval(&vocab, &slab, code);
    let mut session_rep = PlaybackSession::new(region);
    let rep = replay_with_playback(&mut eval_rep, vocab.chain(), &sigma, &exts, &mut session_rep)
        .expect("replay caught error");
    assert_eq!(rep.replayed_count, 1);
    assert_eq!(value_to_json(eval_rep.arena(), rep.values[0]).unwrap(), json!("caught"));
}

#[test]
fn hash_host_args_is_key_order_independent_and_op_sensitive() {
    let h1 = hash_host_args("fetch", &[json!({ "b": 2, "a": 1, "c": [true, null] })]);
    let h2 = hash_host_args("fetch", &[json!({ "c": [true, null], "a": 1, "b": 2 })]);
    assert_eq!(h1, h2);
    assert_ne!(h1, hash_host_args("other", &[json!({ "a": 1, "b": 2, "c": [true, null] })]));
    assert_ne!(h1, hash_host_args("fetch", &[json!({ "a": 1, "b": 3, "c": [true, null] })]));
    assert!(h1.starts_with("fnv1a64:"));
}

#[test]
fn value_to_json_rejects_non_serializable_lambda() {
    let exts = Arc::new(ExtensionRegistry::new());
    let (slab, vocab) = build_replay_vocab(Arc::clone(&exts));
    let mut eval = start_eval(&vocab, &slab, "(lambda (x) x)");
    let arrival_eval::StepOutcome::Done(vals) = eval.step_until_yield(None) else {
        panic!("expected lambda value");
    };
    let err = value_to_json(eval.arena(), vals[0]).expect_err("lambda must not serialize");
    assert_eq!(err.code(), "E-SIGMA-NON-SERIALIZABLE");
}

#[test]
fn hermetic_wire_rejects_prelude_host_yield_and_keeps_scratch_clean() {
    let exts = Arc::new(ExtensionRegistry::new());
    let (mut slab, vocab) = build_replay_vocab(Arc::clone(&exts));
    let mut scratch = WireScratchArena::new();

    let wire = EmittedWire {
        source: "(lambda (x) (+ x 1))".to_string(),
        params: vec!["x".to_string()],
        param_refs: vec![],
        span: [0, 10],
        fact: None,
    };
    let mut ingress = BTreeMap::new();
    ingress.insert("x".to_string(), json!(41));
    let err = hermetic_apply_wire_json(
        &wire,
        &ingress,
        "(define bad (src-a 1))",
        vocab.chain(),
        vocab.extensions(),
        &mut slab,
        &mut scratch,
    )
    .expect_err("prelude host call must fail hermetically");
    assert_eq!(err.code(), "E-HERMETIC-YIELD");

    // Subsequent valid call on the same scratch arena works cleanly.
    let val_id = hermetic_apply_wire_json(
        &wire,
        &ingress,
        "",
        vocab.chain(),
        vocab.extensions(),
        &mut slab,
        &mut scratch,
    )
    .expect("valid hermetic wire after error");
    assert_eq!(slab.arena().as_exact(val_id), Some(AExact::from_int(42).unwrap()));

    // Missing binding reports E-INGRESS-BINDING.
    let empty_id_map: BTreeMap<String, arrival_core::ValueId> = BTreeMap::new();
    let bind_err = hermetic_apply_wire(
        &wire,
        &empty_id_map,
        "",
        vocab.chain(),
        vocab.extensions(),
        &mut slab,
        &mut scratch,
    )
    .expect_err("missing param must error");
    assert_eq!(bind_err.code(), "E-INGRESS-BINDING");

    // Unrecorded crossing on empty sigma returns UnrecordedCrossing.
    let mut eval_miss = start_eval(&vocab, &slab, "(src-a 1)");
    let mut session = PlaybackSession::new(RegionId::new("empty"));
    let err = replay_with_playback(
        &mut eval_miss,
        vocab.chain(),
        &SigmaStore::new(),
        &exts,
        &mut session,
    )
    .expect_err("empty sigma must reject host call");
    assert!(matches!(err, GammaError::UnrecordedCrossing(_)));
}
