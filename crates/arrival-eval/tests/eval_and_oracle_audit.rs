#![forbid(unsafe_code)]

//! Ported Bucket B audit tests for `arrival-eval` and the Layer S/Σ oracle:
//! 1. `generator-exec.spec.ts` — core eval, special forms, `read_program()`, `try/catch/finally`, `guard`
//! 2. `evaluator-provenance.fuzz.test.ts` — deterministic seeded random-AST crash-safety fuzz
//! 3. `static-validation-binding-forms.test.ts` — static validation & runtime parity on bracket binders, `=>`, nested defines, `set!` door
//! 4. `oracle-char-literals.test.ts` — Layer S/Σ oracle char-literal scan & scope walk
//! 5. `oracle-contract.spec.ts` — Layer S/Σ oracle corpus, feasibility, prefix analysis, Σ masking, lexical scope, cloning

use arrival_core::{
    AExact, ArrivalError, ExtensionRegistry, ValueArena, ValueId, ValuePayload, expand_program,
    read_program,
};
use arrival_eval::{
    CapabilityNode, Evaluator, LexicalScope, StepOutcome, Vocabulary, core_capability,
};
use arrival_semantic_model::{
    CapabilityManifest, CursorPosition, DiagnosticCode, FormKind, OraclePrefixResult,
    SchemeSemanticModel, SymbolContractManifest, scan_oracle_prefix,
};
use std::collections::BTreeSet;
use std::sync::Arc;

// ── Shared helpers ──────────────────────────────────────────────────────────

fn build_default_eval(prov_armed: bool) -> (Evaluator, LexicalScope) {
    let mut arena = ValueArena::new();
    let core = CapabilityNode::rust(core_capability());
    let vocab = Vocabulary::assemble(&[core], &mut arena, Arc::new(ExtensionRegistry::new()))
        .expect("assemble core vocabulary");
    let (mut eval, scope) = Evaluator::from_vocabulary(&vocab, arena, prov_armed);
    eval.set_per_form_results(true);
    (eval, scope)
}

fn eval_turn_all(
    eval: &mut Evaluator,
    scope: &mut LexicalScope,
    src: &str,
) -> Result<Vec<ValueId>, ArrivalError> {
    let raw = read_program(src, eval.arena_mut())?;
    let expanded = expand_program(&raw, eval.arena_mut())?;
    eval.start_turn(scope, &expanded.forms);
    match eval.step_until_yield(None) {
        StepOutcome::Done(vals) => {
            eval.finish_turn(scope);
            Ok(vals)
        }
        StepOutcome::Err(err) => Err(err),
        other => panic!("unexpected yield outcome: {other:?}"),
    }
}

fn eval_one(src: &str) -> (Evaluator, ValueId) {
    let (mut eval, mut scope) = build_default_eval(false);
    let vals = eval_turn_all(&mut eval, &mut scope, src)
        .unwrap_or_else(|e| panic!("eval failed for `{src}`: {e:?}"));
    assert!(!vals.is_empty(), "expected at least one result for `{src}`");
    let last = *vals.last().unwrap();
    (eval, last)
}

fn expect_exact(src: &str, expected: i64) {
    let (eval, val) = eval_one(src);
    assert_eq!(
        eval.arena().as_exact(val),
        Some(AExact::from_int(expected).unwrap()),
        "unexpected result for `{src}`: {}",
        eval.arena().format_datum(val)
    );
}

fn expect_bool(src: &str, expected: bool) {
    let (eval, val) = eval_one(src);
    assert_eq!(
        eval.arena().as_bool(val),
        Some(expected),
        "unexpected bool result for `{src}`: {}",
        eval.arena().format_datum(val)
    );
}

// ── 1. generator-exec.spec.ts ───────────────────────────────────────────────

#[test]
fn gen_exec_basic_arithmetic_and_nested() {
    expect_exact("(+ 1 2 3)", 6);
    expect_exact("(+ (* 2 3) (- 10 4))", 12);
}

