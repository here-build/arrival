use arrival_core::{
    AExact, AlgebraicHooks, BaseType, ExtEntry, ExtPayload, ExtensionRegistry, SigmaCodec,
    ValueArena, ValueExtension, ValueId, expand_program, read_program,
};
use arrival_eval::{
    CapabilityNode, EnvStore, Evaluator, StepOutcome, Vocabulary,
};
use arrival_stdlib::{
    OVERRIDABLE_MACRO_PRELUDE, assemble_base_vocabulary, base_macro_prelude, base_roster,
    base_roster_manifest, base_roster_nodes, overridable_capability_with_params, seed_env_frames,
};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn eval_with_base(src: &str) -> (String, ValueArena, ValueId) {
    let mut arena = ValueArena::new();
    let mut envs = EnvStore::new();
    let exts = ExtensionRegistry::new();
    let chain = assemble_base_vocabulary(&[], &mut arena, &mut envs, &exts)
        .expect("assemble_base_vocabulary");
    let full = format!("{}\n{}", base_macro_prelude(), src);
    let raw = read_program(&full, &mut arena).expect("read_program");
    let expanded = expand_program(&raw, &mut arena).expect("expand_program");
    let root = envs.alloc_frame(Some(arrival_eval::FrameId(0)));
    let mut eval = Evaluator::with_state(arena, envs, Arc::new(chain), Arc::new(exts), false);
    eval.eval_forms_in_frame(&expanded.forms, root);
    let values = match eval.step_until_yield(None) {
        StepOutcome::Done(vs) => vs,
        other => panic!("unexpected eval outcome for `{src}`: {other:?}"),
    };
    let last = *values.last().expect("at least one result value");
    let arena = eval.into_arena();
    let text = arena.format_datum(last);
    (text, arena, last)
}

fn eval_str(src: &str) -> String {
    eval_with_base(src).0
}

fn eval_err(src: &str) -> String {
    let mut arena = ValueArena::new();
    let mut envs = EnvStore::new();
    let exts = ExtensionRegistry::new();
    let chain = assemble_base_vocabulary(&[], &mut arena, &mut envs, &exts)
        .expect("assemble_base_vocabulary");
    let full = format!("{}\n{}", base_macro_prelude(), src);
    let raw = read_program(&full, &mut arena).expect("read_program");
    let expanded = expand_program(&raw, &mut arena).expect("expand_program");
    let root = envs.alloc_frame(Some(arrival_eval::FrameId(0)));
    let mut eval = Evaluator::with_state(arena, envs, Arc::new(chain), Arc::new(exts), false);
    eval.eval_forms_in_frame(&expanded.forms, root);
    match eval.step_until_yield(None) {
        StepOutcome::Err(err) => err.code().to_owned(),
        other => panic!("expected error for `{src}`, got {other:?}"),
    }
}

#[test]
fn base_roster_c3_assembly_and_manifest_completeness() {
    let roster = base_roster();
    assert!(roster.len() >= 20);

    let mut arena = ValueArena::new();
    let mut envs = EnvStore::new();
    let exts = ExtensionRegistry::new();
    let chain = assemble_base_vocabulary(&[], &mut arena, &mut envs, &exts)
        .expect("base_roster C3 linearization and prelude evaluation must succeed");
    assert!(!chain.order().is_empty());
    assert_eq!(chain.order().last().map(String::as_str), Some("scheme/core"));

    let manifest = base_roster_manifest();
    let total = manifest.symbols.len() + manifest.keywords.len();
    assert!(
        total > 150,
        "expected >150 manifest symbols+keywords, got {total} ({} syms, {} kws)",
        manifest.symbols.len(),
        manifest.keywords.len()
    );
    for expected in [
        "+", "gcd", "lcm", "floor-quotient", "numerator", "number->string", "string->number",
        "cadddr", "make-list", "list-copy", "string-split", "string-join", "string-replace",
        "char->integer", "vector-append", "utf8->string", "dict-merge", "alist->dict",
        "iota", "partition", "delete-duplicates", "zip", "append-map", "format", "sort",
        "bitwise-and", "arithmetic-shift", "just", "maybe?", "either?", "constantly", "compose",
        "group-by", "frequencies", "interleave", "zipmap", "mapcar", "add1", "1+", "**", "==",
        "error-object-irritants",
    ] {
        assert!(
            manifest.symbols.contains_key(expected),
            "manifest missing symbol '{expected}'"
        );
    }
    for kw in ["and-let*", "cut", "cute", "->", "->>", "some->", "some->>", "~>", "~>>"] {
        assert!(manifest.keywords.contains(kw), "manifest missing keyword '{kw}'");
    }
}

