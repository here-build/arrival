use arrival_core::{
    AExact, AlgebraicHooks, ArrivalError, BaseType, ExtEntry, ExtPayload, ExtensionRegistry,
    HostHandle, SigmaCodec, ValueArena, ValueExtension, ValueId, expand_program, read_program,
};
use arrival_eval::{
    CapabilityNode, Evaluator, HostCapabilitySpec, HostFnSpec, LexicalScope, NativeOutcome,
    RegionTable, RustCapability, StampedValue, StepOutcome, Vocabulary, c3_linearize,
    c3_linearize_capabilities, core_capability,
};
use arrival_semantic_model::{DoorCategory, DoorMeta, SymbolContractManifest};
use serde_json::json;
use std::sync::Arc;

fn build_default_eval(prov_armed: bool) -> (Evaluator, LexicalScope) {
    let mut arena = ValueArena::new();
    let core = CapabilityNode::rust(core_capability());
    let vocab = Vocabulary::assemble(&[core], &mut arena, Arc::new(ExtensionRegistry::new()))
        .expect("assemble core vocabulary");
    Evaluator::from_vocabulary(&vocab, arena, prov_armed)
}

fn eval_turn(eval: &mut Evaluator, scope: &mut LexicalScope, src: &str) -> Result<ValueId, ArrivalError> {
    let raw = read_program(src, eval.arena_mut())?;
    let expanded = expand_program(&raw, eval.arena_mut())?;
    eval.start_turn(scope, &expanded.forms);
    match eval.step_until_yield(None) {
        StepOutcome::Done(vals) => {
            eval.finish_turn(scope);
            Ok(*vals.last().unwrap())
        }
        StepOutcome::Err(err) => Err(err),
        other => panic!("unexpected yield outcome: {other:?}"),
    }
}

// ── 1. Proper tail calls (50,000 iterations, zero stack overflow) ────────────

#[test]
fn tail_recursive_named_let_50k_iterations() {
    let (mut eval, mut scope) = build_default_eval(false);
    let res = eval_turn(
        &mut eval,
        &mut scope,
        r#"
        (let loop ((n 50000) (acc 0))
          (if (= n 0)
              acc
              (loop (- n 1) (+ acc 1))))
        "#,
    )
    .unwrap();
    assert_eq!(eval.arena().as_exact(res), Some(AExact::from_int(50_000).unwrap()));
}

#[test]
fn tail_recursive_define_50k_iterations() {
    let (mut eval, mut scope) = build_default_eval(false);
    let res = eval_turn(
        &mut eval,
        &mut scope,
        r#"
        (define (countdown n acc)
          (if (= n 0)
              acc
              (countdown (- n 1) (+ acc 2))))
        (countdown 50000 0)
        "#,
    )
    .unwrap();
    assert_eq!(eval.arena().as_exact(res), Some(AExact::from_int(100_000).unwrap()));
}

#[test]
fn apply_tail_call_bounce_50k_iterations() {
    let (mut eval, mut scope) = build_default_eval(false);
    let res = eval_turn(
        &mut eval,
        &mut scope,
        r#"
        (define (loop n acc)
          (if (= n 0)
              acc
              (apply loop (list (- n 1) (+ acc 1)))))
        (loop 50000 0)
        "#,
    )
    .unwrap();
    assert_eq!(eval.arena().as_exact(res), Some(AExact::from_int(50_000).unwrap()));
}

// ── 2. Ruling 1a: single-assignment & multi-turn shadowing isolation ─────────

#[test]
fn ruling_1a_same_frame_redefinition_rejected() {
    let (mut eval, mut scope) = build_default_eval(false);
    let err = eval_turn(
        &mut eval,
        &mut scope,
        r#"
        (define x 1)
        (define x 2)
        "#,
    )
    .unwrap_err();
    assert!(
        matches!(err, ArrivalError::RedefinitionError { .. }),
        "expected RedefinitionError, got {err:?}"
    );
    assert_eq!(err.code(), "E-REDEFINE");
}

