use arrival_sugarcoat::{
    PairStep, R7RS_ACCESSOR_DEPTH, ReadOpts, Skin, SugarcoatOpts, accessor_step_letters,
    align_sugarcoat_scheme, decode_accessor, encode_accessor, node_eq, normalize_polyglot,
    print_scheme, print_scheme_forms, read_sugarcoat, read_sugarcoat_expr,
    read_sugarcoat_with_opts, scheme_to_sugarcoat, scheme_to_sugarcoat_with_opts,
    sugarcoat_to_scheme, surface_needs_sugar_reader,
};
use arrival_syntax::parse_sexprs;

fn ast_eq(a: &str, b: &str) -> bool {
    let fa = parse_sexprs(a).expect("parse a");
    let fb = parse_sexprs(b).expect("parse b");
    fa.len() == fb.len() && fa.iter().zip(&fb).all(|(x, y)| node_eq(x, y))
}

fn read_ast(sugar: &str) -> String {
    print_scheme_forms(&read_sugarcoat(sugar).expect("read sugar"))
}

fn utf16_offset_of(haystack: &str, needle: &str) -> u32 {
    let byte_idx = haystack.find(needle).expect("needle present");
    haystack[..byte_idx]
        .chars()
        .map(|c| c.len_utf16() as u32)
        .sum()
}

fn utf16_slice(s: &str, start: u32, len: u32) -> &str {
    let to_byte = |target: u32| {
        let mut pos = 0u32;
        for (idx, ch) in s.char_indices() {
            if pos == target {
                return idx;
            }
            pos += ch.len_utf16() as u32;
        }
        assert_eq!(pos, target, "utf16 offset out of bounds");
        s.len()
    };
    &s[to_byte(start)..to_byte(start + len)]
}

const CLASSIC_CORPUS: &[&str] = &[
    r#"(vector (dict :form (quote notify) :level (quote error) :message "hi"))"#,
    r#"(vector (dict :a 1) (dict :b 2))"#,
    r#"(define f (lambda (x) (vector (dict :a x :b (vector 1 2)))))"#,
    r#"(if #t (vector (dict :k 1)) (vector))"#,
    r#"(vector)"#,
    r#"(list)"#,
    r#"(list 1 2 3)"#,
    r#"(dict)"#,
    r#"(dict :a 1 :b 2)"#,
    r#"(vector 1 2 3)"#,
    r#"(map f (vector (dict :k v)))"#,
    r#"(+ a b)"#,
    r#"(and p q r)"#,
    r#"(lambda (x) (* x 2))"#,
    // Infix precedence and boolean mixing
    r#"(+ a (* b c))"#,
    r#"(or (and a b) c)"#,
    r#"(and (or a b) (or c d))"#,
    r#"(equal? a b)"#,
    r#"(= n 0)"#,
    r#"(modulo n 3)"#,
    r#"(quotient n 3)"#,
    r#"(remainder n 3)"#,
    // Subscripts & pair accessors
    r#"(car xs)"#,
    r#"(cdr xs)"#,
    r#"(caar xs)"#,
    r#"(cdar xs)"#,
    r#"(caadr xs)"#,
    r#"(cadadr xs)"#,
    r#"(:verdict row)"#,
    r#"(@ row key)"#,
    r#"(@ row "name")"#,
    r#"(car (:verdict row))"#,
    r#"(:verdict (car row))"#,
    r#"(:b (:a row))"#,
    // Method chains & `it` lambdas
    r#"(map (lambda (it) (* it 2)) xs)"#,
    r#"(filter (lambda (it) (equal? it 0)) xs)"#,
    r#"(map (lambda (y) y) xs)"#,
    r#"(map (lambda (it) (car (:verdict it))) closure)"#,
    r#"(display (number->string n))"#,
    r#"(not p)"#,
    r#"(g (f x))"#,
    r#"(map car xs)"#,
    // Conditionals & bindings
    r#"(define (double n) (* n 2))"#,
    r#"(if (< d 0) -1 1)"#,
    r#"(cond ((< x 0) -1) ((= x 0) 0) (else 1))"#,
    r#"(cond ((assoc k tbl) => cdr) (else #f))"#,
    r#"(define (f xs) (let ((head (car xs)) (rest (cdr xs))) (cons head rest)))"#,
    r#"(let* ((a 1) (b (+ a 2))) (* a b))"#,
    r#"(let loop ((n 5) (acc 1)) (if (= n 0) acc (loop (- n 1) (* acc n))))"#,
    r#"(begin (display x) (newline))"#,
    // At-expressions
    r#"(str "a " x " b")"#,
    r#"(str "Say \"" x "\" loud")"#,
    r#"(str "role: " (field lead "role"))"#,
    r#"(str "/" config/hero-id (:id persona) replay-idx)"#,
    r#"(str "from " (:baseline s))"#,
    r#"(str "a" (str "b" x) "c")"#,
    r#"(str "x" (map (lambda (it) (str it "!")) xs))"#,
    r#"(str ";" (map (lambda (h) (str (:tagline h) ":" (join "," (:reached h)))) hints))"#,
    r#"(str "Pitch\nThis one\nOne sentence")"#,
    r#"(str "Hi " name "!\nBye " x)"#,
    r#"(str "head\n    indented body")"#,
    r#"(str "Pitch \"" product "\" to " audience ".\nThis one is a " (field lead "role") ".\nMake it land.")"#,
    // Quotes and nil
    r#"(quote ())"#,
    r#"(quote nil)"#,
    r#"(list (quote ()) (quote (1 2)))"#,
];

