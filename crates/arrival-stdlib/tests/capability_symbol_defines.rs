//! Native Rust port of the 20 remaining `*-symbol-define*.test.ts`,
//! `*-migration.test.ts`, `overridable*.test.ts`, `dict.test.ts`, and
//! `srfi-95.test.ts` suites from `packages/arrival/src/env/`.
//!
//! Each section verifies both:
//! 1. Static capability metadata via [`arrival_stdlib::get_capability_metadata`]
//!    (arms, `deps` C3 edges, `macroAttribute`, `hygienic`, `body`, `door.isSyntax`,
//!    `door.reason`, contract slots).
//! 2. Live Scheme runtime behavior via [`arrival_eval::Evaluator`] over
//!    [`base_roster`], [`overridable_capability_with_params`], and
//!    [`schema_capability`].

#![forbid(unsafe_code)]

use arrival_core::{ExtensionRegistry, ValueArena, expand_program, read_program};
use arrival_eval::{CapabilityNode, EnvStore, Evaluator, FrameId, StepOutcome, Vocabulary};
use arrival_stdlib::{
    OVERRIDABLE_MACRO_PRELUDE, assemble_base_vocabulary, base_macro_prelude, base_roster,
    base_roster_nodes, get_capability_metadata, list_base_capability_names,
    overridable_capability_with_params, schema_capability, seed_env_frames,
};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

// ---------------------------------------------------------------------------
// Test harness helpers
// ---------------------------------------------------------------------------

fn eval_str(src: &str) -> String {
    let mut arena = ValueArena::new();
    let mut envs = EnvStore::new();
    let exts = ExtensionRegistry::new();
    let chain = assemble_base_vocabulary(&[], &mut arena, &mut envs, &exts)
        .expect("assemble_base_vocabulary");
    let full = format!("{}\n{}", base_macro_prelude(), src);
    let raw = read_program(&full, &mut arena).expect("read_program");
    let expanded = expand_program(&raw, &mut arena).expect("expand_program");
    let root = envs.alloc_frame(Some(FrameId(0)));
    let mut eval = Evaluator::with_state(arena, envs, Arc::new(chain), Arc::new(exts), false);
    eval.eval_forms_in_frame(&expanded.forms, root);
    let values = match eval.step_until_yield(None) {
        StepOutcome::Done(vs) => vs,
        other => panic!("unexpected eval outcome for `{src}`: {other:?}"),
    };
    let last = *values.last().expect("at least one result value");
    eval.arena().format_datum(last)
}

fn eval_err_msg(src: &str) -> String {
    let mut arena = ValueArena::new();
    let mut envs = EnvStore::new();
    let exts = ExtensionRegistry::new();
    let chain = assemble_base_vocabulary(&[], &mut arena, &mut envs, &exts)
        .expect("assemble_base_vocabulary");
    let full = format!("{}\n{}", base_macro_prelude(), src);
    let raw = read_program(&full, &mut arena).expect("read_program");
    let expanded = expand_program(&raw, &mut arena).expect("expand_program");
    let root = envs.alloc_frame(Some(FrameId(0)));
    let mut eval = Evaluator::with_state(arena, envs, Arc::new(chain), Arc::new(exts), false);
    eval.eval_forms_in_frame(&expanded.forms, root);
    match eval.step_until_yield(None) {
        StepOutcome::Err(err) => err.to_string(),
        other => panic!("expected error for `{src}`, got {other:?}"),
    }
}

fn eval_overridable_with_params(src: &str, params: HashMap<String, Value>) -> Result<String, String> {
    let mut roots = vec![CapabilityNode::rust(overridable_capability_with_params(params))];
    roots.extend(base_roster_nodes());

    let mut arena = ValueArena::new();
    let vocab = Vocabulary::assemble(&roots, &mut arena, Arc::new(ExtensionRegistry::new()))
        .expect("assemble with overridable");
    let full = format!("{}\n{}\n{}", base_macro_prelude(), OVERRIDABLE_MACRO_PRELUDE, src);
    let raw = read_program(&full, &mut arena).expect("read_program");
    let expanded = expand_program(&raw, &mut arena).expect("expand_program");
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
    match eval.step_until_yield(None) {
        StepOutcome::Done(vs) => {
            let last = *vs.last().expect("at least one result value");
            Ok(eval.arena().format_datum(last))
        }
        StepOutcome::Err(err) => Err(err.to_string()),
        other => panic!("unexpected eval outcome for `{src}`: {other:?}"),
    }
}

fn eval_schema_all(src: &str) -> Result<Vec<String>, String> {
    let mut roots = vec![CapabilityNode::rust(schema_capability())];
    roots.extend(base_roster_nodes());

    let mut arena = ValueArena::new();
    let vocab = Vocabulary::assemble(&roots, &mut arena, Arc::new(ExtensionRegistry::new()))
        .expect("assemble with schema");
    let full = format!("{}\n{}", base_macro_prelude(), src);
    let raw = read_program(&full, &mut arena).expect("read_program");
    let expanded = expand_program(&raw, &mut arena).expect("expand_program");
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
    match eval.step_until_yield(None) {
        StepOutcome::Done(vs) => Ok(vs.iter().map(|&v| eval.arena().format_datum(v)).collect()),
        StepOutcome::Err(err) => Err(err.to_string()),
        other => panic!("unexpected eval outcome for `{src}`: {other:?}"),
    }
}

fn eval_schema(src: &str) -> String {
    eval_schema_all(src)
        .expect("expected schema eval success")
        .pop()
        .expect("at least one result value")
}

fn cap_meta(name: &str) -> &'static Value {
    get_capability_metadata(name).unwrap_or_else(|| panic!("missing metadata for `{name}`"))
}

fn cap_deps(name: &str) -> Vec<&'static str> {
    cap_meta(name)
        .get("deps")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("`{name}` missing deps array"))
        .iter()
        .map(|v| v.as_str().expect("dep string"))
        .collect()
}

fn cap_symbols(name: &str) -> &'static [Value] {
    cap_meta(name)
        .get("symbols")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_else(|| panic!("`{name}` missing symbols array"))
}

fn find_sym(cap_name: &str, sym_name: &str) -> &'static Value {
    cap_symbols(cap_name)
        .iter()
        .find(|s| s.get("name").and_then(Value::as_str) == Some(sym_name))
        .unwrap_or_else(|| panic!("capability `{cap_name}` missing symbol `{sym_name}`"))
}

fn sym_arm(sym: &Value) -> &str {
    sym.get("arm").and_then(Value::as_str).expect("symbol arm")
}

fn sym_body_non_empty(sym: &Value) -> bool {
    sym.get("body")
        .and_then(Value::as_str)
        .is_some_and(|b| !b.is_empty())
}

// ---------------------------------------------------------------------------
// 1. core-symbol-define-migration.test.ts — `scheme/core`
// ---------------------------------------------------------------------------

#[test]
fn core_symbol_define_metadata_and_runtime() {
    assert!(cap_deps("scheme/core").is_empty());
    assert!(cap_meta("scheme/core").get("prelude").is_none());

    for name in ["true", "false", "NaN"] {
        let sym = find_sym("scheme/core", name);
        assert_eq!(sym_arm(sym), "define", "{name}");
        assert!(sym_body_non_empty(sym), "{name} should have non-empty body");
        assert!(sym.get("input").is_some(), "{name} input");
        assert!(sym.get("output").is_some(), "{name} output");
    }
    assert_eq!(sym_arm(find_sym("scheme/core", "gensym")), "native");
    assert!(
        cap_symbols("scheme/core")
            .iter()
            .all(|s| s.get("name").and_then(Value::as_str) != Some("single")),
        "deleted symbol `single` must not appear in scheme/core"
    );

    assert_eq!(eval_str("true"), "#t");
    assert_eq!(eval_str("false"), "#f");
    let err = eval_err_msg("(single (list 'a))");
    assert!(
        err.to_lowercase().contains("unbound"),
        "expected unbound error for deleted `single`, got: {err}"
    );
}

// ---------------------------------------------------------------------------
// 2 & 3. overridable-symbol-define.test.ts & overridable.test.ts
// ---------------------------------------------------------------------------