#[test]
fn r7rs_numeric_tower() {
    assert_eq!(eval_str("(+ (/ 1 3) (/ 2 3))"), "1");
    assert_eq!(eval_str("(- 10 3 2)"), "5");
    assert_eq!(eval_str("(* 2 3 7)"), "42");
    assert_eq!(eval_str("(abs -3/4)"), "3/4");
    assert_eq!(eval_str("(gcd 12 18 30)"), "6");
    assert_eq!(eval_str("(lcm 4 6 10)"), "60");
    assert_eq!(eval_str("(numerator 6/8)"), "3");
    assert_eq!(eval_str("(denominator 6/8)"), "4");
    assert_eq!(eval_str("(quotient -13 4)"), "-3");
    assert_eq!(eval_str("(remainder -13 4)"), "-1");
    assert_eq!(eval_str("(modulo -13 4)"), "3");
    assert_eq!(eval_str("(floor-quotient -13 4)"), "-4");
    assert_eq!(eval_str("(floor-remainder -13 4)"), "3");
    assert_eq!(eval_str("(truncate-quotient -13 4)"), "-3");
    assert_eq!(eval_str("(truncate-remainder -13 4)"), "-1");
    assert_eq!(eval_str("(floor -2.3)"), "-3.0");
    assert_eq!(eval_str("(ceiling 2.3)"), "3.0");
    assert_eq!(eval_str("(truncate -2.7)"), "-2.0");
    assert_eq!(eval_str("(round 5/2)"), "2");
    assert_eq!(eval_str("(round 7/2)"), "4");
    assert_eq!(eval_str("(square 9)"), "81");
    assert_eq!(eval_str("(expt 2 -3)"), "1/8");
    assert_eq!(eval_str("(sqrt 9/16)"), "3/4");
    assert_eq!(eval_str("(exact 2.5)"), "5/2");
    assert_eq!(eval_str("(inexact 5/2)"), "2.5");
    assert_eq!(eval_str("(exact? 3)"), "#t");
    assert_eq!(eval_str("(inexact? 3.0)"), "#t");
    assert_eq!(eval_str("(exact-integer? 4)"), "#t");
    assert_eq!(eval_str("(exact-integer? 4/2)"), "#t");
    assert_eq!(eval_str("(exact-integer? 4.0)"), "#f");
    assert_eq!(eval_str("(integer? 4.0)"), "#t");
    assert_eq!(eval_str("(rational? 1/3)"), "#t");
    assert_eq!(eval_str("(rational? +inf.0)"), "#f");
    assert_eq!(eval_str("(real? +nan.0)"), "#t");
    assert_eq!(eval_str("(finite? 3.5)"), "#t");
    assert_eq!(eval_str("(infinite? +inf.0)"), "#t");
    assert_eq!(eval_str("(nan? +nan.0)"), "#t");
    assert_eq!(eval_str("(zero? 0)"), "#t");
    assert_eq!(eval_str("(positive? 1/2)"), "#t");
    assert_eq!(eval_str("(negative? -1)"), "#t");
    assert_eq!(eval_str("(odd? 7)"), "#t");
    assert_eq!(eval_str("(even? 8)"), "#t");
    assert_eq!(eval_str("(min 3 1 4 2)"), "1");
    assert_eq!(eval_str("(max 3 1 4 2)"), "4");
    assert_eq!(eval_str("(< 1 2 3 4)"), "#t");
    assert_eq!(eval_str("(<= 1 2 2 3)"), "#t");
    assert_eq!(eval_str("(> 5 3 1)"), "#t");
    assert_eq!(eval_str("(>= 5 5 1)"), "#t");
    assert_eq!(eval_str("(= 1 1.0 2/2)"), "#t");
    assert_eq!(eval_str("(number->string 255 16)"), "\"ff\"");
    assert_eq!(eval_str("(number->string 10 2)"), "\"1010\"");
    assert_eq!(eval_str("(string->number \"ff\" 16)"), "255");
    assert_eq!(eval_str("(string->number \"not-a-num\")"), "#f");
    assert_eq!(eval_str("(begin (exp 0) (log 1) (sin 0) (cos 0) (tan 0) (asin 0) (acos 1) (atan 0))"), "0.0");
    assert_eq!(eval_str("(log 8 2)"), "3.0");
}

