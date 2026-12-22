#![forbid(unsafe_code)]

//! Reader, expander, datum-label, numeric-tower, keyword, and deep-equality audit tests
//! ported from:
//! - `packages/arrival/src/__tests__/racket-hash-colon-keywords.test.ts` (reader/AST half)
//! - `packages/arrival/src/__tests__/structural-equal-depth.test.ts` (all 4 tests, DEPTH = 20_000)
//! - `packages/arrival/src/__tests__/audit/lexer-r7rs-core.audit.test.ts` (reader/number/datum-label/fold-case/lexer parity)
//! - `packages/arrival/src/__tests__/audit/polyglot-llm-doors.audit.test.ts` (reader + expander `E-*` doors)
//!
//! Eval-only assertions live outside `arrival-core` (which has no dependency on
//! `arrival-eval` or `arrival-stdlib`):
//! - Runtime self-eval / `eq?` / dict-accessor apply for `#:keyword` (`racket-hash-colon-keywords.test.ts`)
//! - Runtime `E-CLOJURE-ANON-FN-VECTOR`, `E-POLYGLOT-FN`, `E-POLYGLOT-DEFN`,
//!   `E-UNBOUND-AT-DEREF`, `E-UNBOUND-CL-T`, `E-UNBOUND-JS-OPERATOR`,
//!   `E-DICT-AS-OPERATOR` (`arrival-eval/src/trampoline.rs`)
//! - Runtime `E-TAKE-ARG-ORDER` (`arrival-stdlib/src/srfis.rs`)
//! - Runtime `(== ...)` structural equality (`arrival-stdlib`)
//! - Oracle `computeValidSymbols` sigma completion (`oracle/sigma.ts`, not in `arrival-core`)

mod common;

use arrival_core::{
    AExact, ArrivalError, ReadOptions, SchemeNumber, ValueArena, ValueFlags, ValueId,
    expand_program, parse_scheme_number_with_radix, read_program_with_options,
};
use arrival_syntax::{LexOptions, LineCol, LineIndex, close_suffix, lex_scheme, parse_syntax, ParseSyntaxOptions};
use common::{read_all, read_err, read_err_strict, read_one};

fn expand_src(src: &str) -> Result<(), ArrivalError> {
    let (mut arena, forms) = read_all(src)?;
    expand_program(&forms, &mut arena)?;
    Ok(())
}

fn expect_read_door(src: &str, expected_code: &str, msg_substr: &str) {
    let err = read_err(src);
    assert_eq!(
        err.code(),
        expected_code,
        "unexpected code for {src:?}: {err}"
    );
    let msg = err.message().to_ascii_lowercase();
    let needle = msg_substr.to_ascii_lowercase();
    assert!(
        msg.contains(&needle),
        "expected message for {src:?} to contain {msg_substr:?}, got: {}",
        err.message()
    );
}

fn expect_expand_door_any(src: &str, expected_codes: &[&str], msg_substrs: &[&str]) {
    let err = expand_src(src).expect_err(&format!("expected expand door for: {src}"));
    assert!(
        expected_codes.contains(&err.code()),
        "unexpected code for {src:?}: got {} (expected one of {expected_codes:?}); msg={}",
        err.code(),
        err.message()
    );
    let msg = err.message().to_ascii_lowercase();
    assert!(
        msg_substrs
            .iter()
            .any(|needle| msg.contains(&needle.to_ascii_lowercase())),
        "expected message for {src:?} to match one of {msg_substrs:?}, got: {}",
        err.message()
    );
}

// ---------------------------------------------------------------------------
// 1. racket-hash-colon-keywords.test.ts (reader/interning/AST shapes)
// ---------------------------------------------------------------------------

#[test]
fn racket_hash_colon_limit_parses_as_keyword_limit() {
    let (arena, sym) = read_one("#:limit").unwrap();
    let kw_id = arena.as_keyword(sym).expect("expected keyword for #:limit");
    assert_eq!(arena.symbol_name(kw_id), "limit");
    assert_eq!(arena.format_datum(sym), ":limit");
}

#[test]
fn racket_hash_colon_and_colon_keywords_share_identity() {
    let (arena, forms) = read_all("#:limit :limit").unwrap();
    assert_eq!(forms.len(), 2);
    let a = forms[0];
    let b = forms[1];
    assert_eq!(arena.as_keyword(a), arena.as_keyword(b));
    assert!(arena.eq(a, b));
    assert!(arena.eqv(a, b));
    assert!(arena.equal(a, b));
}