#[test]
fn lens_law_get_put_ast_and_byte() {
    for &src in CLASSIC_CORPUS {
        let sugar = scheme_to_sugarcoat(src).unwrap_or_else(|e| panic!("render failed for {src}: {e}"));
        let back_with_prev = sugarcoat_to_scheme(&sugar, Some(src))
            .unwrap_or_else(|e| panic!("read failed for {src}\nsugar:\n{sugar}\nerr: {e}"));
        assert_eq!(back_with_prev, src, "GetPut BYTE failed for {src}\nsugar:\n{sugar}");
        assert!(
            ast_eq(&back_with_prev, src),
            "GetPut AST failed for {src}\nback: {back_with_prev}"
        );

        let back_fresh = sugarcoat_to_scheme(&sugar, None)
            .unwrap_or_else(|e| panic!("fresh read failed for {src}\nsugar:\n{sugar}\nerr: {e}"));
        assert!(
            ast_eq(&back_fresh, src),
            "fresh AST round-trip failed for {src}\nsugar:\n{sugar}\nback:\n{back_fresh}"
        );
    }
}

#[test]
fn lens_law_put_get_cyclic_vector_and_dict() {
    let surfaces = [
        "[]",
        "[1 2 3]",
        "{}",
        "{:a 1 :b 2}",
        "[{:a 1}]",
        "[{:a 1} {:b 2}]",
        r#"[{:form 'notify :level 'error :message "hi"}]"#,
    ];
    for s in surfaces {
        let scheme = print_scheme(&read_sugarcoat_expr(s).unwrap());
        let again = scheme_to_sugarcoat(&scheme).unwrap();
        assert!(ast_eq(&read_ast(&again), &scheme));
        let again2 = scheme_to_sugarcoat(&print_scheme(&read_sugarcoat_expr(&again).unwrap())).unwrap();
        assert!(ast_eq(&read_ast(&again2), &scheme));
    }
}

#[test]
fn lens_law_domain_isolation_double_render() {
    let cases = [
        r#"(vector (dict :form (quote notify) :level (quote error) :message "hi"))"#,
        r#"(vector (dict :a 1) (dict :b 2))"#,
        r#"(define f (lambda (x) (vector (dict :a x :b (vector 1 2)))))"#,
        r#"(if #t (vector (dict :k 1)) (vector))"#,
        r#"(vector (dict :form (quote notify) :level (quote error) :message (str "unknown mode axis: " (format #f "~a" axis))))"#,
    ];
    for c in cases {
        let once = scheme_to_sugarcoat(c).unwrap();
        let twice = scheme_to_sugarcoat(&once).unwrap();
        assert!(!twice.trim().starts_with("({:form"));
        assert!(ast_eq(&read_ast(&twice), c), "double-render broke AST for {c}\nonce:\n{once}\ntwice:\n{twice}");
    }
}