#[test]
fn r7rs_lists_strings_chars_vectors_bytevectors_dicts_and_doors() {
    // Lists + c[ad]+r
    assert_eq!(eval_str("(cadddr '(1 2 3 4 5))"), "4");
    assert_eq!(eval_str("(caadar '((1 (2 3)) 4))"), "2");
    assert_eq!(eval_str("(make-list 3 'x)"), "(x x x)");
    assert_eq!(eval_str("(append '(1 2) '(3 4) '(5))"), "(1 2 3 4 5)");
    assert_eq!(eval_str("(reverse '(1 2 3))"), "(3 2 1)");
    assert_eq!(eval_str("(list-copy '(1 2 3))"), "(1 2 3)");
    assert_eq!(eval_str("(list-ref '(a b c d) 2)"), "c");
    assert_eq!(eval_str("(list-tail '(a b c d) 2)"), "(c d)");
    assert_eq!(eval_str("(member '(2) '((1) (2) (3)))"), "((2) (3))");
    assert_eq!(eval_str("(assoc '(b) '(((a) . 1) ((b) . 2)))"), "((b) . 2)");
    assert_eq!(eval_str("(memq 'b '(a b c))"), "(b c)");
    assert_eq!(eval_str("(assq 'b '((a . 1) (b . 2)))"), "(b . 2)");

    // Strings & symbols
    assert_eq!(eval_str("(string-split \"a,b,c\" \",\")"), "(\"a\" \"b\" \"c\")");
    assert_eq!(eval_str("(string-join '(\"a\" \"b\" \"c\") \"-\")"), "\"a-b-c\"");
    assert_eq!(eval_str("(string-trim \"  hi  \")"), "\"hi  \"");
    assert_eq!(eval_str("(string-trim-both \"  hi  \")"), "\"hi\"");
    assert_eq!(eval_str("(string-contains \"hello world\" \"world\")"), "6");
    assert_eq!(eval_str("(string-prefix? \"he\" \"hello\")"), "#t");
    assert_eq!(eval_str("(string-suffix? \"lo\" \"hello\")"), "#t");
    assert_eq!(eval_str("(string-replace \"foo-bar-foo\" \"foo\" \"baz\")"), "\"baz-bar-baz\"");
    assert_eq!(eval_str("(string-upcase \"hi\")"), "\"HI\"");
    assert_eq!(eval_str("(string-downcase \"HI\")"), "\"hi\"");
    assert_eq!(eval_str("(string-ci=? \"Hello\" \"hello\")"), "#t");
    assert_eq!(eval_str("(string<? \"abc\" \"abd\")"), "#t");
    assert_eq!(eval_str("(symbol=? 'foo 'foo 'foo)"), "#t");
    assert_eq!(eval_str("(list->string (string->list \"abc\"))"), "\"abc\"");
    assert_eq!(eval_str("(make-string 3 #\\a)"), "\"aaa\"");

    // Characters
    assert_eq!(eval_str("(char->integer #\\A)"), "65");
    assert_eq!(eval_str("(integer->char 65)"), "#\\A");
    assert_eq!(eval_str("(char-ci=? #\\a #\\A)"), "#t");
    assert_eq!(eval_str("(char-alphabetic? #\\z)"), "#t");
    assert_eq!(eval_str("(char-numeric? #\\7)"), "#t");
    assert_eq!(eval_str("(char-whitespace? #\\space)"), "#t");
    assert_eq!(eval_str("(char-upper-case? #\\Z)"), "#t");
    assert_eq!(eval_str("(char-lower-case? #\\z)"), "#t");
    assert_eq!(eval_str("(char-upcase #\\a)"), "#\\A");
    assert_eq!(eval_str("(char-downcase #\\Z)"), "#\\z");

    // Vectors & bytevectors
    assert_eq!(eval_str("(vector-append (vector 1 2) (vector 3 4))"), "#(1 2 3 4)");
    assert_eq!(eval_str("(vector-copy (vector 10 20 30 40) 1 3)"), "#(20 30)");
    assert_eq!(eval_str("(vector->string (string->vector \"rust\"))"), "\"rust\"");
    assert_eq!(eval_str("(make-vector 3 7)"), "#(7 7 7)");
    assert_eq!(eval_str("(utf8->string (string->utf8 \"hello\"))"), "\"hello\"");
    assert_eq!(eval_str("(bytevector-append (bytevector 1 2) (bytevector 3 4))"), "#u8(1 2 3 4)");
    assert_eq!(eval_str("(bytevector-copy (make-bytevector 4 9) 1 3)"), "#u8(9 9)");
    assert_eq!(eval_str("(bytevector-u8-ref (bytevector 5 6 7) 2)"), "7");

    // Booleans & dicts
    assert_eq!(eval_str("(boolean=? #t #t #t)"), "#t");
    assert_eq!(eval_str("(dict-ref (dict-merge (dict :a 1 :b 2) (dict :b 20 :c 3)) :b)"), "20");
    assert_eq!(eval_str("(dict-has-key? (dict-dissoc (dict :a 1 :b 2) :a) :a)"), "#f");
    assert_eq!(eval_str("(dict-ref (dict-assoc (dict :a 1) :b 42) \"b\")"), "42");
    assert_eq!(eval_str("(dict-ref (alist->dict '((:x . 9))) :x)"), "9");
    assert_eq!(eval_str("(@ (dict :k \"v\") :k)"), "\"v\"");
    assert_eq!(eval_str("(@? (dict :k \"v\") \"k\")"), "#t");
    assert_eq!(eval_str("(@keys (dict :a 1 :b 2))"), "#(\"a\" \"b\")");
    assert_eq!(eval_str("(procedure? car)"), "#t");
    assert_eq!(eval_str("(keyword? :hello)"), "#t");

    // Exceptions
    assert_eq!(eval_str("(guard (e (else (error-object? e))) (error \"boom\" 1 2))"), "#t");
    assert_eq!(eval_str("(guard (e (else (error-object-message e))) (error \"boom\" 1 2))"), "\"boom\"");
    assert_eq!(eval_str("(guard (e (else (error-object-irritants e))) (error \"boom\" 1 2))"), "(1 2)");

    // Prohibited doors
    for doored in [
        "set!",
        "set-car!",
        "set-cdr!",
        "list-set!",
        "vector-set!",
        "string-set!",
        "bytevector-u8-set!",
        "call/cc",
        "dynamic-wind",
        "receive",
    ] {
        assert_eq!(
            eval_err(&format!("({doored})")),
            "E-PROHIBITED-DYNAMICS",
            "expected prohibited dynamics door for '{doored}'"
        );
    }
}

