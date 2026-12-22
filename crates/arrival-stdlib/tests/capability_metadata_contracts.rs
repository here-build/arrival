//! Native Rust contract-precision and host-totalization integration tests ported from:
//! - `packages/arrival/src/env/__tests__/core/core-contract-precision.test.ts`
//! - `packages/arrival/src/env/__tests__/polyglot/polyglot-clojure-contract-precision.test.ts`
//! - `packages/arrival/src/env/__tests__/polyglot/polyglot-contract-precision.test.ts`
//! - `packages/arrival/src/env/r7rs/__tests__/binding-contract-precision.test.ts`
//! - `packages/arrival/src/env/r7rs/__tests__/bytevectors-contract-precision.test.ts`
//! - `packages/arrival/src/env/r7rs/__tests__/chars-contract-precision.test.ts`
//! - `packages/arrival/src/env/r7rs/__tests__/host-totalize.test.ts`
//! - `packages/arrival/src/env/r7rs/__tests__/lists-contract-precision.test.ts`
//! - `packages/arrival/src/env/r7rs/__tests__/numeric-contract-precision.test.ts`
//! - `packages/arrival/src/env/r7rs/__tests__/strings-contract-precision.test.ts`
//! - `packages/arrival/src/env/r7rs/__tests__/vectors-contract-precision.test.ts`
//! - `packages/arrival/src/env/srfi/__tests__/srfi-1-contract-precision.test.ts`
//! - `packages/arrival/src/env/srfi/__tests__/srfi-13-contract-precision.test.ts`
//! - `packages/arrival/src/env/srfi/__tests__/srfi-95-contract-precision.test.ts`

#![forbid(unsafe_code)]

use arrival_core::{
    ArrivalError, ExtensionRegistry, ValueArena, expand_program, read_program,
};
use arrival_eval::{EnvStore, Evaluator, StepOutcome};
use arrival_stdlib::{
    assemble_base_vocabulary, base_macro_prelude, get_capability_metadata,
    list_base_capability_names,
};
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::Arc;

// -----------------------------------------------------------------------------
// Helpers
// -----------------------------------------------------------------------------

fn cap_meta(name: &str) -> &'static Value {
    get_capability_metadata(name).unwrap_or_else(|| panic!("missing capability metadata `{name}`"))
}

fn cap_symbols(cap: &'static Value) -> &'static [Value] {
    cap.get("symbols")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .expect("capability metadata must have `symbols` array")
}

fn symbol_meta(cap_name: &str, sym_name: &str) -> &'static Value {
    let cap = cap_meta(cap_name);
    cap_symbols(cap)
        .iter()
        .find(|s| s.get("name").and_then(Value::as_str) == Some(sym_name))
        .unwrap_or_else(|| panic!("{cap_name}: no symbol named `{sym_name}`"))
}

fn symbol_names(cap_name: &str) -> Vec<&'static str> {
    cap_symbols(cap_meta(cap_name))
        .iter()
        .map(|s| {
            s.get("name")
                .and_then(Value::as_str)
                .expect("symbol must have string `name`")
        })
        .collect()
}

fn arm(sym: &Value) -> Option<&str> {
    sym.get("arm").and_then(Value::as_str)
}

fn effectful(sym: &Value) -> Option<bool> {
    sym.get("effectful").and_then(Value::as_bool)
}

fn type_override(sym: &Value) -> Option<&str> {
    sym.get("type").and_then(Value::as_str)
}