#[test]
fn normalize_polyglot_agrees_with_sugar_reader() {
    for sugar in [
        "[1 2 3]",
        "{:a 1 :b 2}",
        r#"[{:form 'notify :level 'error :message "hi"}]"#,
    ] {
        let parsed = parse_sexprs(sugar).unwrap();
        let normalized = print_scheme(&normalize_polyglot(&parsed)[0]);
        let sugar_tree = print_scheme(&read_sugarcoat_expr(sugar).unwrap());
        assert_eq!(normalized, sugar_tree);
    }
}

#[test]
fn prev_scheme_byte_stable_splicing() {
    let prev = ";;; header 😀 comment\n\n(define   a   (+ 1  2))  ; trailing\n\n;; keep me\n(define b (vector (dict :x 10)))\n\n;;; trailer\n";
    let sugar = scheme_to_sugarcoat(prev).unwrap();
    // Unedited view saves back byte-for-byte identically (including emoji and odd spacing).
    assert_eq!(sugarcoat_to_scheme(&sugar, Some(prev)).unwrap(), prev);

    // Edit only the second form's value; first form + all comments/spacing stay byte-identical.
    let edited = sugar.replace("10", "99");
    let saved = sugarcoat_to_scheme(&edited, Some(prev)).unwrap();
    let expected = ";;; header 😀 comment\n\n(define   a   (+ 1  2))  ; trailing\n\n;; keep me\n(define b (vector (dict :x 99)))\n\n;;; trailer\n";
    assert_eq!(saved, expected);

    // Form count changed -> fallback canonical reprint.
    let added = format!("{sugar}\n\n(define c 3)");
    let reprinted = sugarcoat_to_scheme(&added, Some(prev)).unwrap();
    assert!(reprinted.contains("(define a (+ 1 2))"));
    assert!(reprinted.contains("(define c 3)"));
    assert!(reprinted.ends_with('\n'));
}

#[test]
fn comments_and_emoji_preserve_ast_and_roundtrip() {
    let src = ";;; header 🎉\n\n(define (f x)\n  ;; body lead\n  (+ x 1)) ; form trail 🚀\n\n;;; trailer\n";
    let sugar = scheme_to_sugarcoat(src).unwrap();
    assert!(sugar.contains(";;; header 🎉"));
    assert!(sugar.contains("; form trail 🚀"));
    assert!(sugar.contains(";; body lead"));
    assert_eq!(sugarcoat_to_scheme(&sugar, Some(src)).unwrap(), src);
}

#[test]
fn accessor_family_and_depth_cap() {
    for word in [
        "car", "cdr", "cadr", "cddr", "caar", "cdar", "cadar", "caddr", "caadr", "cadadr", "cddddr",
    ] {
        let steps = decode_accessor(word).expect(word);
        assert_eq!(encode_accessor(&steps), word);
        let letters: usize = steps.into_iter().map(accessor_step_letters).sum();
        assert_eq!(letters, word.len() - 2);
    }
    assert!(matches!(decode_accessor("car"), Some(s) if s == [PairStep::Pull { pull: 0 }]));
    assert!(decode_accessor("cr").is_none());
    assert!(decode_accessor("cxr").is_none());
    assert_eq!(R7RS_ACCESSOR_DEPTH, 4);

    assert_eq!(
        print_scheme(&read_sugarcoat_expr("x[0][1][2]").unwrap()),
        "(caddr (cadar x))"
    );
    assert_eq!(
        print_scheme(
            &read_sugarcoat_with_opts(
                "x[0][1][2]",
                ReadOpts {
                    accessor_depth: usize::MAX,
                },
            )
            .unwrap()[0]
        ),
        "(caddadar x)"
    );
    assert!(read_sugarcoat_expr("x[0:]").is_err());
}

#[test]
fn method_chains_newline_and_dot_escape() {
    let sugar = "closure\n  .map{ it[:verdict] }\n  .filter{ it == \"miss\" }\n  .length";
    assert_eq!(
        read_ast(sugar),
        r#"(length (filter (lambda (it) (equal? it "miss")) (map (lambda (it) (:verdict it)) closure)))"#
    );

    // Long method chain breaks into base + `.op` lines.
    let long_chain = r#"(length (filter (lambda (item) (equal? (longish-field-name item) "audience-miss")) (map (lambda (item) (transform-the-record item)) the-closure-collection)))"#;
    let out = scheme_to_sugarcoat(long_chain).unwrap();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "the-closure-collection");
    assert!(lines[1..].iter().all(|l| l.trim_start().starts_with('.')));
    assert!(ast_eq(&read_ast(&out), long_chain));

    // Escaped literal dot round-trips.
    assert_eq!(print_scheme(&read_sugarcoat_expr(r"a\.b").unwrap()), "a.b");
    assert_eq!(scheme_to_sugarcoat("a.b").unwrap(), r"a\.b");

    // Relational predicates stay prefix, not method-dotted.
    assert_eq!(
        scheme_to_sugarcoat(r"(char=? #\2 x)").unwrap(),
        r"(char=? #\2 x)"
    );

    // Loose brace is sibling operand, not trailing lambda.
    assert_eq!(
        print_scheme(&read_sugarcoat_expr("(begin n.number->string.display {n + 1})").unwrap()),
        "(begin (display (number->string n)) (+ n 1))"
    );
}

