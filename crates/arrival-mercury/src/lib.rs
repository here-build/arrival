#![forbid(unsafe_code)]

pub mod emit_ts;
pub mod residual;
pub mod type_emit;

pub use emit_ts::{
    CompileOutput, CompileRegister, compile_model, compile_model_with_facts, compile_source,
};
pub use residual::{
    CompilationUnit, Decl, ObjectEntry, ObjectKey, Pattern, Residual, ResidualExpr, ResidualLit,
    SourceOrigin, TemplatePart, WitnessEntry, render_unit, render_unit_with_witness,
};
pub use type_emit::{
    IdentDecodeError, VirtualTsOutput, decode_scheme_ident, emit_virtual_ts, encode_scheme_ident,
};

#[cfg(test)]
mod tests {
    use super::*;
    use arrival_semantic_model::{
        CapabilityManifest, CoreFormKind, DoorCategory, DoorMeta, NodeId, SchemeSemanticModel,
        SymbolContractManifest, TypeFacts,
    };
    use std::collections::BTreeMap;

    fn test_manifest() -> CapabilityManifest {
        let mut m = CapabilityManifest::default_arrival_core();
        m.insert(SymbolContractManifest::source_fn("fetch-user", true));
        m.insert(SymbolContractManifest::sink_fn("emit-log", true));
        m.insert(SymbolContractManifest::door_symbol(
            "legacy-eval",
            DoorMeta {
                category: DoorCategory::NotImplemented,
                reason: "dynamic eval is disabled".to_string(),
                owner: Some("core".to_string()),
                needs_config: None,
            },
        ));
        m
    }

    fn utf16_slice(text: &str, start: u32, end: u32) -> String {
        let units: Vec<u16> = text.encode_utf16().collect();
        let s = start as usize;
        let e = end as usize;
        String::from_utf16(&units[s..e]).expect("valid UTF-16 witness slice")
    }

    #[test]
    fn emits_human_grade_sq_map_and_named_let_tco() {
        let sq = compile_source(
            "(define (sq x) (* x x))",
            test_manifest(),
            CompileRegister::Run,
        );
        // Pure top-level define with no callers is pruned by shake_of(); mark it exported.
        assert!(sq.code.is_empty());

        let mut sq_model = SchemeSemanticModel::new("(define (sq x) (* x x))", test_manifest());
        sq_model.set_exported_roots(["sq".to_string()].into_iter().collect());
        let sq_out = compile_model(&sq_model, CompileRegister::Run);
        assert_eq!(sq_out.code, "function sq(x) {\n  return x * x;\n}\n");
        assert!(sq_out.imports.is_empty());

        let mapped = compile_source(
            "(map (lambda (x) (* x 2)) xs)",
            test_manifest(),
            CompileRegister::Run,
        );
        assert_eq!(mapped.code, "xs.map((x) => x * 2);\n");

        let tco = compile_source(
            r#"
            (define (sum-to n)
              (let loop ((i 0) (acc 0))
                (if (> i n)
                    acc
                    (loop (+ i 1) (+ acc i)))))
            (sum-to 10)
            "#,
            test_manifest(),
            CompileRegister::Run,
        );
        assert!(tco.code.contains("while (true)"), "code:\n{}", tco.code);
        assert!(
            tco.code.contains("[i, acc] = [i + 1, acc + i];"),
            "code:\n{}",
            tco.code
        );
        assert!(tco.code.contains("continue;"), "code:\n{}", tco.code);
        assert!(tco.code.contains("return acc;"), "code:\n{}", tco.code);

        // Hot stdlib residuals: list, dict, :key accessor, cdr, string-append, length, filter.
        let idioms = compile_source(
            r#"
            (list 1 2 3)
            (dict :name "ada" :score 42)
            (define cfg (dict :host "localhost" :port 8080))
            (:host cfg)
            (:name user)
            (cdr xs)
            (string-append "hi, " name)
            (length xs)
            (filter ok? xs)
            "#,
            test_manifest(),
            CompileRegister::Run,
        );
        assert!(idioms.code.contains("[1, 2, 3];"), "{}", idioms.code);
        assert!(
            idioms.code.contains("({ name: \"ada\", score: 42 });"),
            "{}",
            idioms.code
        );
        assert!(
            idioms
                .code
                .contains("const cfg = { host: \"localhost\", port: 8080 };"),
            "{}",
            idioms.code
        );
        assert!(idioms.code.contains("cfg[\"host\"];"), "{}", idioms.code);
        assert!(idioms.code.contains("user[\"name\"];"), "{}", idioms.code);
        assert!(idioms.code.contains("xs.slice(1);"), "{}", idioms.code);
        assert!(idioms.code.contains("\"hi, \" + name;"), "{}", idioms.code);
        assert!(idioms.code.contains("xs.length;"), "{}", idioms.code);
        assert!(idioms.code.contains("xs.filter(isOk);"), "{}", idioms.code);
    }