fn norm(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn assert_type_norm(cap: &str, sym_name: &str, expected: &str) {
    let sym = symbol_meta(cap, sym_name);
    let actual = type_override(sym)
        .unwrap_or_else(|| panic!("{cap}/{sym_name}: expected `type` override"));
    assert_eq!(norm(actual), norm(expected), "{cap}/{sym_name} type mismatch");
}

fn assert_type_exact(cap: &str, sym_name: &str, expected: &str) {
    let sym = symbol_meta(cap, sym_name);
    let actual = type_override(sym)
        .unwrap_or_else(|| panic!("{cap}/{sym_name}: expected `type` override"));
    assert_eq!(actual, expected, "{cap}/{sym_name} exact type mismatch");
}

fn input_slots(sym: &Value) -> &[Value] {
    sym.get("input")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .expect("symbol `input` must be a tuple array")
}

fn input_rest(sym: &Value) -> Option<&Value> {
    sym.get("inputRest")
}

fn output_slots(sym: &Value) -> &[Value] {
    sym.get("output")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .expect("symbol `output` must be an array")
}

fn arrival_tag(schema: &Value) -> Option<&str> {
    schema.get("x-arrival").and_then(Value::as_str)
}

fn is_piped(schema: &Value) -> bool {
    schema
        .get("x-arrival-pipe")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn is_optional(schema: &Value) -> bool {
    schema
        .get("x-arrival-optional")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn is_parallelizing(schema: &Value) -> bool {
    schema
        .get("x-arrival-parallelizing")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn has_union_tag(schema: &Value, tag: &str) -> bool {
    schema
        .get("oneOf")
        .and_then(Value::as_array)
        .is_some_and(|arms| arms.iter().any(|a| arrival_tag(a) == Some(tag)))
}

fn is_array_input(sym: &Value) -> bool {
    sym.get("inputIsArraySchema")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        && sym
            .get("input")
            .and_then(|i| i.get("type"))
            .and_then(Value::as_str)
            == Some("array")
}

/// Element tag for a purely variadic input represented either as
/// `input: []` + `inputRest: schema` or `input: { type: "array", items: schema }`.
fn variadic_element_tag(sym: &Value) -> Option<&str> {
    if is_array_input(sym) {
        return sym
            .get("input")
            .and_then(|i| i.get("items"))
            .and_then(arrival_tag);
    }
    if sym.get("input").and_then(Value::as_array).is_some_and(Vec::is_empty) {
        return input_rest(sym).and_then(arrival_tag);
    }
    None
}

fn is_unconstrained_schema(schema: &Value) -> bool {
    if schema.get("oneOf").is_some() {
        return false;
    }
    matches!(arrival_tag(schema), None | Some("unknown"))
}

fn is_input_degraded(sym: &Value) -> bool {
    match sym.get("input") {
        None => true,
        Some(Value::Object(obj)) => obj.get("items").is_none_or(is_unconstrained_schema),
        Some(Value::Array(slots)) if slots.is_empty() => {
            input_rest(sym).is_some_and(is_unconstrained_schema)
        }
        Some(Value::Array(_)) => false,
        Some(_) => true,
    }
}

fn is_output_degraded(sym: &Value) -> bool {
    match sym.get("output").and_then(Value::as_array) {
        None => true,
        Some(slots) if slots.len() == 1 => is_unconstrained_schema(&slots[0]),
        Some(_) => false,
    }
}

fn door_info(sym: &Value) -> (&str, Option<bool>) {
    assert_eq!(arm(sym), Some("door"), "expected door arm for {:?}", sym.get("name"));
    let door = sym
        .get("door")
        .unwrap_or_else(|| panic!("door symbol {:?} missing `door` object", sym.get("name")));
    let reason = door
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("door symbol {:?} missing `door.reason`", sym.get("name")));
    let is_syntax = door.get("isSyntax").and_then(Value::as_bool);
    (reason, is_syntax)
}

fn eval_err(src: &str) -> ArrivalError {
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
        StepOutcome::Err(err) => err,
        StepOutcome::Done(vs) => panic!("expected purity error for `{src}`, got {vs:?}"),
        other => panic!("unexpected eval outcome for `{src}`: {other:?}"),
    }
}

// -----------------------------------------------------------------------------
// Roster sanity
// -----------------------------------------------------------------------------

#[test]
fn all_fourteen_contract_precision_capabilities_are_in_base_roster() {
    let base: BTreeSet<&str> = list_base_capability_names().into_iter().collect();
    for cap in [
        "scheme/core",
        "scheme/polyglot-clojure",
        "scheme/polyglot",
        "scheme/r7rs/binding",
        "scheme/bytevectors",
        "scheme/chars",
        "scheme/r7rs/host",
        "scheme/lists",
        "scheme/numeric",
        "scheme/strings",
        "scheme/vectors",
        "scheme/srfi-1",
        "scheme/srfi-13",
        "scheme/srfi-95",
    ] {
        assert!(base.contains(cap), "expected `{cap}` in BASE_ROSTER");
    }
}

// -----------------------------------------------------------------------------
// 1. core-contract-precision.test.ts (`scheme/core`)
// -----------------------------------------------------------------------------

#[test]
fn core_gensym_has_author_type_override() {
    let gensym = symbol_meta("scheme/core", "gensym");
    assert_eq!(arm(gensym), Some("native"));
    assert_eq!(effectful(gensym), Some(false));
    assert_type_exact("scheme/core", "gensym", "(name?: string) => string");

    let inputs = input_slots(gensym);
    assert_eq!(inputs.len(), 1);
    assert_eq!(arrival_tag(&inputs[0]), Some("symbol"));
    assert!(is_optional(&inputs[0]));

    let outputs = output_slots(gensym);
    assert_eq!(outputs.len(), 1);
    assert_eq!(arrival_tag(&outputs[0]), Some("symbol"));
}

// -----------------------------------------------------------------------------
// 2. polyglot-clojure-contract-precision.test.ts (`scheme/polyglot-clojure`)
// -----------------------------------------------------------------------------

#[test]
fn polyglot_clojure_hof_and_collection_type_overrides() {
    let cap = "scheme/polyglot-clojure";

    for name in ["mapv", "filterv", "partial", "juxt", "comp", "zipmap", "frequencies", "group-by", "rest", "empty?"] {
        assert_eq!(arm(symbol_meta(cap, name)), Some("define"), "{cap}/{name} should be define");
    }

    assert_type_norm(
        cap,
        "mapv",
        "{
          <T, B>(f: (x: T) => B, xs: List<T>): readonly B[];
          <A, B, R>(f: (a: A, b: B) => R, as: List<A>, bs: List<B>): readonly R[];
          <A, B, C, R>(f: (a: A, b: B, c: C) => R, as: List<A>, bs: List<B>, cs: List<C>): readonly R[];
        }",
    );
    assert_type_norm(
        cap,
        "filterv",
        "{
          <T, S extends T>(p: (x: T) => x is S, xs: List<T>): readonly S[];
          <T>(p: (x: T) => unknown, xs: List<T>): readonly T[];
        }",
    );
    assert_type_norm(
        cap,
        "partial",
        "{
          <A extends unknown[], R>(f: (...args: A) => R): (...args: A) => R;
          <A, B, R>(f: (a: A, b: B) => R, a: A): (b: B) => R;
          <A, B, C, R>(f: (a: A, b: B, c: C) => R, a: A): (b: B, c: C) => R;
          <A, B, C, R>(f: (a: A, b: B, c: C) => R, a: A, b: B): (c: C) => R;
          <A, B, C, R>(f: (a: A, b: B, c: C) => R, a: A, b: B, c: C): () => R;
          <R>(f: (...args: unknown[]) => R, ...fixed: unknown[]): (...more: unknown[]) => R;
        }",
    );
    assert_type_norm(
        cap,
        "juxt",
        "{
          <A extends unknown[], R1>(f1: (...args: A) => R1): (...args: A) => List<R1>;
          <A extends unknown[], R1, R2>(f1: (...args: A) => R1, f2: (...args: A) => R2): (...args: A) => List<R1 | R2>;
          <A extends unknown[], R1, R2, R3>(f1: (...args: A) => R1, f2: (...args: A) => R2, f3: (...args: A) => R3): (...args: A) => List<R1 | R2 | R3>;
          (...fns: ((...args: unknown[]) => unknown)[]): (...args: unknown[]) => List<unknown>;
        }",
    );

    let comp = symbol_meta(cap, "comp");
    assert!(type_override(comp).is_none(), "comp alias must not carry a type override");
    assert_eq!(comp.get("body").and_then(Value::as_str), Some("compose"));
    assert_eq!(
        comp.get("bareOutSchema").and_then(arrival_tag),
        Some("lambda")
    );

    assert_type_norm(
        cap,
        "update-in",
        "{
          (obj: unknown, ks: List<unknown>, f: (cur: unknown) => unknown): unknown;
        }",
    );
    assert_type_norm(
        cap,
        "zipmap",
        "{
          <V>(ks: List<string>, vs: List<V>): Record<string, V>;
          <V>(ks: List<unknown>, vs: List<V>): Record<string, V>;
        }",
    );
    assert_type_norm(
        cap,
        "frequencies",
        "{
          <T>(coll: List<T>): Record<string, number>;
          <T>(coll: readonly T[]): Record<string, number>;
        }",
    );
    assert_type_norm(
        cap,
        "group-by",
        "{
          <T>(f: (x: T) => unknown, coll: List<T>): Record<string, List<T>>;
          <T>(f: (x: T) => unknown, coll: readonly T[]): Record<string, List<T>>;
        }",
    );
    assert_type_norm(
        cap,
        "rest",
        "{
          <T>(xs: List<T>): List<T>;
          (xs: unknown): List<unknown>;
        }",
    );
    assert_type_norm(
        cap,
        "empty?",
        "{
          (xs: List<unknown> | readonly unknown[] | string | Record<string, unknown>): boolean;
        }",
    );
}

// -----------------------------------------------------------------------------
// 3. polyglot-contract-precision.test.ts (`scheme/polyglot`)
// -----------------------------------------------------------------------------