#[test]
fn racket_hash_colon_ast_shapes_match_colon_in_list_dict_and_accessor() {
    let (arena, forms) =
        read_all("(car (list #:limit)) (car (list :limit)) {#:a 42} {:a 42} (#:name d) (:name d)")
            .unwrap();
    assert_eq!(forms.len(), 6);

    let (h_list_call, _) = arena.split_list(forms[0]);
    let (c_list_call, _) = arena.split_list(forms[1]);
    let (h_list, _) = arena.split_list(h_list_call[1]);
    let (c_list, _) = arena.split_list(c_list_call[1]);
    assert_eq!(arena.as_keyword(h_list[1]), arena.as_keyword(c_list[1]));

    let h_dict = arena.as_dict(forms[2]).unwrap();
    let c_dict = arena.as_dict(forms[3]).unwrap();
    assert_eq!(arena.as_keyword(h_dict[0].0), arena.as_keyword(c_dict[0].0));
    assert_eq!(arena.as_exact(h_dict[0].1), Some(AExact::from_int(42).unwrap()));

    let (h_acc, _) = arena.split_list(forms[4]);
    let (c_acc, _) = arena.split_list(forms[5]);
    assert_eq!(arena.as_keyword(h_acc[0]), arena.as_keyword(c_acc[0]));
}

// ---------------------------------------------------------------------------
// 2. structural-equal-depth.test.ts (20k depth iterative equal? + cycles)
// ---------------------------------------------------------------------------

const DEPTH: usize = 20_000;

fn nest_list(arena: &mut ValueArena, depth: usize, leaf: ValueId) -> ValueId {
    let nil = arena.nil();
    let mut acc = leaf;
    for _ in 0..depth {
        acc = arena.cons(acc, nil);
    }
    acc
}

fn flat_cdr_list(arena: &mut ValueArena, depth: usize) -> ValueId {
    let mut acc = arena.nil();
    for i in 0..depth {
        let elem = arena.alloc_exact(AExact::from_int(i as i64).unwrap());
        acc = arena.cons(elem, acc);
    }
    acc
}

fn nest_vector(arena: &mut ValueArena, depth: usize, leaf: ValueId) -> ValueId {
    let mut acc = leaf;
    for _ in 0..depth {
        acc = arena.alloc_vector(&[acc], ValueFlags::NONE);
    }
    acc
}

#[test]
fn equal_deep_car_nested_lists() {
    let mut arena = ValueArena::new();
    let one_a = arena.alloc_exact(AExact::ONE);
    let one_b = arena.alloc_exact(AExact::ONE);
    let two = arena.alloc_exact(AExact::from_int(2).unwrap());

    let a = nest_list(&mut arena, DEPTH, one_a);
    let b = nest_list(&mut arena, DEPTH, one_b);
    let c = nest_list(&mut arena, DEPTH, two);

    assert!(arena.equal(a, b));
    assert!(!arena.equal(a, c));
}

#[test]
fn equal_deep_cdr_nested_lists() {
    let mut arena = ValueArena::new();
    let a = flat_cdr_list(&mut arena, DEPTH);
    let b = flat_cdr_list(&mut arena, DEPTH);
    let c = flat_cdr_list(&mut arena, DEPTH - 1);

    assert!(arena.equal(a, b));
    assert!(!arena.equal(a, c));
}

#[test]
fn equal_deep_vector_nested() {
    let mut arena = ValueArena::new();
    let one_a = arena.alloc_exact(AExact::ONE);
    let one_b = arena.alloc_exact(AExact::ONE);
    let two = arena.alloc_exact(AExact::from_int(2).unwrap());

    let a = nest_vector(&mut arena, DEPTH, one_a);
    let b = nest_vector(&mut arena, DEPTH, one_b);
    let c = nest_vector(&mut arena, DEPTH, two);

    assert!(arena.equal(a, b));
    assert!(!arena.equal(a, c));
}