#[test]
fn math_skin_and_strict_str_options() {
    let math_opts = SugarcoatOpts {
        skin: Skin::Math,
        ..SugarcoatOpts::default()
    };
    let expr = "(and (not (= a b)) (equal? c d) (member x xs))";
    let rendered = scheme_to_sugarcoat_with_opts(expr, &math_opts).unwrap();
    assert!(rendered.contains('∧'));
    assert!(rendered.contains('≠'));
    assert!(rendered.contains('≡'));
    assert!(rendered.contains('∈'));
    assert!(ast_eq(&read_ast(&rendered), expr));

    let strict_opts = SugarcoatOpts {
        str_tolerant: false,
        ..SugarcoatOpts::default()
    };
    let sa = r#"(string-append "a " x " b")"#;
    let sa_rendered = scheme_to_sugarcoat_with_opts(sa, &strict_opts).unwrap();
    assert_eq!(sa_rendered, "@string-append{a @x b}");
    assert_eq!(read_ast(&sa_rendered), sa);

    let sa_default = scheme_to_sugarcoat(sa).unwrap();
    assert_eq!(sa_default, "@{a @x b}");
    assert_eq!(read_ast(&sa_default), r#"(str "a " x " b")"#);
}

#[test]
fn at_expressions_dedent_and_surface_detection() {
    assert!(!surface_needs_sugar_reader("(define x 1)"));
    assert!(!surface_needs_sugar_reader("(cond ((assoc k t) => cdr))"));
    assert!(!surface_needs_sugar_reader(r#"(display "@{not-sugar}")"#));
    assert!(surface_needs_sugar_reader("define (f x)\n  x"));
    assert!(surface_needs_sugar_reader("@{hi @name}"));
    assert!(surface_needs_sugar_reader("xs.map{ it * 2 }"));
    assert!(surface_needs_sugar_reader("{(x) => x + 1}"));

    assert_eq!(
        print_scheme(&read_sugarcoat_expr("@dedent{Pitch it.\n      Line two.\n      Line three.}").unwrap()),
        r#"(str "Pitch it.\nLine two.\nLine three.")"#
    );
    assert_eq!(
        print_scheme(&read_sugarcoat_expr("@{go @|x|s now}").unwrap()),
        r#"(str "go " x "s now")"#
    );
    assert_eq!(
        print_scheme(&read_sugarcoat_expr("@{use {curly} raw}").unwrap()),
        r#"(str "use {curly} raw")"#
    );
    assert_eq!(
        print_scheme(&read_sugarcoat_expr("@{;@hints.map{(h) => @{@h[:tagline]:@(join \",\" h[:reached])}}}").unwrap()),
        r#"(str ";" (map (lambda (h) (str (:tagline h) ":" (join "," (:reached h)))) hints))"#
    );
}

#[test]
fn nil_glyph_respects_shadowing() {
    // When `nil` is bound as a parameter, render disables the `'()` -> `nil` glyph.
    let shadowed = "(define (f nil) (list nil (quote ())))";
    let sugar = scheme_to_sugarcoat(shadowed).unwrap();
    assert!(sugar.contains("'()"), "expected literal '() when nil is shadowed, got:\n{sugar}");

    // Quoted `'nil` stays a symbol (not folded to `(quote ())`).
    assert_eq!(print_scheme(&read_sugarcoat_expr("'nil").unwrap()), "(quote nil)");

    // When `nil` is not shadowed, `'()` renders as `nil` and round-trips losslessly.
    let unshadowed = "(define (f x) (cons x (quote ())))";
    let sugar2 = scheme_to_sugarcoat(unshadowed).unwrap();
    assert!(sugar2.contains("nil"));
    assert_eq!(sugarcoat_to_scheme(&sugar2, Some(unshadowed)).unwrap(), unshadowed);
}

#[test]
fn align_sugarcoat_scheme_exact_and_lifted_spans() {
    let sugar = scheme_to_sugarcoat("(define (double n) (* n 2))").unwrap();
    let a = align_sugarcoat_scheme(&sugar).unwrap();
    assert!(a.scheme.contains("(define (double n)"));
    let d_pos = utf16_offset_of(&sugar, "double");
    let s_pos = a.to_scheme(d_pos).expect("exact match for double");
    assert_eq!(utf16_slice(&a.scheme, s_pos, 6), "double");

    // Sugar glyph `==` declines to_scheme, lifts to enclosing span in to_sugarcoat.
    let eq_sugar = scheme_to_sugarcoat("(define (eq-check a b) (equal? a b))").unwrap();
    let ea = align_sugarcoat_scheme(&eq_sugar).unwrap();
    assert_eq!(ea.to_scheme(utf16_offset_of(&eq_sugar, "==")), None);
    let eq_pos = utf16_offset_of(&ea.scheme, "equal?");
    let lifted = ea.to_sugarcoat(eq_pos, 6).expect("lifted span");
    assert!(utf16_slice(&eq_sugar, lifted.start, lifted.length).contains("=="));

    // Elided let binding alignment.
    let let_sugar = scheme_to_sugarcoat(
        "(define (f xs) (let ((head (car xs)) (rest (cdr xs))) (cons head rest)))",
    )
    .unwrap();
    assert!(!let_sugar.contains("(("));
    let la = align_sugarcoat_scheme(&let_sugar).unwrap();
    let h_pos = la.to_scheme(utf16_offset_of(&let_sugar, "head")).unwrap();
    assert_eq!(utf16_slice(&la.scheme, h_pos, 4), "head");
    let r_pos = utf16_offset_of(&la.scheme, "rest");
    let r_span = la.to_sugarcoat(r_pos, 4).unwrap();
    assert_eq!(utf16_slice(&let_sugar, r_span.start, r_span.length), "rest");

    // Non-BMP emoji in leading comment must NOT shift UTF-16 span offsets.
    let emoji_sugar = ";;; 😀 emoji comment\ndefine (triple n)\n  {n * 3}";
    let em = align_sugarcoat_scheme(emoji_sugar).unwrap();
    assert_eq!(em.scheme, "(define (triple n) (* n 3))");
    let t_pos = utf16_offset_of(emoji_sugar, "triple");
    let t_scheme = em.to_scheme(t_pos).expect("exact match after emoji comment");
    assert_eq!(utf16_slice(&em.scheme, t_scheme, 6), "triple");
    let t_back = em.to_sugarcoat(t_scheme, 6).unwrap();
    assert_eq!(utf16_slice(emoji_sugar, t_back.start, t_back.length), "triple");

    // Unparseable mid-edit buffer returns Err, never panics.
    assert!(align_sugarcoat_scheme("define (f x\n  {x +").is_err());
}

#[test]
fn malformed_inputs_return_err_without_panicking() {
    let bad = [
        "(",
        ")",
        "[",
        "]",
        "{",
        "}",
        "{a and b or c}",
        "{a ?? b}",
        "{a b c}",
        "x[0:]",
        "x[",
        "x[]",
        "x.",
        "xs.map(",
        "xs.map{a b}",
        "key:",
        "define (f x\n  {x +",
        "@(",
        "@dedent{unterminated",
        "\"unterminated",
        "|unterminated",
        "#|unterminated",
        "@foo{bar",
    ];
    for input in bad {
        let _ = read_sugarcoat(input);
        let _ = read_sugarcoat_expr(input);
        let _ = sugarcoat_to_scheme(input, None);
        let _ = align_sugarcoat_scheme(input);
    }

    // Specific syntax-error cases that must strictly return Err:
    for must_err in [
        "(",
        "[",
        "{",
        "{a and b or c}",
        "{a ?? b}",
        "{a b c}",
        "x[0:]",
        "xs.map(",
        "key:",
        "define (f x\n  {x +",
    ] {
        assert!(
            read_sugarcoat(must_err).is_err(),
            "expected Err for malformed input: {must_err:?}"
        );
    }
}
