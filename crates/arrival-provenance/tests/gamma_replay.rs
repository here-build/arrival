use arrival_core::{
    AExact, AlgebraicHooks, BaseType, ExtEntry, ExtPayload, ExtTag, ExtensionRegistry,
    SessionSlab, SigmaCodec, ValueExtension, ValueId, WireScratchArena, expand_program,
    read_program,
};
use arrival_eval::{
    CapabilityNode, Evaluator, HostCapabilitySpec, HostFnSpec, Vocabulary, core_capability,
};
use arrival_provenance::{
    EvidenceTier, GammaError, OrdinalPath, PlaybackSession, RegionId, ResumeOutcome, SigmaStore,
    hash_host_args, hermetic_apply_wire, hermetic_apply_wire_json, replay_with_playback,
    resume_exec,
};
use arrival_semantic_model::{EmittedWire, SymbolContractManifest};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const SINGLETON_COUNT: usize = arrival_core::ValueArena::CANONICAL_POOL_COUNT;

fn build_jev_registry() -> (Arc<ExtensionRegistry>, ExtTag) {
    let mut reg = ExtensionRegistry::new();
    let tag = reg
        .register(ValueExtension::algebraic(
            "JevBool",
            BaseType::Bool,
            AlgebraicHooks {
                unary: Some(Arc::new(|op, payload| {
                    if op != "not" {
                        return None;
                    }
                    let ExtPayload::Json(obj) = payload else {
                        return None;
                    };
                    let conf = obj.get("confidence")?.as_f64()?;
                    let alts = obj.get("alternatives")?.clone();
                    Some(ExtPayload::Json(json!({
                        "confidence": conf,
                        "alternatives": alts,
                        "negated": true,
                    })))
                })),
                binary: None,
            },
            SigmaCodec::json_passthrough(),
        ))
        .expect("register JevBool");
    (Arc::new(reg), tag)
}

fn build_test_vocab(exts: Arc<ExtensionRegistry>) -> (SessionSlab, Vocabulary) {
    let mut slab = SessionSlab::new();
    let core = CapabilityNode::rust(core_capability());
    let ports = CapabilityNode::host(
        HostCapabilitySpec::define("test-ports")
            .host_fn(HostFnSpec::new(
                1,
                "judge",
                1,
                Some(1),
                false,
                SymbolContractManifest::source_fn("judge", true),
            ))
            .host_fn(HostFnSpec::new(
                2,
                "fetch-score",
                1,
                Some(1),
                false,
                SymbolContractManifest::source_fn("fetch-score", true),
            ))
            .build(),
    );
    let vocab = Vocabulary::assemble(&[core, ports], slab.arena_mut(), exts)
        .expect("assemble test vocabulary");
    (slab, vocab)
}

fn jev_entry(tag: ExtTag, confidence: f64) -> ExtEntry {
    ExtEntry {
        tag,
        payload: ExtPayload::Json(json!({
            "confidence": confidence,
            "alternatives": [
                { "value": true, "p": confidence },
                { "value": false, "p": ((1.0 - confidence) * 100.0).round() / 100.0 }
            ]
        })),
    }
}

fn start_eval(vocab: &Vocabulary, slab: &SessionSlab, src: &str) -> Evaluator {
    let (mut eval, scope) = Evaluator::from_vocabulary(vocab, slab.arena().clone(), false);
    let raw = read_program(src, eval.arena_mut()).expect("read program");
    let expanded = expand_program(&raw, eval.arena_mut()).expect("expand program");
    eval.start_turn(&scope, &expanded.forms);
    eval
}