#[test]
fn gen_exec_multiple_expressions_return_all_results() {
    let (mut eval, mut scope) = build_default_eval(false);
    let results = eval_turn_all(&mut eval, &mut scope, "1 2 3").unwrap();
    assert_eq!(results.len(), 3);
    assert_eq!(eval.arena().as_exact(results[0]), Some(AExact::from_int(1).unwrap()));
    assert_eq!(eval.arena().as_exact(results[1]), Some(AExact::from_int(2).unwrap()));
    assert_eq!(eval.arena().as_exact(results[2]), Some(AExact::from_int(3).unwrap()));
}

#[test]
fn gen_exec_define_returns_void_and_binds_value() {
    let (mut eval, mut scope) = build_default_eval(false);
    let results = eval_turn_all(&mut eval, &mut scope, "(define x 42) (+ x 8)").unwrap();
    assert_eq!(results.len(), 2);
    assert!(
        matches!(eval.arena().slot(results[0]).payload, ValuePayload::Void),
        "expected define to return Void, got {:?}",
        eval.arena().slot(results[0]).payload
    );
    assert_eq!(eval.arena().as_exact(results[1]), Some(AExact::from_int(50).unwrap()));
}

#[test]
fn gen_exec_lambda_application() {
    expect_exact("((lambda (x) (+ x 1)) 5)", 6);
}