#[test]
fn polyglot_native_outputs_and_composition_ladders() {
    let cap = "scheme/polyglot";

    let has_member = symbol_meta(cap, "@?");
    assert_eq!(arm(has_member), Some("native"));
    let out = &output_slots(has_member)[0];
    assert_eq!(arrival_tag(out), Some("boolean"));
    assert_eq!(out.get("type").and_then(Value::as_str), Some("boolean"));
    assert!(is_piped(out));

    let keys = symbol_meta(cap, "@keys");
    assert_eq!(arm(keys), Some("native"));
    let out = &output_slots(keys)[0];
    assert_eq!(arrival_tag(out), Some("vector"));
    assert_eq!(out.get("type").and_then(Value::as_str), Some("array"));
    assert_eq!(out.get("items").and_then(arrival_tag), Some("string"));
    assert!(is_piped(out));

    let dict = symbol_meta(cap, "dict");
    assert_eq!(arm(dict), Some("native"));
    assert!(is_array_input(dict));
    let out = &output_slots(dict)[0];
    assert_eq!(arrival_tag(out), Some("dict"));
    assert_eq!(out.get("type").and_then(Value::as_str), Some("object"));
    assert!(is_piped(out));

    assert_eq!(arm(symbol_meta(cap, "compose")), Some("define"));
    assert_type_norm(
        cap,
        "compose",
        "{
          (): <T>(x: T) => T;
          <A extends unknown[], R>(f: (...args: A) => R): (...args: A) => R;
          <A extends unknown[], B, R>(f: (b: B) => R, g: (...args: A) => B): (...args: A) => R;
          <A extends unknown[], B, C, R>(f: (c: C) => R, g: (b: B) => C, h: (...args: A) => B): (...args: A) => R;
          <A extends unknown[], B, C, D, R>(f: (d: D) => R, g: (c: C) => D, h: (b: B) => C, i: (...args: A) => B): (...args: A) => R;
          <A extends unknown[], B, C, D, E, R>(f: (e: E) => R, g: (d: D) => E, h: (c: C) => D, i: (b: B) => C, j: (...args: A) => B): (...args: A) => R;
          <A extends unknown[], B, C, D, E, F, R>(f: (f: F) => R, g: (e: E) => F, h: (d: D) => E, i: (c: C) => D, j: (b: B) => C, k: (...args: A) => B): (...args: A) => R;
        }",
    );

    assert_eq!(arm(symbol_meta(cap, "pipe")), Some("define"));
    assert_type_norm(
        cap,
        "pipe",
        "{
          (): <T>(x: T) => T;
          <A extends unknown[], R>(f: (...args: A) => R): (...args: A) => R;
          <A extends unknown[], B, R>(f: (...args: A) => B, g: (b: B) => R): (...args: A) => R;
          <A extends unknown[], B, C, R>(f: (...args: A) => B, g: (b: B) => C, h: (c: C) => R): (...args: A) => R;
          <A extends unknown[], B, C, D, R>(f: (...args: A) => B, g: (b: B) => C, h: (c: C) => D, i: (d: D) => R): (...args: A) => R;
          <A extends unknown[], B, C, D, E, R>(f: (...args: A) => B, g: (b: B) => C, h: (c: C) => D, i: (d: D) => E, j: (e: E) => R): (...args: A) => R;
          <A extends unknown[], B, C, D, E, F, R>(f: (...args: A) => B, g: (b: B) => C, h: (c: C) => D, i: (d: D) => E, j: (e: E) => F, k: (f: F) => R): (...args: A) => R;
        }",
    );

    let flow = symbol_meta(cap, "flow");
    assert_eq!(arm(flow), Some("define"));
    assert!(type_override(flow).is_none(), "flow alias must not carry a type override");
    assert_eq!(flow.get("body").and_then(Value::as_str), Some("pipe"));
    assert_eq!(
        flow.get("bareOutSchema").and_then(arrival_tag),
        Some("lambda")
    );
}

// -----------------------------------------------------------------------------
// 4. binding-contract-precision.test.ts (`scheme/r7rs/binding`)
// -----------------------------------------------------------------------------

#[test]
fn r7rs_binding_exports_exact_purity_doors() {
    let cap = "scheme/r7rs/binding";
    let mut actual = symbol_names(cap);
    actual.sort_unstable();
    let mut expected = vec![
        "set!",
        "values",
        "call-with-values",
        "let-values",
        "let*-values",
        "define-values",
    ];
    expected.sort_unstable();
    assert_eq!(actual, expected);

    for name in &expected {
        let (reason, is_syntax) = door_info(symbol_meta(cap, name));
        assert!(reason.len() > 20, "{cap}/{name} reason too short: {reason}");
        let expect_syntax = matches!(*name, "set!" | "let-values" | "let*-values" | "define-values");
        assert_eq!(
            is_syntax.unwrap_or(false),
            expect_syntax,
            "{cap}/{name} isSyntax mismatch"
        );
    }

    for name in ["values", "call-with-values", "let-values", "let*-values", "define-values"] {
        let (reason, _) = door_info(symbol_meta(cap, name));
        assert!(
            reason.contains("multiple-value returns are omitted from arrival by design")
                || reason.contains("continuation arity")
                || reason.contains("call/cc"),
            "{cap}/{name} missing continuation-family excuse: {reason}"
        );
    }
}

// -----------------------------------------------------------------------------
// 5. bytevectors-contract-precision.test.ts (`scheme/bytevectors`)
// -----------------------------------------------------------------------------