#[test]
fn srfi_suite_conformance() {
    // SRFI-1
    assert_eq!(eval_str("(iota 5 10 2)"), "(10 12 14 16 18)");
    assert_eq!(eval_str("(partition even? '(1 2 3 4 5 6))"), "((2 4 6) (1 3 5))");
    assert_eq!(eval_str("(delete-duplicates '(1 2 1 3 2 4))"), "(1 2 3 4)");
    assert_eq!(eval_str("(zip '(1 2 3) '(a b c))"), "((1 a) (2 b) (3 c))");
    assert_eq!(eval_str("(unzip2 '((1 a) (2 b)))"), "((1 2) (a b))");
    assert_eq!(eval_str("(append-map (lambda (x) (list x (* x 10))) '(1 2 3))"), "(1 10 2 20 3 30)");
    assert_eq!(eval_str("(fold cons '() '(1 2 3))"), "(3 2 1)");
    assert_eq!(eval_str("(fold-right cons '() '(1 2 3))"), "(1 2 3)");
    assert_eq!(eval_str("(unfold (lambda (x) (> x 3)) (lambda (x) (* x x)) (lambda (x) (+ x 1)) 1)"), "(1 4 9)");
    assert_eq!(eval_str("(filter-map (lambda (x) (if (even? x) (* x 2) #f)) '(1 2 3 4))"), "(4 8)");
    assert_eq!(eval_str("(remove even? '(1 2 3 4))"), "(1 3)");
    assert_eq!(eval_str("(find even? '(1 3 4 6))"), "4");
    assert_eq!(eval_str("(any even? '(1 3 4 5))"), "#t");
    assert_eq!(eval_str("(every even? '(2 4 6))"), "#t");
    assert_eq!(eval_str("(count even? '(1 2 3 4 5 6))"), "3");
    assert_eq!(eval_str("(list-index even? '(1 3 5 8 9))"), "3");
    assert_eq!(eval_str("(take '(1 2 3 4) 2)"), "(1 2)");
    assert_eq!(eval_str("(drop '(1 2 3 4) 2)"), "(3 4)");
    assert_eq!(eval_str("(tenth (iota 12))"), "9");

    // SRFI-2
    assert_eq!(eval_str("(and-let* ((x 2) (y (+ x 3)) ((> y 4))) (* x y))"), "10");
    assert_eq!(eval_str("(and-let* ((x 2) (y #f)) (+ x 1))"), "#f");

    // SRFI-26
    assert_eq!(eval_str("((cut + <> 1) 41)"), "42");
    assert_eq!(eval_str("((cut list 1 <> 3 <>) 2 4)"), "(1 2 3 4)");
    assert_eq!(eval_str("((cute + (* 2 5) <>) 32)"), "42");

    // SRFI-28
    assert_eq!(eval_str("(format \"~a=~d (~s) ~,2f~~\" \"x\" 7 \"hi\" 3.5)"), "\"x=7 (\\\"hi\\\") 3.50~\"");
    assert_eq!(eval_str("(format #f \"hello ~a\" \"world\")"), "\"hello world\"");

    // SRFI-95
    assert_eq!(eval_str("(sort '(5 1 4 2 3))"), "(1 2 3 4 5)");
    assert_eq!(eval_str("(sort '(1 2 3 4) >)"), "(4 3 2 1)");
    assert_eq!(eval_str("(sort (vector \"c\" \"a\" \"b\"))"), "#(\"a\" \"b\" \"c\")");

    // SRFI-151 (doored to match TS one-number representation)
    for doored in [
        "(bitwise-and 12 10)",
        "(bitwise-ior 12 10)",
        "(bitwise-xor 12 10)",
        "(bitwise-not 0)",
        "(arithmetic-shift 3 4)",
        "(bit-count 7)",
    ] {
        assert_eq!(
            eval_err(doored),
            "E-PROHIBITED-DYNAMICS",
            "expected door for '{doored}'"
        );
    }

    // SRFI-189
    assert_eq!(eval_str("(maybe? (just 42))"), "#t");
    assert_eq!(eval_str("(maybe? (nothing))"), "#t");
    assert_eq!(eval_str("(either? (left \"err\"))"), "#t");
    assert_eq!(eval_str("(either? (right 99))"), "#t");
    assert_eq!(eval_str("(maybe-ref (maybe-map (lambda (x) (+ x 1)) (just 41)))"), "42");

    // SRFI-235
    assert_eq!(eval_str("((constantly 7) 1 2 3)"), "7");
    assert_eq!(eval_str("((complement even?) 3)"), "#t");
    assert_eq!(eval_str("((compose (lambda (x) (* x 2)) (lambda (x) (+ x 3))) 4)"), "14");
    assert_eq!(eval_str("((flip -) 3 10)"), "7");
    assert_eq!(eval_str("(identity 123)"), "123");
}