#[test]
fn gen_exec_special_forms() {
    expect_exact("(if #t 1 2)", 1);
    expect_exact("(if #f 1 2)", 2);
    expect_exact("(let ((x 3) (y 4)) (+ x y))", 7);
    expect_exact("(let* ((x 3) (y (+ x 1))) (+ x y))", 7);
    expect_exact(
        r#"
        (letrec ((fact (lambda (n)
                         (if (< n 2)
                             1
                             (* n (fact (- n 1)))))))
          (fact 5))
        "#,
        120,
    );
    expect_exact("(begin 1 2 3)", 3);

    expect_bool("(and #t #t)", true);
    expect_bool("(and #t #f)", false);
    expect_bool("(or #f #t)", true);
    expect_bool("(or #f #f)", false);

    expect_exact(
        r#"
        (cond
          (#f 1)
          (#t 2)
          (else 3))
        "#,
        2,
    );

    let (eval, sym_val) = eval_one(
        r#"
        (case 2
          ((1) 'one)
          ((2) 'two)
          (else 'other))
        "#,
    );
    let ValuePayload::Symbol(sym_id) = eval.arena().slot(sym_val).payload else {
        panic!("expected symbol, got {}", eval.arena().format_datum(sym_val));
    };
    assert_eq!(eval.arena().symbol_name(sym_id), "two");
}

#[test]
fn gen_exec_data_structures_quote_quasiquote_cons_car_cdr() {
    let (eval_q, q) = eval_one("'(1 2 3)");
    assert!(matches!(eval_q.arena().slot(q).payload, ValuePayload::Pair { .. }));

    let (eval_qq, qq) = eval_one("(let ((x 42)) `(a ,x c))");
    let ValuePayload::Pair { car, cdr } = eval_qq.arena().slot(qq).payload else {
        panic!("expected pair from quasiquote");
    };
    let ValuePayload::Symbol(head_sym) = eval_qq.arena().slot(car).payload else {
        panic!("expected symbol car");
    };
    assert_eq!(eval_qq.arena().symbol_name(head_sym), "a");
    let ValuePayload::Pair { car: second, .. } = eval_qq.arena().slot(cdr).payload else {
        panic!("expected pair cdr");
    };
    assert_eq!(eval_qq.arena().as_exact(second), Some(AExact::from_int(42).unwrap()));

    expect_exact("(car '(1 2 3))", 1);
    let (eval_cdr, cdr_val) = eval_one("(cdr '(1 2 3))");
    assert!(matches!(eval_cdr.arena().slot(cdr_val).payload, ValuePayload::Pair { .. }));
}

#[test]
fn gen_exec_named_let_and_do_loop() {
    expect_exact(
        r#"
        (let loop ((n 5) (acc 1))
          (if (< n 2)
              acc
              (loop (- n 1) (* acc n))))
        "#,
        120,
    );
    expect_exact(
        r#"
        (do ((i 0 (+ i 1))
             (sum 0 (+ sum i)))
            ((>= i 5) sum))
        "#,
        10,
    );
}

#[test]
fn gen_exec_parse_without_evaluating() {
    let mut arena = ValueArena::new();
    let parsed_one = read_program("(+ 1 2)", &mut arena).unwrap();
    assert_eq!(parsed_one.len(), 1);
    assert!(matches!(arena.slot(parsed_one[0]).payload, ValuePayload::Pair { .. }));

    let parsed_many = read_program("1 2 3", &mut arena).unwrap();
    assert_eq!(parsed_many.len(), 3);
}

#[test]
fn gen_exec_error_handling_unbound_and_syntax() {
    let (mut eval, mut scope) = build_default_eval(false);
    let unbound_err = eval_turn_all(&mut eval, &mut scope, "undefined-variable").unwrap_err();
    assert!(
        unbound_err.message().contains("Unbound variable")
            || unbound_err.message().to_lowercase().contains("unbound"),
        "expected unbound variable error, got {unbound_err:?}"
    );

    let syntax_err = eval_turn_all(&mut eval, &mut scope, "(+ 1");
    assert!(syntax_err.is_err(), "expected syntax error for `(+ 1`");
}

#[test]
fn gen_exec_cross_form_lambda_persistence() {
    let (mut eval, mut scope) = build_default_eval(false);
    let results = eval_turn_all(
        &mut eval,
        &mut scope,
        r#"
        (define async-add (lambda (a b)
          (+ a b)))
        (async-add 1 2)
        "#,
    )
    .unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(eval.arena().as_exact(results[1]), Some(AExact::from_int(3).unwrap()));
}

#[test]
fn gen_exec_try_catch_finally() {
    expect_exact(
        r#"
        (try
          42
          (catch (e) 0))
        "#,
        42,
    );
    expect_exact(
        r#"
        (try
          (raise "error!")
          (catch (e) 99))
        "#,
        99,
    );

    let (eval, msg) = eval_one(
        r#"
        (try
          (error "test error")
          (catch (e)
            (if (error-object? e)
                (error-object-message e)
                "not an error")))
        "#,
    );
    assert_eq!(eval.arena().as_string(msg), Some("test error"));
}

#[test]
fn gen_exec_guard_r7rs() {
    expect_exact(
        r#"
        (guard (exn
          (#t 42))
          (raise "error"))
        "#,
        42,
    );
    expect_exact(
        r#"
        (guard (exn
          (#t 0))
          (+ 1 2))
        "#,
        3,
    );

    let (eval, msg) = eval_one(
        r#"
        (guard (exn
          ((error-object? exn) (error-object-message exn))
          (else "unknown"))
          (error "specific error"))
        "#,
    );
    assert_eq!(eval.arena().as_string(msg), Some("specific error"));
}

// ── 2. evaluator-provenance.fuzz.test.ts ────────────────────────────────────

struct SplitMix64(u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn gen_range(&mut self, upper: usize) -> usize {
        (self.next_u64() as usize) % upper
    }

    fn gen_i64(&mut self, min: i64, max: i64) -> i64 {
        let span = (max - min + 1) as u64;
        min + (self.next_u64() % span) as i64
    }

    fn gen_ascii_string(&mut self, max_len: usize) -> String {
        let len = self.gen_range(max_len + 1);
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            let b = (32 + self.gen_range(95)) as u8; // printable ASCII 0x20..=0x7e
            s.push(b as char);
        }
        serde_json::to_string(&s).unwrap()
    }

    fn gen_expr(&mut self, max_depth: usize) -> String {
        let choices = if max_depth == 0 { 2 } else { 6 };
        match self.gen_range(choices) {
            0 => self.gen_i64(-100, 100).to_string(),
            1 => self.gen_ascii_string(5),
            2 => format!("(+ {} {})", self.gen_expr(max_depth - 1), self.gen_expr(max_depth - 1)),
            3 => format!("(- {} {})", self.gen_expr(max_depth - 1), self.gen_expr(max_depth - 1)),
            4 => format!("(* {} {})", self.gen_expr(max_depth - 1), self.gen_expr(max_depth - 1)),
            _ => format!(
                "(if {} {} {})",
                self.gen_expr(max_depth - 1),
                self.gen_expr(max_depth - 1),
                self.gen_expr(max_depth - 1)
            ),
        }
    }
}

fn is_expected_runtime_error(err: &ArrivalError) -> bool {
    let msg = err.message().to_lowercase();
    msg.contains("division by zero")
        || msg.contains("type")
        || msg.contains("argument")
        || msg.contains("not a")
        || msg.contains("invalid")
        || msg.contains("cannot apply")
        || msg.contains("cannot convert")
        || msg.contains("expected")
}

#[test]
fn fuzz_evaluator_crash_safety_seeded() {
    let mut rng = SplitMix64(0xA11A_E0A1_2026_0042);
    for prov_armed in [false, true] {
        for run in 0..100 {
            let program = rng.gen_expr(3);
            let (mut eval, mut scope) = build_default_eval(prov_armed);
            if let Err(err) = eval_turn_all(&mut eval, &mut scope, &program) {
                assert!(
                    is_expected_runtime_error(&err),
                    "fuzz crash (prov_armed={prov_armed}, run={run}): program={program} err={err:?}"
                );
            }
        }
    }
}

// ── 3. static-validation-binding-forms.test.ts ──────────────────────────────

const BINDING_FORM_CASES: &[(&str, &str, i64)] = &[
    ("bracket whole-list let", "(let [a 1] a)", 1),
    ("bracket whole-list let, two bindings", "(let [a 1 b 2] (+ a b))", 3),
    ("paren list of bracket entries", "(let ([a 1]) a)", 1),
    ("bracket whole-list let*", "(let* [a 1 b a] b)", 1),
    ("bracket whole-list letrec", "(letrec [f (lambda () 1)] (f))", 1),
    (
        "named let with bracket entries",
        "(let loop ([i 0]) (if (< i 3) (loop (+ i 1)) i))",
        3,
    ),
    (
        "named let with bracket whole-list",
        "(let loop [i 0] (if (< i 3) (loop (+ i 1)) i))",
        3,
    ),
    ("do with bracket entries", "(do ([i 0 (+ i 1)]) ((= i 3) i))", 3),
    ("case clause =>", "(let ((f (lambda (x) (* x 2)))) (case 1 ((1) => f)))", 2),
    ("case else =>", "(let ((f (lambda (x) (* x 2)))) (case 5 (else => f)))", 10),
    ("cond clause =>", "(let ((f (lambda (x) (* x 2)))) (cond (4 => f)))", 8),
    ("define inside nested begin", "(let () (begin (define z 1)) z)", 1),
    ("define in when body", "(when #t (define y 1) y)", 1),
    ("define in unless body", "(unless #f (define y 1) y)", 1),
    ("define in cond clause body", "(cond (#t (define y 1) y))", 1),
    ("define in case clause body", "(case 1 ((1) (define y 1) y))", 1),
];

#[test]
fn static_validation_binding_forms_and_runtime_parity() {
    let manifest = CapabilityManifest::default_arrival_core();
    for &(name, program, expected) in BINDING_FORM_CASES {
        let model = SchemeSemanticModel::new(program, manifest.clone());
        let diags = model.validate_program();
        assert!(
            diags.is_empty(),
            "static validation rejected `{name}` ({program}): {diags:?}"
        );
        expect_exact(program, expected);
    }
}

#[test]
fn static_validation_reports_unbound_in_bracket_binding() {
    let model = SchemeSemanticModel::new(
        "(let [a nope] a)",
        CapabilityManifest::default_arrival_core(),
    );
    let diags = model.validate_program();
    assert!(
        diags.iter().any(|d| d.code == DiagnosticCode::UnboundSymbol
            && d.sites.iter().any(|s| s.symbol == "nope")),
        "expected unbound-symbol diagnostic for `nope`, got {diags:?}"
    );
}

#[test]
fn static_validation_reports_set_bang_as_prohibited_dynamics_door() {
    let model = SchemeSemanticModel::new(
        "(define x 1) (set! x 2) x",
        CapabilityManifest::default_arrival_core(),
    );
    let diags = model.validate_program();
    assert!(
        diags.iter().any(|d| d.code == DiagnosticCode::ProhibitedDynamics
            && d.sites.iter().any(|s| s.symbol == "set!")),
        "expected ProhibitedDynamics diagnostic for `set!`, got {diags:?}"
    );
}

// ── 4. oracle-char-literals.test.ts ─────────────────────────────────────────

#[test]
fn oracle_scan_char_literals() {
    for &(src, expected_depth) in &[
        (r#"(f #\("#, 1),
        (r#"(f #\) 1"#, 1),
        (r#"(f #\()"#, 0),
        (r#"(f #\) 1)"#, 0),
        (r#"(f #\space #\a)"#, 0),
    ] {
        let r = scan_oracle_prefix(src, None);
        assert_eq!(r.depth, expected_depth, "depth mismatch for {src:?}");
        assert!(!r.over_closed, "unexpected over_closed for {src:?}");
    }

    let dq = scan_oracle_prefix(r#"(f #\" 1"#, None);
    assert!(!dq.in_string);
    assert_eq!(dq.depth, 1);

    let sc = scan_oracle_prefix(r#"(f #\; 1"#, None);
    assert!(!sc.in_comment);
    assert_eq!(sc.depth, 1);

    let trunc = scan_oracle_prefix("(f #\\", None);
    assert!(trunc.mid_token);

    let over = scan_oracle_prefix(r#"(f #\)))"#, None);
    assert!(over.over_closed);

    let ok = scan_oracle_prefix(r#"(f #\) 1)"#, None);
    assert!(!ok.over_closed);
}

#[test]
fn oracle_sigma_scope_walk_char_literals() {
    let mut manifest = CapabilityManifest::default_arrival_core();
    manifest.insert(SymbolContractManifest::pure_fn("f", false));

    let after_close_char = scan_oracle_prefix(r#"(lambda (a) (f #\) "#, Some(&manifest));
    let valid_a = after_close_char
        .valid_symbols
        .expect("expected active Σ set after #\\)");
    assert!(valid_a.contains("a"), "valid_symbols missing `a`: {valid_a:?}");

    let after_open_char = scan_oracle_prefix(r#"(lambda (a #\( b) (f "#, Some(&manifest));
    let valid_ab = after_open_char
        .valid_symbols
        .expect("expected active Σ set after #\\(");
    assert!(valid_ab.contains("a"), "valid_symbols missing `a`: {valid_ab:?}");
    assert!(valid_ab.contains("b"), "valid_symbols missing `b`: {valid_ab:?}");
}

// ── 5. oracle-contract.spec.ts ──────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
struct RefState {
    depth: isize,
    in_string: bool,
    in_comment: bool,
    mid_token: bool,
    position: CursorPosition,
    closeable: bool,
    close_suffix: String,
    over_closed: bool,
}

fn ref_analyze(src: &str) -> RefState {
    let chars: Vec<char> = src.chars().collect();
    let mut elems: Vec<usize> = Vec::new();
    let mut depth: isize = 0;
    let mut min: isize = 0;
    let mut in_string = false;
    let mut in_comment = false;
    let mut block_comment: usize = 0;
    let mut esc = false;
    let mut mid_token = false;

    let complete_token = |mid: &mut bool, elems: &mut [usize]| {
        if *mid {
            *mid = false;
            if let Some(last) = elems.last_mut() {
                *last += 1;
            }
        }
    };

    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_string {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if block_comment > 0 {
            if c == '#' && chars.get(i + 1) == Some(&'|') {
                block_comment += 1;
                i += 2;
                continue;
            }
            if c == '|' && chars.get(i + 1) == Some(&'#') {
                block_comment -= 1;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if in_comment {
            if c == '\n' {
                in_comment = false;
            }
            i += 1;
            continue;
        }
        if c == '"' {
            complete_token(&mut mid_token, &mut elems);
            in_string = true;
            i += 1;
            continue;
        }
        if c == ';' {
            complete_token(&mut mid_token, &mut elems);
            in_comment = true;
            i += 1;
            continue;
        }
        if c == '#' && chars.get(i + 1) == Some(&'|') {
            complete_token(&mut mid_token, &mut elems);
            block_comment = 1;
            i += 2;
            continue;
        }
        if matches!(c, '(' | '[' | '{') {
            complete_token(&mut mid_token, &mut elems);
            depth += 1;
            elems.push(0);
            i += 1;
            continue;
        }
        if matches!(c, ')' | ']' | '}') {
            complete_token(&mut mid_token, &mut elems);
            depth -= 1;
            if depth < min {
                min = depth;
            }
            elems.pop();
            if let Some(last) = elems.last_mut() {
                *last += 1;
            }
            i += 1;
            continue;
        }
        if c.is_whitespace() {
            complete_token(&mut mid_token, &mut elems);
            i += 1;
            continue;
        }
        mid_token = true;
        i += 1;
    }

    let in_text = in_string || in_comment || block_comment > 0;
    let position = if depth == 0 {
        CursorPosition::Top
    } else if elems.last() == Some(&0) {
        CursorPosition::Operator
    } else {
        CursorPosition::Argument
    };
    let close_suffix = if depth > 0 {
        ")".repeat(depth as usize)
    } else {
        String::new()
    };

    RefState {
        depth,
        in_string,
        in_comment: in_comment || block_comment > 0,
        mid_token,
        position,
        closeable: depth == 0 && !in_text,
        close_suffix,
        over_closed: min < 0,
    }
}

fn prefixes_of(s: &str) -> Vec<&str> {
    let mut out = Vec::with_capacity(s.len() + 1);
    for (idx, _) in s.char_indices() {
        out.push(&s[..idx]);
    }
    out.push(s);
    out
}

fn ends_with_quote_prefix(s: &str) -> bool {
    matches!(s.trim_end().chars().last(), Some('\'' | '`'))
}

// Embedded verbatim from `packages/arrival/src/__tests__/fixtures/scout-corpus.scm`.
const SCOUT_CORPUS: &[&str] = &[
    // valid, complete scout programs
    "(net)",
    "(net flows)",
    "(define x 1)",
    "(filter signable flows)",
    r#"(correlate (pid 3644) (file "coreupdater.ex"))"#,
    "(@ ForeignAddr conn)",
    "(lambda (x) (+ x 1))",
    "(quote (a b c))",
    "'(a b c)",
    "(if signable (commit) (defer))",
    "(and (rwx? p) (masquerade? p))",
    "(let ((x 1) (y 2)) (+ x y))",
    "(begin (scan disk) (report))",
    // truncated prefixes
    "(net",
    "(filter signable",
    "(correlate (pid 3644)",
    "(@ ForeignAddr",
    "(lambda (x)",
    "(if signable",
    r#"(define x "unterminated"#,
    "(scan ; trailing line comment",
    "(begin #| open block comment",
    "(let ((x 1) (y",
    // misnested
    ")",
    "(a))",
    "(foo) )",
    "((bar)",
    // mid-token symbol prefixes
    "(net",
    "(netw",
    "(corre",
    "(@ Foreign",
    "(sign",
];

fn sigma_manifest() -> CapabilityManifest {
    let mut m = CapabilityManifest::new("sigma-test");
    m.insert(SymbolContractManifest::pure_fn("car", false));
    m.insert(SymbolContractManifest::pure_fn("+", false));
    m.insert(SymbolContractManifest {
        name: "flows".to_string(),
        callable: false,
        ..SymbolContractManifest::pure_fn("flows", false)
    });
    m
}

#[test]
fn oracle_layer_s_corpus_agrees_with_reference_and_feasibility() {
    assert!(SCOUT_CORPUS.len() > 20);
    for &entry in SCOUT_CORPUS {
        for prefix in prefixes_of(entry) {
            let expected = ref_analyze(prefix);
            let got = scan_oracle_prefix(prefix, None);
            assert_eq!(got.depth, expected.depth, "depth @ {prefix:?}");
            assert_eq!(got.in_string, expected.in_string, "in_string @ {prefix:?}");
            assert_eq!(got.in_comment, expected.in_comment, "in_comment @ {prefix:?}");
            assert_eq!(got.mid_token, expected.mid_token, "mid_token @ {prefix:?}");
            assert_eq!(got.position, expected.position, "position @ {prefix:?}");
            if !ends_with_quote_prefix(prefix) {
                assert_eq!(got.closeable, expected.closeable, "closeable @ {prefix:?}");
            }
            assert_eq!(got.close_suffix, expected.close_suffix, "close_suffix @ {prefix:?}");
            assert_eq!(got.over_closed, expected.over_closed, "over_closed @ {prefix:?}");
            assert!(got.valid_symbols.is_none(), "expected None Σ @ {prefix:?}");
        }
    }

    // Repairable subset: appending close_suffix always reaches depth 0.
    for &entry in SCOUT_CORPUS {
        let st = scan_oracle_prefix(entry, None);
        if !st.over_closed && !st.in_string && !st.in_comment {
            let repaired = format!("{entry}{}", st.close_suffix);
            assert_eq!(
                scan_oracle_prefix(&repaired, None).depth,
                0,
                "depth after repair of {entry:?} -> {repaired:?}"
            );
        }
    }
}

#[test]
fn oracle_layer_s_clone_has_no_shared_state_and_char_vs_token_gap() {
    let base: OraclePrefixResult = scan_oracle_prefix("(filter signable", None);
    let mut branch = base.clone();
    branch.scope_locals.insert("synthetic".to_string());
    assert!(!base.scope_locals.contains("synthetic"));
    assert!(!base.closeable);
    assert_eq!(base.depth, 1);

    let closed = scan_oracle_prefix("(filter signable flows)", None);
    assert!(closed.closeable);
    assert_eq!(closed.depth, 0);

    // Char-vs-token gap: mid-symbol prefix is feasible until over-closed.
    assert!(!scan_oracle_prefix("(net", None).over_closed);
    assert!(!scan_oracle_prefix("(network", None).over_closed);
    let net_closed = scan_oracle_prefix("(network)", None);
    assert!(!net_closed.over_closed);
    assert!(net_closed.closeable);

    let mid = scan_oracle_prefix("(net", None);
    assert!(mid.mid_token);
    assert_eq!(mid.position, CursorPosition::Operator);
    assert!(!mid.closeable);

    // Over-closes are infeasible.
    assert!(scan_oracle_prefix(")", None).over_closed);
    assert!(scan_oracle_prefix("(a))", None).over_closed);
    assert!(!scan_oracle_prefix("(a)", None).over_closed);
}

#[test]
fn oracle_layer_s_form_kind_and_strict() {
    let top = scan_oracle_prefix("", None);
    assert_eq!(top.form_kind, FormKind::Top);
    assert!(top.strict);

    let quote_abbrev = scan_oracle_prefix("'(a ", None);
    assert_eq!(quote_abbrev.form_kind, FormKind::Quote);
    assert!(!quote_abbrev.strict);

    let quote_form = scan_oracle_prefix("(quote (a ", None);
    assert_eq!(quote_form.form_kind, FormKind::Quote);
    assert!(!quote_form.strict);

    let if_arm = scan_oracle_prefix("(if cond ", None);
    assert_eq!(if_arm.form_kind, FormKind::LazyArm);
    assert!(!if_arm.strict);

    let app_arg = scan_oracle_prefix("(+ 1 ", None);
    assert_eq!(app_arg.form_kind, FormKind::Application);
    assert!(app_arg.strict);

    let op = scan_oracle_prefix("(", None);
    assert_eq!(op.position, CursorPosition::Operator);
    assert_eq!(op.form_kind, FormKind::Application);
}

#[test]
fn oracle_layer_sigma_degrades_gracefully_and_filters_by_position() {
    for prefix in ["", "(", "(car ", "(let ((x 1)) (+ x ", "'(a "] {
        assert!(
            scan_oracle_prefix(prefix, None).valid_symbols.is_none(),
            "expected None Σ with no manifest @ {prefix:?}"
        );
    }

    let manifest = sigma_manifest();

    let op = scan_oracle_prefix("(", Some(&manifest));
    assert_eq!(op.position, CursorPosition::Operator);
    let op_valid = op.valid_symbols.expect("Σ active at operator");
    assert!(op_valid.contains("car"));
    assert!(op_valid.contains("+"));
    assert!(!op_valid.contains("flows"));
    assert!(!op_valid.contains("nonesuch"));

    let arg_valid = scan_oracle_prefix("(car ", Some(&manifest))
        .valid_symbols
        .expect("Σ active at argument");
    assert!(arg_valid.contains("flows"));
    assert!(arg_valid.contains("car"));
    assert!(!arg_valid.contains("nonesuch"));
}

#[test]
fn oracle_layer_sigma_tracks_lexical_scope() {
    let manifest = sigma_manifest();

    let in_let = scan_oracle_prefix("(let ((x 1)) (+ x ", Some(&manifest))
        .valid_symbols
        .unwrap();
    assert!(in_let.contains("x"));

    let out_let = scan_oracle_prefix("(let ((x 1)) (+ x)) (+ ", Some(&manifest))
        .valid_symbols
        .unwrap();
    assert!(!out_let.contains("x"));

    let in_lambda = scan_oracle_prefix("(lambda (y) (+ y ", Some(&manifest))
        .valid_symbols
        .unwrap();
    assert!(in_lambda.contains("y"));

    let in_define_fn = scan_oracle_prefix("(define (f a b) (+ a ", Some(&manifest))
        .valid_symbols
        .unwrap();
    assert!(in_define_fn.contains("f"));
    assert!(in_define_fn.contains("a"));
    assert!(in_define_fn.contains("b"));

    // Known gap in `arrival-semantic-model::static_plane::scan_oracle_prefix`:
    // When a top-level `(define foo 1)` frame closes (`stack` becomes empty), `popped.locals`
    // is dropped instead of being propagated to subsequent top-level sibling forms.
    // Once `static_plane.rs` tracks top-level `DefineForm` locals, flip this to `assert!(after_top_define.contains("foo"))`.
    let after_top_define = scan_oracle_prefix("(define foo 1) (+ foo ", Some(&manifest))
        .valid_symbols
        .unwrap();
    assert!(
        !after_top_define.contains("foo"),
        "top-level define `foo` is now visible in sibling form — update assertion to assert!(contains(\"foo\"))!"
    );

    assert!(scan_oracle_prefix("'(a ", Some(&manifest)).valid_symbols.is_none());
    assert!(scan_oracle_prefix("(quote (a ", Some(&manifest)).valid_symbols.is_none());
    assert!(scan_oracle_prefix("", Some(&manifest)).valid_symbols.is_none());
    assert!(scan_oracle_prefix("(a) ", Some(&manifest)).valid_symbols.is_none());

    // Sanity check BTreeSet import usage for completeness.
    let expected_fn_locals: BTreeSet<&str> = ["f", "a", "b"].into_iter().collect();
    for name in expected_fn_locals {
        assert!(in_define_fn.contains(name));
    }
}