#[test]
fn bytevectors_contract_precision_and_blanket_sweep() {
    let cap = "scheme/bytevectors";
    assert_eq!(symbol_names(cap).len(), 12);

    let bv = symbol_meta(cap, "bytevector");
    assert_eq!(arm(bv), Some("native"));
    assert_eq!(variadic_element_tag(bv), Some("schemeNumber"));
    assert_eq!(arrival_tag(&output_slots(bv)[0]), Some("bytevector"));
    assert!(is_piped(&output_slots(bv)[0]));

    let bv_append = symbol_meta(cap, "bytevector-append");
    assert_eq!(arm(bv_append), Some("native"));
    assert_eq!(variadic_element_tag(bv_append), Some("bytevector"));
    assert_eq!(arrival_tag(&output_slots(bv_append)[0]), Some("bytevector"));
    assert!(is_piped(&output_slots(bv_append)[0]));

    let bv_p = symbol_meta(cap, "bytevector?");
    assert_eq!(arm(bv_p), Some("native"));
    assert_eq!(arrival_tag(&input_slots(bv_p)[0]), Some("schemeValue"));
    assert_eq!(arrival_tag(&output_slots(bv_p)[0]), Some("boolean"));
    assert!(is_piped(&output_slots(bv_p)[0]));

    let to_str = symbol_meta(cap, "utf8->string");
    assert_eq!(arrival_tag(&input_slots(to_str)[0]), Some("bytevector"));
    assert_eq!(arrival_tag(&input_slots(to_str)[1]), Some("schemeNumber"));
    assert!(is_optional(&input_slots(to_str)[1]));
    assert_eq!(arrival_tag(&input_slots(to_str)[2]), Some("schemeNumber"));
    assert!(is_optional(&input_slots(to_str)[2]));
    assert_eq!(arrival_tag(&output_slots(to_str)[0]), Some("string"));
    assert!(is_piped(&output_slots(to_str)[0]));

    let to_utf8 = symbol_meta(cap, "string->utf8");
    assert_eq!(arrival_tag(&input_slots(to_utf8)[0]), Some("string"));
    assert_eq!(arrival_tag(&input_slots(to_utf8)[1]), Some("schemeNumber"));
    assert!(is_optional(&input_slots(to_utf8)[1]));
    assert_eq!(arrival_tag(&input_slots(to_utf8)[2]), Some("schemeNumber"));
    assert!(is_optional(&input_slots(to_utf8)[2]));
    assert_eq!(arrival_tag(&output_slots(to_utf8)[0]), Some("bytevector"));
    assert!(is_piped(&output_slots(to_utf8)[0]));

    let stragglers: Vec<&str> = cap_symbols(cap_meta(cap))
        .iter()
        .filter(|s| arm(s) == Some("native"))
        .filter(|s| is_input_degraded(s) && is_output_degraded(s))
        .filter_map(|s| s.get("name").and_then(Value::as_str))
        .collect();
    assert!(stragglers.is_empty(), "{cap} degraded stragglers: {stragglers:?}");
}

// -----------------------------------------------------------------------------
// 6. chars-contract-precision.test.ts (`scheme/chars`)
// -----------------------------------------------------------------------------

#[test]
fn chars_comparison_ops_and_blanket_sweep() {
    let cap = "scheme/chars";
    assert_eq!(symbol_names(cap).len(), 22);

    for name in [
        "char=?",
        "char<?",
        "char>?",
        "char<=?",
        "char>=?",
        "char-ci=?",
        "char-ci<?",
        "char-ci>?",
        "char-ci<=?",
        "char-ci>=?",
    ] {
        let sym = symbol_meta(cap, name);
        assert_eq!(arm(sym), Some("native"), "{cap}/{name} should be native");
        assert_eq!(
            variadic_element_tag(sym),
            Some("char"),
            "{cap}/{name} should require variadic char elements"
        );
        let out = &output_slots(sym)[0];
        assert_eq!(arrival_tag(out), Some("boolean"));
        assert!(is_piped(out));
    }

    let char_p = symbol_meta(cap, "char?");
    assert_eq!(arm(char_p), Some("taglessGuard"));
    assert!(is_array_input(char_p));

    let stragglers: Vec<&str> = cap_symbols(cap_meta(cap))
        .iter()
        .filter(|s| arm(s) == Some("native"))
        .filter(|s| is_input_degraded(s))
        .filter_map(|s| s.get("name").and_then(Value::as_str))
        .collect();
    assert!(stragglers.is_empty(), "{cap} degraded input stragglers: {stragglers:?}");
}

// -----------------------------------------------------------------------------
// 7. host-totalize.test.ts (`scheme/r7rs/host`)
// -----------------------------------------------------------------------------

#[test]
fn r7rs_host_totalized_doors_metadata_and_runtime() {
    let cap = "scheme/r7rs/host";
    let names = symbol_names(cap);
    assert!(names.len() >= 50, "expected >= 50 host doors, got {}", names.len());

    for name in &names {
        let (reason, _) = door_info(symbol_meta(cap, name));
        assert!(
            reason.contains("omitted from arrival by design")
                || reason.contains("no file ports in this sandbox"),
            "{cap}/{name} unexpected door reason: {reason}"
        );
    }

    // Verify base env binds every host door symbol.
    let mut arena = ValueArena::new();
    let mut envs = EnvStore::new();
    let exts = ExtensionRegistry::new();
    let chain = assemble_base_vocabulary(&[], &mut arena, &mut envs, &exts)
        .expect("assemble_base_vocabulary");
    let doors = chain.doors();
    for name in &names {
        let sym_id = arena
            .lookup_symbol(name)
            .unwrap_or_else(|| panic!("base env did not intern host door symbol `{name}`"));
        let door = doors
            .get(&sym_id)
            .unwrap_or_else(|| panic!("base env missing host door `{name}`"));
        assert!(
            door.reason.contains("omitted from arrival by design")
                || door.reason.contains("no file ports in this sandbox"),
            "base env host door `{name}` unexpected reason: {}",
            door.reason
        );
    }

    // Verify representative calls yield purity door errors.
    for (name, src) in [
        ("port?", "(port? 1)"),
        ("get-output-string", "(get-output-string 1)"),
        ("file-exists?", "(file-exists? \"x\")"),
        ("load", "(load)"),
        ("features", "(features)"),
    ] {
        let err = eval_err(src);
        let full = match err.hint() {
            Some(h) => format!("[{}] {} ({h})", err.code(), err.message()),
            None => format!("[{}] {}", err.code(), err.message()),
        };
        let lower = full.to_lowercase();
        assert!(
            err.code() == "E-PROHIBITED-DYNAMICS"
                || err.code() == "E-CONTRACT-PURITY"
                || err.code().starts_with("E-DOOR")
                || err.code().starts_with("D-")
                || lower.contains("omitted from arrival by design")
                || lower.contains("no file ports in this sandbox"),
            "{name} (`{src}`): expected purity door error, got: {full}"
        );
        assert!(
            lower.contains("omitted from arrival by design")
                || lower.contains("no file ports in this sandbox"),
            "{name} (`{src}`): unexpected door message: {full}"
        );
    }
}

// -----------------------------------------------------------------------------
// 8. lists-contract-precision.test.ts (`scheme/lists`)
// -----------------------------------------------------------------------------