#[test]
fn hermetic_apply_wire_uses_disposable_scratch_and_resets_to_baseline() {
    let (exts, jev_tag) = build_jev_registry();
    let (mut slab, vocab) = build_test_vocab(Arc::clone(&exts));
    let mut scratch = WireScratchArena::new();

    // Pure wire with prelude helper, bar-quoted param name, and intermediate list allocations.
    let wire = EmittedWire {
        source: "(lambda (|user input| flag) (let ((tmp (list 1 2 3 4 5))) (list (bump |user input|) (length tmp) (not flag))))".to_string(),
        params: vec!["user input".to_string(), "flag".to_string()],
        param_refs: Vec::new(),
        span: [10, 42],
        fact: None,
    };

    let x_id = slab.arena_mut().alloc_exact(AExact::from_int(10).unwrap());
    let flag_id = slab.arena_mut().alloc_bool_fresh(true);
    slab.arena_mut().attach_extension(flag_id, jev_entry(jev_tag, 0.87));

    let slots_before = slab.slot_count();

    let mut ingress = BTreeMap::new();
    ingress.insert("user input".to_string(), x_id);
    ingress.insert("flag".to_string(), flag_id);
    // Extra unused entry should be ignored without error.
    ingress.insert("unused".to_string(), x_id);

    let egress: ValueId = hermetic_apply_wire(
        &wire,
        &ingress,
        "(define (bump n) (+ (* n 2) 1))",
        vocab.chain(),
        vocab.extensions(),
        &mut slab,
        &mut scratch,
    )
    .expect("hermetic_apply_wire should succeed");

    // Scratch arena must be reset to singleton baseline immediately after call.
    assert_eq!(scratch.slot_count(), SINGLETON_COUNT);

    // Caller slab grew only by the promoted egress subgraph (not prelude / tmp allocations).
    let promoted_slots = slab.slot_count() - slots_before;
    assert!(
        promoted_slots <= 12,
        "expected only egress promoted into caller slab, got {promoted_slots} new slots"
    );

    let (items, tail) = slab.arena().split_list(egress);
    assert_eq!(tail, slab.arena().nil());
    assert_eq!(items.len(), 3);
    assert_eq!(slab.arena().as_exact(items[0]), Some(AExact::from_int(21).unwrap()));
    assert_eq!(slab.arena().as_exact(items[1]), Some(AExact::from_int(5).unwrap()));
    assert_eq!(slab.arena().as_bool(items[2]), Some(false));
    let propagated = slab
        .arena()
        .extension_of(items[2])
        .expect("JevBool should propagate through (not flag) and survive promote_to");
    assert_eq!(propagated.tag, jev_tag);
    if let ExtPayload::Json(v) = &propagated.payload {
        assert_eq!(v["confidence"], 0.87);
        assert_eq!(v["negated"], true);
    } else {
        panic!("expected JSON extension payload");
    }

    // Missing declared param returns E-INGRESS-BINDING and leaves scratch reset.
    let mut partial = BTreeMap::new();
    partial.insert("user input".to_string(), x_id);
    let err = hermetic_apply_wire(
        &wire,
        &partial,
        "",
        vocab.chain(),
        vocab.extensions(),
        &mut slab,
        &mut scratch,
    )
    .expect_err("missing param must fail");
    assert_eq!(err.code(), "E-INGRESS-BINDING");
    assert_eq!(err.span(), Some([10, 42]));
    assert_eq!(scratch.slot_count(), SINGLETON_COUNT);

    // JSON ingress variant decodes directly in scratch and resets cleanly.
    let pure_json_wire = EmittedWire {
        source: "(lambda (a b) (+ a b))".to_string(),
        params: vec!["a".to_string(), "b".to_string()],
        param_refs: Vec::new(),
        span: [0, 20],
        fact: None,
    };
    let mut json_ingress = BTreeMap::new();
    json_ingress.insert("a".to_string(), json!(17));
    json_ingress.insert("b".to_string(), json!(25));
    let sum_id = hermetic_apply_wire_json(
        &pure_json_wire,
        &json_ingress,
        "",
        vocab.chain(),
        vocab.extensions(),
        &mut slab,
        &mut scratch,
    )
    .expect("hermetic_apply_wire_json should succeed");
    assert_eq!(slab.arena().as_exact(sum_id), Some(AExact::from_int(42).unwrap()));
    assert_eq!(scratch.slot_count(), SINGLETON_COUNT);

    // Pure wire attempting to invoke a host port fails with E-HERMETIC-YIELD and resets scratch.
    let yielding_wire = EmittedWire {
        source: "(lambda (q) (judge q))".to_string(),
        params: vec!["q".to_string()],
        param_refs: Vec::new(),
        span: [1, 10],
        fact: None,
    };
    let mut yield_ingress = BTreeMap::new();
    yield_ingress.insert("q".to_string(), json!("secret?"));
    let yield_err = hermetic_apply_wire_json(
        &yielding_wire,
        &yield_ingress,
        "",
        vocab.chain(),
        vocab.extensions(),
        &mut slab,
        &mut scratch,
    )
    .expect_err("wire yielding to host port must fail");
    assert_eq!(yield_err.code(), "E-HERMETIC-YIELD");
    assert_eq!(scratch.slot_count(), SINGLETON_COUNT);
}