#[test]
fn equal_cycles_terminate_car_cdr_and_vector() {
    let (arena, forms) =
        read_all("#0=(1 2 . #0#) #1=(1 2 . #1#) #2=(#2# 1) #3=(#3# 1) #4=#(1 #4#) #5=#(1 #5#) #6=(1 . #6#) #7=(2 . #7#)")
            .unwrap();
    assert_eq!(forms.len(), 8);
    assert!(arena.equal(forms[0], forms[1]));
    assert!(arena.equal(forms[2], forms[3]));
    assert!(arena.equal(forms[4], forms[5]));
    assert!(!arena.equal(forms[6], forms[7]));
}

// ---------------------------------------------------------------------------
// 3. audit/lexer-r7rs-core.audit.test.ts (reader, datum labels, numeric tower, fold-case)
// ---------------------------------------------------------------------------

#[test]
fn audit_crlf_lf_cr_and_multiline_coordinates() {
    let lf_src = "(+ 1 2)\n(+ 3 4)";
    let (arena, forms) = read_all(lf_src).unwrap();
    let second_span = arena.span(forms[1]).unwrap();
    assert_eq!(second_span[0] as usize, lf_src.find("(+ 3 4)").unwrap());
    let lf_lc = LineIndex::new(lf_src).offset_to_line1_col0(i64::from(second_span[0]));
    assert_eq!(lf_lc, LineCol { line: 2, col: 0 });

    let crlf_src = "(+ 1 2)\r\n(+ 3 4)";
    let (arena, forms) = read_all(crlf_src).unwrap();
    let second_span = arena.span(forms[1]).unwrap();
    assert_eq!(second_span[0] as usize, crlf_src.find("(+ 3 4)").unwrap());
    let crlf_lc = LineIndex::new(crlf_src).offset_to_line1_col0(i64::from(second_span[0]));
    assert_eq!(crlf_lc, LineCol { line: 2, col: 0 });

    let (arena, syms) = read_all("a\rb").unwrap();
    assert_eq!(syms.len(), 2);
    assert_eq!(arena.symbol_name(arena.as_symbol(syms[0]).unwrap()), "a");
    assert_eq!(arena.symbol_name(arena.as_symbol(syms[1]).unwrap()), "b");

    let (arena, after_comment) = read_all(";comment\rfoo").unwrap();
    assert_eq!(after_comment.len(), 1);
    assert_eq!(
        arena.symbol_name(arena.as_symbol(after_comment[0]).unwrap()),
        "foo"
    );

    let flat = LexOptions {
        flat_stream: true,
        attach_trivia: true,
        tolerant: true,
        ..LexOptions::default()
    };
    let block_src = "#| a\nb |# foo";
    let block_toks = lex_scheme(block_src, &flat).tokens;
    let foo_block = block_toks.iter().find(|t| t.raw == "foo").unwrap();
    assert_eq!(
        LineIndex::new(block_src).offset_to_line_col(i64::from(foo_block.span[0])),
        LineCol { line: 1, col: 5 }
    );

    let str_src = "\"a\nb\" foo";
    let str_toks = lex_scheme(str_src, &flat).tokens;
    let str_tok = str_toks.iter().find(|t| t.raw.starts_with('"')).unwrap();
    let foo_str = str_toks.iter().find(|t| t.raw == "foo").unwrap();
    let str_li = LineIndex::new(str_src);
    assert_eq!(str_li.offset_to_line_col(i64::from(str_tok.span[0])).line, 0);
    assert_eq!(
        str_li.offset_to_line_col(i64::from(foo_str.span[0])),
        LineCol { line: 1, col: 3 }
    );

    let eof_toks: Vec<String> = lex_scheme("1 ;eof", &flat)
        .tokens
        .into_iter()
        .map(|t| t.raw)
        .collect();
    assert_eq!(eof_toks, vec!["1", " ", ";eof"]);
}

#[test]
fn audit_hash_dispatch_boundary_guards() {
    let (arena, forms) = read_all("#true #false #null #void").unwrap();
    assert_eq!(forms.len(), 4);
    assert_eq!(arena.as_bool(forms[0]), Some(true));
    assert_eq!(arena.as_bool(forms[1]), Some(false));
    assert_eq!(forms[2], arena.nil());
    assert_eq!(forms[3], arena.void());

    let flat = LexOptions {
        flat_stream: true,
        attach_trivia: true,
        tolerant: true,
        ..LexOptions::default()
    };
    for bad in ["#nullable", "#void?", "#!fold-case-foo"] {
        let toks: Vec<String> = lex_scheme(bad, &flat)
            .tokens
            .into_iter()
            .map(|t| t.raw)
            .collect();
        assert_eq!(toks, vec![bad]);
        assert!(read_all(bad).is_err(), "expected reader error for {bad:?}");
    }

    let table_toks: Vec<String> = lex_scheme("(#table blue)", &flat)
        .tokens
        .into_iter()
        .map(|t| t.raw)
        .collect();
    assert!(!table_toks.iter().any(|t| t == "#table blue"));
    assert_eq!(table_toks, vec!["(", "#table", " ", "blue", ")"]);

    let datum_toks: Vec<String> = lex_scheme("#123 foo", &flat)
        .tokens
        .into_iter()
        .map(|t| t.raw)
        .collect();
    assert_eq!(datum_toks, vec!["#123", " ", "foo"]);
}