#[test]
fn polyglot_clojure_racket_lisp_sugarcoat() {
    assert_eq!(
        eval_str("(->> {:versions (list {:state \"draft\"} {:state \"live\"})} :versions last :state)"),
        "\"live\""
    );
    assert_eq!(
        eval_str("(-> {:a {:b 9}} (get-in '(:a :b)) inc)"),
        "10"
    );
    assert_eq!(eval_str("(some-> {:a #f} :a inc)"), "#f");
    assert_eq!(eval_str("(some->> '(1 2 3) (filter even?) last inc)"), "3");
    assert_eq!(eval_str("(~> 1 add1 add1)"), "3");
    assert_eq!(eval_str("(~>> '(1 2 3) (map add1))"), "(2 3 4)");
    // Direct AST call for CL `1+` / `1-` (currently `arrival-core::looks_like_number` rejects `1+` token text).
    {
        let mut arena = ValueArena::new();
        let mut envs = EnvStore::new();
        let exts = ExtensionRegistry::new();
        let chain = assemble_base_vocabulary(&[], &mut arena, &mut envs, &exts).unwrap();
        let plus1 = arena.alloc_symbol("1+");
        let minus1 = arena.alloc_symbol("1-");
        let n5 = arena.alloc_exact(AExact::from_int(5).unwrap());
        let call_p = arena.alloc_list(&[plus1, n5]);
        let call_m = arena.alloc_list(&[minus1, call_p]);
        let call_m2 = arena.alloc_list(&[minus1, call_m]);
        let turn = envs.alloc_frame(Some(arrival_eval::FrameId(0)));
        let mut eval = Evaluator::with_state(arena, envs, Arc::new(chain), Arc::new(exts), false);
        eval.eval_forms_in_frame(&[call_m2], turn);
        let vs = match eval.step_until_yield(None) {
            StepOutcome::Done(vs) => vs,
            other => panic!("unexpected outcome: {other:?}"),
        };
        assert_eq!(eval.arena().format_datum(*vs.last().unwrap()), "4");
    }
    assert_eq!(eval_str("(mapcar car '((1) (2)))"), "(1 2)");
    assert_eq!(eval_str("(remove-if even? '(1 2 3 4))"), "(1 3)");
    assert_eq!(eval_str("(remove-if-not even? '(1 2 3 4))"), "(2 4)");
    assert_eq!(eval_str("(range 5)"), "(0 1 2 3 4)");
    assert_eq!(eval_str("(flatten '(1 (2 [3 4]) 5))"), "(1 2 3 4 5)");
    assert_eq!(eval_str("(interleave '(1 2) '(a b c))"), "(1 a 2 b)");
    assert_eq!(eval_str("(dict-ref (frequencies '(a b a c a b)) 'a)"), "3");
    assert_eq!(eval_str("(dict-ref (group-by even? '(1 2 3 4)) #t)"), "(2 4)");
    assert_eq!(eval_str("(dict-ref (zipmap '(:a :b) '(1 2)) :b)"), "2");
    assert_eq!(eval_str("(list (empty? '()) (empty? \"\") (nil? '()) (some? #f) (some? 0))"), "(#t #t #t #f #t)");
    assert_eq!(eval_str("(str \"v\" 1 \"-\" 'ok)"), "\"v1-ok\"");
    assert_eq!(eval_str("(list (** 2 5) (% 17 5) (== '(1 2) '(1 2)) (!= 1 2))"), "(32 2 #t #t)");
}

