#![forbid(unsafe_code)]

mod common;

use arrival_sugarcoat::{
    Skin, SugarcoatOpts, collect_kwarg_heads, collect_nil_allowed, normalize_polyglot,
    render_forms_as_sugarcoat,
};
use arrival_syntax::parse_sexprs;

fn render_src_with(src: &str, f: impl FnOnce(&mut SugarcoatOpts)) -> String {
    let forms = normalize_polyglot(&parse_sexprs(src).unwrap());
    let mut opts = SugarcoatOpts {
        kwarg_heads: collect_kwarg_heads(&forms),
        nil_glyph: collect_nil_allowed(&forms),
        ..SugarcoatOpts::default()
    };
    f(&mut opts);
    render_forms_as_sugarcoat(&forms, &opts)
}
use common::{
    canon, read_all, read_all_joined, read1, render, render_with, roundtrip, roundtrip_all,
    roundtrip_with,
};

fn math_opts() -> SugarcoatOpts {
    SugarcoatOpts {
        skin: Skin::Math,
        ..SugarcoatOpts::default()
    }
}

fn is_mixed_and_or_door(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("mixed 'and'/'or'") || lower.contains("licenseless") || lower.contains("brace")
}

#[test]
fn lone_unary_method_dot_gated() {
    let flips = [
        ("(list? x)", "x.list?"),
        ("(length x)", "x.length"),
        ("(null? xs)", "xs.null?"),
        ("(err? result)", "result.err?"),
        ("(number->string view)", "view.number->string"),
        ("(reverse xs)", "xs.reverse"),
        ("(string-upcase s)", "s.string-upcase"),
    ];
    for (scheme, sugarcoat) in flips {
        assert_eq!(render(scheme), sugarcoat, "{scheme} -> {sugarcoat}");
        assert_eq!(roundtrip(scheme), canon(scheme), "round-trip {scheme}");
    }

    for s in ["(not p)", "(display x)", "(foo x)", "(map car xs)"] {
        assert_eq!(render(s), s, "{s} should stay prefix");
    }

    assert_eq!(
        render("(and (list? x) (= (length x) 2) (eq? (car x) 'ok))"),
        "{x.list? and x.length = 2 and x[0] eq? 'ok}"
    );
}

#[test]
fn if_breaks_by_density() {
    assert_eq!(render("(if a b c)"), "(if a b c)");
    assert_eq!(render("(if a b)"), "(if a b)");
    assert_eq!(
        render("(if (null? xs) 0 (fold-left f x y))"),
        "(if xs.null? 0 (fold-left f x y))"
    );
    assert_eq!(
        render("(if (valid? x) (make-result (f x)) (err))"),
        "if x.valid?\n  x.f.make-result\n  (err)"
    );
    for s in [
        "(if a b c)",
        "(if (null? xs) 0 (fold-left f x y))",
        "(if (valid? x) (make-result (f x)) (err))",
    ] {
        assert_eq!(roundtrip_all(s), canon(s), "round-trip {s}");
    }
}

#[test]
fn begin_always_breaks() {
    assert_eq!(render("(begin a b c)"), "begin\n  a\n  b\n  c");
    assert_eq!(render("(begin (foo) (bar))"), "begin\n  (foo)\n  (bar)");
    for s in ["(begin a b c)", "(begin (foo) (bar))"] {
        assert_eq!(roundtrip_all(s), canon(s), "round-trip {s}");
    }
}

#[test]
fn cond_and_case_partial_arrow_stays_connected() {
    assert_eq!(
        render("(cond ((foo x) => (bar)) (else (baz)))"),
        "cond\n  (foo x) =?> (bar)\n  else\n    (baz)"
    );
    let lam = render("(cond ((f x) => (lambda (d) (g d))) (else (h)))");
    assert!(lam.contains("(f x) =?> {(d) => (g d)}"), "got:\n{lam}");

    let w30 = SugarcoatOpts {
        width: 30,
        ..SugarcoatOpts::default()
    };
    let wide = render_with(
        "(cond ((foo x) => (a-really-quite-long-receiver-call p q r s)) (else (baz)))",
        &w30,
    );
    assert!(wide.contains("(foo x) =?>"), "got:\n{wide}");
    assert!(
        !wide
            .lines()
            .any(|l| matches!(l.trim(), "=>" | "=?>")),
        "unexpected hanging arrow in:\n{wide}"
    );

    let case_s = "(case k ((1 2) => proc) (else (x)))";
    assert!(render(case_s).contains("(1 2) =?> proc"));
    assert_eq!(read_all_joined(&render(case_s)), canon(case_s));

    for g in ["=?>", "⇀", "⇸"] {
        let src = format!("cond\n  (foo x) {g} (bar)\n  else\n    (baz)");
        assert_eq!(
            read_all_joined(&src),
            canon("(cond ((foo x) => (bar)) (else (baz)))"),
            "glyph {g}"
        );
    }

    assert_eq!(
        read_all(&render("(cond ((foo x) => (bar)) (else (baz)))")),
        canon("(cond ((foo x) => (bar)) (else (baz)))")
    );
}