#[test]
fn hibernation_round_trip_reconstructs_jev_bool_and_degrades_honestly_without_registry() {
    let region = RegionId::new("reg-hibernation");
    let program = r#"(judge "is-safe")"#;

    // 1. Live recording pass captures JevBool into SigmaStore via resume_exec.
    let (exts_live, jev_tag_live) = build_jev_registry();
    let (slab_live, vocab_live) = build_test_vocab(Arc::clone(&exts_live));
    let mut eval_live = start_eval(&vocab_live, &slab_live, program);
    let mut sigma_live = SigmaStore::new();
    let mut session_live = PlaybackSession::new(region.clone());

    let live_invocations = AtomicUsize::new(0);
    let live_outcome = resume_exec(
        &mut eval_live,
        vocab_live.chain(),
        &sigma_live,
        &exts_live,
        &mut session_live,
    )
    .expect("resume_exec initial");
    let ResumeOutcome::LiveHostCall(call) = live_outcome else {
        panic!("expected LiveHostCall on empty SigmaStore");
    };
    assert_eq!(call.op, "judge");
    assert_eq!(call.coordinate, OrdinalPath::from([0]));
    live_invocations.fetch_add(1, Ordering::SeqCst);

    let jev_val = eval_live.arena_mut().alloc_bool_fresh(true);
    eval_live
        .arena_mut()
        .attach_extension(jev_val, jev_entry(jev_tag_live, 0.87));
    session_live
        .commit_live_call(
            &mut eval_live,
            &mut sigma_live,
            &exts_live,
            call,
            jev_val,
            EvidenceTier::Full,
        )
        .expect("commit live JevBool");
    let ResumeOutcome::Done(live_done) = resume_exec(
        &mut eval_live,
        vocab_live.chain(),
        &sigma_live,
        &exts_live,
        &mut session_live,
    )
    .expect("resume_exec finish")
    else {
        panic!("expected Done after committing single host call");
    };
    assert_eq!(live_done.live_count, 1);
    assert_eq!(live_done.replayed_count, 0);
    assert_eq!(live_invocations.load(Ordering::SeqCst), 1);

    // 2. Simulate Durable Object hibernation via JSON serialization.
    let hibernated_json = sigma_live.to_json().expect("serialize SigmaStore");
    let restored_sigma = SigmaStore::from_json(&hibernated_json).expect("restore SigmaStore");

    // 3. Cold replay WITH JevBool registered reconstructs full extension without calling live port.
    let (exts_cold, jev_tag_cold) = build_jev_registry();
    let (slab_cold, vocab_cold) = build_test_vocab(Arc::clone(&exts_cold));
    let mut eval_cold = start_eval(&vocab_cold, &slab_cold, program);
    let mut session_cold = PlaybackSession::new(region.clone());

    let replay_res = replay_with_playback(
        &mut eval_cold,
        vocab_cold.chain(),
        &restored_sigma,
        &exts_cold,
        &mut session_cold,
    )
    .expect("cold replay with JevBool registered");

    assert!(!replay_res.ext_degraded);
    assert!(replay_res.degraded_extensions.is_empty());
    assert_eq!(replay_res.replayed_count, 1);
    assert_eq!(replay_res.live_count, 0);
    // Live port was NOT re-invoked.
    assert_eq!(live_invocations.load(Ordering::SeqCst), 1);

    let replayed_val = replay_res.values[0];
    assert_eq!(eval_cold.arena().as_bool(replayed_val), Some(true));
    // Global #t singleton must remain un-extended!
    assert!(
        eval_cold
            .arena()
            .extension_of(eval_cold.arena().bool_val(true))
            .is_none(),
        "replayed extension must never corrupt global #t singleton"
    );
    let restored_ext = eval_cold
        .arena()
        .extension_of(replayed_val)
        .expect("JevBool extension must be reconstructed after hibernation");
    assert_eq!(restored_ext.tag, jev_tag_cold);
    if let ExtPayload::Json(v) = &restored_ext.payload {
        assert_eq!(v["confidence"], 0.87);
        assert_eq!(v["alternatives"][0]["value"], true);
        assert_eq!(v["alternatives"][0]["p"], 0.87);
        assert_eq!(v["alternatives"][1]["value"], false);
    } else {
        panic!("expected JSON extension payload");
    }

    // 4. Cold replay WITHOUT JevBool registered degrades honestly to base R7RS boolean.
    let empty_exts = Arc::new(ExtensionRegistry::new());
    let (slab_deg, vocab_deg) = build_test_vocab(Arc::clone(&empty_exts));
    let mut eval_deg = start_eval(&vocab_deg, &slab_deg, program);
    let mut session_deg = PlaybackSession::new(region);

    let deg_res = replay_with_playback(
        &mut eval_deg,
        vocab_deg.chain(),
        &restored_sigma,
        &empty_exts,
        &mut session_deg,
    )
    .expect("cold replay without JevBool should degrade honestly");

    assert!(deg_res.ext_degraded);
    assert_eq!(deg_res.degraded_extensions.len(), 1);
    assert_eq!(deg_res.degraded_extensions[0].type_name, "JevBool");
    assert_eq!(deg_res.degraded_extensions[0].op, "judge");
    assert_eq!(deg_res.replayed_count, 1);
    assert_eq!(eval_deg.arena().as_bool(deg_res.values[0]), Some(true));
    assert!(eval_deg.arena().extension_of(deg_res.values[0]).is_none());
}