#[test]
fn lists_contract_precision_and_type_overrides() {
    let cap = "scheme/lists";
    assert_eq!(symbol_names(cap).len(), 22);

    let make_list = symbol_meta(cap, "make-list");
    assert_eq!(arm(make_list), Some("native"));
    assert_eq!(arrival_tag(&input_slots(make_list)[0]), Some("schemeNumber"));
    assert_eq!(arrival_tag(&input_slots(make_list)[1]), Some("schemeValue"));
    assert!(is_optional(&input_slots(make_list)[1]));
    let out = &output_slots(make_list)[0];
    assert!(has_union_tag(out, "pair") && has_union_tag(out, "nil"));
    assert!(is_piped(out));

    let length = symbol_meta(cap, "length");
    assert_eq!(arm(length), Some("native"));
    assert_eq!(arrival_tag(&input_slots(length)[0]), Some("schemeValue"));
    assert_eq!(arrival_tag(&output_slots(length)[0]), Some("schemeNumber"));
    assert!(is_piped(&output_slots(length)[0]));

    let cons = symbol_meta(cap, "cons");
    assert_eq!(arm(cons), Some("native"));
    assert_eq!(arrival_tag(&input_slots(cons)[0]), Some("schemeValue"));
    assert_eq!(arrival_tag(&input_slots(cons)[1]), Some("schemeValue"));
    assert_eq!(arrival_tag(&output_slots(cons)[0]), Some("pair"));
    assert!(is_piped(&output_slots(cons)[0]));

    let map = symbol_meta(cap, "map");
    assert_eq!(arm(map), Some("sequence"));
    assert_eq!(arrival_tag(&input_slots(map)[0]), Some("lambda"));
    assert!(is_parallelizing(&input_slots(map)[0]));
    assert_eq!(input_rest(map).and_then(arrival_tag), Some("schemeValue"));
    assert_eq!(arrival_tag(&output_slots(map)[0]), Some("schemeValue"));
    assert!(is_piped(&output_slots(map)[0]));
    assert_type_norm(
        cap,
        "map",
        "{
          <T, B>(f: (x: T) => B, xs: List<T>): List<B>;
          <T, B>(f: (x: T) => B, xs: readonly T[]): readonly B[];
          <A, B, R>(f: (a: A, b: B) => R, as: List<A>, bs: List<B>): List<R>;
          <A, B, R>(f: (a: A, b: B) => R, as: readonly A[], bs: readonly B[]): readonly R[];
          <A, B, C, R>(f: (a: A, b: B, c: C) => R, as: List<A>, bs: List<B>, cs: List<C>): List<R>;
          <A, B, C, R>(f: (a: A, b: B, c: C) => R, as: readonly A[], bs: readonly B[], cs: readonly C[]): readonly R[];
        }",
    );

    for name in ["list-tail", "list-ref"] {
        let sym = symbol_meta(cap, name);
        assert_eq!(arm(sym), Some("native"));
        assert_eq!(arrival_tag(&input_slots(sym)[0]), Some("listAlike"));
        assert_eq!(arrival_tag(&input_slots(sym)[1]), Some("schemeNumber"));
        assert_eq!(arrival_tag(&output_slots(sym)[0]), Some("schemeValue"));
        assert!(is_piped(&output_slots(sym)[0]));
    }

    assert_eq!(arm(symbol_meta(cap, "list-set!")), Some("door"));

    let list_copy = symbol_meta(cap, "list-copy");
    assert_eq!(arm(list_copy), Some("native"));
    assert_eq!(arrival_tag(&input_slots(list_copy)[0]), Some("listAlike"));
    assert_eq!(arrival_tag(&output_slots(list_copy)[0]), Some("schemeValue"));
    assert!(is_piped(&output_slots(list_copy)[0]));

    let memq = symbol_meta(cap, "memq");
    assert_eq!(arm(memq), Some("native"));
    assert_eq!(arrival_tag(&input_slots(memq)[0]), Some("schemeValue"));
    assert_eq!(arrival_tag(&input_slots(memq)[1]), Some("listAlike"));
    let out = &output_slots(memq)[0];
    assert!(has_union_tag(out, "pair") && has_union_tag(out, "booleanFalse"));
    assert!(is_piped(out));

    for name in ["memv", "assq", "assv", "member", "assoc"] {
        let sym = symbol_meta(cap, name);
        assert_eq!(arm(sym), Some("native"));
        assert_eq!(arrival_tag(&input_slots(sym)[0]), Some("schemeValue"));
        assert_eq!(arrival_tag(&input_slots(sym)[1]), Some("listAlike"));
        let out = &output_slots(sym)[0];
        assert!(has_union_tag(out, "schemeValue") && has_union_tag(out, "booleanFalse"));
        assert!(is_piped(out));
    }

    for name in ["member", "assoc"] {
        let sym = symbol_meta(cap, name);
        assert_eq!(arrival_tag(&input_slots(sym)[2]), Some("lambda"));
        assert!(is_optional(&input_slots(sym)[2]));
    }
    assert_type_norm(
        cap,
        "member",
        "{
          <T>(obj: T, list: List<T>): List<T> | false;
          <T>(obj: T, list: List<T>, compare: (a: T, b: T) => unknown): List<T> | false;
        }",
    );
    assert_type_norm(
        cap,
        "assoc",
        "{
          <K, V>(obj: K, alist: List<[K, V]>): [K, V] | false;
          <K, V>(obj: K, alist: List<[K, V]>, compare: (a: K, b: K) => unknown): [K, V] | false;
        }",
    );

    for name in ["list", "append"] {
        let sym = symbol_meta(cap, name);
        assert_eq!(arm(sym), Some("native"));
        assert_eq!(variadic_element_tag(sym), Some("schemeValue"));
        assert_eq!(arrival_tag(&output_slots(sym)[0]), Some("schemeValue"));
        assert!(is_piped(&output_slots(sym)[0]));
    }

    let reverse = symbol_meta(cap, "reverse");
    assert_eq!(arm(reverse), Some("native"));
    assert_eq!(arrival_tag(&input_slots(reverse)[0]), Some("listAlike"));
    assert_eq!(arrival_tag(&output_slots(reverse)[0]), Some("schemeValue"));
    assert!(is_piped(&output_slots(reverse)[0]));

    let apply = symbol_meta(cap, "apply");
    assert_eq!(arm(apply), Some("native"));
    assert_eq!(arrival_tag(&input_slots(apply)[0]), Some("lambda"));
    assert_eq!(input_rest(apply).and_then(arrival_tag), Some("schemeValue"));
    assert_eq!(arrival_tag(&output_slots(apply)[0]), Some("schemeValue"));
    assert!(is_piped(&output_slots(apply)[0]));

    let for_each = symbol_meta(cap, "for-each");
    assert_eq!(arm(for_each), Some("native"));
    assert_eq!(arrival_tag(&input_slots(for_each)[0]), Some("lambda"));
    assert!(is_parallelizing(&input_slots(for_each)[0]));
    assert_eq!(input_rest(for_each).and_then(arrival_tag), Some("listAlike"));
    assert!(output_slots(for_each).is_empty());
    assert_type_norm(
        cap,
        "for-each",
        "{
          <T>(f: (x: T) => unknown, xs: List<T>): void;
          <A, B>(f: (a: A, b: B) => unknown, as: List<A>, bs: List<B>): void;
          <A, B, C>(f: (a: A, b: B, c: C) => unknown, as: List<A>, bs: List<B>, cs: List<C>): void;
        }",
    );

    let stragglers: Vec<&str> = cap_symbols(cap_meta(cap))
        .iter()
        .filter(|s| matches!(arm(s), Some("native" | "sequence")))
        .filter(|s| is_input_degraded(s) && is_output_degraded(s))
        .filter_map(|s| s.get("name").and_then(Value::as_str))
        .collect();
    assert!(stragglers.is_empty(), "{cap} degraded stragglers: {stragglers:?}");
}