#[test]
fn empty_quote_renders_as_nil_shadow_aware() {
    assert_eq!(render("'()"), "nil");
    assert_eq!(render("(set! x '())"), "(set! x nil)");
    assert_eq!(read1("nil"), "(quote ())");
    assert_eq!(roundtrip("(set! x '())"), canon("(set! x '())"));

    let shadowed = arrival_sugarcoat::scheme_to_sugarcoat("(define nil 5)\n(set! x '())").unwrap();
    assert!(shadowed.contains("(set! x '())"), "got:\n{shadowed}");
    assert!(!shadowed.contains("nil)"), "got:\n{shadowed}");

    let allowed = arrival_sugarcoat::scheme_to_sugarcoat("(define nil '())\n(set! x '())").unwrap();
    assert!(allowed.contains("(set! x nil)"), "got:\n{allowed}");
}

#[test]
fn string_append_modernizes_to_at_expr_and_strict_preserves_head() {
    let matchstate = r#"(string-append "MATCHSTATE:" (number->string view) ":" (number->string (state-hand-id state)) ":" (state-betting-string state) ":" (matchstate-holes-string state view) (matchstate-board-string state))"#;
    assert_eq!(
        render(matchstate),
        "@{MATCHSTATE:@|view|:@(state-hand-id state):@(state-betting-string state):@(matchstate-holes-string state view)@(matchstate-board-string state)}"
    );

    let back = read_all(&render(matchstate));
    assert!(back.contains("(str"));
    assert!(back.contains("view"));
    assert!(!back.contains("number->string"));
    assert!(!back.contains("string-append"));

    assert_eq!(render(r#"(string-append "a:" (f x) ":b")"#), "@{a:@(f x):b}");

    let strict = SugarcoatOpts {
        str_tolerant: false,
        ..SugarcoatOpts::default()
    };
    let out = render_with(matchstate, &strict);
    assert!(out.starts_with("@string-append{"), "got:\n{out}");
    assert!(out.contains("number->string"));
    assert_eq!(roundtrip_with(matchstate, &strict), canon(matchstate));
}

#[test]
fn kwargs_law_known_and_unknown_heads() {
    assert_eq!(render("(foo :a 1 :b 2)"), "(foo :a 1 :b 2)");
    let w8 = SugarcoatOpts {
        width: 8,
        ..SugarcoatOpts::default()
    };
    let narrow = render_with("(foo :a 1 :b 2)", &w8);
    assert!(narrow.contains(":a"), "got:\n{narrow}");
    assert!(
        !narrow.lines().any(|l| l.trim_start().starts_with("a: ")),
        "unexpected pair line in:\n{narrow}"
    );

    // Collision case: .prompt bound to `gt` (word-form comparison is infix)
    let src = "(define gt (require \"bounds.prompt\"))\n(gt :lo 1 :hi 9)";
    let inline = arrival_sugarcoat::scheme_to_sugarcoat(src).unwrap();
    assert!(inline.contains("(gt :lo 1 :hi 9)"), "got:\n{inline}");
    assert!(!inline.contains('{'), "got:\n{inline}");
    assert!(!inline.contains(" > "), "got:\n{inline}");

    let broken = render_src_with(src, |o| o.width = 12);
    assert!(broken.contains("lo:"), "got:\n{broken}");
    assert!(broken.contains("hi:"), "got:\n{broken}");
    assert!(!broken.contains('{'), "got:\n{broken}");

    let neo_src = "(define react (require \"x.prompt\"))\n(react :persona p)";
    let neo_out = render_src_with(neo_src, |o| o.neoteric = true);
    assert!(!neo_out.contains("react("), "got:\n{neo_out}");
    assert!(!neo_out.contains("react ("), "got:\n{neo_out}");
    assert!(neo_out.contains(":persona"), "got:\n{neo_out}");

    assert_eq!(render("(gt a b)"), "{a > b}");
}

#[test]
fn word_form_comparisons_prefer_nexpr_with_glyphs() {
    assert_eq!(render("(lt a b)"), "{a < b}");
    assert_eq!(render("(gt a b)"), "{a > b}");
    assert_eq!(render("(lte a b)"), "{a <= b}");
    assert_eq!(render("(gte a b)"), "{a >= b}");
    assert_eq!(render("(lt a b c)"), "{a < b < c}");

    assert_eq!(read1("{a lt b}"), "(< a b)");
    assert_eq!(read1("{a gt b}"), "(> a b)");
    assert_eq!(read1("{a lte b}"), "(<= a b)");
    assert_eq!(read1("{a gte b}"), "(>= a b)");

    assert_eq!(roundtrip("(lt a b)"), canon("(< a b)"));
    assert_eq!(roundtrip("(gt x y)"), canon("(> x y)"));
    assert_eq!(roundtrip("(lte p q)"), canon("(<= p q)"));
    assert_eq!(roundtrip("(gte p q)"), canon("(>= p q)"));

    for s in ["(< a b)", "(> a b)", "(<= a b)", "(>= a b)"] {
        assert_eq!(roundtrip(s), canon(s), "round-trip {s}");
    }
}

#[test]
fn and_or_surface_flat_and_containerize_mixed() {
    assert_eq!(render("(and a b)"), "{a and b}");
    assert_eq!(render("(or a b)"), "{a or b}");
    assert_eq!(render("(and a b c)"), "{a and b and c}");
    assert_eq!(render("(or a b c)"), "{a or b or c}");
    assert_eq!(read1("{a and b and c}"), "(and a b c)");
    assert_eq!(read1("{a or b or c}"), "(or a b c)");

    // Boolean mixing is licenseless — keeps braces
    assert_eq!(render("(or (and a b) c)"), "{{a and b} or c}");
    assert_eq!(render("(or a (and b c) d)"), "{a or {b and c} or d}");
    assert_eq!(
        render("(or (and a b) (and c d) e)"),
        "{{a and b} or {c and d} or e}"
    );
    assert_eq!(render("(and a (or b c))"), "{a and {b or c}}");
    assert_eq!(render("(and (or a b) c)"), "{{a or b} and c}");

    let harness = r#"(or (and kv (kv-get kv "harness.approval.mode")) (and kernel (:default-approval-mode kernel)) "ask")"#;
    assert_eq!(
        render(harness),
        r#"{{kv and (kv-get kv "harness.approval.mode")} or {kernel and kernel[:default-approval-mode]} or "ask"}"#
    );
    assert_eq!(roundtrip(harness), canon(harness));

    // Associative flatten
    assert_eq!(render("(and (and a b) c)"), "{a and b and c}");
    assert_eq!(render("(and a (and b c))"), "{a and b and c}");
    assert_eq!(render("(or (or a b) (or c d))"), "{a or b or c or d}");
    assert_eq!(roundtrip("(and (and a b) c)"), canon("(and a b c)"));
    assert_eq!(roundtrip("(and a (and b c))"), canon("(and a b c)"));
    assert_eq!(render("(and (or a b) c)"), "{{a or b} and c}");
    assert_eq!(roundtrip("(and (or a b) c)"), canon("(and (or a b) c)"));

    // Braced mixed reads; bare mixed doors
    assert_eq!(read1("{a and b}"), "(and a b)");
    assert_eq!(read1("{a or b}"), "(or a b)");
    assert_eq!(read1("{{a and b} or c}"), "(or (and a b) c)");
    let err = arrival_sugarcoat::read_sugarcoat_expr("{a and b or c}")
        .expect_err("expected mixed and/or door");
    assert!(is_mixed_and_or_door(&err.to_string()), "got: {err}");

    // Legacy &&/|| still fold
    assert_eq!(read1("{a && b}"), "(and a b)");
    assert_eq!(read1("{a || b}"), "(or a b)");

    for s in [
        "(and a b c)",
        "(or (and p q) r)",
        "(and (list? x) (or (eq? a b) (<= c d)))",
    ] {
        assert_eq!(roundtrip(s), canon(s), "round-trip {s}");
    }
}

#[test]
fn math_skin_infix_swaps_and_arrows() {
    let math = math_opts();
    let swaps = [
        ("(and a b)", "{a ∧ b}"),
        ("(or a b)", "{a ∨ b}"),
        ("(equal? a b)", "{a ≡ b}"),
        ("(eq? a b)", "{a ≈ b}"),
        ("(eqv? a b)", "{a ≃ b}"),
        ("(<= a b)", "{a ≤ b}"),
        ("(>= a b)", "{a ≥ b}"),
        ("(= a b)", "{a = b}"),
    ];
    for (scheme, out) in swaps {
        assert_eq!(render_with(scheme, &math), out, "{scheme} -> {out}");
    }

    assert_eq!(
        render_with("(and (list? x) (= (length x) 2) (eq? (car x) 'ok))", &math),
        "{x.list? ∧ x.length = 2 ∧ x[0] ≈ 'ok}"
    );
    assert_eq!(
        render_with("(map (lambda (x) (* x 2)) xs)", &math),
        "xs.map{(x) ↦ x * 2}"
    );
    assert!(render_with("(cond ((f x) => (g)) (else (h)))", &math).contains("(f x) ⇀ (g)"));
    assert!(render_with("(case k ((1 2) => proc) (else (x)))", &math).contains("(1 2) ⇀ proc"));

    let reads = [
        ("{a ∧ b}", "(and a b)"),
        ("{a ∨ b}", "(or a b)"),
        ("{a ≡ b}", "(equal? a b)"),
        ("{a ≈ b}", "(eq? a b)"),
        ("{a ≃ b}", "(eqv? a b)"),
        ("{a ≤ b}", "(<= a b)"),
        ("{a ≥ b}", "(>= a b)"),
        ("xs.map{(x) ↦ x * 2}", "(map (lambda (x) (* x 2)) xs)"),
    ];
    for (sugar, scheme) in reads {
        assert_eq!(read1(sugar), scheme, "{sugar} -> {scheme}");
    }

    for s in [
        "(and (list? x) (or (eq? a b) (<= c d)))",
        "(map (lambda (x) (* x 2)) xs)",
        "(equal? p q)",
    ] {
        assert_eq!(roundtrip_with(s, &math), canon(s), "math round-trip {s}");
    }
}

#[test]
fn math_skin_negated_comparison_collapses() {
    let math = math_opts();
    let collapses = [
        ("(not (= a b))", "{a ≠ b}"),
        ("(not (equal? a b))", "{a ≢ b}"),
        ("(not (eq? a b))", "{a ≉ b}"),
        ("(not (eqv? a b))", "{a ≄ b}"),
    ];
    for (scheme, out) in collapses {
        assert_eq!(render_with(scheme, &math), out, "{scheme} -> {out}");
        assert_eq!(read1(out), canon(scheme), "read {out}");
        assert_eq!(roundtrip_with(scheme, &math), canon(scheme), "rt {scheme}");
    }

    assert_eq!(render_with("(and p (not (= a b)))", &math), "{p ∧ a ≠ b}");
    assert_eq!(read1("{p ∧ a ≠ b}"), canon("(and p (not (= a b)))"));

    assert_eq!(render_with("(not (foo a b))", &math), "(not (foo a b))");
    assert_eq!(render_with("(not p)", &math), "(not p)");
    assert_eq!(render("(not (= a b))"), "(not {a = b})");
}

#[test]
fn binary_cons_stays_prefix_and_math_cons_reads() {
    let math = math_opts();
    assert_eq!(render("(cons a b)"), "(cons a b)");
    assert_eq!(render_with("(cons a b)", &math), "(cons a b)");
    assert_eq!(read1("[a b]"), "(vector a b)");
    assert_eq!(roundtrip("(cons a b)"), canon("(cons a b)"));
    assert_eq!(read1("{a ∷ b}"), "(cons a b)");
    assert_eq!(read1("{x + 1 ∷ xs}"), canon("(cons (+ x 1) xs)"));
}

#[test]
fn math_skin_member_and_compose_infix() {
    let math = math_opts();
    let cases = [
        ("(member x xs)", "{x ∈ xs}"),
        ("(compose f g)", "{f ∘ g}"),
        ("(compose f g h)", "{f ∘ g ∘ h}"),
    ];
    for (scheme, out) in cases {
        assert_eq!(render_with(scheme, &math), out, "{scheme} -> {out}");
        assert_eq!(read1(out), canon(scheme), "read {out}");
        assert_eq!(roundtrip_with(scheme, &math), canon(scheme), "rt {scheme}");
    }

    assert_eq!(render("(member x xs)"), "(member x xs)");
    assert_eq!(render("(compose f g)"), "(compose f g)");
}
