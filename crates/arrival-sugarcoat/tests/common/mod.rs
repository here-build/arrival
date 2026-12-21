#![allow(dead_code)]

use arrival_sugarcoat::{
    SugarcoatOpts, node_eq, print_scheme, read_sugarcoat, read_sugarcoat_expr,
    scheme_to_sugarcoat, scheme_to_sugarcoat_with_opts,
};
use arrival_syntax::parse_sexprs;

pub fn scheme_to_sugarcoat_raw(scheme: &str) -> String {
    scheme_to_sugarcoat(scheme)
        .unwrap_or_else(|e| panic!("scheme_to_sugarcoat failed for {scheme:?}: {e}"))
}

pub fn render(scheme: &str) -> String {
    scheme_to_sugarcoat_raw(scheme).trim().to_string()
}

pub fn render_with(scheme: &str, opts: &SugarcoatOpts) -> String {
    scheme_to_sugarcoat_with_opts(scheme, opts)
        .unwrap_or_else(|e| panic!("scheme_to_sugarcoat_with_opts failed for {scheme:?}: {e}"))
        .trim()
        .to_string()
}

pub fn read1(sugar: &str) -> String {
    print_scheme(
        &read_sugarcoat_expr(sugar)
            .unwrap_or_else(|e| panic!("read_sugarcoat_expr failed for {sugar:?}: {e}")),
    )
}

pub fn read_all(sugar: &str) -> String {
    read_sugarcoat(sugar)
        .unwrap_or_else(|e| panic!("read_sugarcoat failed for {sugar:?}: {e}"))
        .iter()
        .map(print_scheme)
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn read_all_joined(sugar: &str) -> String {
    read_sugarcoat(sugar)
        .unwrap_or_else(|e| panic!("read_sugarcoat failed for {sugar:?}: {e}"))
        .iter()
        .map(print_scheme)
        .collect::<String>()
}

pub fn canon(scheme: &str) -> String {
    let forms = parse_sexprs(scheme)
        .unwrap_or_else(|e| panic!("parse_sexprs failed for {scheme:?}: {e}"));
    print_scheme(&forms[0])
}

pub fn roundtrip(scheme: &str) -> String {
    read1(&render(scheme))
}

pub fn roundtrip_with(scheme: &str, opts: &SugarcoatOpts) -> String {
    read1(&render_with(scheme, opts))
}

pub fn roundtrip_all(scheme: &str) -> String {
    read_all(&render(scheme))
}

pub fn ast_eq(a: &str, b: &str) -> bool {
    let fa = parse_sexprs(a).unwrap_or_else(|e| panic!("parse_sexprs failed for {a:?}: {e}"));
    let fb = parse_sexprs(b).unwrap_or_else(|e| panic!("parse_sexprs failed for {b:?}: {e}"));
    fa.len() == fb.len() && fa.iter().zip(&fb).all(|(x, y)| node_eq(x, y))
}

pub fn utf16_offset_of(haystack: &str, needle: &str) -> u32 {
    let byte_idx = haystack
        .find(needle)
        .unwrap_or_else(|| panic!("needle {needle:?} not in text {haystack:?}"));
    haystack[..byte_idx]
        .chars()
        .map(|c| c.len_utf16() as u32)
        .sum()
}

pub fn utf16_byte_index(s: &str, target: u32) -> usize {
    let mut pos = 0u32;
    for (idx, ch) in s.char_indices() {
        if pos == target {
            return idx;
        }
        pos += ch.len_utf16() as u32;
    }
    assert_eq!(pos, target, "utf16 offset {target} out of bounds for {s:?}");
    s.len()
}

pub fn utf16_slice(s: &str, start: u32, len: u32) -> &str {
    &s[utf16_byte_index(s, start)..utf16_byte_index(s, start + len)]
}
