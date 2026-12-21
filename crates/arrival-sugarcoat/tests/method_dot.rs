#![forbid(unsafe_code)]

mod common;

use arrival_sugarcoat::scheme_to_sugarcoat;
use common::{read_all, read1, render};

#[test]
fn read_method_dot_receiver_last_fold() {
    let cases = [
        ("xs.map{ it * 2 }", "(map (lambda (it) (* it 2)) xs)"),
        (
            "xs.filter{ it == 0 }",
            "(filter (lambda (it) (equal? it 0)) xs)",
        ),
        ("xs.map{(y) => y}", "(map (lambda (y) y) xs)"),
        (
            "xs.fold(knil){(acc x) => acc + x}",
            "(fold (lambda (acc x) (+ acc x)) knil xs)",
        ),
        ("x.f.g", "(g (f x))"),
        ("n.number->string.display", "(display (number->string n))"),
        (
            "closure.map{ it[:verdict][0] }",
            "(map (lambda (it) (car (:verdict it))) closure)",
        ),
        (
            "xs.map{ it * 2 }[0]",
            "(car (map (lambda (it) (* it 2)) xs))",
        ),
        // loose brace is a sibling curly operand, not the method's lambda
        (
            "(begin n.number->string.display {n + 1})",
            "(begin (display (number->string n)) (+ n 1))",
        ),
    ];
    for (sugarcoat, scheme) in cases {
        assert_eq!(read1(sugarcoat), scheme, "{sugarcoat} -> {scheme}");
    }
}

#[test]
fn render_chain_gate() {
    let cases = [
        ("(map (lambda (it) (* it 2)) xs)", "xs.map{ it * 2 }"),
        (
            "(filter (lambda (it) (equal? it 0)) xs)",
            "xs.filter{ it == 0 }",
        ),
        ("(map (lambda (y) y) xs)", "xs.map{(y) => y}"),
        (
            "(map (lambda (it) (car (:verdict it))) closure)",
            "closure.map{ it[:verdict][0] }",
        ),
        ("(display (number->string n))", "n.number->string.display"),
        ("(not p)", "(not p)"),
        ("(g (f x))", "x.f.g"),
        ("(map car xs)", "(map car xs)"),
    ];
    for (scheme, sugarcoat) in cases {
        assert_eq!(render(scheme), sugarcoat, "{scheme} -> {sugarcoat}");
    }
}

#[test]
fn cyclic_idempotence_method_chains() {
    for sugarcoat in [
        "xs.map{ it * 2 }",
        "xs.filter{ it == 0 }",
        "xs.map{(y) => y}",
        "closure.map{ it[:verdict][0] }",
        "x.f.g",
        "n.number->string.display",
    ] {
        assert_eq!(render(&read1(sugarcoat)), sugarcoat, "{sugarcoat}");
    }
}

#[test]
fn newline_method_chains_and_long_breaks() {
    let sugarcoat = "closure\n  .map{ it[:verdict] }\n  .filter{ it == \"miss\" }\n  .length";
    assert_eq!(
        read_all(sugarcoat),
        r#"(length (filter (lambda (it) (equal? it "miss")) (map (lambda (it) (:verdict it)) closure)))"#
    );

    let inline = read1("closure.map{ it[:verdict] }.length");
    let broken = read_all("closure\n  .map{ it[:verdict] }\n  .length");
    assert_eq!(broken, inline);

    let long_chain = r#"(length (filter (lambda (item) (equal? (longish-field-name item) "audience-miss")) (map (lambda (item) (transform-the-record item)) the-closure-collection)))"#;
    let out = scheme_to_sugarcoat(long_chain).expect("render long chain");
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "the-closure-collection");
    assert!(lines[1..].iter().all(|l| l.trim_start().starts_with('.')));

    let long_map = "(map (lambda (pov)\n      (let ((entry (gepa-until-plateau initial personas hints (:system pov))))\n        (dict :pov (:name pov) :entry entry)))\n    (active-povs))";
    let map_out = render(long_map);
    assert!(map_out.contains("(active-povs).map{(pov) =>"), "got:\n{map_out}");
    assert!(
        !map_out.lines().any(|l| l.starts_with("map")),
        "unexpected prefix map in:\n{map_out}"
    );
    assert!(
        !map_out.lines().any(|l| l.trim_start().starts_with("lambda")),
        "unexpected prefix lambda in:\n{map_out}"
    );
    assert!(map_out.contains("pov[:system]"));
    assert!(map_out.contains("pov[:name]"));
    let rt = read_all(&map_out);
    assert!(
        rt.contains("(map ") || rt.contains("(map\n"),
        "expected (map form in:\n{rt}"
    );
    assert!(
        rt.contains("(lambda (pov)"),
        "expected (lambda (pov) in:\n{rt}"
    );
    assert!(rt.contains("(active-povs)"), "got:\n{rt}");
}

#[test]
fn dot_split_edge_cases() {
    assert_eq!(read1(r"a\.b"), "a.b");
    assert_eq!(render("a.b"), r"a\.b");
    assert_eq!(read1("0.5"), "0.5");
    assert_eq!(read1("(x ...)"), "(x ...)");
}

#[test]
fn trailing_lambda_passthrough_is_arrow_shaped_only() {
    assert_eq!(read1("xs.map{(y) => y}"), "(map (lambda (y) y) xs)");
    assert_eq!(
        read1("xs.map{ (lambda x) }"),
        "(map (lambda (it) (lambda x)) xs)"
    );
}

