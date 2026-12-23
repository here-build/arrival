//! Pure R7RS behavior and door regression tests ported from `packages/arrival/src/env/r7rs/__tests__/`.
//!
//! Ported suites (15 files, pure Scheme behavior & door halves):
//! - `cleanup-regressions.test.ts`
//! - `eval-doors.test.ts`
//! - `nil-q-alias.test.ts`
//! - `null-strict-divergence.test.ts` (disjointness + strict-mode gap note)
//! - `numeric-division-radix.test.ts`
//! - `numeric-s2.test.ts`
//! - `string-fixes.test.ts`
//! - `string-to-number.test.ts`
//! - `syntax-doors.test.ts`
//! - `binding-symbol-define-migration.test.ts` (door behavior half)
//! - `control-symbol-define-migration.test.ts` (door behavior half)
//! - `exceptions-migration.test.ts` (behavior & regression half)
//! - `lists-symbol-define-migration.test.ts` (door & cxr behavior half)
//! - `strings-symbol-define-migration.test.ts` (behavior & door half)
//! - `syntax-symbol-define-migration.test.ts` (define-syntax/let-syntax/letrec-syntax behavior half)

use arrival_core::{
    ArrivalError, ExtensionRegistry, ValueArena, ValueId, expand_program, read_program,
};
use arrival_eval::{EnvStore, Evaluator, StepOutcome};
use arrival_stdlib::{assemble_base_vocabulary, base_macro_prelude};
use std::sync::Arc;

fn try_eval(src: &str) -> Result<(String, ValueArena, ValueId), ArrivalError> {
    let mut arena = ValueArena::new();
    let mut envs = EnvStore::new();
    let exts = ExtensionRegistry::new();
    let chain = assemble_base_vocabulary(&[], &mut arena, &mut envs, &exts)
        .expect("assemble_base_vocabulary");
    let full = format!("{}\n{}", base_macro_prelude(), src);
    let raw = read_program(&full, &mut arena).map_err(ArrivalError::from)?;
    let expanded = expand_program(&raw, &mut arena).map_err(ArrivalError::from)?;
    let root = envs.alloc_frame(Some(arrival_eval::FrameId(0)));
    let mut eval = Evaluator::with_state(arena, envs, Arc::new(chain), Arc::new(exts), false);
    eval.eval_forms_in_frame(&expanded.forms, root);
    let values = match eval.step_until_yield(None) {
        StepOutcome::Done(vs) => vs,
        StepOutcome::Err(err) => return Err(err),
        other => panic!("unexpected eval outcome for `{src}`: {other:?}"),
    };
    let last = *values.last().expect("at least one result value");
    let arena = eval.into_arena();
    let text = arena.format_datum(last);
    Ok((text, arena, last))
}

fn eval_str(src: &str) -> String {
    match try_eval(src) {
        Ok((text, _, _)) => text,
        Err(err) => panic!("expected Ok for `{src}`, got error: {err}"),
    }
}

fn eval_text(src: &str) -> String {
    match try_eval(src) {
        Ok((text, arena, id)) => arena.as_string(id).map(str::to_owned).unwrap_or(text),
        Err(err) => panic!("expected Ok for `{src}`, got error: {err}"),
    }
}

fn eval_err(src: &str) -> ArrivalError {
    match try_eval(src) {
        Err(err) => err,
        Ok((text, _, _)) => panic!("expected error for `{src}`, got value: {text}"),
    }
}

fn err_full(err: &ArrivalError) -> String {
    match err.hint() {
        Some(h) => format!("[{}] {} ({h})", err.code(), err.message()),
        None => format!("[{}] {}", err.code(), err.message()),
    }
}

fn assert_err_contains_any(src: &str, needles: &[&str]) {
    let err = eval_err(src);
    let full = err_full(&err).to_lowercase();
    assert!(
        needles.iter().any(|n| full.contains(&n.to_lowercase())),
        "for `{src}`, expected error matching any of {needles:?}, got: {}",
        err_full(&err)
    );
}