#[test]
fn args_hash_mismatch_triggers_replay_divergence_error() {
    let region = RegionId::new("reg-div");
    let (exts, _) = build_jev_registry();
    let (slab, vocab) = build_test_vocab(Arc::clone(&exts));

    // Record `(judge "original-arg")`.
    let mut sigma = SigmaStore::new();
    let mut eval_rec = start_eval(&vocab, &slab, r#"(judge "original-arg")"#);
    let mut session_rec = PlaybackSession::new(region.clone());
    let ResumeOutcome::LiveHostCall(call) =
        resume_exec(&mut eval_rec, vocab.chain(), &sigma, &exts, &mut session_rec).unwrap()
    else {
        panic!("expected LiveHostCall");
    };
    let val = eval_rec.arena().bool_val(true);
    session_rec
        .commit_live_call(&mut eval_rec, &mut sigma, &exts, call, val, EvidenceTier::Full)
        .unwrap();

    // Replay `(judge "tampered-arg")` -> must return ReplayDivergenceError!
    let mut eval_rep = start_eval(&vocab, &slab, r#"(judge "tampered-arg")"#);
    let mut session_rep = PlaybackSession::new(region.clone());
    let err = replay_with_playback(&mut eval_rep, vocab.chain(), &sigma, &exts, &mut session_rep)
        .expect_err("different args must trigger ReplayDivergenceError");

    match err {
        GammaError::ReplayDivergence(div) => {
            assert_eq!(div.region_id, region);
            assert_eq!(div.op, "judge");
            assert_eq!(div.coordinate, OrdinalPath::from([0]));
            assert_eq!(div.expected_args_hash, hash_host_args("judge", &[json!("tampered-arg")]));
            assert_eq!(div.actual_args_hash, hash_host_args("judge", &[json!("original-arg")]));
        }
        other => panic!("expected ReplayDivergence, got {other:?}"),
    }
}

#[test]
fn resume_exec_replays_port_1_then_switches_to_live_on_port_2() {
    let region = RegionId::new("reg-resume");
    let program = r#"(let ((ok (judge "check")) (score (fetch-score "user-1"))) (list ok score))"#;

    let (exts, jev_tag) = build_jev_registry();
    let (slab, vocab) = build_test_vocab(Arc::clone(&exts));

    // Pre-populate ONLY port 1 (`judge` at coordinate [0]) in SigmaStore.
    let mut sigma = SigmaStore::new();
    let mut eval_seed = start_eval(&vocab, &slab, r#"(judge "check")"#);
    let mut session_seed = PlaybackSession::new(region.clone());
    let ResumeOutcome::LiveHostCall(seed_call) =
        resume_exec(&mut eval_seed, vocab.chain(), &sigma, &exts, &mut session_seed).unwrap()
    else {
        panic!("expected LiveHostCall for seed");
    };
    let seeded_bool = eval_seed.arena_mut().alloc_bool_fresh(true);
    eval_seed
        .arena_mut()
        .attach_extension(seeded_bool, jev_entry(jev_tag, 0.91));
    session_seed
        .commit_live_call(
            &mut eval_seed,
            &mut sigma,
            &exts,
            seed_call,
            seeded_bool,
            EvidenceTier::Full,
        )
        .unwrap();

    // Strict playback must fail with UnrecordedCrossing on port 2 (`fetch-score` at [1]).
    let mut eval_strict = start_eval(&vocab, &slab, program);
    let mut session_strict = PlaybackSession::new(region.clone());
    let strict_err = replay_with_playback(
        &mut eval_strict,
        vocab.chain(),
        &sigma,
        &exts,
        &mut session_strict,
    )
    .expect_err("strict playback must fail on unrecorded port 2");
    match strict_err {
        GammaError::UnrecordedCrossing(miss) => {
            assert_eq!(miss.op, "fetch-score");
            assert_eq!(miss.coordinate, OrdinalPath::from([1]));
        }
        other => panic!("expected UnrecordedCrossing, got {other:?}"),
    }

    // `resume_exec` replays port 1 silently and yields LiveHostCall on port 2!
    let mut eval_res = start_eval(&vocab, &slab, program);
    let mut session_res = PlaybackSession::new(region.clone());
    let port1_calls = AtomicUsize::new(0);
    let port2_calls = AtomicUsize::new(0);

    let step = resume_exec(&mut eval_res, vocab.chain(), &sigma, &exts, &mut session_res)
        .expect("resume_exec should replay port 1 and pause at port 2");
    let ResumeOutcome::LiveHostCall(call2) = step else {
        panic!("expected LiveHostCall for port 2, got {step:?}");
    };
    assert_eq!(call2.op, "fetch-score");
    assert_eq!(call2.coordinate, OrdinalPath::from([1]));
    assert_eq!(call2.args_json, vec![json!("user-1")]);
    assert_eq!(session_res.replayed_count, 1);
    assert_eq!(port1_calls.load(Ordering::SeqCst), 0);

    port2_calls.fetch_add(1, Ordering::SeqCst);
    let live_score = eval_res.arena_mut().alloc_exact(AExact::from_int(99).unwrap());
    session_res
        .commit_live_call(
            &mut eval_res,
            &mut sigma,
            &exts,
            call2,
            live_score,
            EvidenceTier::Full,
        )
        .expect("commit live port 2");

    let ResumeOutcome::Done(done) =
        resume_exec(&mut eval_res, vocab.chain(), &sigma, &exts, &mut session_res)
            .expect("resume_exec finish after port 2")
    else {
        panic!("expected Done after committing port 2");
    };
    assert_eq!(done.replayed_count, 1);
    assert_eq!(done.live_count, 1);
    assert_eq!(port1_calls.load(Ordering::SeqCst), 0);
    assert_eq!(port2_calls.load(Ordering::SeqCst), 1);

    let (items, _) = eval_res.arena().split_list(done.values[0]);
    assert_eq!(items.len(), 2);
    assert_eq!(eval_res.arena().as_bool(items[0]), Some(true));
    assert!(eval_res.arena().extension_of(items[0]).is_some());
    assert_eq!(eval_res.arena().as_exact(items[1]), Some(AExact::from_int(99).unwrap()));

    // Subsequent strict cold replay completes BOTH ports purely from SigmaStore.
    let mut eval_replay_all = start_eval(&vocab, &slab, program);
    let mut session_replay_all = PlaybackSession::new(region);
    let all_done = replay_with_playback(
        &mut eval_replay_all,
        vocab.chain(),
        &sigma,
        &exts,
        &mut session_replay_all,
    )
    .expect("strict replay of full recorded stream");
    assert_eq!(all_done.replayed_count, 2);
    assert_eq!(all_done.live_count, 0);
}