    #[test]
    fn enforces_law_f_and_law_t_for_car_and_if_conditions() {
        let src = "(car xs) (if x 1 2)";
        let mut model = SchemeSemanticModel::new(src, test_manifest());

        let mut car_arg_id: Option<NodeId> = None;
        let mut if_cond_id: Option<NodeId> = None;
        model.program().visit(|n| match &n.kind {
            CoreFormKind::App { callee, args } => {
                if let CoreFormKind::Ref { name } = &callee.kind
                    && name == "car"
                {
                    car_arg_id = args.first().map(|a| a.id);
                }
            }
            CoreFormKind::If { cond, .. } => {
                if_cond_id = Some(cond.id);
            }
            _ => {}
        });
        let car_arg_id = car_arg_id.expect("car arg");
        let if_cond_id = if_cond_id.expect("if cond");

        // Unproven Run mode: Law F emits car(xs) + runtime import, Law T emits x !== false.
        let unproven = compile_model(&model, CompileRegister::Run);
        assert!(
            unproven.code.contains("import { car } from \"./runtime.js\";"),
            "code:\n{}",
            unproven.code
        );
        assert!(unproven.code.contains("car(xs);"), "code:\n{}", unproven.code);
        assert!(
            unproven.code.contains("x !== false ? 1 : 2;"),
            "code:\n{}",
            unproven.code
        );
        assert_eq!(unproven.runtime_refs, vec!["car".to_string()]);

        // Proven boolean via model.insert_type_fact + proven non_empty_list via side table:
        // emits bare `x`, `xs[0]`, and drops the `car` runtime import!
        model.insert_type_fact(if_cond_id, TypeFacts::proven_boolean());
        let mut facts = BTreeMap::new();
        facts.insert(car_arg_id, TypeFacts::proven_non_empty_list());

        let proven = compile_model_with_facts(&model, CompileRegister::Run, &facts);
        assert!(!proven.code.contains("import"), "code:\n{}", proven.code);
        assert!(proven.runtime_refs.is_empty());
        assert!(proven.code.contains("xs[0];"), "code:\n{}", proven.code);
        assert!(proven.code.contains("x ? 1 : 2;"), "code:\n{}", proven.code);
    }

