//! Reader core & lexer tests ported from:
//! - `packages/arrival/src/reader/__tests__/lexer.test.ts`
//! - `packages/arrival/src/reader/__tests__/parser.test.ts`
//! - `packages/arrival/src/reader/__tests__/escaped-symbols.test.ts`
//! - `packages/arrival/src/reader/__tests__/number-literal.spec.ts`
//! - `packages/arrival/src/reader/__tests__/parse-ctx.law.test.ts`
//! - `packages/arrival/src/reader/__tests__/reader-fixes.test.ts`
//! - `packages/arrival/src/reader/__tests__/strict-literal-rejection.test.ts`
//! - `packages/arrival/src/reader/__tests__/infix-ban.law.test.ts`

mod common;

use arrival_core::{AExact, ValueArena, ValueFlags, ValueId};
use arrival_syntax::{LexOptions, LineIndex, TokenKind, lex_scheme};
use common::{lex_raws, read_all, read_ast, read_err, read_err_strict, read_one};
use std::collections::HashSet;

// ---------------------------------------------------------------------------
// lexer.test.ts
// ---------------------------------------------------------------------------

#[test]
fn lexer_atoms_and_numbers() {
    let cases: &[(&str, &str, &[&str])] = &[
        ("bare symbol", "foo", &["foo"]),
        ("integer", "42", &["42"]),
        ("decimal", "3.14", &["3.14"]),
        ("negative integer", "-7", &["-7"]),
        ("whitespace-separated atoms", "a b c", &["a", "b", "c"]),
        ("booleans", "#t #f", &["#t", "#f"]),
        ("boolean long spellings", "#true #false", &["#true", "#false"]),
        ("boolean long spelling in a list", "(#true)", &["(", "#true", ")"]),
        ("char literal", r"#\a", &[r"#\a"]),
        ("apostrophe char", r"#\'", &[r"#\'"]),
        ("double-quote char", r#"#\""#, &[r#"#\""#]),
    ];
    for (name, input, expected) in cases {
        let got = lex_raws(input);
        assert_eq!(got, *expected, "case: {name}");
    }
}

#[test]
fn lexer_char_payloads_that_are_delimiters() {
    let cases: &[(&str, &str, &[&str])] = &[
        (
            "apostrophe in a list",
            r"(char=? x #\')",
            &["(", "char=?", "x", r"#\'", ")"],
        ),
        (
            "double-quote in a list",
            r#"(char=? x #\")"#,
            &["(", "char=?", "x", r#"#\""#, ")"],
        ),
        ("comma char", r"#\,", &[r"#\,"]),
        ("open-paren char", r"#\(", &[r"#\("]),
    ];
    for (name, input, expected) in cases {
        assert_eq!(lex_raws(input), *expected, "case: {name}");
    }
}

#[test]
fn lexer_structure_tokens() {
    let cases: &[(&str, &str, &[&str])] = &[
        ("parens", "(+ 1 2)", &["(", "+", "1", "2", ")"]),
        (
            "nested lists",
            "(a (b c) d)",
            &["(", "a", "(", "b", "c", ")", "d", ")"],
        ),
        ("brackets", "[a b]", &["[", "a", "b", "]"]),
        ("dotted-pair dot", "(a . b)", &["(", "a", ".", "b", ")"]),
        ("vector opener", "#(1 2)", &["#(", "1", "2", ")"]),
        ("bytevector opener", "#u8(1 2)", &["#u8(", "1", "2", ")"]),
        (
            "attachment tag and payload",
            r#"#attachment "att-1 (image/png, 10B)""#,
            &["#attachment", r#""att-1 (image/png, 10B)""#],
        ),
    ];
    for (name, input, expected) in cases {
        assert_eq!(lex_raws(input), *expected, "case: {name}");
    }
}

#[test]
fn lexer_strings_and_quote_sugar() {
    let cases: &[(&str, &str, &[&str])] = &[
        ("string literal", r#""hello world""#, &[r#""hello world""#]),
        ("escaped quote in string", r#""a\"b""#, &[r#""a\"b""#]),
        ("quote prefix", "'x", &["'", "x"]),
        ("quasiquote prefix", "`x", &["`", "x"]),
        ("unquote prefix", ",x", &[",", "x"]),
        ("unquote-splicing prefix", ",@x", &[",@", "x"]),
    ];
    for (name, input, expected) in cases {
        assert_eq!(lex_raws(input), *expected, "case: {name}");
    }
}

#[test]
fn lexer_edge_cases_and_crlf_utf16_offsets() {
    assert!(lex_raws("").is_empty());
    assert!(lex_raws("   \n\t ").is_empty());

    let src = "(+ 1)\r\n(+ 2)";
    let res = lex_scheme(
        src,
        &LexOptions {
            flat_stream: true,
            attach_trivia: false,
            tolerant: true,
            ..LexOptions::default()
        },
    );
    let target = src.find("(+ 2)").unwrap() as u32;
    let second_open = res
        .tokens
        .iter()
        .find(|t| t.span[0] == target)
        .expect("token at (+ 2)");
    let idx = LineIndex::new(src);
    let lc = idx.offset_to_line_col(second_open.span[0].into());
    assert_eq!(lc.line, 1);
    assert_eq!(lc.col, 0);
}

#[test]
fn tokenize_flat_stream_includes_whitespace() {
    let res = lex_scheme(
        "(a b)",
        &LexOptions {
            flat_stream: true,
            ..LexOptions::default()
        },
    );
    let raws: Vec<&str> = res.tokens.iter().map(|t| t.raw.as_str()).collect();
    assert_eq!(raws, vec!["(", "a", " ", "b", ")"]);
}

// ---------------------------------------------------------------------------
// parser.test.ts
// ---------------------------------------------------------------------------

#[test]
fn parser_atoms_and_delimiter_chars() {
    assert_eq!(read_ast("foo").unwrap(), "foo");
    assert_eq!(read_ast("42").unwrap(), "42");
    assert_eq!(read_ast("-7").unwrap(), "-7");
    assert_eq!(read_ast("#t").unwrap(), "#t");
    assert_eq!(read_ast("#f").unwrap(), "#f");
    assert_eq!(read_ast("#true").unwrap(), "#t");
    assert_eq!(read_ast("#false").unwrap(), "#f");

    let (arena, ch_ap) = read_one(r"#\'").unwrap();
    assert_eq!(arena.as_char(ch_ap), Some('\''));
    let (arena, ch_dq) = read_one(r#"#\""#).unwrap();
    assert_eq!(arena.as_char(ch_dq), Some('"'));

    let (arena, form) = read_one(r"(char=? x #\')").unwrap();
    let (items, tail) = arena.split_list(form);
    assert_eq!(tail, arena.nil());
    assert_eq!(arena.as_char(items[2]), Some('\''));
}

#[test]
fn parser_lists_and_dotted_pairs() {
    assert_eq!(read_ast("(+ 1 2)").unwrap(), "(+ 1 2)");
    assert_eq!(read_ast("(a (b c) d)").unwrap(), "(a (b c) d)");
    assert_eq!(read_ast("()").unwrap(), "()");
    assert_eq!(read_ast("(a . b)").unwrap(), "(a . b)");

    assert!(read_one("(a . b . c)").is_err());
    assert!(read_one("#(a . b)").is_err());
    assert!(read_one("#u8(1 . 2)").is_err());
}

#[test]
fn parser_quote_shorthands() {
    assert_eq!(read_ast("'x").unwrap(), "(quote x)");
    assert_eq!(read_ast("`x").unwrap(), "(quasiquote x)");
    assert_eq!(read_ast(",x").unwrap(), "(unquote x)");
    assert_eq!(read_ast(",@x").unwrap(), "(unquote-splicing x)");
}

#[test]
fn parser_attachment_tagged_literal() {
    let (arena, forms) = read_all(r#"#attachment "att-1 (image/png, 34kB)""#).unwrap();
    assert_eq!(forms.len(), 1);
    let (items, tail) = arena.split_list(forms[0]);
    assert_eq!(tail, arena.nil());
    assert_eq!(arena.symbol_name(arena.as_symbol(items[0]).unwrap()), "attachment");
    assert_eq!(arena.as_string(items[1]), Some("att-1 (image/png, 34kB)"));

    // Inside a dict literal: even arity preserved.
    let (arena, forms) = read_all(r#"{:img #attachment "att-1 (image/png, 64B)"}"#).unwrap();
    assert_eq!(forms.len(), 1);
    let entries = arena.as_dict(forms[0]).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(arena.symbol_name(arena.as_keyword(entries[0].0).unwrap()), "img");
    let (v_items, _) = arena.split_list(entries[0].1);
    assert_eq!(arena.symbol_name(arena.as_symbol(v_items[0]).unwrap()), "attachment");

    // Subsequent keys not shifted when a vector follows.
    let (arena, forms) =
        read_all(r#"{:img #attachment "att-1 (image/png, 34kB)" :list [1 2 3]}"#).unwrap();
    assert_eq!(forms.len(), 1);
    let entries = arena.as_dict(forms[0]).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(arena.symbol_name(arena.as_keyword(entries[0].0).unwrap()), "img");
    assert_eq!(arena.symbol_name(arena.as_keyword(entries[1].0).unwrap()), "list");
    assert!(arena.as_vector(entries[1].1).is_some());
}

#[test]
fn parser_vectors_strings_comments_and_multiple_forms() {
    let (arena, vec_id) = read_one("#(1 2 3)").unwrap();
    let elems = arena.as_vector(vec_id).unwrap();
    assert_eq!(
        elems
            .iter()
            .map(|&id| arena.as_exact(id).unwrap().num())
            .collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert_eq!(arena.flags(vec_id) & ValueFlags::EVAL_ELEMENTS, 0);

    let (arena, s_id) = read_one(r#""hello""#).unwrap();
    assert_eq!(arena.as_string(s_id), Some("hello"));

    let (arena, all) = read_all("1 2 3").unwrap();
    let printed: Vec<String> = all.iter().map(|&id| arena.format_datum(id)).collect();
    assert_eq!(printed, vec!["1", "2", "3"]);

    let (arena, all) = read_all("; a comment\n42").unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(arena.format_datum(all[0]), "42");
}

#[test]
fn parser_bar_quoted_symbols_and_round_trips() {
    let (arena, id) = read_one("|foo bar|").unwrap();
    assert_eq!(arena.symbol_name(arena.as_symbol(id).unwrap()), "foo bar");
    let printed = arena.format_datum(id);
    assert_eq!(printed, "|foo bar|");
    let (arena2, reparsed) = read_one(&printed).unwrap();
    assert_eq!(arena2.symbol_name(arena2.as_symbol(reparsed).unwrap()), "foo bar");

    let (arena, list_id) = read_one("(list |Picnic Tables| |Public Restrooms|)").unwrap();
    let (items, _) = arena.split_list(list_id);
    let names: Vec<&str> = items
        .iter()
        .map(|&s| arena.symbol_name(arena.as_symbol(s).unwrap()))
        .collect();
    assert_eq!(names, vec!["list", "Picnic Tables", "Public Restrooms"]);

    let (arena, empty_id) = read_one("||").unwrap();
    assert_eq!(arena.symbol_name(arena.as_symbol(empty_id).unwrap()), "");
    let empty_printed = arena.format_datum(empty_id);
    assert_eq!(empty_printed, "||");
    let (arena2, empty_re) = read_one(&empty_printed).unwrap();
    assert_eq!(arena2.symbol_name(arena2.as_symbol(empty_re).unwrap()), "");

    let (arena, bar_id) = read_one(r"|with\|bar|").unwrap();
    assert_eq!(arena.symbol_name(arena.as_symbol(bar_id).unwrap()), "with|bar");
    let bar_printed = arena.format_datum(bar_id);
    let (arena2, bar_re) = read_one(&bar_printed).unwrap();
    assert_eq!(arena2.symbol_name(arena2.as_symbol(bar_re).unwrap()), "with|bar");

    let (arena, hex_id) = read_one(r"|x\x41;y|").unwrap();
    assert_eq!(arena.symbol_name(arena.as_symbol(hex_id).unwrap()), "xAy");

    let (arena, mn_id) = read_one(r"|a\tb\nc\rd|").unwrap();
    assert_eq!(arena.symbol_name(arena.as_symbol(mn_id).unwrap()), "a\tb\nc\rd");

    let (arena, ab_id) = read_one(r"|x\ay\bz|").unwrap();
    assert_eq!(
        arena.symbol_name(arena.as_symbol(ab_id).unwrap()),
        "x\u{0007}y\u{0008}z"
    );

    assert!(read_all(r"|bad\qescape|").is_err());

    let (arena, plain) = read_one("foo-bar").unwrap();
    assert_eq!(arena.format_datum(plain), "foo-bar");
}

// ---------------------------------------------------------------------------
// escaped-symbols.test.ts (reader/symbol-identity portion)
// ---------------------------------------------------------------------------

#[test]
fn escaped_symbols_special_chars_keywords_unicode_and_case() {
    let (arena, id) = read_one("|foo-bar!@#|").unwrap();
    assert_eq!(arena.symbol_name(arena.as_symbol(id).unwrap()), "foo-bar!@#");

    let (arena, kw1) = read_one(":24").unwrap();
    let (arena2, kw2) = read_one(":|24|").unwrap();
    let (arena3, sym24) = read_one("|24|").unwrap();
    assert_eq!(arena.symbol_name(arena.as_keyword(kw1).unwrap()), "24");
    assert_eq!(arena2.symbol_name(arena2.as_keyword(kw2).unwrap()), "24");
    assert_eq!(arena3.symbol_name(arena3.as_symbol(sym24).unwrap()), "24");
    assert!(arena3.as_keyword(sym24).is_none());

    let (arena, uni) = read_one("|hello-世界|").unwrap();
    assert_eq!(arena.symbol_name(arena.as_symbol(uni).unwrap()), "hello-世界");

    let (arena, pipe) = read_one(r"|foo\|bar|").unwrap();
    assert_eq!(arena.symbol_name(arena.as_symbol(pipe).unwrap()), "foo|bar");

    let (arena, forms) = read_all("|MyVariable| |myvariable|").unwrap();
    assert_ne!(arena.as_symbol(forms[0]), arena.as_symbol(forms[1]));
    assert!(!arena.eq(forms[0], forms[1]));
}

// ---------------------------------------------------------------------------
// number-literal.spec.ts
// ---------------------------------------------------------------------------

#[test]
fn number_literals_all_forms_and_overflow_door() {
    let (arena, id) = read_one("42").unwrap();
    assert_eq!(arena.as_exact(id).unwrap().to_string(), "42");

    let (arena, id) = read_one("3/4").unwrap();
    assert_eq!(arena.as_exact(id).unwrap().to_string(), "3/4");

    let (arena, id) = read_one("3.14").unwrap();
    assert!((arena.as_inexact(id).unwrap().value() - 3.14).abs() < 1e-12);

    let (arena, id) = read_one("+inf.0").unwrap();
    assert_eq!(arena.as_inexact(id).unwrap().to_string(), "+inf.0");
    let (arena, id) = read_one("-inf.0").unwrap();
    assert_eq!(arena.as_inexact(id).unwrap().to_string(), "-inf.0");
    let (arena, id) = read_one("+nan.0").unwrap();
    assert!(arena.as_inexact(id).unwrap().is_nan());

    let (arena, id) = read_one("#i42").unwrap();
    assert_eq!(arena.as_inexact(id).unwrap().to_string(), "42.0");
    let (arena, id) = read_one("#e3.0").unwrap();
    assert!(arena.as_exact(id).unwrap().is_integer());

    assert_eq!(read_ast("#xff").unwrap(), "255");
    assert_eq!(read_ast("#xBEEF").unwrap(), "48879");
    assert_eq!(read_ast("#b1010").unwrap(), "10");
    assert_eq!(read_ast("#o77").unwrap(), "63");

    assert_eq!(read_err("9007199254740993").code(), "E-NUMERIC-OVERFLOW");
}

// ---------------------------------------------------------------------------
// parse-ctx.law.test.ts (span attachment on leaves, containers, spine cells)
// ---------------------------------------------------------------------------

fn collect_pairs(arena: &ValueArena, id: ValueId, out: &mut Vec<ValueId>, seen: &mut HashSet<ValueId>) {
    if !seen.insert(id) {
        return;
    }
    if let Some((car, cdr)) = arena.as_pair(id) {
        out.push(id);
        collect_pairs(arena, car, out, seen);
        collect_pairs(arena, cdr, out, seen);
    }
}

#[test]
fn parse_ctx_spans_on_atoms_containers_elements_and_spine() {
    let src = r#"(foo "bar" 42 3.14 #\c)"#;
    let (arena, form) = read_one(src).unwrap();
    let (items, _) = arena.split_list(form);
    assert_eq!(arena.span(items[1]).unwrap()[0], src.find("\"bar\"").unwrap() as u32);
    assert_eq!(arena.span(items[2]).unwrap()[0], src.find("42").unwrap() as u32);
    assert_eq!(arena.span(items[3]).unwrap()[0], src.find("3.14").unwrap() as u32);
    assert_eq!(arena.span(items[4]).unwrap()[0], src.find(r"#\c").unwrap() as u32);

    let csrc = "[1 2] #(3 4) #u8(5 6) {:a 7}";
    let (arena, forms) = read_all(csrc).unwrap();
    assert_eq!(arena.span(forms[0]).unwrap()[0], csrc.find('[').unwrap() as u32);
    assert_eq!(arena.span(forms[1]).unwrap()[0], csrc.find("#(").unwrap() as u32);
    assert_eq!(arena.span(forms[2]).unwrap()[0], csrc.find("#u8(").unwrap() as u32);
    assert_eq!(arena.span(forms[3]).unwrap()[0], csrc.find('{').unwrap() as u32);

    // Elements inside container literals carry their own leaf spans.
    let vsrc = "[10 20]";
    let (arena, vec_id) = read_one(vsrc).unwrap();
    let elems = arena.as_vector(vec_id).unwrap();
    assert_eq!(arena.span(elems[0]).unwrap()[0], vsrc.find("10").unwrap() as u32);
    assert_eq!(arena.span(elems[1]).unwrap()[0], vsrc.find("20").unwrap() as u32);

    // List head and inner nested list carry open-paren spans.
    let lsrc = "(a (b c))";
    let (arena, form) = read_one(lsrc).unwrap();
    assert_eq!(arena.span(form).unwrap()[0], 0);
    let (items, _) = arena.split_list(form);
    assert_eq!(arena.span(items[1]).unwrap()[0], lsrc.find("(b").unwrap() as u32);

    // Quote shorthand outer pair carries prefix span.
    let (arena, qform) = read_one("'x").unwrap();
    assert_eq!(arena.span(qform).unwrap()[0], 0);

    // Every spine cell of `(a b c)` is created cleanly.
    let (arena, list3) = read_one("(a b c)").unwrap();
    let mut pairs = Vec::new();
    let mut seen = HashSet::new();
    collect_pairs(&arena, list3, &mut pairs, &mut seen);
    assert_eq!(pairs.len(), 3);
    assert_eq!(arena.span(pairs[0]), Some([0, 7]));

    // Interned symbols share SymbolId across parses.
    let (arena, forms) = read_all("foo foo").unwrap();
    assert_eq!(arena.as_symbol(forms[0]), arena.as_symbol(forms[1]));
    assert!(arena.eq(forms[0], forms[1]));

    // Quote shorthand head symbols share SymbolId.
    let (arena, forms) = read_all("'a 'b").unwrap();
    let (car1, _) = arena.as_pair(forms[0]).unwrap();
    let (car2, _) = arena.as_pair(forms[1]).unwrap();
    assert_eq!(arena.as_symbol(car1), arena.as_symbol(car2));
}

// ---------------------------------------------------------------------------
// reader-fixes.test.ts
// ---------------------------------------------------------------------------

#[test]
fn reader_fixes_fold_case_directive() {
    let (arena, s) = read_one(r#"#!fold-case "Hello""#).unwrap();
    assert_eq!(arena.as_string(s), Some("Hello"));

    let (arena, forms) = read_all("#!fold-case FooBar |Foo|").unwrap();
    assert_eq!(arena.symbol_name(arena.as_symbol(forms[0]).unwrap()), "foobar");
    assert_eq!(arena.symbol_name(arena.as_symbol(forms[1]).unwrap()), "Foo");

    let (arena, forms) = read_all(r"#!fold-case #\SPACE #\A").unwrap();
    assert_eq!(arena.as_char(forms[0]), Some(' '));
    assert_eq!(arena.as_char(forms[1]), Some('A'));

    let (arena, forms) = read_all("#!fold-case ABC #!no-fold-case ABC").unwrap();
    assert_eq!(arena.symbol_name(arena.as_symbol(forms[0]).unwrap()), "abc");
    assert_eq!(arena.symbol_name(arena.as_symbol(forms[1]).unwrap()), "ABC");
}

#[test]
fn reader_fixes_datum_labels_in_containers() {
    for src in [
        "'#(#0=(a) #0#)",
        "'[#0=(a) #0#]",
        "'(#0=(a) #(#0#))",
        "'{:k #0=(a) :j #0#}",
        "'(#0=(a) #((#0#)))",
    ] {
        let (_, forms) = read_all(src).unwrap_or_else(|e| panic!("failed on {src}: {e}"));
        assert_eq!(forms.len(), 1);
    }

    let (arena, vec_id) = read_one("#0=#(a #0#)").unwrap();
    let elems = arena.as_vector(vec_id).unwrap();
    assert!(arena.eq(elems[1], vec_id));
}

#[test]
fn reader_fixes_unterminated_and_stray_delims() {
    for src in ["(a b", "(a (b c)", "#(1 2", "#u8(1 2"] {
        let err = read_err(src);
        assert!(err.span().is_some(), "expected span for unterminated: {src}");
    }
    assert!(read_all("a)").is_err());
}

#[test]
fn reader_fixes_bytevector_validation() {
    let (arena, bv) = read_one("#u8(0 1 255)").unwrap();
    assert_eq!(arena.as_bytevector(bv), Some(&[0u8, 1u8, 255u8][..]));

    for src in [
        "#u8(1 2 256)",
        "#u8(a)",
        "#u8(1 -1)",
        "#u8(1.0)",
        "#u8(1/2)",
        r#"#u8("x")"#,
    ] {
        assert!(read_all(src).is_err(), "expected bytevector error for: {src}");
    }
}

#[test]
fn reader_fixes_bar_symbol_composition_and_delimiter_boundaries() {
    let cases: &[(&str, &str)] = &[
        ("a|x|", "ax"),
        ("|a b|c", "a bc"),
        (":|24|", "24"),
    ];
    for (src, expected) in cases {
        let (arena, id) = read_one(src).unwrap();
        let name = arena
            .as_symbol(id)
            .or_else(|| arena.as_keyword(id))
            .map(|s| arena.symbol_name(s));
        assert_eq!(name, Some(*expected), "src: {src}");
    }

    let (arena, forms) = read_all("|x|;").unwrap();
    assert_eq!(forms.len(), 1);
    assert_eq!(arena.symbol_name(arena.as_symbol(forms[0]).unwrap()), "x");

    let (arena, forms) = read_all("|x|`y").unwrap();
    assert_eq!(forms.len(), 2);
    assert_eq!(arena.symbol_name(arena.as_symbol(forms[0]).unwrap()), "x");
    assert_eq!(arena.format_datum(forms[1]), "(quote y)".replace("quote", "quasiquote"));

    assert!(read_all("||`").is_err());
    assert!(read_all("|x|`").is_err());
    assert!(read_all(r#"|x|""#).is_err());

    let prefixes = ["`", "'", ",", ",@"];
    let heads = ["", "a ", "|x| ", "|| ", r#""x" "#, "(a)", "()", "|x|", "||"];
    for h in heads {
        for p in prefixes {
            let src = format!("{h}{p}");
            assert!(read_all(&src).is_err(), "expected dangling prefix error for: {src:?}");
        }
    }

    for src in ["#;;\n", "#; ;\n", "a #;;\n", "#;#|c|#"] {
        assert!(read_all(src).is_err(), "expected dangling datum comment error for: {src:?}");
    }

    assert!(read_all("#;;x\n1").unwrap().1.is_empty());
    assert_eq!(read_all("1 #;;x\n2").unwrap().1.len(), 1);

    for src in ["#1(1#", "#1 foo 2#"] {
        assert!(read_all(src).is_err(), "expected invalid token for: {src:?}");
    }
    assert!(read_all(r"##\a").is_err());
    assert!(read_all(r"##\|").is_err());
    assert!(read_all("[:`]").is_err());
}

// ---------------------------------------------------------------------------
// strict-literal-rejection.test.ts
// ---------------------------------------------------------------------------

#[test]
fn strict_rejects_void_and_null_literals_while_loose_accepts() {
    for lit in ["#void", "#null"] {
        let err = read_err_strict(lit);
        let msg = err.message().to_ascii_lowercase();
        assert!(
            msg.contains("r7rs") || msg.contains("strict") || msg.contains("extension"),
            "unexpected strict error message for {lit}: {msg}"
        );
    }

    let (arena, v) = read_one("#void").unwrap();
    assert_eq!(v, arena.void());
    let (arena, n) = read_one("#null").unwrap();
    assert_eq!(n, arena.nil());
}

// ---------------------------------------------------------------------------
// infix-ban.law.test.ts (R6 infix-ban + dict-literal grammar survivors)
// ---------------------------------------------------------------------------

#[test]
fn r6_infix_ban_table_and_dict_survivors() {
    let bans: &[(&str, &str)] = &[
        ("binary arithmetic", "{a * b}"),
        ("binary addition", "{a + b}"),
        ("same-operator n-ary run", "{a + b + c}"),
        ("longer same-operator run", "{a + b + c + d}"),
        ("nested infix-shaped operand", "{a * {b + c}}"),
        ("mixed-operator run", "{4 + 5 * 6}"),
        ("named arithmetic operator", "{10 modulo 3 + 1}"),
        ("comparison operator", "{a < b}"),
        ("boolean operator run", "{a && b && c}"),
        ("arbitrary symbol in operator position", "{a b c}"),
    ];
    assert_eq!(bans.len(), 10);
    for (name, src) in bans {
        let err = read_err(src);
        assert_eq!(
            err.code(),
            "E-DICT-INFIX-BANNED",
            "case {name} ({src}) got: {err}"
        );
        let msg = err.message().to_ascii_lowercase();
        assert!(msg.contains("dict literal"), "{name}: {msg}");
        assert!(msg.contains("curly-infix"), "{name}: {msg}");
        assert!(msg.contains("arrival-sugarcoat"), "{name}: {msg}");
    }

    let op_err = read_err("{a * b}");
    assert!(op_err.message().contains("'*'"));
    assert!(op_err.message().contains("(* …)"));

    assert_eq!(read_err("'{a * b}").code(), "E-DICT-INFIX-BANNED");
    assert_eq!(read_err("(a {b + c} d)").code(), "E-DICT-INFIX-BANNED");

    // Dict survivors.
    let (arena, dict_id) = read_one("{:a 1 :b 2}").unwrap();
    assert_ne!(arena.flags(dict_id) & ValueFlags::DICT_LITERAL, 0);
    assert_eq!(arena.as_dict(dict_id).unwrap().len(), 2);

    assert!(read_all("{a 1}").is_err());
    assert!(read_all("{:a foo :b}").is_err());
    assert!(read_all("{:a 1 :a 2}").is_err());
    assert!(read_all(r#"{"a" "b" "c"}"#).is_err());

    let (arena, flip_id) = read_one("{flight_number: 42}").unwrap();
    let entries = arena.as_dict(flip_id).unwrap();
    assert_eq!(
        arena.symbol_name(arena.as_keyword(entries[0].0).unwrap()),
        "flight_number"
    );
    assert_eq!(arena.as_exact(entries[0].1), Some(AExact::from_int(42).unwrap()));

    let (arena, vec_id) = read_one("[1 2]").unwrap();
    assert_eq!(arena.flags(vec_id) & ValueFlags::DICT_LITERAL, 0);
    assert_ne!(arena.flags(vec_id) & ValueFlags::EVAL_ELEMENTS, 0);
}

#[test]
fn lexer_token_kinds_sanity() {
    let res = lex_scheme("(:a 1)", &LexOptions::default());
    let kinds: Vec<TokenKind> = res
        .tokens
        .into_iter()
        .filter(|t| t.kind != TokenKind::Whitespace)
        .map(|t| t.kind)
        .collect();
    assert_eq!(
        kinds,
        vec![
            TokenKind::LParen,
            TokenKind::Keyword,
            TokenKind::Symbol,
            TokenKind::RParen,
        ]
    );
}