#[test]
fn ruling_1a_multi_turn_shadowing_preserves_turn1_closure() {
    let (mut eval, mut scope) = build_default_eval(false);

    let _ = eval_turn(
        &mut eval,
        &mut scope,
        r#"
        (define x 10)
        (define (get-x) x)
        "#,
    )
    .unwrap();
    let frame_after_t1 = scope.current_frame();

    let t2 = eval_turn(
        &mut eval,
        &mut scope,
        r#"
        (define x 99)
        (list (get-x) x)
        "#,
    )
    .unwrap();
    let frame_after_t2 = scope.current_frame();
    assert_ne!(frame_after_t1, frame_after_t2);
    assert_eq!(eval.arena().format_datum(t2), "(10 99)");
}

#[test]
fn ruling_1a_ancestor_shadow_split_within_same_turn() {
    let (mut eval, mut scope) = build_default_eval(false);
    let _ = eval_turn(&mut eval, &mut scope, "(define x 1)").unwrap();

    // Earlier closure `read-old` runs BEFORE `(define x 2)`, so the evaluator must split
    // onto a fresh child frame after evaluating RHS; `read-old` must forever return 1.
    let res = eval_turn(
        &mut eval,
        &mut scope,
        r#"
        (define (read-old) x)
        (read-old)
        (define x (+ x 100))
        (list (read-old) x)
        "#,
    )
    .unwrap();
    assert_eq!(eval.arena().format_datum(res), "(1 101)");
}

// ── 3. Ruling 3: guard / raise / try / catch / finally & fiber isolation ────