#[test]
fn audit_delimiters_pipe_symbols_and_format_roundtrip() {
    let (arena, forms) = read_all("|a;b| :|24|").unwrap();
    assert_eq!(arena.symbol_name(arena.as_symbol(forms[0]).unwrap()), "a;b");
    assert_eq!(arena.symbol_name(arena.as_keyword(forms[1]).unwrap()), "24");
    assert_eq!(arena.format_datum(forms[1]), ":24");

    let (arena, num) = read_one("1;comment").unwrap();
    assert_eq!(arena.as_exact(num), Some(AExact::ONE));

    let (arena, ch) = read_one(r"#\a;comment").unwrap();
    assert_eq!(arena.as_char(ch), Some('a'));
    assert_eq!(arena.format_datum(ch), r"#\a");

    let (arena, pair) = read_one(r#"(1"x")"#).unwrap();
    let (items, tail) = arena.split_list(pair);
    assert_eq!(tail, arena.nil());
    assert_eq!(items.len(), 2);
    assert_eq!(arena.as_exact(items[0]), Some(AExact::ONE));
    assert_eq!(arena.as_string(items[1]), Some("x"));

    let pipe_cases: &[(&str, &str, bool)] = &[
        (r"|with\| bar|", "with| bar", false),
        ("a|b c|d", "ab cd", false),
        (":|foo bar|", "foo bar", true),
        (r"|a\\|", r"a\", false),
        (r"|a\\q|", r"a\q", false),
    ];
    for (src, expected, is_kw) in pipe_cases {
        let (arena, forms) = read_all(src).unwrap();
        assert_eq!(forms.len(), 1, "src: {src}");
        if *is_kw {
            let sid = arena.as_keyword(forms[0]).expect("expected keyword");
            assert_eq!(arena.symbol_name(sid), *expected, "src: {src}");
        } else {
            let sid = arena.as_symbol(forms[0]).expect("expected symbol");
            assert_eq!(arena.symbol_name(sid), *expected, "src: {src}");
        }
    }

    assert!(read_all(r"|\x110000;|").is_err());
    assert!(read_all(r"|\xd800;|").is_err());

    for raw in ["a{b", "a}b", "a,b", r#"a"b"#, "a#b"] {
        let mut arena = ValueArena::new();
        let sym = arena.alloc_symbol(raw);
        let printed = arena.format_datum(sym);
        let (arena2, parsed) = read_all(&printed).unwrap();
        assert_eq!(parsed.len(), 1, "printed: {printed}");
        assert_eq!(
            arena2.symbol_name(arena2.as_symbol(parsed[0]).unwrap()),
            raw,
            "printed: {printed}"
        );
    }
}

#[test]
fn audit_strings_characters_comments_and_fold_case() {
    let (arena, nl) = read_one(r"#\Newline").unwrap();
    assert_eq!(arena.as_char(nl), Some('\n'));

    let (arena, joined) = read_one("\"a\\\nb\"").unwrap();
    assert_eq!(arena.as_string(joined), Some("ab"));

    let (arena, lit_hex) = read_one(r#""\\x41;""#).unwrap();
    assert_eq!(arena.as_string(lit_hex), Some(r"\x41;"));

    let (arena, raw_tab) = read_one("\"a\tb\"").unwrap();
    assert_eq!(arena.as_string(raw_tab), Some("a\tb"));

    let (arena, escaped_bar) = read_one(r#""a\|b""#).unwrap();
    assert_eq!(arena.as_string(escaped_bar), Some("a|b"));

    assert!(read_all(r#""\x110000;""#).is_err());
    assert!(read_all(r#""\xd800;""#).is_err());

    let (arena, chars) = read_all(r"#\Linefeed #\Page #\Rubout #\Vtab").unwrap();
    assert_eq!(
        chars.iter().map(|&c| arena.as_char(c).unwrap()).collect::<Vec<_>>(),
        vec!['\n', '\u{000C}', '\u{007F}', '\u{000B}']
    );
    for bad in [r"#\foo", r"#\u0041", r"#\x110000", r"#\xd800", r"#\"] {
        assert!(read_all(bad).is_err(), "expected error for char {bad:?}");
    }

    assert_eq!(read_err("#| unclosed block comment").code(), "E-UNTERMINATED");
    for bad in ["(1 #;)", "[1 #;]", "(a .)"] {
        assert_eq!(
            read_err(bad).code(),
            "E-EXPECTING-DATUM",
            "unexpected code for {bad:?}"
        );
    }

    assert!(read_all("#; #0=(1 2) #0#").is_err());
    let (arena, forms) = read_all("#; {a * b} 42").unwrap();
    assert_eq!(forms.len(), 1);
    assert_eq!(arena.as_exact(forms[0]), Some(AExact::from_int(42).unwrap()));

    let (arena, folded_eq) = read_one("#!fold-case (eq? 'Straße 'strasse)").unwrap();
    let (items, _) = arena.split_list(folded_eq);
    let (q1, _) = arena.split_list(items[1]);
    let (q2, _) = arena.split_list(items[2]);
    assert_eq!(
        arena.symbol_name(arena.as_symbol(q1[1]).unwrap()),
        "strasse"
    );
    assert!(arena.eq(q1[1], q2[1]));

    let (arena, mixed) = read_all("#!fold-case #tRue #U8(1 2) #!NO-FOLD-CASE Foo").unwrap();
    assert_eq!(mixed.len(), 3);
    assert_eq!(arena.as_bool(mixed[0]), Some(true));
    assert_eq!(arena.as_bytevector(mixed[1]), Some(&[1u8, 2u8][..]));
    assert_eq!(arena.symbol_name(arena.as_symbol(mixed[2]).unwrap()), "Foo");

    // Fold-case state does not leak across separate read calls.
    let (arena1, first) = read_all("#!fold-case a").unwrap();
    assert_eq!(arena1.symbol_name(arena1.as_symbol(first[0]).unwrap()), "a");
    let (arena2, next) = read_all("Foo").unwrap();
    assert_eq!(next.len(), 1);
    assert_eq!(arena2.symbol_name(arena2.as_symbol(next[0]).unwrap()), "Foo");
}

#[test]
fn audit_datum_labels_and_numeric_tower() {
    let (arena, pair) = read_one("#0=(1 . #0#)").unwrap();
    let (car, cdr) = arena.as_pair(pair).expect("expected pair");
    assert_eq!(arena.as_exact(car), Some(AExact::ONE));
    assert!(arena.eq(cdr, pair));

    assert!(read_all("#0=#0#").is_err());
    assert!(read_all("#0=").is_err());
    assert!(!read_err("#9#").code().is_empty());
    assert!(read_all("(#0=(1) #0=(2) #0#)").is_err());

    let (arena, bv) = read_one("#u8(#0=1 #0#)").unwrap();
    assert_eq!(arena.as_bytevector(bv), Some(&[1u8, 1u8][..]));

    let (arena, tiny) = read_one("#e1.5e-7").unwrap();
    let exact = arena.as_exact(tiny).expect("expected exact for #e1.5e-7");
    let approx = exact.num() as f64 / exact.denom() as f64;
    assert!((approx - 1.5e-7).abs() < 1e-14);

    for num_src in ["+1.", "-1.", "1.e5", "#d3.14", "+INF.0", "#i+inf.0"] {
        let (arena, v) = read_one(num_src).unwrap();
        assert!(
            arena.as_exact(v).is_some() || arena.as_inexact(v).is_some(),
            "expected numeric value for {num_src:?}"
        );
    }

    assert_eq!(read_err("#XZZZ").code(), "E-NUMERIC-CONSTANT");

    let (arena, sym) = read_one("1+nana0i").unwrap();
    assert_eq!(
        arena.symbol_name(arena.as_symbol(sym).expect("expected symbol for 1+nana0i")),
        "1+nana0i"
    );

    assert!(read_all("1/0").is_err());
    let radix_res: Result<SchemeNumber, _> = parse_scheme_number_with_radix("1.5", 16);
    assert!(radix_res.is_err());
}

#[test]
fn audit_oracle_layer_s_balance_parity() {
    let balanced = parse_syntax(
        "(a b)",
        &ParseSyntaxOptions {
            tolerant: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(balanced.closeable);
    assert_eq!(balanced.close_suffix, "");

    assert_eq!(close_suffix("(|a ( b|)"), "");
    assert_eq!(close_suffix("[1 2"), "]");

    let dangling = parse_syntax(
        "'",
        &ParseSyntaxOptions {
            tolerant: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!dangling.closeable);
    assert!(dangling.dangling_prefix);
}

// ---------------------------------------------------------------------------
// 4. audit/polyglot-llm-doors.audit.test.ts (reader + expander doors)
// ---------------------------------------------------------------------------

#[test]
fn polyglot_decision1_bracket_formals_and_destructuring_doors() {
    // Positive loose-absorb: Clojure-style let & lambda bracket formals expand cleanly.
    expand_src("(let [a 1 b 2] (+ a b))").unwrap();
    expand_src("((lambda [x y] (+ x y)) 10 20)").unwrap();

    // Racket optional parameter default door.
    expect_expand_door_any(
        "(define (f [x 1]) x)",
        &["E-DEFINE-DEFAULT-PARAM"],
        &["(define (f"],
    );

    // Destructuring doors in lambda and let.
    expect_expand_door_any(
        "(lambda ([a b]) a)",
        &["E-DESTRUCTURING-UNSUPPORTED", "E-LAMBDA-BRACKET-FORMALS"],
        &["car", "cadr", "single symbol"],
    );
    expect_expand_door_any(
        "(lambda ({:keys [a]}) a)",
        &["E-DESTRUCTURING-UNSUPPORTED", "E-LAMBDA-BRACKET-FORMALS"],
        &[":key", "@ "],
    );
    expect_expand_door_any(
        "(let [{:keys [a]} {:a 1}] a)",
        &["E-DESTRUCTURING-UNSUPPORTED", "E-LET-BRACKET-BINDING"],
        &[":key", "dict"],
    );
    expect_expand_door_any(
        "(let (([a b] '(1 2))) a)",
        &["E-DESTRUCTURING-UNSUPPORTED", "E-LET-BRACKET-BINDING"],
        &["car", "single symbol"],
    );

    // Quasiquote let [a ,x] keeps EVAL_ELEMENTS on the vector binding list.
    let (arena, form) = read_one("`(let [a ,x] a)").unwrap();
    let (qq_items, _) = arena.split_list(form);
    let (let_items, _) = arena.split_list(qq_items[1]);
    let bindings = let_items[1];
    assert!(arena.as_vector(bindings).is_some());
    assert_ne!(arena.flags(bindings) & ValueFlags::EVAL_ELEMENTS, 0);

    // letrec* door message mentions letrec*.
    let err = expand_src("(letrec* [a 1 b] a)").unwrap_err();
    assert!(
        err.message().contains("letrec*"),
        "expected letrec* in error message, got: {}",
        err.message()
    );

    assert!(read_all("#::foo").is_err());
    assert!(read_all("{:a, :b}").is_err());
}

#[test]
fn polyglot_decision2_glued_json_colons_and_clojure_discard() {
    let (arena, spaced) = read_one(r#"{"a": 1, "b": false}"#).unwrap();
    let entries = arena.as_dict(spaced).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(arena.as_string(entries[0].0), Some("a"));
    assert_eq!(arena.as_exact(entries[0].1), Some(AExact::ONE));
    assert_eq!(arena.as_string(entries[1].0), Some("b"));
    assert_eq!(
        arena.symbol_name(arena.as_symbol(entries[1].1).expect("JSON false reads as symbol false")),
        "false"
    );

    let (arena, glued) = read_one(r#"{"a":1,"b":false,"c":"hi","d":null}"#).unwrap();
    let entries = arena.as_dict(glued).unwrap();
    assert_eq!(entries.len(), 4);
    assert_eq!(arena.as_string(entries[0].0), Some("a"));
    assert_eq!(arena.as_exact(entries[0].1), Some(AExact::ONE));
    assert_eq!(arena.as_string(entries[1].0), Some("b"));
    assert_eq!(
        arena.symbol_name(arena.as_symbol(entries[1].1).expect("glued false must not read as :keyword")),
        "false"
    );
    assert_eq!(arena.as_string(entries[2].0), Some("c"));
    assert_eq!(arena.as_string(entries[2].1), Some("hi"));
    assert_eq!(arena.as_string(entries[3].0), Some("d"));
    assert_eq!(
        arena.symbol_name(arena.as_symbol(entries[3].1).expect("glued null must not read as :keyword")),
        "null"
    );

    let (arena, loose) = read_all("#_ (ignored 1 2) 42").unwrap();
    assert_eq!(loose.len(), 1);
    assert_eq!(arena.as_exact(loose[0]), Some(AExact::from_int(42).unwrap()));

    let strict_err = read_err_strict("#_ 1");
    assert!(
        strict_err.message().contains("#;"),
        "expected #; hint in strict error, got: {}",
        strict_err.message()
    );
    let _ = read_program_with_options(
        "#_ (ignored) 42",
        &mut ValueArena::new(),
        &ReadOptions::default(),
    )
    .unwrap();
}

#[test]
fn polyglot_decision4_reader_and_lexer_llm_doors() {
    // Quoted '#(+ % 1) stays an R7RS constant vector of length 3.
    let (arena, quoted) = read_one("'#(+ % 1)").unwrap();
    let (q_items, _) = arena.split_list(quoted);
    let vec_id = q_items[1];
    assert_eq!(arena.as_vector(vec_id).unwrap().len(), 3);
    assert_eq!(arena.flags(vec_id) & ValueFlags::EVAL_ELEMENTS, 0);

    // Dict colon-glued key door.
    expect_read_door("{a:1}", "E-DICT-BAD-KEY", "space after");

    // Clojure / Racket / CL #-reader doors.
    expect_read_door("#{1 2}", "E-READER-SET-LITERAL", "dict");
    expect_read_door(r#"#"abc""#, "E-READER-REGEX-LITERAL", "string-contains");
    expect_read_door(r#"#rx"a b""#, "E-READER-REGEX-LITERAL", "string-contains");
    expect_read_door(r#"#px"a""#, "E-READER-REGEX-LITERAL", "string-contains");
    expect_read_door("^{:a 1} 42", "E-READER-METADATA-PREFIX", "provenance");
    expect_read_door("#hash((a . 1))", "E-READER-HASH-LITERAL", "dict");
    expect_read_door("#hasheq((a . 1))", "E-READER-HASH-LITERAL", "dict");
    expect_read_door("#lang racket", "E-READER-LANG-DIRECTIVE", "#lang");
    expect_read_door("#:", "E-READER-BARE-HASH-COLON", ":key");
    expect_read_door("(mapcar #'car '((1 2)))", "E-READER-SHARP-QUOTE", "lisp-1");
    expect_read_door("#c(1 2)", "E-COMPLEX-UNSUPPORTED", "complex");
    expect_read_door(r#"#p"a/b""#, "E-READER-PATHNAME-LITERAL", "string");
    expect_read_door("#foo", "E-READER-UNKNOWN-SHARP", "#");

    // Foreign comments, quotes, backticks, markdown fences, and foreign numeric literals.
    expect_read_door("// comment\n42", "E-COMMENT-STYLE-FOREIGN", ";");
    expect_read_door("/* comment */ 42", "E-COMMENT-STYLE-FOREIGN", ";");
    expect_read_door("# comment\n42", "E-COMMENT-STYLE-FOREIGN", ";");
    expect_read_door("(list 'hello' 1)", "E-SINGLE-QUOTED-STRING", "double quotes");
    expect_read_door("`hello`", "E-BACKTICK-TEMPLATE-STRING", "quasiquote");
    expect_read_door("`a ${b}`", "E-BACKTICK-TEMPLATE-STRING", "quasiquote");
    expect_read_door("```scheme\n(+ 1 2)\n```", "E-MARKDOWN-CODE-FENCE", "markdown");
    expect_read_door("(+ 1 0x10)", "E-NUMERIC-FOREIGN-LITERAL", "#x10");
    expect_read_door("(+ 1 0b10)", "E-NUMERIC-FOREIGN-LITERAL", "#b10");
    expect_read_door("(+ 1 1_000)", "E-NUMERIC-FOREIGN-LITERAL", "1000");
}