#[test]
fn overridable_and_schema_capability() {
    let mut params = HashMap::new();
    params.insert("city".to_owned(), json!("Paris"));
    params.insert("count".to_owned(), json!(7));

    let mut roots = vec![CapabilityNode::rust(overridable_capability_with_params(params))];
    roots.extend(base_roster_nodes());

    let mut arena = ValueArena::new();
    let vocab = Vocabulary::assemble(&roots, &mut arena, Arc::new(ExtensionRegistry::new()))
        .expect("assemble with overridable");

    let src = format!(
        "{}\n{}\n{}",
        base_macro_prelude(),
        OVERRIDABLE_MACRO_PRELUDE,
        r#"
        (define/overridable city (s/string) "Berlin")
        (define/overridable count (s/number) 1)
        (define/overridable flag (s/boolean) #t)
        (define/overridable tags (s/array (s/string)) '("a"))
        (define/overridable cfg (s/object (s/field/string "name") (s/field/number "limit") (s/field/boolean "active")) {:name "x" :limit 5 :active #t})
        (list city count flag tags (@ cfg :name))
        "#
    );
    let raw = read_program(&src, &mut arena).expect("read");
    let expanded = expand_program(&raw, &mut arena).expect("expand");
    let mut envs = EnvStore::new();
    let root = seed_env_frames(&mut envs, vocab.chain(), &arena);
    let turn = envs.alloc_frame(Some(root));
    let mut eval = Evaluator::with_state(
        arena,
        envs,
        Arc::clone(vocab.chain()),
        Arc::clone(vocab.extensions()),
        false,
    );
    eval.eval_forms_in_frame(&expanded.forms, turn);
    let values = match eval.step_until_yield(None) {
        StepOutcome::Done(vs) => vs,
        other => panic!("unexpected outcome: {other:?}"),
    };
    let last = *values.last().unwrap();
    assert_eq!(
        eval.arena().format_datum(last),
        "(\"Paris\" 7 #t (\"a\") \"x\")"
    );
}

#[test]
fn provenance_propagation_and_value_extensions() {
    let mut exts = ExtensionRegistry::new();
    let jev_tag = exts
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
                    Some(ExtPayload::Json(json!({
                        "confidence": obj.get("confidence").cloned().unwrap_or(json!(0.0)),
                        "negated": true,
                    })))
                })),
                binary: None,
            },
            SigmaCodec::json_passthrough(),
        ))
        .expect("register JevBool");
    let fp_tag = exts
        .register(ValueExtension::drop_on_derive("FilePath", BaseType::String))
        .expect("register FilePath");

    let mut arena = ValueArena::new();
    let mut envs = EnvStore::new();
    let chain = assemble_base_vocabulary(&[], &mut arena, &mut envs, &exts)
        .expect("assemble_base_vocabulary");

    let p_a = arena.prov.mint(1);
    let p_b = arena.prov.mint(2);

    // Provenance-tagged list `(1 2 3)` and strings `"foo"`, `"bar"`.
    let n1 = arena.alloc_exact(AExact::from_int(1).unwrap());
    let n2 = arena.alloc_exact(AExact::from_int(2).unwrap());
    let n3 = arena.alloc_exact(AExact::from_int(3).unwrap());
    let raw_list = arena.alloc_list(&[n1, n2, n3]);
    let tainted_list = arena.with_provenance(raw_list, p_a);

    let s1_raw = arena.alloc_string("/workspace/");
    let s1 = arena.with_provenance(s1_raw, p_a);
    arena.attach_extension(
        s1,
        ExtEntry {
            tag: fp_tag,
            payload: ExtPayload::Json(json!({ "verified": true })),
        },
    );
    let s2_raw = arena.alloc_string("file.txt");
    let s2 = arena.with_provenance(s2_raw, p_b);

    let jb = arena.alloc_bool_fresh(true);
    let jb = arena.with_provenance(jb, p_a);
    arena.attach_extension(
        jb,
        ExtEntry {
            tag: jev_tag,
            payload: ExtPayload::Json(json!({ "confidence": 0.9 })),
        },
    );

    let root = envs.alloc_root_from_chain(&chain);
    let user_frame = envs.alloc_frame(Some(root));
    for (name, val) in [
        ("xs", tainted_list),
        ("p1", s1),
        ("p2", s2),
        ("jb", jb),
    ] {
        let sym = arena.intern_symbol(name);
        envs.bind_once(user_frame, sym, val, name).unwrap();
    }

    let program = r#"
        (list
          (map (lambda (x) (+ x 10)) xs)
          (filter even? xs)
          (append xs '(9))
          (string-append p1 p2)
          (not jb))
    "#;
    let raw = read_program(program, &mut arena).unwrap();
    let expanded = expand_program(&raw, &mut arena).unwrap();

    let mut eval = Evaluator::with_state(arena, envs, Arc::new(chain), Arc::new(exts), true);
    eval.eval_forms_in_frame(&expanded.forms, user_frame);
    let values = match eval.step_until_yield(None) {
        StepOutcome::Done(vs) => vs,
        other => panic!("unexpected outcome: {other:?}"),
    };
    let result_list = *values.last().unwrap();
    let arena = eval.into_arena();
    let (items, _) = arena.split_list(result_list);
    assert_eq!(items.len(), 5);

    let mapped = items[0];
    let filtered = items[1];
    let appended = items[2];
    let joined = items[3];
    let negated = items[4];

    assert_eq!(arena.format_datum(mapped), "(11 12 13)");
    assert!(arena.prov.contains(arena.prov(mapped), 1));

    assert_eq!(arena.format_datum(filtered), "(2)");
    assert!(arena.prov.contains(arena.prov(filtered), 1));

    assert_eq!(arena.format_datum(appended), "(1 2 3 9)");
    assert!(arena.prov.contains(arena.prov(appended), 1));

    // `string-append` unions provenance P10/P11 AND drops `FilePath` (DropOnDerive)!
    assert_eq!(arena.as_string(joined), Some("/workspace/file.txt"));
    assert!(arena.prov.contains(arena.prov(joined), 1));
    assert!(arena.prov.contains(arena.prov(joined), 2));
    assert!(arena.extension_of(joined).is_none(), "FilePath must drop on derive");

    // `not` preserves provenance AND propagates `JevBool` algebraically!
    assert_eq!(arena.as_bool(negated), Some(false));
    assert!(arena.prov.contains(arena.prov(negated), 1));
    let neg_ext = arena.extension_of(negated).expect("JevBool must propagate through not");
    assert_eq!(neg_ext.tag, jev_tag);
    assert_eq!(
        neg_ext.payload,
        ExtPayload::Json(json!({ "confidence": 0.9, "negated": true }))
    );
}