#[test]
fn overridable_metadata_structural() {
    assert!(cap_meta("arrival/overridable").get("prelude").is_none());
    assert_eq!(cap_deps("arrival/overridable"), vec!["arrival/schema"]);

    let def_syntax = find_sym("arrival/overridable", "define/overridable");
    assert_eq!(sym_arm(def_syntax), "define-syntax");
    assert!(def_syntax.get("input").is_none());
    assert!(def_syntax.get("output").is_none());
    assert_eq!(
        def_syntax.get("macroAttribute").and_then(Value::as_str),
        Some("binder")
    );
    assert!(sym_body_non_empty(def_syntax));
    let hygienic = def_syntax
        .get("hygienic")
        .and_then(Value::as_array)
        .expect("define/overridable hygienic array");
    assert!(!hygienic.is_empty());

    let resolve = find_sym("arrival/overridable", "overridable/resolve");
    assert_eq!(sym_arm(resolve), "rosetta");
    assert!(resolve.get("input").is_some());
    assert!(resolve.get("output").is_some());
}

#[test]
fn overridable_runtime_overrides_defaults_and_structured_schemas() {
    let params = HashMap::from([("city".to_owned(), json!("Paris"))]);
    assert_eq!(
        eval_overridable_with_params(r#"(define/overridable city (s/string) "Berlin") city"#, params.clone())
            .expect("override"),
        "\"Paris\""
    );
    assert_eq!(
        eval_overridable_with_params(r#"(define/overridable city (s/string) "Berlin") city"#, HashMap::new())
            .expect("default"),
        "\"Berlin\""
    );
    assert_eq!(
        eval_overridable_with_params(
            r#"(define/overridable city (s/string) "Berlin")
               (define/overridable country (s/string) "France")
               (list city country)"#,
            params.clone(),
        )
        .expect("multiple"),
        "(\"Paris\" \"France\")"
    );
    assert_eq!(
        eval_overridable_with_params(r#"(overridable/resolve 'city (s/string) "Berlin")"#, params)
            .expect("direct resolve"),
        "\"Paris\""
    );

    // (s/optional (s/number))
    assert_eq!(
        eval_overridable_with_params(
            r#"(define/overridable size (s/optional (s/number)) 10) size"#,
            HashMap::new(),
        )
        .expect("optional default"),
        "10"
    );

    // (s/enum ...)
    assert_eq!(
        eval_overridable_with_params(
            r#"(define/overridable tier (s/enum "free" "pro") "free") tier"#,
            HashMap::from([("tier".to_owned(), json!("pro"))]),
        )
        .expect("enum override"),
        "\"pro\""
    );

    // (s/object ...) with required and optional fields
    assert_eq!(
        eval_overridable_with_params(
            r#"(define/overridable profile
                 (s/object (s/field/string "name") (s/field/integer "age"))
                 "unused")
               (@ profile "name")"#,
            HashMap::from([("profile".to_owned(), json!({ "name": "Maya", "age": 30 }))]),
        )
        .expect("object override"),
        "\"Maya\""
    );
    assert_eq!(
        eval_overridable_with_params(
            r#"(define/overridable profile
                 (s/object (s/field/string "name") (s/field "bio" (s/optional (s/string))))
                 "unused")
               (@ profile "bio")"#,
            HashMap::from([("profile".to_owned(), json!({ "name": "Maya", "bio": "hi" }))]),
        )
        .expect("nested optional present"),
        "\"hi\""
    );
    assert_eq!(
        eval_overridable_with_params(
            r#"(define/overridable profile
                 (s/object (s/field/string "name") (s/field "bio" (s/optional (s/string))))
                 "unused")
               (@ profile "name")"#,
            HashMap::from([("profile".to_owned(), json!({ "name": "Maya" }))]),
        )
        .expect("nested optional omitted"),
        "\"Maya\""
    );

    // (s/array (s/object ...))
    assert_eq!(
        eval_overridable_with_params(
            r#"(define/overridable users (s/array (s/object (s/field/string "name") (s/field/number "priority"))) '())
               (map (lambda (u) (@ u "name")) users)"#,
            HashMap::from([(
                "users".to_owned(),
                json!([{ "name": "john", "priority": 15 }, { "name": "mary", "priority": 5 }]),
            )]),
        )
        .expect("array of objects"),
        r#"("john" "mary")"#
    );
}