#[test]
fn ruling_3_guard_and_try_catch_finally() {
    let (mut eval, mut scope) = build_default_eval(false);

    let g1 = eval_turn(
        &mut eval,
        &mut scope,
        r#"
        (guard (e
                 ((string=? e "boom") 'caught-boom)
                 (else 'other))
          (raise "boom"))
        "#,
    )
    .unwrap();
    assert_eq!(eval.arena().format_datum(g1), "caught-boom");

    // Unmatched guard clause re-raises to outer guard.
    let g2 = eval_turn(
        &mut eval,
        &mut scope,
        r#"
        (guard (outer (else outer))
          (guard (inner ((= inner 1) 'one))
            (raise 42)))
        "#,
    )
    .unwrap();
    assert_eq!(eval.arena().format_datum(g2), "42");

    // try / catch / finally executes catch and preserves catch value after finally.
    let t1 = eval_turn(
        &mut eval,
        &mut scope,
        r#"
        (try
          (raise (error "disk full"))
          (catch e (error-object-message e))
          (finally (+ 1 2)))
        "#,
    )
    .unwrap();
    assert_eq!(eval.arena().as_string(t1), Some("disk full"));

    // Prohibited dynamics doors return ProhibitedDynamics.
    for expr in [
        "(set! x 1)",
        "(set-car! '(1 2) 3)",
        "(set-cdr! '(1 2) 3)",
        "(vector-set! #(1 2) 0 9)",
        "(string-set! \"ab\" 0 #\\x)",
        "(call/cc (lambda (k) (k 1)))",
        "(dynamic-wind (lambda () 1) (lambda () 2) (lambda () 3))",
    ] {
        let err = eval_turn(&mut eval, &mut scope, expr).unwrap_err();
        assert!(
            matches!(err, ArrivalError::ProhibitedDynamics { .. }),
            "expected ProhibitedDynamics for `{expr}`, got {err:?}"
        );
    }
}

#[test]
fn ruling_3_fiber_local_handler_isolation_across_async_yield() {
    let mut arena = ValueArena::new();
    let core = CapabilityNode::rust(core_capability());
    let host = CapabilityNode::host(
        HostCapabilitySpec::define("host/async")
            .dep(core.clone())
            .host_fn(HostFnSpec::new(
                10,
                "async-check",
                1,
                Some(1),
                true,
                SymbolContractManifest::source_fn("async-check", true),
            ))
            .build(),
    );
    let vocab = Vocabulary::assemble(&[core, host], &mut arena, Arc::new(ExtensionRegistry::new()))
        .unwrap();

    // Two independent evaluators share the same Vocabulary with zero global handler bleed.
    let (mut eval_a, mut scope_a) = Evaluator::from_vocabulary(&vocab, arena.clone(), false);
    let (mut eval_b, mut scope_b) = Evaluator::from_vocabulary(&vocab, arena, false);

    let prog = r#"
        (guard (e (else (list 'caught e)))
          (let ((v (async-check 1)))
            (raise v)))
    "#;
    let raw_a = read_program(prog, eval_a.arena_mut()).unwrap();
    let exp_a = expand_program(&raw_a, eval_a.arena_mut()).unwrap();
    eval_a.start_turn(&scope_a, &exp_a.forms);

    let raw_b = read_program(prog, eval_b.arena_mut()).unwrap();
    let exp_b = expand_program(&raw_b, eval_b.arena_mut()).unwrap();
    eval_b.start_turn(&scope_b, &exp_b.forms);

    let StepOutcome::YieldHostCall { host_fn_id: 10, .. } = eval_a.step_until_yield(None) else {
        panic!("expected eval_a yield");
    };
    let StepOutcome::YieldHostCall { host_fn_id: 10, .. } = eval_b.step_until_yield(None) else {
        panic!("expected eval_b yield");
    };

    let va = eval_a.arena_mut().alloc_string("alpha");
    let vb = eval_b.arena_mut().alloc_string("beta");
    eval_a.resume_with_value(va).unwrap();
    eval_b.resume_with_value(vb).unwrap();

    let StepOutcome::Done(ra) = eval_a.step_until_yield(None) else {
        panic!("expected eval_a done");
    };
    let StepOutcome::Done(rb) = eval_b.step_until_yield(None) else {
        panic!("expected eval_b done");
    };
    eval_a.finish_turn(&mut scope_a);
    eval_b.finish_turn(&mut scope_b);

    assert_eq!(eval_a.arena().format_datum(ra[0]), r#"(caught "alpha")"#);
    assert_eq!(eval_b.arena().format_datum(rb[0]), r#"(caught "beta")"#);
}

// ── 4. HostYield suspend/resume & RegionScope membrane discipline ────────────

#[test]
fn host_yield_async_suspend_resume_and_field_read_memoization() {
    let mut arena = ValueArena::new();
    let core = CapabilityNode::rust(core_capability());
    let host = CapabilityNode::host(
        HostCapabilitySpec::define("host/io")
            .dep(core.clone())
            .host_fn(HostFnSpec::new(
                42,
                "fetch-num",
                1,
                Some(1),
                true,
                SymbolContractManifest::source_fn("fetch-num", true),
            ))
            .build(),
    );
    let vocab = Vocabulary::assemble(&[core, host], &mut arena, Arc::new(ExtensionRegistry::new()))
        .unwrap();
    let (mut eval, mut scope) = Evaluator::from_vocabulary(&vocab, arena, false);

    // Bind a HostObject in the scope and read its field twice via keyword accessor.
    let obj_sym = eval.arena_mut().intern_symbol("my-obj");
    let obj_val = eval.arena_mut().alloc_host_object(HostHandle {
        realm_id: 1,
        handle_id: 7,
        origin_id: 7,
    });
    eval.envs_mut()
        .bind_once(scope.current_frame(), obj_sym, obj_val, "my-obj")
        .unwrap_err(); // Root frame is sealed! Bind in a child frame instead.
    let host_frame = eval.envs_mut().alloc_frame(Some(scope.current_frame()));
    eval.envs_mut()
        .bind_once(host_frame, obj_sym, obj_val, "my-obj")
        .unwrap();
    scope.commit_turn(eval.envs_mut(), host_frame, true);

    let raw = read_program(
        "(+ (fetch-num 10) (fetch-num 20) (:score my-obj) (:score my-obj))",
        eval.arena_mut(),
    )
    .unwrap();
    let exp = expand_program(&raw, eval.arena_mut()).unwrap();
    eval.start_turn(&scope, &exp.forms);

    // First host call yield.
    match eval.step_until_yield(None) {
        StepOutcome::YieldHostCall {
            host_fn_id: 42,
            args,
            region_id,
            is_rosetta: true,
            ..
        } => {
            assert_eq!(eval.arena().as_exact(args[0]), Some(AExact::from_int(10).unwrap()));
            assert!(eval.regions().scope(region_id).unwrap().open);
            let reply = eval.arena_mut().alloc_exact(AExact::from_int(100).unwrap());
            eval.resume_with_value(reply).unwrap();
            assert!(!eval.regions().scope(region_id).unwrap().open);
        }
        other => panic!("expected first YieldHostCall, got {other:?}"),
    }

    // Second host call yield.
    match eval.step_until_yield(None) {
        StepOutcome::YieldHostCall { host_fn_id: 42, args, .. } => {
            assert_eq!(eval.arena().as_exact(args[0]), Some(AExact::from_int(20).unwrap()));
            let reply = eval.arena_mut().alloc_exact(AExact::from_int(200).unwrap());
            eval.resume_with_value(reply).unwrap();
        }
        other => panic!("expected second YieldHostCall, got {other:?}"),
    }

    // First (:score my-obj) yields YieldReadField; second hits OriginReadCache with NO yield!
    match eval.step_until_yield(None) {
        StepOutcome::YieldReadField { handle, key } => {
            assert_eq!(handle.handle_id, 7);
            assert_eq!(key, "score");
            let reply = eval.arena_mut().alloc_exact(AExact::from_int(7).unwrap());
            eval.resume_with_value(reply).unwrap();
        }
        other => panic!("expected YieldReadField, got {other:?}"),
    }

    let StepOutcome::Done(vals) = eval.step_until_yield(None) else {
        panic!("expected Done after cached second field read");
    };
    assert_eq!(eval.arena().as_exact(vals[0]), Some(AExact::from_int(314).unwrap()));
}

#[test]
fn host_yield_resume_with_error_caught_by_guard() {
    let mut arena = ValueArena::new();
    let core = CapabilityNode::rust(core_capability());
    let host = CapabilityNode::host(
        HostCapabilitySpec::define("host/err")
            .dep(core.clone())
            .host_fn(HostFnSpec::new(
                99,
                "boom-host",
                0,
                Some(0),
                true,
                SymbolContractManifest::source_fn("boom-host", true),
            ))
            .build(),
    );
    let vocab = Vocabulary::assemble(&[core, host], &mut arena, Arc::new(ExtensionRegistry::new()))
        .unwrap();
    let (mut eval, scope) = Evaluator::from_vocabulary(&vocab, arena, false);

    let raw = read_program(
        "(guard (e (else (:message e))) (boom-host))",
        eval.arena_mut(),
    )
    .unwrap();
    let exp = expand_program(&raw, eval.arena_mut()).unwrap();
    eval.start_turn(&scope, &exp.forms);

    let StepOutcome::YieldHostCall { host_fn_id: 99, .. } = eval.step_until_yield(None) else {
        panic!("expected YieldHostCall");
    };
    eval.resume_with_error(ArrivalError::door("host rejected"))
        .unwrap();
    let StepOutcome::Done(vals) = eval.step_until_yield(None) else {
        panic!("expected Done");
    };
    assert_eq!(eval.arena().as_string(vals[0]), Some("host rejected"));
}

#[test]
fn region_scope_escape_incomplete_out_of_time_and_disposed() {
    let mut regions = RegionTable::new();

    // Closed region rejects re-entry with RegionEscapeError.
    let r1 = regions.enter_region(false);
    regions.check_reentry(r1).unwrap();
    regions.close_region(r1).unwrap();
    let err = regions.check_reentry(r1).unwrap_err();
    assert!(matches!(err, ArrivalError::RegionEscapeError { .. }));
    assert_eq!(err.code(), "E-REGION-ESCAPE");

    // Closing with pending > 0 returns RegionIncompleteError.
    let r2 = regions.enter_region(false);
    regions.begin_reentry(r2).unwrap();
    let err = regions.close_region(r2).unwrap_err();
    assert!(matches!(err, ArrivalError::RegionIncompleteError { .. }));
    assert_eq!(err.code(), "E-REGION-INCOMPLETE");

    // out_of_time: true allows closing with pending > 0 AND re-entering after close.
    let r3 = regions.enter_region(true);
    regions.begin_reentry(r3).unwrap();
    regions.close_region(r3).unwrap();
    regions.check_reentry(r3).unwrap();
    regions.end_reentry(r3);

    // Run disposal rejects even out_of_time: true regions with RunDisposedError.
    regions.mark_run_disposed(r3);
    let err = regions.check_reentry(r3).unwrap_err();
    assert!(matches!(err, ArrivalError::RunDisposedError { .. }));
    assert_eq!(err.code(), "E-RUN-DISPOSED");
}

// ── 5. C3 DAG linearization mixing RustCapability and HostCapabilitySpec ─────

#[test]
fn c3_diamond_linearization_and_mixed_rust_host_vocabulary() {
    let mut arena = ValueArena::new();

    let base = CapabilityNode::rust(
        RustCapability::define("cap/base")
            .native_pure(
                "greet",
                0,
                Some(0),
                Arc::new(|ctx, _| {
                    Ok(NativeOutcome::Value(StampedValue::unstamped(
                        ctx.arena.alloc_string("from-base"),
                    )))
                }),
            )
            .prelude("(define base-const 40)")
            .build(),
    );

    let left = CapabilityNode::host(
        HostCapabilitySpec::define("cap/left")
            .dep(base.clone())
            .host_fn(HostFnSpec::new(
                1,
                "host-op",
                0,
                Some(0),
                true,
                SymbolContractManifest::source_fn("host-op", true),
            ))
            .build(),
    );

    let right = CapabilityNode::rust(
        RustCapability::define("cap/right")
            .dep(base.clone())
            .native_pure(
                "greet",
                0,
                Some(0),
                Arc::new(|ctx, _| {
                    Ok(NativeOutcome::Value(StampedValue::unstamped(
                        ctx.arena.alloc_string("from-right"),
                    )))
                }),
            )
            .door(
                "blocked-op",
                DoorMeta {
                    category: DoorCategory::MissingConfiguration,
                    reason: "needs API key".to_string(),
                    owner: None,
                    needs_config: Some("API_KEY".to_string()),
                },
            )
            .build(),
    );

    let top = CapabilityNode::rust(
        RustCapability::define("cap/top")
            .deps([left, right])
            .prelude("(define answer (+ base-const 2))")
            .build(),
    );

    let core = CapabilityNode::rust(core_capability());
    let dag = c3_linearize_capabilities(&[core.clone(), top.clone()]).unwrap();
    assert_eq!(
        dag.order,
        vec!["scheme/core", "cap/top", "cap/left", "cap/right", "cap/base"]
    );

    let vocab = Vocabulary::assemble(&[core, top], &mut arena, Arc::new(ExtensionRegistry::new()))
        .unwrap();
    // Static manifest merges symbols from both Rust and Host capabilities.
    assert!(vocab.manifest().lookup("host-op").is_some());
    assert!(vocab.manifest().lookup("greet").is_some());
    assert!(vocab.manifest().lookup("blocked-op").is_some());

    let (mut eval, mut scope) = Evaluator::from_vocabulary(&vocab, arena, false);
    let res = eval_turn(&mut eval, &mut scope, "(list (greet) answer)").unwrap();
    // `cap/right` outranks `cap/base`, so `greet` resolves to "from-right"!
    assert_eq!(eval.arena().format_datum(res), r#"("from-right" 42)"#);
}

#[test]
fn c3_cycle_detection() {
    let err = c3_linearize(
        &["a"],
        |n| *n,
        |n| match *n {
            "a" => &["b"],
            "b" => &["c"],
            "c" => &["a"],
            _ => &[],
        },
        |x, y| x == y,
    )
    .unwrap_err();
    assert_eq!(err.code(), "E-CAP-CYCLE");
    assert!(err.message().contains("a -> b -> c -> a"), "got: {}", err.message());
}

// ── 6. ValueExtension (JevBool + DropOnDerive) & provenance unioning ─────────

#[test]
fn value_extension_jev_bool_not_and_if_plus_drop_on_derive() {
    let mut reg = ExtensionRegistry::new();
    let jev_tag = reg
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
                    let alts = obj.get("alternatives")?.as_array()?;
                    let flipped: Vec<serde_json::Value> = alts
                        .iter()
                        .map(|a| {
                            json!({
                                "value": !a["value"].as_bool().unwrap_or(false),
                                "p": a["p"],
                            })
                        })
                        .collect();
                    Some(ExtPayload::Json(json!({
                        "confidence": obj["confidence"],
                        "alternatives": flipped,
                    })))
                })),
                binary: None,
            },
            SigmaCodec::json_passthrough(),
        ))
        .unwrap();
    let fp_tag = reg
        .register(ValueExtension::drop_on_derive("FilePath", BaseType::String))
        .unwrap();

    let mut arena = ValueArena::new();
    let core = CapabilityNode::rust(core_capability());
    let vocab = Vocabulary::assemble(&[core], &mut arena, Arc::new(reg)).unwrap();
    let (mut eval, mut scope) = Evaluator::from_vocabulary(&vocab, arena, true);

    // Install JevBool `jb` (true, conf 0.9) and FilePath `fp` ("/work").
    let jb_sym = eval.arena_mut().intern_symbol("jb");
    let jb_val = eval.arena_mut().alloc_bool_fresh(true);
    eval.arena_mut().attach_extension(
        jb_val,
        ExtEntry {
            tag: jev_tag,
            payload: ExtPayload::Json(json!({
                "confidence": 0.9,
                "alternatives": [
                    { "value": true, "p": 0.9 },
                    { "value": false, "p": 0.1 }
                ]
            })),
        },
    );
    let fp_sym = eval.arena_mut().intern_symbol("fp");
    let fp_val = eval.arena_mut().alloc_string("/work");
    eval.arena_mut().attach_extension(
        fp_val,
        ExtEntry {
            tag: fp_tag,
            payload: ExtPayload::Json(json!({ "verified": true })),
        },
    );
    let child = eval.envs_mut().alloc_frame(Some(scope.current_frame()));
    eval.envs_mut().bind_once(child, jb_sym, jb_val, "jb").unwrap();
    eval.envs_mut().bind_once(child, fp_sym, fp_val, "fp").unwrap();
    scope.commit_turn(eval.envs_mut(), child, true);

    // `(if jb 'yes 'no)` uses base truthiness (`#t`).
    let branch_t = eval_turn(&mut eval, &mut scope, "(if jb 'yes 'no)").unwrap();
    assert_eq!(eval.arena().format_datum(branch_t), "yes");

    // `(not jb)` returns `#f` carrying the flipped JevBool alternatives!
    let negated = eval_turn(&mut eval, &mut scope, "(not jb)").unwrap();
    assert_eq!(eval.arena().as_bool(negated), Some(false));
    let neg_ext = eval.arena().extension_of(negated).expect("JevBool preserved across not");
    assert_eq!(neg_ext.tag, jev_tag);
    if let ExtPayload::Json(v) = &neg_ext.payload {
        assert_eq!(v["alternatives"][0]["value"], false);
        assert_eq!(v["alternatives"][1]["value"], true);
    } else {
        panic!("expected JSON payload");
    }

    // `FilePath` has `DropOnDerive`: `string-append` drops its extension tag.
    let derived = eval_turn(&mut eval, &mut scope, r#"(string-append fp "/README.md")"#).unwrap();
    assert_eq!(eval.arena().as_string(derived), Some("/work/README.md"));
    assert!(eval.arena().extension_of(derived).is_none());
}

#[test]
fn provenance_unioning_across_pure_ops() {
    let (mut eval, mut scope) = build_default_eval(true);

    let p1 = eval.arena_mut().prov.mint(1);
    let p2 = eval.arena_mut().prov.mint(2);
    let a_raw = eval.arena_mut().alloc_exact(AExact::from_int(10).unwrap());
    let b_raw = eval.arena_mut().alloc_exact(AExact::from_int(32).unwrap());
    let a = eval.arena_mut().with_provenance(a_raw, p1);
    let b = eval.arena_mut().with_provenance(b_raw, p2);

    let a_sym = eval.arena_mut().intern_symbol("a");
    let b_sym = eval.arena_mut().intern_symbol("b");
    let child = eval.envs_mut().alloc_frame(Some(scope.current_frame()));
    eval.envs_mut().bind_once(child, a_sym, a, "a").unwrap();
    eval.envs_mut().bind_once(child, b_sym, b, "b").unwrap();
    scope.commit_turn(eval.envs_mut(), child, true);

    let sum = eval_turn(&mut eval, &mut scope, "(+ (* a 1) b)").unwrap();
    assert_eq!(eval.arena().as_exact(sum), Some(AExact::from_int(42).unwrap()));
    let members = eval.arena().prov.members(eval.arena().prov(sum));
    assert_eq!(members, vec![1, 2]);
}

// ── 7. Additional R7RS special forms & step budget ───────────────────────────

#[test]
fn r7rs_special_forms_quasiquote_do_cond_case_letrec_delay_force() {
    let (mut eval, mut scope) = build_default_eval(false);

    let qq = eval_turn(
        &mut eval,
        &mut scope,
        r#"
        (let ((x 2) (xs '(3 4)))
          `(1 ,x ,@xs 5))
        "#,
    )
    .unwrap();
    assert_eq!(eval.arena().format_datum(qq), "(1 2 3 4 5)");

    let do_res = eval_turn(
        &mut eval,
        &mut scope,
        r#"
        (do ((i 0 (+ i 1))
             (s 0 (+ s i)))
            ((= i 5) s))
        "#,
    )
    .unwrap();
    assert_eq!(eval.arena().as_exact(do_res), Some(AExact::from_int(10).unwrap()));

    let cond_arrow = eval_turn(
        &mut eval,
        &mut scope,
        r#"
        (cond
          ((assq 'b '((a 1) (b 2))) => cadr)
          (else 0))
        "#,
    )
    .unwrap();
    assert_eq!(eval.arena().as_exact(cond_arrow), Some(AExact::from_int(2).unwrap()));

    let case_res = eval_turn(
        &mut eval,
        &mut scope,
        r#"
        (case (* 2 3)
          ((2 3 5 7) 'prime)
          ((1 4 6 8 9) 'composite)
          (else 'other))
        "#,
    )
    .unwrap();
    assert_eq!(eval.arena().format_datum(case_res), "composite");

    let letrec_res = eval_turn(
        &mut eval,
        &mut scope,
        r#"
        (letrec ((even-f (lambda (n) (if (= n 0) #t (odd-f (- n 1)))))
                 (odd-f  (lambda (n) (if (= n 0) #f (even-f (- n 1))))))
          (list (even-f 10) (odd-f 10)))
        "#,
    )
    .unwrap();
    assert_eq!(eval.arena().format_datum(letrec_res), "(#t #f)");

    let kw_res = eval_turn(&mut eval, &mut scope, "(:b {:a 1 :b 42})").unwrap();
    assert_eq!(eval.arena().as_exact(kw_res), Some(AExact::from_int(42).unwrap()));

    // `delay`/`delay-force` are intentionally NOT kernel special forms; they resolve through the
    // environment so capability rosters (e.g. `arrival-stdlib`) can enforce the purity door.
    assert!(eval_turn(&mut eval, &mut scope, "(delay (+ 20 22))").is_err());

    // Step budget exceeded returns BudgetExceeded cleanly.
    let raw = read_program("(let loop ((n 1000)) (if (= n 0) 0 (loop (- n 1))))", eval.arena_mut())
        .unwrap();
    let exp = expand_program(&raw, eval.arena_mut()).unwrap();
    eval.start_turn(&scope, &exp.forms);
    match eval.step_until_yield(Some(50)) {
        StepOutcome::Err(err) => assert!(matches!(err, ArrivalError::BudgetExceeded { .. })),
        other => panic!("expected BudgetExceeded, got {other:?}"),
    }
}

#[test]
fn provenance_preserved_on_empty_list_map_filter_fold() {
    let mut arena = ValueArena::new();
    let core = CapabilityNode::rust(core_capability());
    let tagged_empty_cap = CapabilityNode::rust(
        RustCapability::define("test/tagged-empty")
            .native_pure(
                "tagged-empty",
                0,
                Some(0),
                Arc::new(|ctx, _| {
                    let p = ctx.arena.prov.mint(9);
                    let tagged = ctx.arena.with_provenance(ValueArena::NIL_ID, p);
                    Ok(NativeOutcome::Value(StampedValue::unstamped(tagged)))
                }),
            )
            .build(),
    );
    let vocab = Vocabulary::assemble(
        &[core, tagged_empty_cap],
        &mut arena,
        Arc::new(ExtensionRegistry::new()),
    )
    .expect("assemble");
    let (mut eval, mut scope) = Evaluator::from_vocabulary(&vocab, arena, true);

    let mapped = eval_turn(&mut eval, &mut scope, "(map (lambda (x) x) (tagged-empty))").unwrap();
    assert_eq!(eval.arena().prov.members(eval.arena().prov(mapped)), vec![9]);

    let filtered = eval_turn(&mut eval, &mut scope, "(filter (lambda (x) #t) (tagged-empty))").unwrap();
    assert_eq!(eval.arena().prov.members(eval.arena().prov(filtered)), vec![9]);

    let folded = eval_turn(&mut eval, &mut scope, "(fold + 0 (tagged-empty))").unwrap();
    assert_eq!(eval.arena().prov.members(eval.arena().prov(folded)), vec![9]);
}

#[test]
fn host_call_budget_limits_live_yields_and_error_exposes_symbol() {
    let mut arena = ValueArena::new();
    let core = CapabilityNode::rust(core_capability());
    let host_cap = CapabilityNode::host(
        HostCapabilitySpec::define("test/host-budget")
            .host_fn(HostFnSpec::new(
                1,
                "ping",
                0,
                Some(0),
                false,
                SymbolContractManifest::source_fn("ping", true),
            ))
            .build(),
    );
    let vocab = Vocabulary::assemble(
        &[core, host_cap],
        &mut arena,
        Arc::new(ExtensionRegistry::new()),
    )
    .expect("assemble");
    let (mut eval, mut scope) = Evaluator::from_vocabulary(&vocab, arena, false);

    // Structured `symbol()` accessor on UnboundVariable (no regex parsing needed).
    let err = eval_turn(&mut eval, &mut scope, "missing-var").unwrap_err();
    assert_eq!(err.symbol(), Some("missing-var"));

    // Allow at most 2 host calls; the 3rd must raise E-HOST-CALL-BUDGET.
    eval.set_host_call_budget(Some(2));
    let raw = read_program("(begin (ping) (ping) (ping))", eval.arena_mut()).unwrap();
    let exp = expand_program(&raw, eval.arena_mut()).unwrap();
    eval.start_turn(&scope, &exp.forms);

    for expected_calls in 1..=2 {
        match eval.step_until_yield(None) {
            StepOutcome::YieldHostCall { host_fn_id: 1, .. } => {
                assert_eq!(eval.host_calls(), expected_calls);
                let ok = eval.arena_mut().alloc_exact(AExact::from_int(1).unwrap());
                eval.resume_with_value(ok).unwrap();
            }
            other => panic!("expected YieldHostCall #{expected_calls}, got {other:?}"),
        }
    }
    match eval.step_until_yield(None) {
        StepOutcome::Err(err) => assert_eq!(err.code(), "E-HOST-CALL-BUDGET"),
        other => panic!("expected E-HOST-CALL-BUDGET on 3rd call, got {other:?}"),
    }
}