// -----------------------------------------------------------------------------
// 9. numeric-contract-precision.test.ts (`scheme/numeric`)
// -----------------------------------------------------------------------------

#[test]
fn numeric_contract_precision_and_blanket_sweep() {
    let cap = "scheme/numeric";
    assert_eq!(symbol_names(cap).len(), 76);

    let plus = symbol_meta(cap, "+");
    assert_eq!(arm(plus), Some("native"));
    assert_eq!(variadic_element_tag(plus), Some("schemeNumber"));
    assert_eq!(arrival_tag(&output_slots(plus)[0]), Some("schemeNumber"));
    assert!(is_piped(&output_slots(plus)[0]));

    let minus = symbol_meta(cap, "-");
    assert_eq!(arm(minus), Some("native"));
    assert_eq!(arrival_tag(&input_slots(minus)[0]), Some("schemeNumber"));
    assert_eq!(input_rest(minus).and_then(arrival_tag), Some("schemeNumber"));
    assert_eq!(arrival_tag(&output_slots(minus)[0]), Some("schemeNumber"));
    assert!(is_piped(&output_slots(minus)[0]));

    let quotient = symbol_meta(cap, "quotient");
    assert_eq!(arm(quotient), Some("native"));
    assert_eq!(arrival_tag(&input_slots(quotient)[0]), Some("schemeNumber"));
    assert_eq!(arrival_tag(&input_slots(quotient)[1]), Some("schemeNumber"));
    assert_eq!(arrival_tag(&output_slots(quotient)[0]), Some("schemeNumber"));
    assert!(is_piped(&output_slots(quotient)[0]));

    let abs = symbol_meta(cap, "abs");
    assert_eq!(arm(abs), Some("native"));
    assert_eq!(arrival_tag(&input_slots(abs)[0]), Some("schemeNumber"));
    assert_eq!(arrival_tag(&output_slots(abs)[0]), Some("schemeNumber"));
    assert!(is_piped(&output_slots(abs)[0]));

    let zero_p = symbol_meta(cap, "zero?");
    assert_eq!(arm(zero_p), Some("native"));
    assert_eq!(arrival_tag(&input_slots(zero_p)[0]), Some("schemeNumber"));
    assert_eq!(arrival_tag(&output_slots(zero_p)[0]), Some("boolean"));
    assert!(is_piped(&output_slots(zero_p)[0]));

    for name in ["floor/", "truncate/"] {
        let sym = symbol_meta(cap, name);
        assert_eq!(arm(sym), Some("native"));
        assert_eq!(arrival_tag(&input_slots(sym)[0]), Some("schemeNumber"));
        assert_eq!(arrival_tag(&input_slots(sym)[1]), Some("schemeNumber"));
        assert_eq!(arrival_tag(&output_slots(sym)[0]), Some("pair"));
        assert!(is_piped(&output_slots(sym)[0]));
    }

    let inexact = symbol_meta(cap, "inexact");
    assert_eq!(arm(inexact), Some("native"));
    assert_eq!(arrival_tag(&input_slots(inexact)[0]), Some("schemeNumber"));
    assert_eq!(arrival_tag(&output_slots(inexact)[0]), Some("inexact"));
    assert!(is_piped(&output_slots(inexact)[0]));

    let exact = symbol_meta(cap, "exact");
    assert_eq!(arm(exact), Some("native"));
    assert_eq!(arrival_tag(&input_slots(exact)[0]), Some("schemeNumber"));
    assert_eq!(arrival_tag(&output_slots(exact)[0]), Some("exact"));
    assert!(is_piped(&output_slots(exact)[0]));

    let lcm = symbol_meta(cap, "lcm");
    assert_eq!(arm(lcm), Some("native"));
    assert_eq!(variadic_element_tag(lcm), Some("schemeNumber"));
    assert_eq!(arrival_tag(&output_slots(lcm)[0]), Some("schemeNumber"));
    assert!(is_piped(&output_slots(lcm)[0]));

    let stragglers: Vec<&str> = cap_symbols(cap_meta(cap))
        .iter()
        .filter(|s| arm(s) == Some("native"))
        .filter(|s| is_input_degraded(s) && is_output_degraded(s))
        .filter_map(|s| s.get("name").and_then(Value::as_str))
        .collect();
    assert!(stragglers.is_empty(), "{cap} degraded stragglers: {stragglers:?}");
}

// -----------------------------------------------------------------------------
// 10. strings-contract-precision.test.ts (`scheme/strings`)
// -----------------------------------------------------------------------------

#[test]
fn strings_contract_precision_and_type_overrides() {
    let cap = "scheme/strings";
    assert_eq!(symbol_names(cap).len(), 28);

    let s = symbol_meta(cap, "string");
    assert_eq!(arm(s), Some("native"));
    assert_eq!(variadic_element_tag(s), Some("char"));
    assert_eq!(arrival_tag(&output_slots(s)[0]), Some("string"));
    assert!(is_piped(&output_slots(s)[0]));

    for name in [
        "string=?",
        "string<?",
        "string>?",
        "string<=?",
        "string>=?",
        "string-ci=?",
        "string-ci<?",
        "string-ci>?",
        "string-ci<=?",
        "string-ci>=?",
    ] {
        let sym = symbol_meta(cap, name);
        assert_eq!(arm(sym), Some("native"), "{cap}/{name} should be native");
        assert_eq!(
            variadic_element_tag(sym),
            Some("string"),
            "{cap}/{name} should require variadic string elements"
        );
        let out = &output_slots(sym)[0];
        assert_eq!(arrival_tag(out), Some("boolean"));
        assert!(is_piped(out));
    }

    let s_append = symbol_meta(cap, "string-append");
    assert_eq!(arm(s_append), Some("native"));
    assert_eq!(variadic_element_tag(s_append), Some("string"));
    let out = &output_slots(s_append)[0];
    assert!(arrival_tag(out) == Some("string") || has_union_tag(out, "string"));
    assert!(is_piped(out));

    let s_to_l = symbol_meta(cap, "string->list");
    assert_eq!(arm(s_to_l), Some("native"));
    assert_eq!(arrival_tag(&input_slots(s_to_l)[0]), Some("string"));
    let out = &output_slots(s_to_l)[0];
    assert!(has_union_tag(out, "pair") && has_union_tag(out, "nil"));
    assert!(is_piped(out));

    let l_to_s = symbol_meta(cap, "list->string");
    assert_eq!(arm(l_to_s), Some("native"));
    assert_eq!(arrival_tag(&input_slots(l_to_s)[0]), Some("listAlike"));
    assert_eq!(arrival_tag(&output_slots(l_to_s)[0]), Some("string"));
    assert!(is_piped(&output_slots(l_to_s)[0]));

    let s_map = symbol_meta(cap, "string-map");
    assert_eq!(arm(s_map), Some("native"));
    assert_eq!(arrival_tag(&input_slots(s_map)[0]), Some("lambda"));
    assert!(is_parallelizing(&input_slots(s_map)[0]));
    assert_eq!(input_rest(s_map).and_then(arrival_tag), Some("string"));
    assert_eq!(arrival_tag(&output_slots(s_map)[0]), Some("string"));
    assert!(is_piped(&output_slots(s_map)[0]));
    assert_type_norm(
        cap,
        "string-map",
        "{
          (f: (c: string) => string, s: string): string;
          (f: (...chars: string[]) => string, ...strings: string[]): string;
        }",
    );

    let s_each = symbol_meta(cap, "string-for-each");
    assert_eq!(arm(s_each), Some("native"));
    assert_eq!(arrival_tag(&input_slots(s_each)[0]), Some("lambda"));
    assert!(is_parallelizing(&input_slots(s_each)[0]));
    assert_eq!(input_rest(s_each).and_then(arrival_tag), Some("string"));
    assert!(output_slots(s_each).is_empty());
    assert_type_norm(
        cap,
        "string-for-each",
        "{
          (f: (c: string) => unknown, s: string): void;
          (f: (...chars: string[]) => unknown, ...strings: string[]): void;
        }",
    );

    let stragglers: Vec<&str> = cap_symbols(cap_meta(cap))
        .iter()
        .filter(|s| arm(s) == Some("native"))
        .filter(|s| is_input_degraded(s))
        .filter_map(|s| s.get("name").and_then(Value::as_str))
        .collect();
    assert!(stragglers.is_empty(), "{cap} degraded input stragglers: {stragglers:?}");
}