#[test]
fn overridable_validation_doors() {
    let bad_override = eval_overridable_with_params(
        r#"(define/overridable age (s/number) 30) age"#,
        HashMap::from([("age".to_owned(), json!("not-a-number"))]),
    )
    .expect_err("bad override must error");
    assert!(
        bad_override.contains(r#"define/overridable age: expected number, got "not-a-number" (from an environment override)"#),
        "unexpected bad override msg: {bad_override}"
    );

    let bad_default = eval_overridable_with_params(
        r#"(define/overridable age (s/number) "thirty") age"#,
        HashMap::new(),
    )
    .expect_err("bad default must error");
    assert!(
        bad_default.contains(r#"define/overridable age: expected number, got "thirty" (from the in-form default)"#),
        "unexpected bad default msg: {bad_default}"
    );

    let bad_tag = eval_overridable_with_params(
        r#"(define/overridable age "not-a-real-type" 30) age"#,
        HashMap::new(),
    )
    .expect_err("unrecognized tag must error");
    assert!(
        bad_tag.contains("define/overridable age: unrecognized type tag"),
        "unexpected bad tag msg: {bad_tag}"
    );

    let unbound_bare = eval_overridable_with_params(
        r#"(define/overridable age NotARealType 30) age"#,
        HashMap::new(),
    )
    .expect_err("bare unbound type name must error");
    assert!(
        unbound_bare.to_lowercase().contains("unbound") && unbound_bare.contains("NotARealType"),
        "unexpected unbound bare type msg: {unbound_bare}"
    );

    let empty_list_tag = eval_overridable_with_params(
        r#"(define/overridable x '() 5) x"#,
        HashMap::from([("x".to_owned(), json!("anything"))]),
    )
    .expect_err("empty tag must error");
    assert!(
        empty_list_tag.contains("define/overridable x: unrecognized type tag"),
        "unexpected empty tag msg: {empty_list_tag}"
    );

    let unknown_list_tag = eval_overridable_with_params(
        r#"(define/overridable x '("frobnicate" 1) 5) x"#,
        HashMap::from([("x".to_owned(), json!("literally anything"))]),
    )
    .expect_err("unknown list tag must error");
    assert!(
        unknown_list_tag.contains("define/overridable x: unrecognized type tag"),
        "unexpected unknown list tag msg: {unknown_list_tag}"
    );

    let bad_enum = eval_overridable_with_params(
        r#"(define/overridable tier (s/enum "free" "pro") "free") tier"#,
        HashMap::from([("tier".to_owned(), json!("enterprise"))]),
    )
    .expect_err("bad enum must error");
    assert!(
        bad_enum.contains(r#"define/overridable tier: expected one of ["free","pro"], got "enterprise""#),
        "unexpected bad enum msg: {bad_enum}"
    );

    let missing_field = eval_overridable_with_params(
        r#"(define/overridable profile
             (s/object (s/field/string "name") (s/field/integer "age"))
             "unused")
           profile"#,
        HashMap::from([("profile".to_owned(), json!({ "name": "Maya" }))]),
    )
    .expect_err("missing required field must error");
    assert!(
        missing_field.contains("define/overridable profile: expected"),
        "unexpected missing field msg: {missing_field}"
    );
}

// ---------------------------------------------------------------------------
// 4. dict.test.ts
// ---------------------------------------------------------------------------

#[test]
fn dict_constructor_and_predicate() {
    assert_eq!(eval_str("(:a (dict :a 1 :b 2))"), "1");
    assert_eq!(eval_str("(:b (dict :a 1 :b 2))"), "2");
    assert_eq!(eval_str("(null? (:missing (dict)))"), "#t");

    assert_eq!(eval_str(r#"(dict? (dict "a" 1))"#), "#t");
    assert_eq!(eval_str("(dict? (dict))"), "#t");
    assert_eq!(eval_str("(dict? '{:a 1})"), "#t");

    assert_eq!(eval_str("(dict? (list 1 2))"), "#f");
    assert_eq!(eval_str(r#"(dict? "str")"#), "#f");
    assert_eq!(eval_str("(dict? (vector 1 2))"), "#f");
    assert_eq!(eval_str("(dict? 5)"), "#f");
    assert_eq!(eval_str("(dict? #t)"), "#f");
    assert_eq!(eval_str("(dict? '())"), "#f");
}

// ---------------------------------------------------------------------------
// 5. polyglot-symbol-define.test.ts
// ---------------------------------------------------------------------------

#[test]
fn polyglot_metadata_and_c3_ordering() {
    for (pack, names) in [
        ("scheme/polyglot-clojure", ["->", "->>"]),
        ("scheme/polyglot-racket", ["~>", "~>>"]),
    ] {
        for name in names {
            let sym = find_sym(pack, name);
            assert_eq!(sym_arm(sym), "define-syntax", "{pack}:{name}");
            assert_eq!(
                sym.get("macroAttribute").and_then(Value::as_str),
                Some("expression"),
                "{pack}:{name}"
            );
            assert!(sym_body_non_empty(sym), "{pack}:{name} body");
            assert!(sym.get("hygienic").is_some(), "{pack}:{name} hygienic");
        }
    }

    // Constant vs variadic callable defines
    for (pack, name) in [
        ("scheme/polyglot", "nil"),
        ("scheme/polyglot", "flow"),
        ("scheme/polyglot-clojure", "comp"),
    ] {
        let sym = find_sym(pack, name);
        assert_eq!(sym_arm(sym), "define", "{pack}:{name}");
        assert!(sym_body_non_empty(sym), "{pack}:{name}");
        assert_eq!(
            sym.get("input").and_then(Value::as_array).map(Vec::len),
            Some(0),
            "{pack}:{name} constant input"
        );
        assert!(sym.get("inputRest").is_none(), "{pack}:{name} no rest");
    }
    for name in ["compose", "pipe"] {
        let sym = find_sym("scheme/polyglot", name);
        assert_eq!(sym_arm(sym), "define", "{name}");
        assert!(sym.get("inputRest").is_some(), "{name} should be variadic");
    }

    // C3 tail positioning in `base_roster()`
    let roster = base_roster();
    let roster_names: Vec<&str> = roster.iter().map(|c| c.name()).collect();
    let idx = |n: &str| {
        roster_names
            .iter()
            .position(|&x| x == n)
            .unwrap_or_else(|| panic!("base_roster missing `{n}`"))
    };
    assert!(idx("scheme/srfi-235") < idx("scheme/polyglot-racket"));
    assert!(idx("scheme/polyglot-racket") < idx("scheme/polyglot-clojure"));
    assert!(idx("scheme/polyglot-clojure") < idx("scheme/polyglot"));
    assert!(idx("scheme/polyglot") < idx("scheme/srfi-1"));
    assert!(idx("scheme/srfi-1") < idx("scheme/r7rs/exceptions"));
    assert!(idx("scheme/r7rs/exceptions") < idx("scheme/lists"));
    assert!(idx("scheme/polyglot-lisp") < idx("scheme/polyglot"));
    let _ = list_base_capability_names();
}

#[test]
fn polyglot_runtime_contracts_aliases_and_doors() {
    assert_eq!(eval_str("(-> 5 (+ 1) (* 2))"), "12");
    assert_eq!(eval_str("(->> (dict :a (dict :b 2)) :a :b)"), "2");
    assert_eq!(eval_str("(~>> 5 (- 20))"), "15");
    assert_eq!(eval_str("(~> 5 (+ 1) (* 2))"), "12");
    assert_eq!(eval_str("((pipe (lambda (x) (+ x 1)) (lambda (x) (* x 2))) 5)"), "12");
    assert_eq!(eval_str("(mapcar (lambda (x) (* x x)) (list 1 2 3))"), "(1 4 9)");
    assert_eq!(eval_str("(dict-count (dict :a 1 :b 2))"), "2");

    // Eager aliases share procedure identity
    assert_eq!(eval_str("(eq? comp compose)"), "#t");
    assert_eq!(eval_str("(eq? flow pipe)"), "#t");
    assert_eq!(eval_str("(null? nil)"), "#t");

    // Keyword accessors are applicable
    assert_eq!(eval_str("((compose :b :a) (dict :a (dict :b 7)))"), "7");
    assert_eq!(
        eval_str(r#"(@ (group-by :kind (list (dict :kind "x") (dict :kind "x"))) "x")"#),
        r#"({:kind "x"} {:kind "x"})"#
    );

    // Boundary rejections
    let _ = eval_err_msg("(zipmap 5 (list 1))");
    let _ = eval_err_msg("(update-in (dict :a 1) (list :a) 42)");

    // %dict-guard teaching doors
    let ref_err = eval_err_msg("(dict-ref (list 1 2) :a)");
    assert!(
        ref_err.contains("dict-ref: expected a dict"),
        "unexpected dict-ref error: {ref_err}"
    );
    let cnt_err = eval_err_msg(r#"(dict-count "nope")"#);
    assert!(
        cnt_err.contains("dict-count: expected a dict"),
        "unexpected dict-count error: {cnt_err}"
    );
}

// ---------------------------------------------------------------------------
// 6. schema-symbol-define-migration.test.ts — `arrival/schema`
// ---------------------------------------------------------------------------

#[test]
fn schema_metadata_and_wire_format() {
    assert!(cap_meta("arrival/schema").get("prelude").is_none());

    let expected_symbols = [
        "s/object",
        "s/array",
        "s/enum",
        "s/optional",
        "s/field",
        "s/string",
        "s/number",
        "s/integer",
        "s/boolean",
        "s/field/string",
        "s/field/number",
        "s/field/integer",
        "s/field/boolean",
        "s/field/_composite",
        "s/field/object",
        "s/field/array",
        "s/field/enum",
    ];
    for name in expected_symbols {
        let sym = find_sym("arrival/schema", name);
        assert_eq!(sym_arm(sym), "define", "{name}");
        assert!(sym.get("input").is_some(), "{name}.input");
        assert!(sym.get("output").is_some(), "{name}.output");
        assert!(sym_body_non_empty(sym), "{name}.body");
    }

    let mut deps = cap_deps("arrival/schema");
    deps.sort();
    assert_eq!(
        deps,
        vec![
            "scheme/equality",
            "scheme/lists",
            "scheme/numeric",
            "scheme/r7rs/exceptions",
            "scheme/strings",
        ]
    );

    // Wire-format equivalence pins
    assert_eq!(
        eval_schema(r#"(s/object (s/field "name" "string") (s/field "occupation" "string"))"#),
        r#"("object" ("name" "string") ("occupation" "string"))"#
    );
    assert_eq!(eval_schema("(s/object)"), r#"("object")"#);
    assert_eq!(eval_schema(r#"(s/array "string")"#), r#"("array" "string")"#);
    assert_eq!(
        eval_schema(r#"(s/array (s/object (s/field "name" "string") (s/field "bucket" (s/enum "A" "B"))))"#),
        r#"("array" ("object" ("name" "string") ("bucket" ("enum" "A" "B"))))"#
    );
    assert_eq!(eval_schema(r#"(s/enum "A" "B" "C" "D")"#), r#"("enum" "A" "B" "C" "D")"#);
    assert_eq!(eval_schema("(s/optional (s/string))"), r#""string/optional""#);
    assert_eq!(
        eval_schema(r#"(s/optional (s/enum "A" "B"))"#),
        r#"("enum/optional" "A" "B")"#
    );
    assert_eq!(
        eval_schema(r#"(s/field/string "name" "the persona's full name")"#),
        r#"("name" "string" "the persona's full name")"#
    );
    assert_eq!(eval_schema(r#"(s/field/integer "age")"#), r#"("age" "integer")"#);
    assert_eq!(
        eval_schema(r#"(s/field/array "pains" (s/array "string"))"#),
        r#"("pains" ("array" "string"))"#
    );
    assert_eq!(
        eval_schema(r#"(s/field/object "owner" "who owns it" (s/object (s/field "name" (s/string))))"#),
        r#"("owner" ("object" ("name" "string")) "who owns it")"#
    );
    assert_eq!(
        eval_schema(
            r#"(s/object
                 (s/field/string  "name"     "the persona's full name")
                 (s/field/integer "age")
                 (s/field/boolean "verified" "true if email-confirmed"))"#
        ),
        r#"("object" ("name" "string" "the persona's full name") ("age" "integer") ("verified" "boolean" "true if email-confirmed"))"#
    );
    assert_eq!(
        eval_schema("(list (s/string) (s/number) (s/integer) (s/boolean))"),
        r#"("string" "number" "integer" "boolean")"#
    );

    // Malformed calls error
    assert!(eval_schema_all(r#"(s/field "name")"#).is_err());
    let comp_err = eval_schema_all(r#"(s/field/_composite "name" 1 2 3)"#)
        .expect_err("expected composite arity error");
    assert!(
        comp_err.contains("s/field/composite: expected (name config) or (name desc config)"),
        "unexpected composite error: {comp_err}"
    );
}

// ---------------------------------------------------------------------------
// 7. binding-symbol-define-migration.test.ts — `scheme/r7rs/binding`
// ---------------------------------------------------------------------------

#[test]
fn r7rs_binding_doors_metadata_and_runtime() {
    assert!(cap_meta("scheme/r7rs/binding").get("prelude").is_none());
    assert!(cap_deps("scheme/r7rs/binding").is_empty());

    let door_names = ["set!", "values", "call-with-values", "let-values", "let*-values", "define-values"];
    let mut actual: Vec<&str> = cap_symbols("scheme/r7rs/binding")
        .iter()
        .map(|s| s.get("name").and_then(Value::as_str).expect("name"))
        .collect();
    actual.sort();
    let mut expected = door_names.to_vec();
    expected.sort();
    assert_eq!(actual, expected);

    for name in door_names {
        let sym = find_sym("scheme/r7rs/binding", name);
        assert_eq!(sym_arm(sym), "door", "{name}");
        let door = sym.get("door").expect("door obj");
        assert!(
            door.get("reason")
                .and_then(Value::as_str)
                .is_some_and(|r| !r.is_empty()),
            "{name} door reason"
        );
    }
    for syntax_door in ["set!", "let-values", "let*-values", "define-values"] {
        assert_eq!(
            find_sym("scheme/r7rs/binding", syntax_door)
                .get("door")
                .and_then(|d| d.get("isSyntax"))
                .and_then(Value::as_bool),
            Some(true),
            "{syntax_door}.door.isSyntax"
        );
    }

    for src in [
        "(set! 1 2)",
        "(values 1 2)",
        "(call-with-values (lambda () 1) list)",
        "(let-values 1 2)",
        "(let*-values 1 2)",
        "(define-values 1 2)",
    ] {
        let msg = eval_err_msg(src);
        assert!(!msg.is_empty(), "{src} must return non-empty door error");
    }
}

// ---------------------------------------------------------------------------
// 8. control-symbol-define-migration.test.ts — `scheme/r7rs/control`
// ---------------------------------------------------------------------------

#[test]
fn r7rs_control_doors_metadata_and_boundary() {
    assert!(cap_meta("scheme/r7rs/control").get("prelude").is_none());
    assert!(cap_deps("scheme/r7rs/control").is_empty());

    let door_names = [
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
    let mut actual: Vec<&str> = cap_symbols("scheme/r7rs/control")
        .iter()
        .map(|s| s.get("name").and_then(Value::as_str).expect("name"))
        .collect();
    actual.sort();
    let mut expected = door_names.to_vec();
    expected.push("case-lambda");
    expected.sort();
    assert_eq!(actual, expected);

    let case_lambda = find_sym("scheme/r7rs/control", "case-lambda");
    assert_eq!(sym_arm(case_lambda), "keyword", "case-lambda is a live core keyword");

    for name in door_names {
        let sym = find_sym("scheme/r7rs/control", name);
        assert_eq!(sym_arm(sym), "door", "{name}");
        assert!(sym.get("input").is_none(), "{name} no input");
        assert!(sym.get("output").is_none(), "{name} no output");
        assert!(sym.get("body").is_none(), "{name} no body");
        let reason = sym
            .get("door")
            .and_then(|d| d.get("reason"))
            .and_then(Value::as_str)
            .expect("door reason");
        assert!(reason.len() > 20, "{name} reason too short: {reason}");
    }

    // Syntax doors carry isSyntax: true
    for syntax_door in ["parameterize", "delay", "delay-force"] {
        assert_eq!(
            find_sym("scheme/r7rs/control", syntax_door)
                .get("door")
                .and_then(|d| d.get("isSyntax"))
                .and_then(Value::as_bool),
            Some(true),
            "{syntax_door}.door.isSyntax"
        );
    }

    // Boundary check: map/for-each/values/call-with-values live outside control
    let control_set: BTreeSet<&str> = actual.into_iter().collect();
    for outside in [
        "map",
        "for-each",
        "string-map",
        "vector-map",
        "string-for-each",
        "vector-for-each",
        "values",
        "call-with-values",
    ] {
        assert!(!control_set.contains(outside), "{outside} must not be in scheme/r7rs/control");
    }

    // Firing control doors errors with owner text
    for name in ["call/cc", "call-with-current-continuation", "dynamic-wind", "make-parameter", "force", "make-promise", "promise?"] {
        let msg = eval_err_msg(&format!("({name})"));
        assert!(!msg.is_empty(), "{name} must error");
    }
}

// ---------------------------------------------------------------------------
// 9. exceptions-migration.test.ts — `scheme/r7rs/exceptions`
// ---------------------------------------------------------------------------

#[test]
fn r7rs_exceptions_metadata_and_runtime() {
    assert!(cap_meta("scheme/r7rs/exceptions").get("prelude").is_none());
    assert!(cap_deps("scheme/r7rs/exceptions").is_empty());

    for name in ["raise", "raise-continuable", "with-exception-handler", "error"] {
        let sym = find_sym("scheme/r7rs/exceptions", name);
        assert_eq!(sym_arm(sym), "define", "{name}");
        assert_eq!(sym.get("effectful").and_then(Value::as_bool), Some(false), "{name}");
        assert!(sym.get("input").is_some(), "{name}.input");
        assert!(sym.get("output").is_some(), "{name}.output");
        assert!(sym_body_non_empty(sym), "{name}.body");
    }

    let guard = find_sym("scheme/r7rs/exceptions", "guard");
    assert_eq!(sym_arm(guard), "define-syntax");
    assert_eq!(guard.get("macroAttribute").and_then(Value::as_str), Some("binder"));
    assert!(guard.get("hygienic").is_some());
    assert!(sym_body_non_empty(guard));

    // Runtime equivalence
    assert_eq!(
        eval_str(r#"(guard (exn (else (error-object-message exn))) (error "BOOM!"))"#),
        "\"BOOM!\""
    );
    assert_eq!(
        eval_str(r#"(error-object-irritants (guard (exn (else exn)) (error "BOOM!" 1 2 3)))"#),
        "(1 2 3)"
    );
    assert_eq!(
        eval_str(
            r#"(with-exception-handler
                 (lambda (con) 42)
                 (lambda () (+ (raise-continuable "should be a number") 23)))"#
        ),
        "65"
    );
    assert_eq!(
        eval_str(
            r#"(guard (outer (#t (list 'outer outer)))
                 (with-exception-handler
                   (lambda (inner) (raise 'rethrown))
                   (lambda () (raise 'boom))))"#
        ),
        "(outer rethrown)"
    );
    assert_eq!(eval_str("(null? (error-object-irritants 5))"), "#t");

    // Contract enforcement / errors
    let _ = eval_err_msg(r#"(error 42 "irritant")"#);
    let _ = eval_err_msg("(error)");
    let _ = eval_err_msg("(with-exception-handler 42 (lambda () 1))");
    let _ = eval_err_msg("(with-exception-handler (lambda (e) e) 42)");
}

// ---------------------------------------------------------------------------
// 10. lists-symbol-define-migration.test.ts — `scheme/lists`
// ---------------------------------------------------------------------------

#[test]
fn r7rs_lists_metadata_positioning_and_doors() {
    assert!(cap_meta("scheme/lists").get("prelude").is_none());
    assert!(cap_deps("scheme/lists").is_empty());

    let door_names = ["set-car!", "set-cdr!", "append!", "list-set!"];
    let native_names = [
        "for-each", "cons", "list", "length", "apply", "make-list", "list-tail", "list-ref",
        "list-copy", "memq", "memv", "assq", "assv", "member", "assoc", "append", "reverse",
    ];
    let mut expected: Vec<&str> = Vec::new();
    expected.extend(door_names);
    expected.extend(native_names);
    expected.push("map");
    expected.sort();

    let mut actual: Vec<&str> = cap_symbols("scheme/lists")
        .iter()
        .map(|s| s.get("name").and_then(Value::as_str).expect("name"))
        .collect();
    actual.sort();
    assert_eq!(actual, expected);

    for name in native_names {
        let sym = find_sym("scheme/lists", name);
        assert_eq!(sym_arm(sym), "native", "{name}");
        assert!(sym.get("input").is_some(), "{name}.input");
        assert!(sym.get("output").is_some(), "{name}.output");
    }
    let map_sym = find_sym("scheme/lists", "map");
    assert_eq!(sym_arm(map_sym), "sequence");
    assert!(map_sym.get("input").is_some());
    assert!(map_sym.get("output").is_some());

    for name in door_names {
        let sym = find_sym("scheme/lists", name);
        assert_eq!(sym_arm(sym), "door", "{name}");
        assert!(sym.get("input").is_none(), "{name}");
        assert!(sym.get("output").is_none(), "{name}");
        assert!(sym.get("body").is_none(), "{name}");
        let reason = sym
            .get("door")
            .and_then(|d| d.get("reason"))
            .and_then(Value::as_str)
            .expect("reason");
        assert!(reason.len() > 20, "{name} reason");
        let err = eval_err_msg(&format!("({name} '(1 2) 0)"));
        assert!(!err.is_empty(), "{name} must error");
    }

    // c[ad]+r live outside scheme/lists
    for cxr in ["car", "cdr", "caar", "cadr", "cdar", "cddr"] {
        assert!(!actual.contains(&cxr), "{cxr} must not be in scheme/lists");
    }
    assert_eq!(eval_str("(car '(10 20 30))"), "10");
    assert_eq!(eval_str("(cdr '(10 20 30))"), "(20 30)");

    // BASE_ROSTER positioning: every dependent precedes scheme/lists
    let roster = base_roster();
    let roster_names: Vec<&str> = roster.iter().map(|c| c.name()).collect();
    assert_eq!(roster_names.iter().filter(|&&n| n == "scheme/lists").count(), 1);
    let lists_idx = roster_names.iter().position(|&n| n == "scheme/lists").unwrap();
    for (i, cap) in roster.iter().enumerate() {
        if cap.deps().iter().any(|d| d.name() == "scheme/lists") {
            assert!(
                i < lists_idx,
                "{} depends on scheme/lists and must precede it",
                cap.name()
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 11. strings-symbol-define-migration.test.ts — `scheme/strings`
// ---------------------------------------------------------------------------

#[test]
fn r7rs_strings_metadata_disjoint_from_srfi13_and_runtime() {
    assert!(cap_meta("scheme/strings").get("prelude").is_none());
    assert!(cap_deps("scheme/strings").is_empty());

    let mut expected = vec![
        "make-string", "string", "string-length", "string-ref", "string-set!", "string-fill!",
        "string=?", "string<?", "string>?", "string<=?", "string>=?",
        "string-ci=?", "string-ci<?", "string-ci>?", "string-ci<=?", "string-ci>=?",
        "string-append", "string->list", "list->string", "string-copy", "string-copy!",
        "string-upcase", "string-downcase", "string-foldcase", "string-map", "string-for-each",
        "substring", "string->number",
    ];
    expected.sort();

    let mut strings_names: Vec<&str> = cap_symbols("scheme/strings")
        .iter()
        .map(|s| s.get("name").and_then(Value::as_str).expect("name"))
        .collect();
    strings_names.sort();
    assert_eq!(strings_names, expected);

    let kinds: BTreeSet<&str> = cap_symbols("scheme/strings").iter().map(sym_arm).collect();
    assert_eq!(kinds, BTreeSet::from(["native", "door"]));

    // Disjointness from scheme/srfi-13
    let srfi13_names: BTreeSet<&str> = cap_symbols("scheme/srfi-13")
        .iter()
        .map(|s| s.get("name").and_then(Value::as_str).expect("name"))
        .collect();
    let overlap: Vec<&str> = strings_names
        .iter()
        .copied()
        .filter(|n| srfi13_names.contains(n))
        .collect();
    assert!(overlap.is_empty(), "unexpected strings/srfi-13 overlap: {overlap:?}");

    assert_eq!(eval_str(r#"(string-append "foo" "bar")"#), r#""foobar""#);
    let _ = eval_err_msg(r#"(string-set! (make-string 3 #\a) 0 #\b)"#);
}

// ---------------------------------------------------------------------------
// 12. syntax-symbol-define-migration.test.ts — `scheme/r7rs/syntax`
// ---------------------------------------------------------------------------

#[test]
fn r7rs_syntax_metadata_and_runtime() {
    assert!(cap_meta("scheme/r7rs/syntax").get("prelude").is_none());
    assert!(cap_deps("scheme/r7rs/syntax").is_empty());

    for name in ["define-syntax", "let-syntax", "letrec-syntax"] {
        let sym = find_sym("scheme/r7rs/syntax", name);
        assert_eq!(sym_arm(sym), "define-syntax", "{name}");
        assert_eq!(sym.get("macroAttribute").and_then(Value::as_str), Some("binder"), "{name}");
        assert!(sym.get("input").is_none(), "{name}");
        assert!(sym.get("output").is_none(), "{name}");
        assert!(sym.get("hygienic").is_some(), "{name}");
        assert!(sym_body_non_empty(sym), "{name}");
    }

    assert_eq!(
        eval_str("(define-syntax sq (syntax-rules () ((_ x) (* x x)))) (sq 6)"),
        "36"
    );
    assert_eq!(
        eval_str("(let-syntax ((sq (syntax-rules () ((_ x) (* x x))))) (sq 5))"),
        "25"
    );
    let _ = eval_err_msg("(begin (let-syntax ((sq (syntax-rules () ((_ x) (* x x))))) (sq 5)) (sq 7))");
    assert_eq!(
        eval_str(
            "(letrec-syntax ((my-or (syntax-rules ()
                                      ((_) #f)
                                      ((_ e) e)
                                      ((_ e1 e2 ...) (let ((t e1)) (if t t (my-or e2 ...)))))))
               (my-or #f #f 3))"
        ),
        "3"
    );
    let _ = eval_err_msg(
        "(let-syntax ((m (syntax-rules () ((_ x) (totally-unbound-name-xyz x))))) (m 5))",
    );
}

// ---------------------------------------------------------------------------
// 13. srfi-1-symbol-define.test.ts — `scheme/srfi-1`
// ---------------------------------------------------------------------------

#[test]
fn srfi_1_metadata_and_c3_positioning() {
    for door_name in ["take!", "filter!", "reverse!", "xcons", "lset-union", "car+cdr", "split-at"] {
        assert_eq!(sym_arm(find_sym("scheme/srfi-1", door_name)), "door", "{door_name}");
    }
    for live_name in ["take", "some", "any?", "every?", "any", "every"] {
        assert_ne!(sym_arm(find_sym("scheme/srfi-1", live_name)), "door", "{live_name}");
    }

    let roster = base_roster();
    let roster_names: Vec<&str> = roster.iter().map(|c| c.name()).collect();
    let srfi1_idx = roster_names.iter().position(|&n| n == "scheme/srfi-1").unwrap();
    for dep in ["scheme/r7rs/exceptions", "scheme/lists"] {
        assert_eq!(roster_names.iter().filter(|&&n| n == dep).count(), 1);
        let dep_idx = roster_names.iter().position(|&n| n == dep).unwrap();
        assert!(dep_idx > srfi1_idx, "{dep} must follow scheme/srfi-1");
    }
}

#[test]
fn srfi_1_runtime_equivalence_and_boundaries() {
    // take / drop on lists + dotted tails + vectors
    assert_eq!(eval_str("(take '(1 2 3 4 5) 2)"), "(1 2)");
    assert_eq!(eval_str("(drop '(1 2 3 4 5) 2)"), "(3 4 5)");
    assert_eq!(eval_str("(take '(1 2 3 . d) 2)"), "(1 2)");
    assert_eq!(eval_str("(drop '(1 2 3 . d) 2)"), "(3 . d)");
    assert_eq!(eval_str("(take '(1 2) 99)"), "(1 2)");
    assert_eq!(eval_str("(take #(1 2 3 4 5) 2)"), "#(1 2)");
    assert_eq!(eval_str("(drop #(1 2 3) 1)"), "#(2 3)");
    assert_eq!(eval_str("(take #(1 2) 99)"), "#(1 2)");
    assert_eq!(eval_str("(drop #(1 2) 99)"), "#()");
    assert_eq!(eval_str("(take-while even? #(2 4 6 1 8))"), "#(2 4 6)");
    assert_eq!(eval_str("(drop-while even? #(2 4 6 1 8))"), "#(1 8)");
    assert_eq!(eval_str("(take-while even? '())"), "()");
    assert_eq!(eval_str("(take '() 3)"), "()");
    let _ = eval_err_msg("(take 5 3)");
    let _ = eval_err_msg("(drop 5 3)");
    let _ = eval_err_msg("(take-while even? 42)");
    let _ = eval_err_msg("(drop-while even? 42)");

    // any? / every? / some vs value-returning any / every
    assert_eq!(eval_str("(some odd? '(2 4 5))"), "#t");
    assert_eq!(eval_str("(some odd? '(2 4 6))"), "#f");
    assert_eq!(eval_str("(some odd? '())"), "#f");
    assert_eq!(eval_str("(any? odd? '(2 4 5))"), "#t");
    assert_eq!(eval_str("(any? odd? '(2 4 6))"), "#f");
    assert_eq!(eval_str("(any? odd? '())"), "#f");
    assert_eq!(eval_str("(every? odd? '(1 3 5))"), "#t");
    assert_eq!(eval_str("(every? odd? '(1 3 4))"), "#f");
    assert_eq!(eval_str("(every? odd? '())"), "#t");
    assert_eq!(eval_str("(some (lambda (a b) (= (+ a b) 5)) '(1 2 3) '(9 3 9))"), "#t");

    assert_eq!(eval_str("(any (lambda (x) (assv x '((1 . a)))) '(0 1))"), "(1 . a)");
    assert_eq!(eval_str("(any odd? '(2 4))"), "#f");
    assert_eq!(eval_str("(every (lambda (x) (* x 2)) '(1 2))"), "4");
    assert_eq!(eval_str("(every odd? '(1 3 5))"), "#t");
    assert_eq!(eval_str("(any odd? '())"), "#f");
    assert_eq!(eval_str("(every odd? '())"), "#t");
    assert_eq!(eval_str("(any (lambda (x) '()) '(1))"), "()");
    assert_eq!(eval_str("(any (lambda (x) (if (odd? x) 99 #f)) '(2 4 5))"), "99");

    // Vector acceptance
    assert_eq!(eval_str("(every even? #(2 4 6))"), "#t");
    assert_eq!(eval_str("(every? odd? #(1 3 5))"), "#t");
    assert_eq!(eval_str("(every? odd? #(1 3 4))"), "#f");
    assert_eq!(eval_str("(every even? #())"), "#t");
    assert_eq!(eval_str("(any odd? #(2 4 5))"), "#t");
    assert_eq!(eval_str("(first #(9 8))"), "9");
    assert_eq!(eval_str("(delete-duplicates #(1 2 1))"), "(1 2)");
    assert_eq!(eval_str("(count even? #(1 2 3 4))"), "2");

    // zip / take-while / drop-while / find-tail / list-index / unfold
    assert_eq!(eval_str("(zip '(1 2 3) '(a b))"), "((1 a) (2 b))");
    assert_eq!(eval_str("(zip '() '(a b))"), "()");
    assert_eq!(eval_str("(zip)"), "()");
    assert_eq!(eval_str("(take-while even? '(2 4 6 1 8))"), "(2 4 6)");
    assert_eq!(eval_str("(drop-while even? '(2 4 6 1 8))"), "(1 8)");
    assert_eq!(eval_str("(find-tail odd? '(2 4 5 6))"), "(5 6)");
    assert_eq!(eval_str("(find-tail odd? '(2 4 6))"), "#f");
    assert_eq!(eval_str("(list-index odd? '(2 4 5 6))"), "2");
    assert_eq!(eval_str("(list-index odd? '(2 4 6))"), "#f");
    assert_eq!(eval_str("(unfold (lambda (x) (if (< x 4) (cons x (+ x 1)) #f)) 1)"), "(1 2 3)");

    // iota / range / list-tabulate / delete / delete-duplicates / remove
    assert_eq!(eval_str("(iota 4)"), "(0 1 2 3)");
    assert_eq!(eval_str("(iota 3 1 2)"), "(1 3 5)");
    assert_eq!(eval_str("(range 3)"), "(0 1 2)");
    assert_eq!(eval_str("(list-tabulate 4 (lambda (i) (* i i)))"), "(0 1 4 9)");
    assert_eq!(eval_str("(delete 2 '(1 2 3 2 4))"), "(1 3 4)");
    assert_eq!(eval_str("(delete-duplicates '(1 2 1 3 2))"), "(1 2 3)");
    assert_eq!(eval_str("(remove odd? '(1 2 3 4))"), "(2 4)");

    // folds / append / count / last / first? / length+
    assert_eq!(eval_str("(fold-right cons '() '(1 2 3))"), "(1 2 3)");
    assert_eq!(eval_str("(reduce-right - 0 '(2 3 4))"), "3");
    assert_eq!(eval_str("(reduce-right - 42 '())"), "42");
    assert_eq!(eval_str("(concatenate '((1 2) () (3)))"), "(1 2 3)");
    assert_eq!(eval_str("(append-reverse '(3 2 1) '(4 5))"), "(1 2 3 4 5)");
    assert_eq!(eval_str("(append-map (lambda (x) (list x x)) '(1 2))"), "(1 1 2 2)");
    assert_eq!(eval_str("(filter-map (lambda (x) (if (odd? x) (* x 10) #f)) '(1 2 3))"), "(10 30)");
    assert_eq!(eval_str("(count odd? '(1 2 3 4 5))"), "3");
    assert_eq!(eval_str("(last '(1 2 3))"), "3");
    assert_eq!(eval_str("(last-pair '(1 2 3))"), "(3)");
    assert_eq!(eval_str("(first? '())"), "#f");
    assert_eq!(eval_str("(first? '(7))"), "7");
    assert_eq!(eval_str("(first? 5)"), "#f");
    assert_eq!(eval_str("(first-or '() 9)"), "9");
    assert_eq!(eval_str("(length+ '(1 2 3))"), "3");
    assert_eq!(eval_str("(length+ '(1 2 . 3))"), "2");

    // Two-list products
    assert_eq!(eval_str("(partition even? '(1 2 3 4 5 6))"), "((2 4 6) (1 3 5))");
    assert_eq!(eval_str("(span even? '(2 4 1 3))"), "((2 4) (1 3))");
    assert_eq!(eval_str("(break even? '(1 3 2 4))"), "((1 3) (2 4))");

    // Boundary rejections
    let _ = eval_err_msg(r#"(delete-duplicates "not-a-list")"#);
    let _ = eval_err_msg(r#"(fold-right "not-a-procedure" 0 (list 1 2))"#);
    let _ = eval_err_msg("(length+ 42)");
    let _ = eval_err_msg("(last-pair '())");
}

// ---------------------------------------------------------------------------
// 14. srfi-8-symbol-define.test.ts — `scheme/srfi-8`
// ---------------------------------------------------------------------------

#[test]
fn srfi_8_receive_door_metadata_and_runtime() {
    let syms = cap_symbols("scheme/srfi-8");
    assert_eq!(syms.len(), 1);
    let recv = find_sym("scheme/srfi-8", "receive");
    assert_eq!(sym_arm(recv), "door");
    assert_eq!(
        recv.get("door")
            .and_then(|d| d.get("isSyntax"))
            .and_then(Value::as_bool),
        Some(true)
    );
    let msg = eval_err_msg("(receive 1 2)");
    assert!(
        msg.contains("multiple-value returns are omitted from arrival by design")
            || msg.contains("continuation arity"),
        "unexpected receive door msg: {msg}"
    );
}

// ---------------------------------------------------------------------------
// 15. srfi-26-symbol-define.test.ts — `scheme/srfi-26`
// ---------------------------------------------------------------------------

#[test]
fn srfi_26_cut_cute_metadata_and_runtime() {
    for name in ["cut", "cute"] {
        let sym = find_sym("scheme/srfi-26", name);
        assert_eq!(sym_arm(sym), "define-syntax", "{name}");
        assert_eq!(sym.get("macroAttribute").and_then(Value::as_str), Some("opaque"), "{name}");
        assert!(sym.get("input").is_none(), "{name}");
        assert!(sym.get("output").is_none(), "{name}");
        assert!(sym.get("hygienic").is_some(), "{name}");
        assert!(sym_body_non_empty(sym), "{name}");
    }

    assert_eq!(eval_str("((cut cons <> 1) 0)"), "(0 . 1)");
    assert_eq!(eval_str("((cut list 1 <> 3) 2)"), "(1 2 3)");
    assert_eq!(eval_str("((cut list <...>) 1 2 3)"), "(1 2 3)");
    assert_eq!(eval_str("((cut list <> <...>) 1 2 3)"), "(1 2 3)");
    assert_eq!(eval_str("((cute cons <> 1) 0)"), "(0 . 1)");
    assert_eq!(eval_str(r#"((cut list 5 "x"))"#), r#"(5 "x")"#);
    assert_eq!(eval_str("((cut list <> 2) 1)"), "(1 2)");
    assert_eq!(eval_str("((cute list <> 2) 1)"), "(1 2)");
}

// ---------------------------------------------------------------------------
// 16. srfi-43-symbol-define.test.ts — `scheme/srfi-43`
// ---------------------------------------------------------------------------

#[test]
fn srfi_43_runtime_equivalence_and_boundaries() {
    let kons = "(lambda (acc elt) (cons elt acc))";
    assert_eq!(eval_str(&format!("(vector-fold {kons} '() #(1 2 3))")), "(3 2 1)");
    assert_eq!(eval_str(&format!("(vector-fold-right {kons} '() #(1 2 3))")), "(1 2 3)");

    assert_eq!(eval_str("(vector-count even? #(1 2 3 4 5))"), "2");
    assert_eq!(eval_str("(vector-index odd? #(2 4 5 6))"), "2");
    assert_eq!(eval_str("(vector-index odd? #(2 4 6))"), "#f");
    assert_eq!(eval_str("(vector-empty? #())"), "#t");
    assert_eq!(eval_str("(vector-empty? #(1))"), "#f");

    assert_eq!(eval_str("(vector-any even? #(1 3 4))"), "#t");
    assert_eq!(eval_str("(vector-any even? #(1 3 5))"), "#f");
    assert_eq!(eval_str("(vector-every even? #(2 4 6))"), "#t");
    assert_eq!(eval_str("(vector-every even? #(2 4 5))"), "#f");
    assert_eq!(eval_str("(vector-every even? #())"), "#t");

    let sorted = "#(1 3 5 7 9 11)";
    let cmp = "(lambda (elt v) (- elt v))";
    assert_eq!(eval_str(&format!("(vector-binary-search {sorted} 7 {cmp})")), "3");
    assert_eq!(eval_str(&format!("(vector-binary-search {sorted} 8 {cmp})")), "#f");
    assert_eq!(eval_str(&format!("(vector-binary-search {sorted} 1 {cmp})")), "0");
    assert_eq!(eval_str(&format!("(vector-binary-search {sorted} 11 {cmp})")), "5");

    let _ = eval_err_msg(r#"(vector-count "not-a-procedure" #(1 2 3))"#);
    let _ = eval_err_msg(r#"(vector-fold cons (list) "not-a-vector")"#);
    let _ = eval_err_msg(r#"(vector-binary-search #(1 2 3) 2 "not-a-procedure")"#);
}

// ---------------------------------------------------------------------------
// 17. srfi-95.test.ts — `scheme/srfi-95`
// ---------------------------------------------------------------------------

#[test]
fn srfi_95_sort_metadata_and_runtime() {
    let sort_sym = find_sym("scheme/srfi-95", "sort");
    assert_eq!(sym_arm(sort_sym), "sequence");
    assert_eq!(sort_sym.get("effectful").and_then(Value::as_bool), Some(false));

    let inputs = sort_sym
        .get("input")
        .and_then(Value::as_array)
        .expect("sort input array");
    assert_eq!(inputs.len(), 2);
    assert_eq!(inputs[0].get("x-arrival").and_then(Value::as_str), Some("schemeValue"));
    assert_eq!(inputs[1].get("x-arrival").and_then(Value::as_str), Some("lambda"));
    assert_eq!(
        inputs[1].get("x-arrival-optional").and_then(Value::as_bool),
        Some(true)
    );

    let outputs = sort_sym
        .get("output")
        .and_then(Value::as_array)
        .expect("sort output array");
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0].get("x-arrival").and_then(Value::as_str), Some("schemeValue"));

    // Runtime sorting behavior
    assert_eq!(eval_str("(sort '(3 1 4 1 5 9))"), "(1 1 3 4 5 9)");
    assert_eq!(eval_str("(sort '(3 1 4 2) >)"), "(4 3 2 1)");
    assert_eq!(eval_str("(sort #(3 1 2) <)"), "#(1 2 3)");
}

// ---------------------------------------------------------------------------
// 18. srfi-128-symbol-define.test.ts — `scheme/srfi-128`
// ---------------------------------------------------------------------------

#[test]
fn srfi_128_comparators_runtime_and_boundaries() {
    assert_eq!(eval_str("(comparator? (make-comparator number? = < (lambda (x) 0)))"), "#t");
    assert_eq!(eval_str("(=? (default-comparator) 1 1 1)"), "#t");
    assert_eq!(eval_str("(<? (default-comparator) 1 2 3)"), "#t");
    assert_eq!(eval_str("(>? (default-comparator) 3 2 1)"), "#t");
    assert_eq!(eval_str("(<=? (default-comparator) 1 1 2)"), "#t");
    assert_eq!(eval_str("(>=? (default-comparator) 2 2 1)"), "#t");
    assert_eq!(eval_str("(<? (default-comparator) 1 3 2)"), "#f");

    assert_eq!(eval_str(r#"(<? (default-comparator) 1 "a")"#), "#t");
    assert_eq!(eval_str(r#"(<? (default-comparator) #\a "aa")"#), "#t");
    assert_eq!(eval_str("(<? (default-comparator) 'sym '())"), "#t");
    assert_eq!(eval_str("(<? (default-comparator) #f #t)"), "#t");

    assert_eq!(eval_str("(comparator-hashable? (default-comparator))"), "#f");
    assert_eq!(eval_str("(<? (make-default-comparator) 1 2)"), "#t");
    assert_eq!(eval_str("(<? (default-comparator) 1 2)"), "#t");

    assert_eq!(eval_str("(comparator? 5)"), "#f");
    assert_eq!(eval_str(r#"(comparator? "hello")"#), "#f");
    assert_eq!(eval_str("(comparator? (make-comparator number? = <))"), "#t");

    let _ = eval_err_msg(r#"(make-comparator "not-a-procedure" = <)"#);
    let _ = eval_err_msg("(comparator-type-test-predicate 5)");
    let _ = eval_err_msg("(comparator-ordering-predicate (cons 1 2))");
}

// ---------------------------------------------------------------------------
// 19. srfi-189-symbol-define.test.ts — `scheme/srfi-189`
// ---------------------------------------------------------------------------

#[test]
fn srfi_189_maybe_either_runtime_and_boundaries() {
    // Constructors + predicates
    assert_eq!(eval_str("(just? (just 42))"), "#t");
    assert_eq!(eval_str("(nothing? (just 42))"), "#f");
    assert_eq!(eval_str("(nothing? (nothing))"), "#t");
    assert_eq!(eval_str("(just? (nothing))"), "#f");
    assert_eq!(eval_str("(maybe? (just 1))"), "#t");
    assert_eq!(eval_str("(maybe? (nothing))"), "#t");
    assert_eq!(eval_str(r#"(maybe? "not-a-maybe")"#), "#f");

    assert_eq!(eval_str("(left? (left 'err))"), "#t");
    assert_eq!(eval_str("(right? (right 42))"), "#t");
    assert_eq!(eval_str("(right? (left 'err))"), "#f");
    assert_eq!(eval_str("(either? (left 'err))"), "#t");
    assert_eq!(eval_str("(either? (right 1))"), "#t");
    assert_eq!(eval_str("(either? 42)"), "#f");

    // Maybe accessors/combinators
    assert_eq!(eval_str("(maybe-ref (just 7))"), "7");
    assert_eq!(eval_str("(maybe-ref (nothing) (lambda () 'fallback))"), "fallback");
    assert!(eval_err_msg("(maybe-ref (nothing))").contains("maybe-ref: Nothing"));
    assert_eq!(eval_str("(maybe-ref/default (just 1) 99)"), "1");
    assert_eq!(eval_str("(maybe-ref/default (nothing) 99)"), "99");
    assert_eq!(eval_str("(just? (maybe-bind (just 1) (lambda (x) (just (+ x 1)))))"), "#t");
    assert_eq!(eval_str("(maybe-ref (maybe-bind (just 1) (lambda (x) (just (+ x 1)))))"), "2");
    assert_eq!(eval_str("(nothing? (maybe-bind (nothing) (lambda (x) (just x))))"), "#t");
    assert_eq!(eval_str("(maybe-ref (maybe-map (lambda (x) (* x 2)) (just 5)))"), "10");
    assert_eq!(eval_str("(nothing? (maybe-map (lambda (x) (* x 2)) (nothing)))"), "#t");
    assert_eq!(eval_str("(maybe->list (just 5))"), "(5)");
    assert_eq!(eval_str("(maybe->list (nothing))"), "()");
    assert_eq!(eval_str("(nothing? (list->maybe '()))"), "#t");
    assert_eq!(eval_str("(maybe-ref (list->maybe '(9 10)))"), "9");
    assert_eq!(eval_str("(right? (maybe->either (just 1) 'no-just))"), "#t");
    assert_eq!(eval_str("(left? (maybe->either (nothing) 'no-just))"), "#t");
    assert_eq!(eval_str("(either-ref/default (maybe->either (nothing) 'no-just) 'unused)"), "unused");

    // Either accessors/combinators
    assert_eq!(eval_str("(either-ref (right 7))"), "7");
    assert_eq!(eval_str("(either-ref (left 'boom) (lambda (v) v))"), "boom");
    assert!(eval_err_msg("(either-ref (left 'boom))").contains("either-ref: Left"));
    assert_eq!(eval_str("(either-ref/default (right 1) 99)"), "1");
    assert_eq!(eval_str("(either-ref/default (left 'boom) 99)"), "99");
    assert_eq!(eval_str("(either-ref (either-bind (right 1) (lambda (x) (right (+ x 1)))))"), "2");
    assert_eq!(eval_str("(left? (either-bind (left 'boom) (lambda (x) (right x))))"), "#t");
    assert_eq!(eval_str("(either-ref (either-map (lambda (x) (* x 2)) (right 5)))"), "10");
    assert_eq!(eval_str("(left? (either-map (lambda (x) (* x 2)) (left 'boom)))"), "#t");
    assert_eq!(eval_str("(either->list (right 5))"), "(5)");
    assert_eq!(eval_str("(either->list (left 'boom))"), "()");

    // guard integration & real scheme list return
    assert_eq!(eval_str("(guard (exn (#t 'caught)) (either-swap 42))"), "caught");
    assert_eq!(eval_str("(car (maybe->list (just 5)))"), "5");
    assert_eq!(eval_str("(null? (maybe->list (nothing)))"), "#t");

    // Boundary rejections
    let _ = eval_err_msg(r#"(maybe-bind (just 1) "not-a-procedure")"#);
    let _ = eval_err_msg(r#"(either-map "not-a-procedure" (right 1))"#);
}

// ---------------------------------------------------------------------------
// 20. srfi-235-symbol-define.test.ts — `scheme/srfi-235`
// ---------------------------------------------------------------------------

#[test]
fn srfi_235_combinators_runtime_and_boundaries() {
    assert_eq!(eval_str("((complement not) #t)"), "#t");
    assert_eq!(eval_str("((complement not) #f)"), "#f");
    assert_eq!(eval_str("((constantly 42) 1 2 3)"), "42");
    assert_eq!(eval_str("(always 7 8 9)"), "#t");
    assert_eq!(eval_str("(never 7 8 9)"), "#f");
    assert_eq!(eval_str("(define (add1 a) (+ a 1)) ((curry add1) 41)"), "42");

    let _ = eval_err_msg(r#"(complement "not-a-procedure")"#);
    let _ = eval_err_msg("(curry 5)");
}

// ---------------------------------------------------------------------------
// 21. Metadata ↔ Runtime ↔ Manifest parity gate
// ---------------------------------------------------------------------------

#[test]
fn base_roster_metadata_matches_runtime_and_manifest() {
    let mut arena = ValueArena::new();
    let mut envs = EnvStore::new();
    let exts = ExtensionRegistry::new();
    let chain = assemble_base_vocabulary(&[], &mut arena, &mut envs, &exts)
        .expect("assemble_base_vocabulary");
    let runtime_bound: BTreeSet<String> = chain
        .bindings()
        .keys()
        .map(|s| arena.symbol_name(*s).to_owned())
        .collect();
    let runtime_doors: BTreeSet<String> = chain
        .doors()
        .keys()
        .map(|s| arena.symbol_name(*s).to_owned())
        .collect();
    let manifest = arrival_stdlib::base_roster_manifest();

    let mut missing_live = Vec::new();
    let mut missing_doors = Vec::new();
    let mut missing_manifest = Vec::new();

    for cap_name in list_base_capability_names() {
        let cap = get_capability_metadata(cap_name).expect("metadata");
        let symbols = cap["symbols"].as_array().expect("symbols array");
        for sym in symbols {
            let name = sym["name"].as_str().expect("symbol name");
            let arm = sym["arm"].as_str().expect("symbol arm");
            if name.starts_with('%') {
                continue;
            }
            match arm {
                "keyword" | "define-syntax" => continue,
                "door" => {
                    if !runtime_doors.contains(name) && !runtime_bound.contains(name) {
                        missing_doors.push(format!("{cap_name}/{name}"));
                    }
                    if !manifest.symbols.contains_key(name) && !manifest.keywords.contains(name) {
                        missing_manifest.push(format!("{cap_name}/{name} (door)"));
                    }
                }
                _ => {
                    if !runtime_bound.contains(name) {
                        missing_live.push(format!("{cap_name}/{name} ({arm})"));
                    }
                    if !manifest.symbols.contains_key(name) && !manifest.keywords.contains(name) {
                        missing_manifest.push(format!("{cap_name}/{name} ({arm})"));
                    }
                }
            }
        }
    }

    assert!(
        missing_live.is_empty() && missing_doors.is_empty() && missing_manifest.is_empty(),
        "metadata/runtime/manifest parity drift:\n  missing live: {missing_live:?}\n  missing doors: {missing_doors:?}\n  missing manifest: {missing_manifest:?}"
    );

    // Spot-check the 7 newly added live symbols and complex-number doors.
    assert_eq!(eval_str("(nan? NaN)"), "#t");
    assert_eq!(eval_str("(repr '(1 2))"), "\"(1 2)\"");
    assert_eq!(eval_str("(vector-for-each (lambda (x) x) #(1 2 3))"), "#<void>");
    assert_eq!(eval_str("(read-error? 42)"), "#f");
    assert_eq!(eval_str("(file-error? 42)"), "#f");
    assert_eq!(eval_str(r#"(@values (dict :a 1 :b 2))"#), "#(1 2)");
    assert_eq!(eval_str(r#"(@entries (dict :a 1 :b 2))"#), r#"#(("a" . 1) ("b" . 2))"#);
    for complex_op in [
        "(complex? 1)",
        "(real-part 1)",
        "(imag-part 1)",
        "(magnitude 1)",
        "(angle 1)",
        "(make-rectangular 1 2)",
        "(make-polar 1 0)",
    ] {
        let msg = eval_err_msg(complex_op);
        assert!(
            msg.contains("complex numbers are not supported"),
            "expected complex door for `{complex_op}`, got: {msg}"
        );
    }
}