    #[test]
    fn emits_lookahead_async_await_prunes_dead_defines_and_doors_at_eval_pos() {
        let src = r#"
            (define (dead-pure x) (+ x 99))
            (define (live-pure x) (+ x 1))
            (define (load-and-log id)
              (let ((user (fetch-user id))
                    (n (live-pure id)))
                (emit-log user n)))
            (define (branch-door flag)
              (if flag (legacy-eval 1) 42))
            (load-and-log 7)
            (branch-door #f)
            (map (lambda (id) (fetch-user id)) ids)
        "#;
        let out = compile_source(src, test_manifest(), CompileRegister::Run);

        assert!(!out.code.contains("deadPure"), "code:\n{}", out.code);
        assert!(out.code.contains("function livePure(x)"), "code:\n{}", out.code);
        assert!(
            out.code.contains("async function loadAndLog(id)"),
            "code:\n{}",
            out.code
        );
        assert!(out.code.contains("await fetchUser(id)"), "code:\n{}", out.code);
        assert!(
            out.code.contains("await emitLog(user, n)"),
            "code:\n{}",
            out.code
        );
        assert!(out.code.contains("await loadAndLog(7)"), "code:\n{}", out.code);
        assert!(
            out.code
                .contains("await Promise.all(ids.map(async (id) => await fetchUser(id)))"),
            "code:\n{}",
            out.code
        );
        assert!(
            out.code
                .contains("throw new Error(\"not-implemented: dynamic eval is disabled\");"),
            "code:\n{}",
            out.code
        );
        assert_eq!(out.doors.len(), 1);
    }

    #[test]
    fn read_register_differs_from_run_witness_spans_match_utf16_and_virtual_ts_round_trips() {
        let src = "(car xs) (if \"😀\" 1 2)";
        let model = SchemeSemanticModel::new(src, test_manifest());

        let run_out = compile_model(&model, CompileRegister::Run);
        let read_out = compile_model(&model, CompileRegister::Read);

        assert!(run_out.code.contains("car(xs);"));
        assert!(run_out.code.contains("!== false"));
        assert!(!run_out.runtime_refs.is_empty());

        assert!(read_out.code.contains("xs[0];"));
        assert!(read_out.code.contains("\"😀\" ? 1 : 2;"));
        assert!(read_out.runtime_refs.is_empty());
        assert!(read_out.imports.is_empty());

        // Witness map UTF-16 accuracy (including surrogate-pair emoji).
        let emoji_entry = read_out
            .witness_map
            .iter()
            .find(|w| utf16_slice(src, w.source_span[0], w.source_span[1]) == "\"😀\"")
            .expect("emoji witness entry");
        assert_eq!(
            utf16_slice(&read_out.code, emoji_entry.emitted_span[0], emoji_entry.emitted_span[1]),
            "\"😀\""
        );

        // encode_scheme_ident / decode_scheme_ident lossless round-trip.
        let samples = [
            "",
            "car",
            "string->number",
            "null?",
            "list-ref",
            "chat/completion",
            "import",
            "class",
            "$x",
            "+",
            "123abc",
            "λ-fn",
            "a:b.c%d&e^f~g@h!i*j=k<l>m",
        ];
        for s in samples {
            let enc = encode_scheme_ident(s);
            let dec = decode_scheme_ident(&enc).expect("round-trip decode");
            assert_eq!(dec, s, "encoded `{s}` -> `{enc}`");
        }
        assert!(decode_scheme_ident("bad$unclosed").is_err());
        assert!(decode_scheme_ident("bad$unknown$").is_err());

        // Virtual TS emission respects Law V (no async) and Law T (narrowing exemption).
        let vt_src = r#"
            (define (f xs)
              (if (and (pair? xs) (not (null? xs)))
                  (car xs)
                  (if xs (fetch-user 1) 0)))
        "#;
        let vt_model = SchemeSemanticModel::new(vt_src, test_manifest());
        let vt = emit_virtual_ts(&vt_model);
        assert!(vt.code.contains("function f(xs: unknown)"), "{}", vt.code);
        assert!(
            vt.code.contains("pair$qmark$(xs) && !(null$qmark$(xs))"),
            "{}",
            vt.code
        );
        assert!(vt.code.contains("__scmTruth(xs)"), "{}", vt.code);
        assert!(!vt.code.contains("async"), "{}", vt.code);
        assert!(!vt.code.contains("await"), "{}", vt.code);
        assert!(!vt.span_map.is_empty());
        for entry in &vt.span_map {
            let _ = utf16_slice(
                &vt.code,
                entry.emitted_span[0],
                entry.emitted_span[1],
            );
        }
    }

    #[test]
    fn comp03_codegen_internal_define_let_shadowing_precedence_equal_variadic_async_map() {
        // 1. Internal `define` and `define-fn` must lower to local `const`, never `undefined;`.
        let src_idef = r#"
            (define (compute x)
              (define y (* x 2))
              (define (add1 z) (+ z 1))
              (add1 y))
            (compute 5)
        "#;
        let out_idef = compile_source(src_idef, test_manifest(), CompileRegister::Run);
        assert!(!out_idef.code.contains("undefined;"), "{}", out_idef.code);
        assert!(out_idef.code.contains("const y = x * 2;"), "{}", out_idef.code);
        assert!(out_idef.code.contains("const add1 = (z) =>"), "{}", out_idef.code);

        // 2. Parallel `let` shadowing outer param disambiguates JS name (no redeclaration/TDZ).
        let src_let = r#"
            (define (f x)
              (let ((x (+ x 1))
                    (y (* x 2)))
                (+ x y)))
            (f 10)
        "#;
        let out_let = compile_source(src_let, test_manifest(), CompileRegister::Run);
        assert!(out_let.code.contains("const x$1 = x + 1;"), "{}", out_let.code);
        assert!(out_let.code.contains("const y = x * 2;"), "{}", out_let.code);
        assert!(out_let.code.contains("return x$1 + y;"), "{}", out_let.code);

        // 3. Double-minus, rational literal precedence, `??` mixed with `||`, variadic `<`, quoted list, `equal?`.
        let src_ops = r#"
            (- -5)
            (/ 1 1/3)
            (or (:a d 0) (:b d))
            (< 1 x 10)
            '(1 2 3)
            (equal? xs ys)
        "#;
        let out_ops = compile_source(src_ops, test_manifest(), CompileRegister::Read);
        assert!(out_ops.code.contains("-(-5)"), "{}", out_ops.code);
        assert!(out_ops.code.contains("1 / (1 / 3)"), "{}", out_ops.code);
        assert!(out_ops.code.contains("(d[\"a\"] ?? 0) || d[\"b\"]"), "{}", out_ops.code);
        assert!(out_ops.code.contains("1 < x && x < 10"), "{}", out_ops.code);
        assert!(out_ops.code.contains("[1, 2, 3]"), "{}", out_ops.code);

        let out_eq_run = compile_source("(equal? xs ys)", test_manifest(), CompileRegister::Run);
        assert!(out_eq_run.code.contains("isEqual(xs, ys)"), "{}", out_eq_run.code);
        assert!(
            out_eq_run.code.contains("import { isEqual } from \"./runtime.js\";"),
            "{}",
            out_eq_run.code
        );

        // 4. Value-position async ref `(map fetch-user ids)` marks enclosing function `async`.
        let src_map_async = r#"
            (define (load-all ids)
              (map fetch-user ids))
            (load-all xs)
        "#;
        let out_map_async = compile_source(src_map_async, test_manifest(), CompileRegister::Run);
        assert!(
            out_map_async.code.contains("async function loadAll(ids)"),
            "{}",
            out_map_async.code
        );
        assert!(
            out_map_async.code.contains("await Promise.all(ids.map(fetchUser))"),
            "{}",
            out_map_async.code
        );
        assert!(
            out_map_async.code.contains("await loadAll(xs)"),
            "{}",
            out_map_async.code
        );

        // 5. Stdlib symbols with `has_emit_rule: true` in manifest but no inline rule still import from `./runtime.js`.
        let mut m_all_true = test_manifest();
        m_all_true.insert(SymbolContractManifest::pure_fn("string-upcase", true));
        let out_shim = compile_source("(string-upcase s)", m_all_true, CompileRegister::Run);
        assert!(
            out_shim.code.contains("import { stringUpcase } from \"./runtime.js\";"),
            "{}",
            out_shim.code
        );
    }
}