// -----------------------------------------------------------------------------
// 11. vectors-contract-precision.test.ts (`scheme/vectors`)
// -----------------------------------------------------------------------------

#[test]
fn vectors_contract_precision_and_type_overrides() {
    let cap = "scheme/vectors";

    let v_append = symbol_meta(cap, "vector-append");
    assert_eq!(arm(v_append), Some("native"));
    assert_eq!(variadic_element_tag(v_append), Some("vector"));
    assert_eq!(arrival_tag(&output_slots(v_append)[0]), Some("vector"));
    assert!(is_piped(&output_slots(v_append)[0]));

    let v_ref = symbol_meta(cap, "vector-ref");
    assert_eq!(arm(v_ref), Some("native"));
    assert_eq!(arrival_tag(&input_slots(v_ref)[0]), Some("vector"));
    assert_eq!(arrival_tag(&input_slots(v_ref)[1]), Some("schemeNumber"));
    assert_eq!(arrival_tag(&output_slots(v_ref)[0]), Some("schemeValue"));
    assert!(is_piped(&output_slots(v_ref)[0]));

    let v_map = symbol_meta(cap, "vector-map");
    assert_eq!(arm(v_map), Some("native"));
    assert_eq!(arrival_tag(&input_slots(v_map)[0]), Some("lambda"));
    assert!(is_parallelizing(&input_slots(v_map)[0]));
    assert_eq!(input_rest(v_map).and_then(arrival_tag), Some("vector"));
    assert_eq!(arrival_tag(&output_slots(v_map)[0]), Some("vector"));
    assert!(is_piped(&output_slots(v_map)[0]));

    let v_each = symbol_meta(cap, "vector-for-each");
    assert_eq!(arm(v_each), Some("native"));
    assert_eq!(arrival_tag(&input_slots(v_each)[0]), Some("lambda"));
    assert!(is_parallelizing(&input_slots(v_each)[0]));
    assert_eq!(input_rest(v_each).and_then(arrival_tag), Some("vector"));
    assert!(output_slots(v_each).is_empty());

    let vec = symbol_meta(cap, "vector");
    assert_eq!(arm(vec), Some("native"));
    assert_eq!(variadic_element_tag(vec), Some("schemeValue"));
    assert_eq!(arrival_tag(&output_slots(vec)[0]), Some("vector"));
    assert!(is_piped(&output_slots(vec)[0]));

    let v_to_l = symbol_meta(cap, "vector->list");
    assert_eq!(arm(v_to_l), Some("native"));
    assert_eq!(arrival_tag(&input_slots(v_to_l)[0]), Some("vector"));
    assert_eq!(arrival_tag(&output_slots(v_to_l)[0]), Some("schemeValue"));
    assert!(is_piped(&output_slots(v_to_l)[0]));

    assert_type_norm(cap, "make-vector", "{ <T>(k: number, fill?: T): readonly T[]; }");
    assert_type_norm(cap, "vector", "{ <T>(...xs: T[]): readonly T[]; }");
    assert_type_norm(cap, "vector-length", "{ (v: readonly unknown[]): number; }");
    assert_type_norm(cap, "vector-ref", "{ <T>(v: readonly T[], k: number): T; }");
    assert_type_norm(cap, "vector->list", "{ <T>(v: readonly T[], start?: number, end?: number): List<T>; }");
    assert_type_norm(cap, "list->vector", "{ <T>(xs: List<T>): readonly T[]; }");
    assert_type_norm(cap, "vector->string", "{ (v: readonly string[], start?: number, end?: number): string; }");
    assert_type_norm(cap, "string->vector", "{ (s: string, start?: number, end?: number): readonly string[]; }");
    assert_type_norm(cap, "vector-copy", "{ <T>(v: readonly T[], start?: number, end?: number): readonly T[]; }");
    assert_type_norm(cap, "vector-append", "{ <T>(...vs: (readonly T[])[]): readonly T[]; }");
    assert_type_norm(
        cap,
        "vector-map",
        "{
          <T, B>(f: (x: T) => B, v: readonly T[]): readonly B[];
          <A, B, R>(f: (a: A, b: B) => R, a: readonly A[], b: readonly B[]): readonly R[];
          <A, B, C, R>(f: (a: A, b: B, c: C) => R, a: readonly A[], b: readonly B[], c: readonly C[]): readonly R[];
        }",
    );
    assert_type_norm(
        cap,
        "vector-for-each",
        "{
          <T>(f: (x: T) => unknown, v: readonly T[]): void;
          <A, B>(f: (a: A, b: B) => unknown, a: readonly A[], b: readonly B[]): void;
          <A, B, C>(f: (a: A, b: B, c: C) => unknown, a: readonly A[], b: readonly B[], c: readonly C[]): void;
        }",
    );
}

