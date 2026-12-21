#![forbid(unsafe_code)]

mod common;

use arrival_sugarcoat::SugarcoatOpts;
use common::{canon, read_all, read1, render, render_with, roundtrip};

#[test]
fn read_at_expressions_to_head_calls() {
    let cases = [
        // headless defaults to str; @str{...} is the explicit alias
        ("@{hello}", r#"(str "hello")"#),
        ("@str{hello}", r#"(str "hello")"#),
        ("@{a @x b}", r#"(str "a " x " b")"#),
        ("@str{a @x b}", r#"(str "a " x " b")"#),
        // explicit non-str head, general reader
        ("@string-append{a @x b}", r#"(string-append "a " x " b")"#),
        // quotes are literal — no \" escaping in source
        (r#"@{Say "@x" loud}"#, r#"(str "Say \"" x "\" loud")"#),
        // @(datum) graft — a full parenthesized form
        (
            r#"@{role: @(field lead "role")}"#,
            r#"(str "role: " (field lead "role"))"#,
        ),
        // nested @head{...}
        (
            "@{outer @inner{deep} end}",
            r#"(str "outer " (inner "deep") " end")"#,
        ),
        // bare interp stops at `.` so the period stays literal prose
        ("@{@config/product.}", r#"(str config/product ".")"#),
        // @|sym| explicit boundary
        ("@{go @|x|s now}", r#"(str "go " x "s now")"#),
        // balanced literal braces stay verbatim
        ("@{use {curly} raw}", r#"(str "use {curly} raw")"#),
        // lone @ with no valid interp is literal
        ("@{a @ b}", r#"(str "a @ b")"#),
        // tight bare-interp + subscript chain
        ("@{from @s[:baseline]}", r#"(str "from " (:baseline s))"#),
        (
            "@{/@config/hero-id@persona[:id]@replay-idx}",
            r#"(str "/" config/hero-id (:id persona) replay-idx)"#,
        ),
        ("@{x@persona[:id]y}", r#"(str "x" (:id persona) "y")"#),
        // nested templates + method chains; `;` is literal prose
        ("@{a@{b@x}c}", r#"(str "a" (str "b" x) "c")"#),
        ("@{;@hints}", r#"(str ";" hints)"#),
        ("@{;@hints.map{(h) => h}}", r#"(str ";" (map (lambda (h) h) hints))"#),
        (
            r#"@{;@hints.map{(h) => @{@h[:tagline]:@(join "," h[:reached])}}}"#,
            r#"(str ";" (map (lambda (h) (str (:tagline h) ":" (join "," (:reached h)))) hints))"#,
        ),
    ];
    for (sugarcoat, scheme) in cases {
        assert_eq!(read1(sugarcoat), scheme, "{sugarcoat} -> {scheme}");
    }
}

#[test]
fn read_dedent_strips_common_indent_and_preserves_interpolations() {
    let src = "@dedent{Pitch it.\n      Line two.\n      Line three.}";
    assert_eq!(read1(src), r#"(str "Pitch it.\nLine two.\nLine three.")"#);

    let src_interp = "@dedent{Hi @name.\n    You are @(role x).}";
    assert_eq!(
        read1(src_interp),
        r#"(str "Hi " name ".\nYou are " (role x) ".")"#
    );
}

#[test]
fn read_backwards_compat_bare_at_stays_symbol() {
    assert_eq!(read1("(@ f key)"), "(@ f key)");
    assert_eq!(read1("@foo"), "@foo");
}

#[test]
fn read_multiline_at_body_through_iexpr_coalescer() {
    let src = "call\n  @dedent{first\n    second}";
    assert_eq!(read_all(src), r#"(call (str "first\nsecond"))"#);
}

#[test]
fn render_single_line_at_expressions() {
    let cases = [
        (r#"(str "a " x " b")"#, "@{a @x b}"),
        // default str_tolerant: string-append modernizes to headless @{...}
        (r#"(string-append "a " x " b")"#, "@{a @x b}"),
        (r#"(str "Say \"" x "\" loud")"#, r#"@{Say "@x" loud}"#),
        (
            r#"(str "role: " (field lead "role"))"#,
            r#"@{role: @(field lead "role")}"#,
        ),
        // keyword / pair accessors surface as bare @recv[:k]
        (
            r#"(str "/" config/hero-id (:id persona) replay-idx)"#,
            "@{/@config/hero-id@persona[:id]@replay-idx}",
        ),
        (r#"(str "x" (:id persona) "y")"#, "@{x@persona[:id]y}"),
        (r#"(str "from " (:baseline s))"#, "@{from @s[:baseline]}"),
        // nested templates + tagless method chains inside at-bodies
        (r#"(str "a" (str "b" x) "c")"#, "@{a@{b@x}c}"),
        (
            r#"(str "x" (map (lambda (it) (str it "!")) xs))"#,
            "@{x@xs.map{ @{@|it|!} }}",
        ),
        (
            r#"(str ";" (map (lambda (h) (str (:tagline h) ":" (join "," (:reached h)))) hints))"#,
            r#"@{;@hints.map{(h) => @{@h[:tagline]:@(join "," h[:reached])}}}"#,
        ),
    ];
    for (scheme, sugarcoat) in cases {
        assert_eq!(render(scheme), sugarcoat, "{scheme} -> {sugarcoat}");
    }

    let strict = SugarcoatOpts {
        str_tolerant: false,
        ..SugarcoatOpts::default()
    };
    assert_eq!(
        render_with(r#"(string-append "a " x " b")"#, &strict),
        "@string-append{a @x b}"
    );

    // preference / soundness — these stay scheme
    for s in [
        "(str x y)",       // no prose literal
        r#"(str "a" "b")"#, // adjacent literals coalesce
        r#"(str "hello")"#, // single bare word, no space/quote
    ] {
        assert_eq!(render(s), s, "{s} should stay scheme");
    }
}

#[test]
fn roundtrip_single_line_at_expressions() {
    for s in [
        r#"(str "a " x " b")"#,
        r#"(str "role: " (field lead "role"))"#,
        r#"(str "/" config/hero-id (:id persona) replay-idx)"#,
        r#"(str "from " (:baseline s))"#,
    ] {
        assert_eq!(roundtrip(s), canon(s), "round-trip {s}");
    }

    let strict = SugarcoatOpts {
        str_tolerant: false,
        ..SugarcoatOpts::default()
    };
    let sa = r#"(string-append "Pitch \"" product "\" now")"#;
    assert_eq!(read1(&render_with(sa, &strict)), canon(sa));

    // default modernize: string-append -> str (one-way)
    assert_eq!(
        roundtrip(r#"(string-append "a " x " b")"#),
        r#"(str "a " x " b")"#
    );
}

#[test]
fn render_multiline_str_to_dedent_block() {
    let scheme = r#"(str "Pitch\nThis one\nOne sentence")"#;
    assert_eq!(render(scheme), "@dedent{Pitch\n  This one\n  One sentence}");

    let scheme_interp = r#"(str "Hi " name "!\nBye " x)"#;
    assert_eq!(render(scheme_interp), "@dedent{Hi @|name|!\n  Bye @x}");

    let scheme_indented = r#"(str "head\n    indented body")"#;
    assert_eq!(render(scheme_indented), "@{head\n    indented body}");
}

#[test]
fn roundtrip_multiline_at_expressions() {
    for s in [
        r#"(str "Pitch\nThis one\nOne sentence")"#,
        r#"(str "Hi " name "!\nBye " x)"#,
        r#"(str "head\n    indented body")"#,
        r#"(str "Pitch \"" product "\" to " audience ".\nThis one is a " (field lead "role") ".\nMake it land.")"#,
    ] {
        assert_eq!(roundtrip(s), canon(s), "round-trip {s}");
    }
}