fn assert_purity_door(src: &str) {
    let err = eval_err(src);
    let code = err.code();
    let full = err_full(&err).to_lowercase();
    assert!(
        code == "E-PROHIBITED-DYNAMICS"
            || code == "E-CONTRACT-PURITY"
            || code.starts_with("E-DOOR")
            || code.starts_with("D-")
            || full.contains("omitted")
            || full.contains("frozen")
            || full.contains("purity")
            || full.contains("not available")
            || full.contains("mutat")
            || full.contains("by design"),
        "for `{src}`, expected purity door error, got: {}",
        err_full(&err)
    );
}

// =============================================================================
// cleanup-regressions.test.ts
// =============================================================================

#[test]
fn cleanup_make_list_index_doors() {
    assert_err_contains_any("(make-list 1e12 0)", &["make-list"]);
    assert_err_contains_any("(make-list -2 0)", &["make-list"]);
    assert_err_contains_any("(make-list 2.5 0)", &["make-list"]);
    assert_eq!(eval_str("(make-list 3 7)"), "(7 7 7)");
}

#[test]
fn cleanup_list_ref_and_list_tail_doors() {
    assert_err_contains_any("(list-ref '(1 2 3) -1)", &["list-ref"]);
    assert_err_contains_any("(list-ref '(1 2 3) 1.5)", &["list-ref"]);
    assert_err_contains_any("(list-tail '(1 2 3) -1)", &["list-tail"]);
    assert_eq!(eval_str("(list-ref '(1 2 3) 2)"), "3");
}

#[test]
fn cleanup_list_copy_basic_and_long() {
    assert_eq!(eval_str("(list-copy '(1 2 3))"), "(1 2 3)");
    assert_eq!(eval_str("(length (list-copy (iota 200000)))"), "200000");
}

#[test]
fn cleanup_bytevector_value_doors() {
    assert_err_contains_any("(bytevector 256)", &["byte"]);
    assert_err_contains_any("(bytevector -1)", &["byte"]);
    assert_err_contains_any("(bytevector 1.5)", &["byte"]);
    assert_err_contains_any("(make-bytevector 3 300)", &["byte"]);
}

#[test]
fn cleanup_make_bytevector_allocation_doors() {
    assert_err_contains_any("(make-bytevector -1)", &["make-bytevector"]);
    assert_err_contains_any("(make-bytevector 1e12)", &["make-bytevector"]);
}

#[test]
fn cleanup_bytevector_u8_ref_bounds() {
    assert_err_contains_any("(bytevector-u8-ref (bytevector 1 2) 5)", &["out of range", "out of bounds"]);
    assert_err_contains_any("(bytevector-u8-ref (bytevector 1 2) -1)", &["out of range", "out of bounds"]);
    assert_eq!(eval_str("(bytevector-u8-ref (bytevector 1 2) 1)"), "2");
}