#[test]
fn render_predicate_method_dot_with_args() {
    let cases = [
        (
            "(valid-seat? (:game state) seat)",
            "seat.valid-seat?(state[:game])",
        ),
        ("(valid-seat? game seat)", "seat.valid-seat?(game)"),
        ("(between? lo hi x)", "x.between?(lo hi)"),
        ("(list? x)", "x.list?"),
    ];
    for (scheme, sugar) in cases {
        assert_eq!(render(scheme), sugar, "{scheme} -> {sugar}");
    }

    assert_eq!(render("(vector-ref v i)"), "(vector-ref v i)");
    assert_eq!(render("(list-ref lst 3)"), "(list-ref lst 3)");
    assert!(!render("(eq? a b)").contains(".eq?"));
    assert!(!render("(equal? a b)").contains(".equal?"));

    for s in ["(valid-seat? (:game state) seat)", "(between? lo hi x)"] {
        assert_eq!(read_all(&render(s)), s, "round-trip {s}");
    }
}

#[test]
fn render_relational_predicates_stay_prefix() {
    for s in [
        r"(char=? #\2 x)",
        "(string=? a b)",
        "(char<? a b)",
        "(char<=? a b)",
        "(symbol=? a b)",
    ] {
        assert_eq!(render(s), s, "{s} should stay prefix");
    }
}

#[test]
fn render_define_signatures_never_method_dotted() {
    assert_eq!(
        render("(define (hand-value? x) (dict? x))"),
        "define (hand-value? x)\n  x.dict?"
    );
    assert_eq!(
        render("(define (between? lo hi x) (list? x))")
            .lines()
            .next(),
        Some("define (between? lo hi x)")
    );
    assert_eq!(
        read_all(&render("(define (hand-value? x) (dict? x))")),
        "(define (hand-value? x) (dict? x))"
    );
}

#[test]
fn render_let_always_breaks_and_bindings_stay_literal() {
    assert!(render("(define (short) (let ((x 1)) x))").contains('\n'));
    let out = render("(define (f x) (let ((y (g x))) (h y)))");
    assert!(out.contains("(g x)"));
    assert!(!out.contains("x.g.y"));

    assert_eq!(
        render("(let loop ((i 0)) (loop i))"),
        "let loop\n  i\n    0\n  (loop i)"
    );
    let named = "(let loop ((rel 0) (rest deck)) (step rel rest))";
    assert_eq!(render(named).lines().next(), Some("let loop"));
    assert_eq!(read_all(&render(named)), named);

    for s in [
        "(define (f x) (let ((y (g x))) (h y)))",
        "(let loop ((i 0)) (loop i))",
    ] {
        assert_eq!(read_all(&render(s)), s, "round-trip {s}");
    }
}

#[test]
fn render_named_function_hof_receiver_last() {
    let cases = [
        ("(map run-one-test tests)", "tests.map(run-one-test)"),
        ("(filter even? nums)", "nums.filter(even?)"),
        ("(for-each display xs)", "xs.for-each(display)"),
        ("(remove null? xs)", "xs.remove(null?)"),
    ];
    for (scheme, sugar) in cases {
        assert_eq!(render(scheme), sugar, "{scheme} -> {sugar}");
    }
    assert_eq!(render("(map car xs)"), "(map car xs)");
    assert_eq!(render("(map cadr xs)"), "(map cadr xs)");
    assert_eq!(render("(foo bar baz)"), "(foo bar baz)");

    for s in ["(map run-one-test tests)", "(filter even? nums)"] {
        assert_eq!(read_all(&render(s)), s, "round-trip {s}");
    }
}

#[test]
fn render_not_stays_prefix() {
    assert_eq!(render("(not (dict? x))"), "(not x.dict?)");
    assert_eq!(render("(not (list? y))"), "(not y.list?)");
    assert_eq!(render("(not done)"), "(not done)");
}

#[test]
fn render_literal_scalars_never_method_dot_receivers() {
    assert_eq!(
        render("(valid-card-set? cards 7)"),
        "(valid-card-set? cards 7)"
    );
    assert_eq!(render("(some? cards #t)"), "(some? cards #t)");
    assert_eq!(render("(map f 7)"), "(map f 7)");
    assert_eq!(render("(foo? #t x)"), "x.foo?(#t)");
    assert_eq!(
        read_all(&render("(not (valid-card-set? cards 7))")),
        "(not (valid-card-set? cards 7))"
    );
}

#[test]
fn render_let_bindings_elided_vs_paren_kept() {
    assert_eq!(
        render("(let* ((a (f x)) (b (g y))) (h b))"),
        "let*\n  a\n    (f x)\n  b\n    (g y)\n  (h b)"
    );
    assert_eq!(
        render("(let ((x (f y))) (h x))"),
        "let\n  x\n    (f y)\n  (h x)"
    );
    assert_eq!(
        render("(let ((a 1)) (b 2) (c 3))"),
        "let ((a 1))\n  (b 2)\n  (c 3)"
    );
    assert_eq!(
        read_all(&render("(let* ((a (f x)) (b (g y))) (h b))")),
        "(let* ((a (f x)) (b (g y))) (h b))"
    );
    assert_eq!(
        read_all(&render("(let ((a 1)) (b 2) (c 3))")),
        "(let ((a 1)) (b 2) (c 3))"
    );
}