// -----------------------------------------------------------------------------
// 12. srfi-1-contract-precision.test.ts (`scheme/srfi-1`)
// -----------------------------------------------------------------------------

#[test]
fn srfi_1_find_and_filter_contract_precision() {
    let cap = "scheme/srfi-1";

    let find = symbol_meta(cap, "find");
    assert_eq!(arm(find), Some("native"));
    assert_eq!(arrival_tag(&input_slots(find)[0]), Some("lambda"));
    assert_eq!(arrival_tag(&input_slots(find)[1]), Some("listAlike"));
    assert_eq!(arrival_tag(&output_slots(find)[0]), Some("schemeValue"));
    assert!(is_piped(&output_slots(find)[0]));
    assert_type_exact(
        cap,
        "find",
        "{\n  <T, S extends T>(p: (x: T) => x is S, xs: List<T>): S | null;\n  <T>(p: (x: T) => unknown, xs: List<T>): T | null;\n}",
    );

    let filter = symbol_meta(cap, "filter");
    assert_eq!(arm(filter), Some("sequence"));
    assert_eq!(input_slots(filter).len(), 2, "filter must be a fixed 2-tuple");
    assert!(input_rest(filter).is_none(), "filter must not accept unbounded rest args");
    assert_eq!(arrival_tag(&input_slots(filter)[0]), Some("lambda"));
    assert!(is_parallelizing(&input_slots(filter)[0]));
    assert_eq!(arrival_tag(&input_slots(filter)[1]), Some("schemeValue"));
    assert_eq!(arrival_tag(&output_slots(filter)[0]), Some("schemeValue"));
    assert!(is_piped(&output_slots(filter)[0]));
    assert_type_exact(
        cap,
        "filter",
        "{\n  <T, S extends T>(p: (x: T) => x is S, xs: List<T>): List<S>;\n  <T>(p: (x: T) => unknown, xs: List<T>): List<T>;\n  <T, S extends T>(p: (x: T) => x is S, xs: readonly T[]): readonly S[];\n  <T>(p: (x: T) => unknown, xs: readonly T[]): readonly T[];\n}",
    );
}

// -----------------------------------------------------------------------------
// 13. srfi-13-contract-precision.test.ts (`scheme/srfi-13`)
// -----------------------------------------------------------------------------

#[test]
fn srfi_13_overrides_and_schema_derived_guards() {
    let cap = "scheme/srfi-13";

    assert_type_exact(
        cap,
        "string-join",
        "(list: List<string>, delimiter?: string) => string",
    );
    assert_type_exact(
        cap,
        "string-tokenize",
        "(str: string, criterion?: unknown) => List<string>",
    );
    assert_type_exact(
        cap,
        "string-split",
        "(str: string, delimiter: string) => List<string>",
    );

    // Regression guard: scalar-in/scalar-out ops keep no redundant `type` override.
    let s_null = symbol_meta(cap, "string-null?");
    assert!(type_override(s_null).is_none());
    assert_eq!(input_slots(s_null).len(), 1);
    assert_eq!(arrival_tag(&input_slots(s_null)[0]), Some("string"));
    assert_eq!(arrival_tag(&output_slots(s_null)[0]), Some("boolean"));

    let s_prefix = symbol_meta(cap, "string-prefix?");
    assert!(type_override(s_prefix).is_none());
    assert_eq!(input_slots(s_prefix).len(), 2);
    assert_eq!(arrival_tag(&input_slots(s_prefix)[0]), Some("string"));
    assert_eq!(arrival_tag(&input_slots(s_prefix)[1]), Some("string"));
    assert_eq!(arrival_tag(&output_slots(s_prefix)[0]), Some("boolean"));

    let s_rev = symbol_meta(cap, "string-reverse");
    assert!(type_override(s_rev).is_none());
    assert_eq!(input_slots(s_rev).len(), 1);
    assert_eq!(arrival_tag(&input_slots(s_rev)[0]), Some("string"));
    assert_eq!(arrival_tag(&output_slots(s_rev)[0]), Some("string"));

    assert_type_exact(
        cap,
        "string-take",
        "{\n  (s: string, n: number): string;\n}",
    );

    let s_index = symbol_meta(cap, "string-index");
    assert_type_exact(
        cap,
        "string-index",
        "{\n  (s: string, criterion: string | ((c: string) => unknown)): number | false;\n}",
    );
    assert!(has_union_tag(&input_slots(s_index)[1], "char"));
    assert!(has_union_tag(&input_slots(s_index)[1], "lambda"));
    assert!(has_union_tag(&output_slots(s_index)[0], "exact"));
    assert!(has_union_tag(&output_slots(s_index)[0], "boolean"));

    let s_count = symbol_meta(cap, "string-count");
    assert_type_exact(
        cap,
        "string-count",
        "{\n  (s: string, criterion: string | ((c: string) => unknown)): number;\n}",
    );
    assert!(has_union_tag(&input_slots(s_count)[1], "char"));
    assert!(has_union_tag(&input_slots(s_count)[1], "lambda"));
    assert_eq!(arrival_tag(&output_slots(s_count)[0]), Some("exact"));

    let trim_expected = "{\n  (s: string, criterion?: string | ((c: string) => unknown)): string;\n}";
    for name in ["string-trim", "string-trim-both", "string-trim-right"] {
        let sym = symbol_meta(cap, name);
        assert_type_exact(cap, name, trim_expected);
        assert_eq!(arrival_tag(&input_slots(sym)[0]), Some("string"));
        assert_eq!(arrival_tag(&input_slots(sym)[1]), Some("lambda"));
        assert!(is_optional(&input_slots(sym)[1]));
        assert_eq!(arrival_tag(&output_slots(sym)[0]), Some("string"));
    }
}

// -----------------------------------------------------------------------------
// 14. srfi-95-contract-precision.test.ts (`scheme/srfi-95`)
// -----------------------------------------------------------------------------

#[test]
fn srfi_95_sort_contract_precision() {
    let cap = "scheme/srfi-95";
    let sort = symbol_meta(cap, "sort");
    assert_eq!(arm(sort), Some("sequence"));
    assert_eq!(arrival_tag(&input_slots(sort)[0]), Some("schemeValue"));
    let less = &input_slots(sort)[1];
    assert_eq!(arrival_tag(less), Some("lambda"));
    assert!(is_optional(less));
    assert_eq!(
        less.get("x-arrival-effectful").and_then(Value::as_bool),
        Some(false)
    );
    assert_eq!(arrival_tag(&output_slots(sort)[0]), Some("schemeValue"));
    assert!(is_piped(&output_slots(sort)[0]));
    assert_type_exact(
        cap,
        "sort",
        "{\n  <T>(seq: List<T>, less?: (a: T, b: T) => unknown): List<T>;\n  <T>(seq: readonly T[], less?: (a: T, b: T) => unknown): readonly T[];\n}",
    );
}