#[test]
fn cleanup_bytevector_slice_ranges() {
    assert_err_contains_any("(bytevector-copy (bytevector 1 2 3) 2 9)", &["out of range"]);
    assert_err_contains_any("(utf8->string (bytevector 104 105) -1)", &["out of range"]);
    assert_err_contains_any(r#"(string->utf8 "abc" 2 1)"#, &["out of range"]);
}

#[test]
fn cleanup_modulo_floor_remainder_precision() {
    assert_eq!(
        eval_str("(modulo 9007199254740990 9007199254740991)"),
        "9007199254740990"
    );
    assert_eq!(
        eval_str("(floor-remainder 9007199254740990 9007199254740991)"),
        "9007199254740990"
    );
    assert_eq!(eval_str("(modulo -7 2)"), "1");
    assert_eq!(eval_str("(modulo 7 -2)"), "-1");
    assert_eq!(eval_str("(modulo -4 2)"), "0");
}

#[test]
fn cleanup_vector_slice_ranges() {
    assert_err_contains_any("(vector->list #(1 2 3) -1)", &["out of range"]);
    assert_err_contains_any("(vector-copy #(1 2 3) -2)", &["out of range"]);
    assert_err_contains_any("(vector-copy #(1 2 3) 2 9)", &["out of range"]);
    assert_err_contains_any(r#"(vector->string #(#\a #\b) 1 5)"#, &["out of range"]);
    assert_eq!(eval_str("(vector-copy #(1 2 3) 1)"), "#(2 3)");
}

#[test]
fn vector_to_list_nil_loose_vs_strict() {
    assert_eq!(eval_str("(vector->list '())"), "()");
    assert_eq!(eval_str("(vector->list '() 0 0)"), "()");

    let mut arena = ValueArena::new();
    let mut envs = EnvStore::new();
    let exts = ExtensionRegistry::new();
    let chain = assemble_base_vocabulary(&[], &mut arena, &mut envs, &exts)
        .expect("assemble_base_vocabulary");
    let raw = read_program("(vector->list '())", &mut arena).expect("read");
    let expanded = expand_program(&raw, &mut arena).expect("expand");
    let root = envs.alloc_frame(Some(arrival_eval::FrameId(0)));
    let mut eval = Evaluator::with_state(arena, envs, Arc::new(chain), Arc::new(exts), false)
        .with_strict(true);
    eval.eval_forms_in_frame(&expanded.forms, root);
    match eval.step_until_yield(None) {
        StepOutcome::Err(err) => {
            assert!(
                err.to_string().contains("expected vector"),
                "expected vector type error in strict mode, got: {err}"
            );
        }
        other => panic!("expected strict-mode error for (vector->list '()), got: {other:?}"),
    }
}

#[test]
fn cleanup_list_to_vector_improper_and_circular() {
    assert_err_contains_any("(list->vector '(1 2 . 3))", &["improper", "proper list"]);
    assert_err_contains_any("(list->vector '#0=(1 2 . #0#))", &["circular", "cycle", "tail pair", "proper list"]);
    assert_eq!(eval_str("(list->vector '(1 2 3))"), "#(1 2 3)");
}

#[test]
fn cleanup_char_ci_case_folding() {
    assert_eq!(eval_str(r#"(char-ci=? #\σ #\ς)"#), "#t");
    assert_eq!(eval_str(r#"(char-ci<? #\a #\B)"#), "#t");
    assert_eq!(eval_str(r#"(char-ci>=? #\b #\A)"#), "#t");
}

#[test]
fn cleanup_dict_arity_unpaired_key() {
    assert_err_contains_any("(dict :a 1 :b)", &["no value", "even", "unpaired"]);
    assert_eq!(eval_str("(@ (dict :a 1 :b 2) :b)"), "2");
}

#[test]
fn cleanup_nth_clojure_vectors_lists_and_doors() {
    assert_eq!(eval_str("(nth 0 #(1 2))"), "1");
    assert_eq!(eval_str("(nth 1 '(5 6 7))"), "6");
    assert_err_contains_any("(nth -1 '(5 6 7))", &["nth"]);
    assert_err_contains_any("(nth 9 '(5 6))", &["out of range"]);
    assert_err_contains_any("(nth 5 #(1 2))", &["out of range"]);
}

#[test]
fn cleanup_make_comparator_false_ordering() {
    assert_eq!(
        eval_str("(comparator-ordering-predicate (make-comparator number? = #f))"),
        "#f"
    );
}

// =============================================================================
// eval-doors.test.ts
// =============================================================================

#[test]
fn eval_section_6_12_doors() {
    for src in [
        "(eval)",
        "(environment)",
        "(null-environment)",
        "(scheme-report-environment)",
        "(interaction-environment)",
    ] {
        assert_purity_door(src);
        assert_err_contains_any(
            src,
            &[
                "omitted from arrival by design",
                "sandbox",
                "reification",
                "construction-site lineage",
                "not available",
            ],
        );
    }
}

// =============================================================================
// nil-q-alias.test.ts
// =============================================================================

#[test]
fn nil_q_aliases_null_q() {
    assert_eq!(
        eval_str("(list (null? nil) (nil? nil) (null? (list 1)) (nil? (list 1)))"),
        "(#t #t #f #f)"
    );
    assert_eq!(eval_str("(if (nil? (:timeout (dict :host 1))) 30 99)"), "30");
}

// =============================================================================
// null-strict-divergence.test.ts
// =============================================================================

#[test]
fn null_q_disjointness_list_vs_vector() {
    assert_eq!(eval_str("(null? (list))"), "#t");
    assert_eq!(eval_str("(null? '())"), "#t");
    assert_eq!(eval_str("(null? (vector))"), "#f");
    assert_eq!(eval_str("(null? #())"), "#f");
}

// Borrowed JS array (`AJSArray`) strict/loose `null?` divergence moved to
// `packages/arrival/src/wasm-host/__tests__/rust-interop.test.ts`.

// =============================================================================
// numeric-division-radix.test.ts
// =============================================================================

fn qr_str(op: &str, a: &str, b: &str) -> String {
    eval_str(&format!(
        "(let ((p ({op} {a} {b}))) (list (car p) (cdr p) (exact? (car p)) (exact? (cdr p))))"
    ))
}

#[test]
fn numeric_floor_slash_table() {
    let cases = [
        ("5", "2", "(2 1 #t #t)"),
        ("-5", "2", "(-3 1 #t #t)"),
        ("5", "-2", "(-3 -1 #t #t)"),
        ("-5", "-2", "(2 -1 #t #t)"),
        ("7.0", "2", "(3.0 1.0 #f #f)"),
    ];
    for (a, b, expected) in cases {
        assert_eq!(qr_str("floor/", a, b), expected, "(floor/ {a} {b})");
    }
}

#[test]
fn numeric_truncate_slash_table() {
    let cases = [
        ("5", "2", "(2 1 #t #t)"),
        ("-5", "2", "(-2 -1 #t #t)"),
        ("5", "-2", "(-2 1 #t #t)"),
        ("-5", "-2", "(2 -1 #t #t)"),
        ("-7.0", "2", "(-3.0 -1.0 #f #f)"),
    ];
    for (a, b, expected) in cases {
        assert_eq!(qr_str("truncate/", a, b), expected, "(truncate/ {a} {b})");
    }
}

#[test]
fn numeric_inc_dec_exactness() {
    assert_eq!(
        eval_str("(list (1+ 5) (exact? (1+ 5)) (1- 0) (exact? (1- 0)))"),
        "(6 #t -1 #t)"
    );
    assert_eq!(eval_str("(equal? (1+ 1/2) 3/2)"), "#t");
    assert_eq!(
        eval_str("(list (1+ 2.5) (exact? (1+ 2.5)) (1- 2.5))"),
        "(3.5 #f 1.5)"
    );
}

#[test]
fn numeric_number_to_string_radix_table() {
    let cases = [
        ("255", "16", "ff"),
        ("-255", "16", "-ff"),
        ("10", "2", "1010"),
        ("8", "8", "10"),
        ("1/3", "3", "1/10"),
        ("2.5", "2", "10.1"),
    ];
    for (n, radix, expected) in cases {
        assert_eq!(
            eval_text(&format!("(number->string {n} {radix})")),
            expected,
            "(number->string {n} {radix})"
        );
    }
    assert_eq!(eval_text("(number->string 42 10)"), "42");
    assert_eq!(eval_text("(number->string 42)"), "42");
}

// =============================================================================
// numeric-s2.test.ts
// =============================================================================

#[test]
fn numeric_s2_square_sqrt_rationalize() {
    assert_eq!(eval_str("(square 12)"), "144");
    assert_eq!(eval_str("(square 1.5)"), "2.25");
    assert_eq!(eval_str("(car (exact-integer-sqrt 10))"), "3");
    assert_eq!(eval_str("(cdr (exact-integer-sqrt 10))"), "1");
    assert_eq!(eval_str("(car (exact-integer-sqrt 16))"), "4");
    assert_eq!(eval_str("(cdr (exact-integer-sqrt 16))"), "0");
    let rat = eval_str("(rationalize 1/3 1/10)");
    let ok = eval_str(&format!("(< (abs (- {rat} 1/3)) 1/100000)"));
    assert_eq!(ok, "#t", "rationalize 1/3 1/10 returned {rat}");
}

// =============================================================================
// string-fixes.test.ts
// =============================================================================

#[test]
fn string_fixes_slice_range_doors() {
    let cases = [
        r#"(substring "hello" 3 1)"#,
        r#"(substring "hello" -1 2)"#,
        r#"(substring "hello" 1 99)"#,
        r#"(string-copy "abc" -1)"#,
        r#"(string->list "abc" 1 9)"#,
        r#"(string-copy "abc" 1.5)"#,
    ];
    for src in cases {
        assert_err_contains_any(src, &["out of range", "range [", "range", "index", "exact integer"]);
    }
}

#[test]
fn string_fixes_in_range_code_point_slices() {
    assert_eq!(eval_text(r#"(substring "hello" 1 3)"#), "el");
    assert_eq!(eval_text(r#"(substring "a😀b" 1 2)"#), "😀");
    assert_eq!(eval_text(r#"(string-copy "abc" 1)"#), "bc");
    assert_eq!(eval_str(r#"(length (string->list "abc" 1 3))"#), "2");
}

#[test]
fn string_fixes_code_point_ops() {
    assert_eq!(eval_text(r#"(string-map (lambda (c) #\x) "😀")"#), "x");
    assert_err_contains_any(
        r#"(string-for-each (lambda (c) (if (char=? c #\😀) (error "hit") #f)) "😀a")"#,
        &["hit"],
    );
    assert_eq!(eval_text(r#"(string-map (lambda (c d) c) "😀a" "xy")"#), "😀a");
    assert_eq!(eval_str(r#"(string-contains "😀ab" "a")"#), "1");
    assert_eq!(eval_str(r#"(string-index "😀ab" #\a)"#), "1");
    assert_eq!(eval_str(r#"(string-split "a😀" "")"#), r#"("a" "😀")"#);
    assert_eq!(eval_str(r#"(vector-length (string->vector "😀a"))"#), "2");
    assert_eq!(
        eval_str(r#"(char=? (vector-ref (string->vector "a😀b" 1 2) 0) #\😀)"#),
        "#t"
    );
}

#[test]
fn string_fixes_ci_folding_table() {
    let cases = [
        (r#"(string-ci=? "Straße" "STRASSE")"#, "#t"),
        (r#"(string-ci=? "ΣΑΣ" "σας")"#, "#t"),
        (r#"(string-ci<? "a" "B")"#, "#t"),
        (r#"(string-ci>? "b" "A")"#, "#t"),
        (r#"(string-ci<=? "a" "A" "b")"#, "#t"),
        (r#"(string-ci>=? "b" "B" "a")"#, "#t"),
        (r#"(string-ci<? "a" "A")"#, "#f"),
    ];
    for (src, expected) in cases {
        assert_eq!(eval_str(src), expected, "{src}");
    }
}

#[test]
fn string_fixes_string_to_number_specials() {
    assert_eq!(eval_str(r#"(string->number "+inf.0")"#), "+inf.0");
    assert_eq!(eval_str(r#"(string->number "-inf.0")"#), "-inf.0");
    assert_eq!(eval_str(r#"(string->number "+nan.0")"#), "+nan.0");
    assert_eq!(eval_str(r#"(inexact? (string->number " +inf.0 "))"#), "#t");
    assert_eq!(eval_str(r#"(string->number "inf.0")"#), "#f");
}

#[test]
fn string_fixes_list_to_string() {
    assert_eq!(eval_text(r#"(list->string (list #\a #\b))"#), "ab");
    assert_eq!(eval_text("(list->string '())"), "");
    let _ = eval_err("(list->string 5)");
    let _ = eval_err(r#"(list->string (cons #\a #\b))"#);
    let _ = eval_err(r#"(let ((l (list #\a))) (set-cdr! l l) (list->string l))"#);
    let _ = eval_err("(list->string (list 1))");
}

#[test]
fn string_fixes_no_silent_stringification() {
    assert_err_contains_any(
        "(string-join (list 1 2))",
        &["string-join", "element 0 must be a string", "string"],
    );
    assert_err_contains_any(
        r#"(string-join '("a" "b") 5)"#,
        &["delimiter must be a string", "delimiter", "string"],
    );
    assert_eq!(eval_text(r#"(string-join (list "a" "b") "-")"#), "a-b");
    assert_err_contains_any(r#"(string-pad "abc" 2.5)"#, &["non-negative integer"]);
    assert_err_contains_any(r#"(string-pad-right "abc" -1)"#, &["non-negative integer"]);
    assert_eq!(eval_text(r#"(string-pad "abc" 5)"#), "  abc");
    assert_err_contains_any(
        r#"(string-map (lambda (c) 1) "ab")"#,
        &["must return a character", "character"],
    );
    assert_err_contains_any(
        r#"(string-map (lambda (c) "xy") "ab")"#,
        &["must return a character", "character"],
    );
    assert_eq!(eval_text(r#"(string-map char-upcase "ab")"#), "AB");
}

#[test]
fn string_fixes_trim_criterion_and_nil_truthiness() {
    assert_err_contains_any(
        r#"(string-trim-right "x" 5)"#,
        &["string-trim-right: criterion", "string-trim-right", "criterion"],
    );
    assert_eq!(eval_str(r#"(string-index "abc" (lambda (c) '()))"#), "0");
}

// =============================================================================
// string-to-number.test.ts
// =============================================================================

#[test]
fn string_to_number_sheds_surrounding_whitespace() {
    assert_eq!(eval_str(r#"(string->number " \t42\n ")"#), "42");
    assert_eq!(eval_str(r#"(exact? (string->number "  1/3  "))"#), "#t");
    assert_eq!(eval_str(r#"(string->number "1 2")"#), "#f");
}

// =============================================================================
// syntax-doors.test.ts
// =============================================================================

#[test]
fn syntax_m4_library_inclusion_doors() {
    let names = [
        "include",
        "include-ci",
        "cond-expand",
        "define-library",
        "import",
        "syntax-error",
        "define-record-type",
    ];
    for name in names {
        let src = format!("({name})");
        assert_purity_door(&src);
        let err = eval_err(&src);
        assert!(
            err.message().len() > 20,
            "door message too short for `{src}`: {}",
            err.message()
        );
    }
}

// =============================================================================
// binding-symbol-define-migration.test.ts (behavior half)
// =============================================================================

#[test]
fn binding_migration_doors_fire() {
    for src in [
        "(set! 1 2)",
        "(values 1 2)",
        "(call-with-values (lambda () 1) list)",
        "(let-values 1 2)",
        "(let*-values 1 2)",
        "(define-values 1 2)",
    ] {
        assert_purity_door(src);
    }
}

// =============================================================================
// control-symbol-define-migration.test.ts (behavior half)
// =============================================================================

#[test]
fn control_migration_doors_fire() {
    // Matches TS `control-symbol-define-migration.test.ts` (`DOOR_NAMES.filter((n) => n !== "case-lambda")`):
    // Rust implements `case-lambda` in the trampoline evaluator.
    let doors = [
        "call/cc",
        "call-with-current-continuation",
        "dynamic-wind",
        "make-parameter",
        "parameterize",
        "delay",
        "force",
        "make-promise",
        "delay-force",
        "promise?",
    ];
    for name in doors {
        let src = format!("({name})");
        assert_purity_door(&src);
        assert_err_contains_any(&src, &[name]);
    }
}

#[test]
fn control_migration_map_and_for_each_are_live() {
    assert_eq!(eval_str("(map (lambda (x) (* x 2)) '(1 2 3))"), "(2 4 6)");
    assert_eq!(eval_str("(procedure? map)"), "#t");
    assert_eq!(eval_str("(procedure? for-each)"), "#t");
}

// =============================================================================
// exceptions-migration.test.ts (behavior half)
// =============================================================================

#[test]
fn exceptions_migration_contract_errors() {
    let _ = eval_err(r#"(error 42 "irritant")"#);
    let _ = eval_err("(error)");
    let _ = eval_err("(with-exception-handler 42 (lambda () 1))");
    let _ = eval_err("(with-exception-handler (lambda (e) e) 42)");
}

#[test]
fn exceptions_migration_guard_and_error_object_round_trip() {
    assert_eq!(
        eval_text(r#"(guard (exn (else (error-object-message exn))) (error "BOOM!"))"#),
        "BOOM!"
    );
    assert_eq!(
        eval_str(r#"(error-object-irritants (guard (exn (else exn)) (error "BOOM!" 1 2 3)))"#),
        "(1 2 3)"
    );
    assert_eq!(eval_str("(null? (error-object-irritants 5))"), "#t");
}

#[test]
fn exceptions_migration_raise_continuable_returns_handler_value() {
    let src = r#"
        (with-exception-handler
          (lambda (con) 42)
          (lambda () (+ (raise-continuable "should be a number") 23)))
    "#;
    assert_eq!(eval_str(src), "65");
}

#[test]
fn exceptions_migration_handler_stack_restores_on_rethrow() {
    let src = r#"
        (guard (outer (#t (list 'outer outer)))
          (with-exception-handler
            (lambda (inner) (raise 'rethrown))
            (lambda () (raise 'boom))))
    "#;
    assert_eq!(eval_str(src), "(outer rethrown)");
}

// =============================================================================
// lists-symbol-define-migration.test.ts (behavior half)
// =============================================================================

#[test]
fn lists_migration_mutator_doors_and_cxr() {
    for (name, src) in [
        ("set-car!", "(set-car! (list 1 2) 9)"),
        ("set-cdr!", "(set-cdr! (list 1 2) 9)"),
        ("append!", "(append! (list 1 2) (list 3))"),
        ("list-set!", "(list-set! (list 1 2 3) 0 9)"),
    ] {
        assert_purity_door(src);
        assert_err_contains_any(src, &[name]);
    }
    assert_eq!(eval_str("(car '(10 20 30))"), "10");
    assert_eq!(eval_str("(cdr '(10 20 30))"), "(20 30)");
}

// =============================================================================
// strings-symbol-define-migration.test.ts (behavior half)
// =============================================================================

#[test]
fn strings_migration_append_and_door() {
    assert_eq!(eval_text(r#"(string-append "foo" "bar")"#), "foobar");
    assert_purity_door(r#"(string-set! (make-string 3 #\a) 0 #\b)"#);
}

// =============================================================================
// syntax-symbol-define-migration.test.ts (behavior half)
// =============================================================================

#[test]
fn syntax_migration_define_syntax_top_scope() {
    assert_eq!(
        eval_str("(define-syntax sq (syntax-rules () ((_ x) (* x x)))) (sq 6)"),
        "36"
    );
}

#[test]
fn syntax_migration_let_syntax_local_and_non_leaking() {
    assert_eq!(
        eval_str("(let-syntax ((sq (syntax-rules () ((_ x) (* x x))))) (sq 5))"),
        "25"
    );
    let _ = eval_err(
        "(begin (let-syntax ((sq (syntax-rules () ((_ x) (* x x))))) (sq 5)) (sq 7))",
    );
}

#[test]
fn syntax_migration_letrec_syntax_self_recursive() {
    let src = r#"
        (letrec-syntax ((my-or (syntax-rules ()
                                 ((_) #f)
                                 ((_ e) e)
                                 ((_ e1 e2 ...) (let ((t e1)) (if t t (my-or e2 ...)))))))
          (my-or #f #f 3))
    "#;
    assert_eq!(eval_str(src), "3");
}
