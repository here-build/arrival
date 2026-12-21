//! R7RS data capabilities: strings, characters, vectors, bytevectors, booleans,
//! equality/dicts/member-access, exceptions, and prohibited binding/mutation doors.

use crate::helpers::{
    as_exact_index, as_u8, cmp_char_chain, cmp_str_chain, dict_assoc_entries, dict_key_matches,
    dict_key_name, optional_slice_bounds, prohibited_door, require_bytevector, require_char,
    require_dict, require_len_i64, require_proper_list, require_string, require_vector,
    unicode_fold_char, unicode_fold_string,
};
use arrival_core::{ArrivalError, ValueFlags, ValueId, ValuePayload};
use arrival_eval::{NativeOutcome, RustCapability};
use arrival_semantic_model::{RefPolicy, SymbolContractManifest};
use std::cmp::Ordering;
use std::sync::Arc;

/// Return the Unicode numeric decimal digit value (0..=9) per R7RS §6.6 `digit-value`.
fn unicode_decimal_digit_value(c: char) -> Option<u8> {
    let cp = u32::from(c);
    const ZEROS: &[u32] = &[
        0x0030, // ASCII
        0x0660, // Arabic-Indic
        0x06F0, // Extended Arabic-Indic
        0x07C0, // NKo
        0x0966, // Devanagari
        0x09E6, // Bengali
        0x0A66, // Gurmukhi
        0x0AE6, // Gujarati
        0x0B66, // Oriya
        0x0BE6, // Tamil
        0x0C66, // Telugu
        0x0CE6, // Kannada
        0x0D66, // Malayalam
        0x0DE6, // Sinhala Lith
        0x0E50, // Thai
        0x0ED0, // Lao
        0x0F20, // Tibetan
        0x1040, // Myanmar
        0x1090, // Myanmar Shan
        0x17E0, // Khmer
        0x1810, // Mongolian
        0x1946, // Limbu
        0x19D0, // New Tai Lue
        0x1A80, // Tai Tham Hora
        0x1A90, // Tai Tham Tham
        0x1B50, // Balinese
        0x1BB0, // Sundanese
        0x1C40, // Lepcha
        0x1C50, // Ol Chiki
        0xA620, // Vai
        0xA8D0, // Saurashtra
        0xA900, // Kayah Li
        0xA9D0, // Javanese
        0xA9F0, // Myanmar Tai Laing
        0xAA50, // Cham
        0xABF0, // Meetei Mayek
        0xFF10, // Fullwidth
    ];
    for &zero in ZEROS {
        if cp >= zero && cp <= zero + 9 {
            return Some((cp - zero) as u8);
        }
    }
    None
}

/// `scheme/r7rs/strings` — R7RS §6.7 strings, symbols, and SRFI-13-style string utilities.
pub fn strings_capability() -> RustCapability {
    let mut b = RustCapability::define("scheme/r7rs/strings");

    b = b.native(
        "string?",
        1,
        Some(1),
        SymbolContractManifest::pure_fn("string?", true)
            .with_narrows(true)
            .with_ref_policy(RefPolicy::Eta),
        Arc::new(|ctx, args| {
            let ok = matches!(ctx.arena.slot(args[0]).payload, ValuePayload::String(_));
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    b = b.native_pure(
        "make-string",
        1,
        Some(2),
        Arc::new(|ctx, args| {
            let k = as_exact_index(ctx.arena, args[0], "make-string")?;
            let ch = if args.len() == 2 {
                require_char(ctx.arena, args[1], "make-string")?
            } else {
                ' '
            };
            let s: String = std::iter::repeat_n(ch, k).collect();
            let res = ctx.arena.alloc_string(s);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "string",
        0,
        None,
        Arc::new(|ctx, args| {
            let mut s = String::with_capacity(args.len());
            for &arg in args {
                s.push(require_char(ctx.arena, arg, "string")?);
            }
            let res = ctx.arena.alloc_string(s);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "string-length",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let s = require_string(ctx.arena, args[0], "string-length")?;
            let len = require_len_i64(s.chars().count(), "string-length")?;
            let res = ctx.alloc_exact_i64(len)?;
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "string-ref",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let s = require_string(ctx.arena, args[0], "string-ref")?;
            let k = as_exact_index(ctx.arena, args[1], "string-ref")?;
            let Some(ch) = s.chars().nth(k) else {
                return Err(ArrivalError::type_error(
                    format!("index < {}", s.chars().count()),
                    k.to_string(),
                    format!("string-ref: index {k} out of bounds"),
                ));
            };
            let res = ctx.arena.alloc_char(ch);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "string=?",
        2,
        None,
        Arc::new(|ctx, args| cmp_str_chain(ctx, args, "string=?", false, |o| o == Ordering::Equal)),
    );
    b = b.native_pure(
        "string<?",
        2,
        None,
        Arc::new(|ctx, args| cmp_str_chain(ctx, args, "string<?", false, |o| o == Ordering::Less)),
    );
    b = b.native_pure(
        "string>?",
        2,
        None,
        Arc::new(|ctx, args| cmp_str_chain(ctx, args, "string>?", false, |o| o == Ordering::Greater)),
    );
    b = b.native_pure(
        "string<=?",
        2,
        None,
        Arc::new(|ctx, args| cmp_str_chain(ctx, args, "string<=?", false, |o| o != Ordering::Greater)),
    );
    b = b.native_pure(
        "string>=?",
        2,
        None,
        Arc::new(|ctx, args| cmp_str_chain(ctx, args, "string>=?", false, |o| o != Ordering::Less)),
    );
    b = b.native_pure(
        "string-ci=?",
        2,
        None,
        Arc::new(|ctx, args| cmp_str_chain(ctx, args, "string-ci=?", true, |o| o == Ordering::Equal)),
    );
    b = b.native_pure(
        "string-ci<?",
        2,
        None,
        Arc::new(|ctx, args| cmp_str_chain(ctx, args, "string-ci<?", true, |o| o == Ordering::Less)),
    );
    b = b.native_pure(
        "string-ci>?",
        2,
        None,
        Arc::new(|ctx, args| cmp_str_chain(ctx, args, "string-ci>?", true, |o| o == Ordering::Greater)),
    );
    b = b.native_pure(
        "string-ci<=?",
        2,
        None,
        Arc::new(|ctx, args| cmp_str_chain(ctx, args, "string-ci<=?", true, |o| o != Ordering::Greater)),
    );
    b = b.native_pure(
        "string-ci>=?",
        2,
        None,
        Arc::new(|ctx, args| cmp_str_chain(ctx, args, "string-ci>=?", true, |o| o != Ordering::Less)),
    );

    b = b.native_pure(
        "substring",
        3,
        Some(3),
        Arc::new(|ctx, args| {
            let s = require_string(ctx.arena, args[0], "substring")?;
            let char_len = s.chars().count();
            let (start, end) = optional_slice_bounds(ctx.arena, args, char_len, 1, "substring")?;
            let slice: String = s.chars().skip(start).take(end - start).collect();
            let res = ctx.arena.alloc_string(slice);
            ctx.propagate_unary_ext("substring", args[0], res);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "string-append",
        0,
        None,
        Arc::new(|ctx, args| {
            let mut out = String::new();
            for &arg in args {
                out.push_str(require_string(ctx.arena, arg, "string-append")?);
            }
            let res = ctx.arena.alloc_string(out);
            if args.len() == 2 {
                ctx.propagate_binary_ext("string-append", args[0], args[1], res);
            }
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "string->list",
        1,
        Some(3),
        Arc::new(|ctx, args| {
            let s = require_string(ctx.arena, args[0], "string->list")?.to_owned();
            let chars: Vec<char> = s.chars().collect();
            let (start, end) =
                optional_slice_bounds(ctx.arena, args, chars.len(), 1, "string->list")?;
            let ids: Vec<ValueId> = chars[start..end]
                .iter()
                .map(|&c| ctx.arena.alloc_char(c))
                .collect();
            let list = ctx.arena.alloc_list(&ids);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, list)))
        }),
    );

    b = b.native_pure(
        "list->string",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let items = require_proper_list(ctx.arena, args[0], "list->string")?;
            let mut s = String::with_capacity(items.len());
            for item in items {
                s.push(require_char(ctx.arena, item, "list->string")?);
            }
            let res = ctx.arena.alloc_string(s);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "string-copy",
        1,
        Some(3),
        Arc::new(|ctx, args| {
            let s = require_string(ctx.arena, args[0], "string-copy")?;
            let char_len = s.chars().count();
            let (start, end) = optional_slice_bounds(ctx.arena, args, char_len, 1, "string-copy")?;
            let copy: String = s.chars().skip(start).take(end - start).collect();
            let res = ctx.arena.alloc_string(copy);
            ctx.propagate_unary_ext("string-copy", args[0], res);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "string-upcase",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let out = require_string(ctx.arena, args[0], "string-upcase")?.to_uppercase();
            let res = ctx.arena.alloc_string(out);
            ctx.propagate_unary_ext("string-upcase", args[0], res);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "string-downcase",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let out = require_string(ctx.arena, args[0], "string-downcase")?.to_lowercase();
            let res = ctx.arena.alloc_string(out);
            ctx.propagate_unary_ext("string-downcase", args[0], res);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "string-foldcase",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let out = unicode_fold_string(require_string(ctx.arena, args[0], "string-foldcase")?);
            let res = ctx.arena.alloc_string(out);
            ctx.propagate_unary_ext("string-foldcase", args[0], res);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "string->symbol",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let s = require_string(ctx.arena, args[0], "string->symbol")?.to_owned();
            let res = ctx.arena.alloc_symbol(&s);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "symbol->string",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let Some(sym) = ctx.arena.as_symbol(args[0]) else {
                return Err(ArrivalError::type_error(
                    "symbol",
                    ctx.arena.kind(args[0]).as_str(),
                    "symbol->string: expected symbol",
                ));
            };
            let name = ctx.arena.symbol_name(sym).to_owned();
            let res = ctx.arena.alloc_string(name);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native(
        "symbol?",
        1,
        Some(1),
        SymbolContractManifest::pure_fn("symbol?", true)
            .with_narrows(true)
            .with_ref_policy(RefPolicy::Eta),
        Arc::new(|ctx, args| {
            let ok = matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Symbol(_));
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    b = b.native_pure(
        "symbol=?",
        2,
        None,
        Arc::new(|ctx, args| {
            let Some(first) = ctx.arena.as_symbol(args[0]) else {
                return Err(ArrivalError::type_error(
                    "symbol",
                    ctx.arena.kind(args[0]).as_str(),
                    "symbol=?: expected symbol",
                ));
            };
            let mut ok = true;
            for &arg in &args[1..] {
                let Some(sym) = ctx.arena.as_symbol(arg) else {
                    return Err(ArrivalError::type_error(
                        "symbol",
                        ctx.arena.kind(arg).as_str(),
                        "symbol=?: expected symbol",
                    ));
                };
                if sym != first {
                    ok = false;
                    break;
                }
            }
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    b = b.native_pure(
        "string-split",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let s = require_string(ctx.arena, args[0], "string-split")?.to_owned();
            let sep = require_string(ctx.arena, args[1], "string-split")?.to_owned();
            let parts: Vec<String> = if sep.is_empty() {
                s.chars().map(|c| c.to_string()).collect()
            } else {
                s.split(&sep).map(ToOwned::to_owned).collect()
            };
            let ids: Vec<ValueId> = parts
                .into_iter()
                .map(|p| ctx.arena.alloc_string(p))
                .collect();
            let res = ctx.arena.alloc_list(&ids);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "string-join",
        1,
        Some(2),
        Arc::new(|ctx, args| {
            let items = require_proper_list(ctx.arena, args[0], "string-join")?;
            let delim = if args.len() == 2 {
                require_string(ctx.arena, args[1], "string-join")?.to_owned()
            } else {
                " ".to_owned()
            };
            let mut parts = Vec::with_capacity(items.len());
            for item in items {
                parts.push(require_string(ctx.arena, item, "string-join")?.to_owned());
            }
            let joined = parts.join(&delim);
            let res = ctx.arena.alloc_string(joined);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "string-trim",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let out = require_string(ctx.arena, args[0], "string-trim")?
                .trim()
                .to_owned();
            let res = ctx.arena.alloc_string(out);
            ctx.propagate_unary_ext("string-trim", args[0], res);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "string-contains",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let haystack = require_string(ctx.arena, args[0], "string-contains")?;
            let needle = require_string(ctx.arena, args[1], "string-contains")?;
            let res = match haystack.find(needle) {
                Some(byte_idx) => {
                    let char_idx = haystack[..byte_idx].chars().count();
                    ctx.alloc_exact_i64(require_len_i64(char_idx, "string-contains")?)?
                }
                None => ctx.arena.bool_val(false),
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "string-prefix?",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let prefix = require_string(ctx.arena, args[0], "string-prefix?")?;
            let s = require_string(ctx.arena, args[1], "string-prefix?")?;
            let ok = s.starts_with(prefix);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    b = b.native_pure(
        "string-suffix?",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let suffix = require_string(ctx.arena, args[0], "string-suffix?")?;
            let s = require_string(ctx.arena, args[1], "string-suffix?")?;
            let ok = s.ends_with(suffix);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    b = b.native_pure(
        "string-replace",
        3,
        Some(3),
        Arc::new(|ctx, args| {
            let s = require_string(ctx.arena, args[0], "string-replace")?;
            let old = require_string(ctx.arena, args[1], "string-replace")?;
            let new = require_string(ctx.arena, args[2], "string-replace")?;
            let out = s.replace(old, new);
            let res = ctx.arena.alloc_string(out);
            ctx.propagate_unary_ext("string-replace", args[0], res);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b.build()
}

/// `scheme/r7rs/characters` — R7RS §6.6 characters.
pub fn characters_capability() -> RustCapability {
    let mut b = RustCapability::define("scheme/r7rs/characters");

    b = b.native(
        "char?",
        1,
        Some(1),
        SymbolContractManifest::pure_fn("char?", true)
            .with_narrows(true)
            .with_ref_policy(RefPolicy::Eta),
        Arc::new(|ctx, args| {
            let ok = matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Char(_));
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    b = b.native_pure(
        "char=?",
        2,
        None,
        Arc::new(|ctx, args| cmp_char_chain(ctx, args, "char=?", false, |o| o == Ordering::Equal)),
    );
    b = b.native_pure(
        "char<?",
        2,
        None,
        Arc::new(|ctx, args| cmp_char_chain(ctx, args, "char<?", false, |o| o == Ordering::Less)),
    );
    b = b.native_pure(
        "char>?",
        2,
        None,
        Arc::new(|ctx, args| cmp_char_chain(ctx, args, "char>?", false, |o| o == Ordering::Greater)),
    );
    b = b.native_pure(
        "char<=?",
        2,
        None,
        Arc::new(|ctx, args| cmp_char_chain(ctx, args, "char<=?", false, |o| o != Ordering::Greater)),
    );
    b = b.native_pure(
        "char>=?",
        2,
        None,
        Arc::new(|ctx, args| cmp_char_chain(ctx, args, "char>=?", false, |o| o != Ordering::Less)),
    );
    b = b.native_pure(
        "char-ci=?",
        2,
        None,
        Arc::new(|ctx, args| cmp_char_chain(ctx, args, "char-ci=?", true, |o| o == Ordering::Equal)),
    );
    b = b.native_pure(
        "char-ci<?",
        2,
        None,
        Arc::new(|ctx, args| cmp_char_chain(ctx, args, "char-ci<?", true, |o| o == Ordering::Less)),
    );
    b = b.native_pure(
        "char-ci>?",
        2,
        None,
        Arc::new(|ctx, args| cmp_char_chain(ctx, args, "char-ci>?", true, |o| o == Ordering::Greater)),
    );
    b = b.native_pure(
        "char-ci<=?",
        2,
        None,
        Arc::new(|ctx, args| cmp_char_chain(ctx, args, "char-ci<=?", true, |o| o != Ordering::Greater)),
    );
    b = b.native_pure(
        "char-ci>=?",
        2,
        None,
        Arc::new(|ctx, args| cmp_char_chain(ctx, args, "char-ci>=?", true, |o| o != Ordering::Less)),
    );

    b = b.native_pure(
        "char-alphabetic?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = require_char(ctx.arena, args[0], "char-alphabetic?")?.is_alphabetic();
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "char-numeric?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = require_char(ctx.arena, args[0], "char-numeric?")?.is_numeric();
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "char-whitespace?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = require_char(ctx.arena, args[0], "char-whitespace?")?.is_whitespace();
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "char-upper-case?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = require_char(ctx.arena, args[0], "char-upper-case?")?.is_uppercase();
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "char-lower-case?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = require_char(ctx.arena, args[0], "char-lower-case?")?.is_lowercase();
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "char->integer",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let c = require_char(ctx.arena, args[0], "char->integer")?;
            let res = ctx.alloc_exact_i64(i64::from(u32::from(c)))?;
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );
    b = b.native_pure(
        "integer->char",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let n = as_exact_index(ctx.arena, args[0], "integer->char")?;
            let code = u32::try_from(n).map_err(|_| {
                ArrivalError::type_error("Unicode scalar value", n.to_string(), "integer->char: out of range")
            })?;
            let ch = char::from_u32(code).ok_or_else(|| {
                ArrivalError::type_error(
                    "Unicode scalar value",
                    code.to_string(),
                    format!("integer->char: invalid Unicode scalar value {code}"),
                )
            })?;
            let res = ctx.arena.alloc_char(ch);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );
    b = b.native_pure(
        "char-upcase",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let c = require_char(ctx.arena, args[0], "char-upcase")?;
            let up = c.to_uppercase().next().unwrap_or(c);
            let res = ctx.arena.alloc_char(up);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );
    b = b.native_pure(
        "char-downcase",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let c = require_char(ctx.arena, args[0], "char-downcase")?;
            let low = c.to_lowercase().next().unwrap_or(c);
            let res = ctx.arena.alloc_char(low);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );
    b = b.native_pure(
        "char-foldcase",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let c = require_char(ctx.arena, args[0], "char-foldcase")?;
            let res = ctx.arena.alloc_char(unicode_fold_char(c));
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );
    b = b.native_pure(
        "digit-value",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let c = require_char(ctx.arena, args[0], "digit-value")?;
            let val = unicode_decimal_digit_value(c);
            let res = match val {
                Some(d) => ctx.alloc_exact_i64(i64::from(d))?,
                None => ctx.arena.bool_val(false),
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b.build()
}

/// `scheme/r7rs/vectors` — R7RS §6.8 immutable vectors.
pub fn vectors_capability() -> RustCapability {
    let mut b = RustCapability::define("scheme/r7rs/vectors");

    b = b.native(
        "vector?",
        1,
        Some(1),
        SymbolContractManifest::pure_fn("vector?", true)
            .with_narrows(true)
            .with_ref_policy(RefPolicy::Eta),
        Arc::new(|ctx, args| {
            let ok = matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Vector { .. });
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    b = b.native_pure(
        "make-vector",
        1,
        Some(2),
        Arc::new(|ctx, args| {
            let k = as_exact_index(ctx.arena, args[0], "make-vector")?;
            let fill = if args.len() == 2 {
                args[1]
            } else {
                ctx.arena.void()
            };
            let elems = vec![fill; k];
            let res = ctx.arena.alloc_vector(&elems, ValueFlags::NONE);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "vector",
        0,
        None,
        Arc::new(|ctx, args| {
            let res = ctx.arena.alloc_vector(args, ValueFlags::NONE);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "vector-length",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let elems = ctx.arena.as_vector(args[0]).ok_or_else(|| {
                ArrivalError::type_error(
                    "vector",
                    ctx.arena.kind(args[0]).as_str(),
                    "vector-length: expected vector",
                )
            })?;
            let len = require_len_i64(elems.len(), "vector-length")?;
            let res = ctx.alloc_exact_i64(len)?;
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "vector-ref",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let idx = as_exact_index(ctx.arena, args[1], "vector-ref")?;
            let elems = ctx.arena.as_vector(args[0]).ok_or_else(|| {
                ArrivalError::type_error(
                    "vector",
                    ctx.arena.kind(args[0]).as_str(),
                    "vector-ref: expected vector",
                )
            })?;
            let Some(&elem) = elems.get(idx) else {
                return Err(ArrivalError::type_error(
                    format!("index < {}", elems.len()),
                    idx.to_string(),
                    format!("vector-ref: index {idx} out of bounds"),
                ));
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(&[args[0], elem], elem)))
        }),
    );

    b = b.native_pure(
        "vector->list",
        1,
        Some(3),
        Arc::new(|ctx, args| {
            let elems = require_vector(ctx.arena, args[0], "vector->list")?;
            let (start, end) =
                optional_slice_bounds(ctx.arena, args, elems.len(), 1, "vector->list")?;
            let res = ctx.arena.alloc_list(&elems[start..end]);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "list->vector",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let items = require_proper_list(ctx.arena, args[0], "list->vector")?;
            let res = ctx.arena.alloc_vector(&items, ValueFlags::NONE);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "vector->string",
        1,
        Some(3),
        Arc::new(|ctx, args| {
            let elems = require_vector(ctx.arena, args[0], "vector->string")?;
            let (start, end) =
                optional_slice_bounds(ctx.arena, args, elems.len(), 1, "vector->string")?;
            let mut s = String::with_capacity(end - start);
            for &id in &elems[start..end] {
                s.push(require_char(ctx.arena, id, "vector->string")?);
            }
            let res = ctx.arena.alloc_string(s);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "string->vector",
        1,
        Some(3),
        Arc::new(|ctx, args| {
            let s = require_string(ctx.arena, args[0], "string->vector")?.to_owned();
            let chars: Vec<char> = s.chars().collect();
            let (start, end) =
                optional_slice_bounds(ctx.arena, args, chars.len(), 1, "string->vector")?;
            let ids: Vec<ValueId> = chars[start..end]
                .iter()
                .map(|&c| ctx.arena.alloc_char(c))
                .collect();
            let res = ctx.arena.alloc_vector(&ids, ValueFlags::NONE);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "vector-copy",
        1,
        Some(3),
        Arc::new(|ctx, args| {
            let elems = require_vector(ctx.arena, args[0], "vector-copy")?;
            let (start, end) =
                optional_slice_bounds(ctx.arena, args, elems.len(), 1, "vector-copy")?;
            let res = ctx.arena.alloc_vector(&elems[start..end], ValueFlags::NONE);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "vector-append",
        0,
        None,
        Arc::new(|ctx, args| {
            let mut out = Vec::new();
            for &arg in args {
                out.extend(require_vector(ctx.arena, arg, "vector-append")?);
            }
            let res = ctx.arena.alloc_vector(&out, ValueFlags::NONE);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b.build()
}

/// `scheme/r7rs/bytevectors` — R7RS §6.9 immutable bytevectors.
pub fn bytevectors_capability() -> RustCapability {
    let mut b = RustCapability::define("scheme/r7rs/bytevectors");

    b = b.native(
        "bytevector?",
        1,
        Some(1),
        SymbolContractManifest::pure_fn("bytevector?", true)
            .with_narrows(true)
            .with_ref_policy(RefPolicy::Eta),
        Arc::new(|ctx, args| {
            let ok = matches!(
                ctx.arena.slot(args[0]).payload,
                ValuePayload::Bytevector { .. }
            );
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    b = b.native_pure(
        "make-bytevector",
        1,
        Some(2),
        Arc::new(|ctx, args| {
            let k = as_exact_index(ctx.arena, args[0], "make-bytevector")?;
            let fill = if args.len() == 2 {
                as_u8(ctx.arena, args[1], "make-bytevector")?
            } else {
                0
            };
            let bytes = vec![fill; k];
            let res = ctx.arena.alloc_bytevector(&bytes);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "bytevector",
        0,
        None,
        Arc::new(|ctx, args| {
            let mut bytes = Vec::with_capacity(args.len());
            for &arg in args {
                bytes.push(as_u8(ctx.arena, arg, "bytevector")?);
            }
            let res = ctx.arena.alloc_bytevector(&bytes);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "bytevector-length",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let bv = ctx.arena.as_bytevector(args[0]).ok_or_else(|| {
                ArrivalError::type_error(
                    "bytevector",
                    ctx.arena.kind(args[0]).as_str(),
                    "bytevector-length: expected bytevector",
                )
            })?;
            let len = require_len_i64(bv.len(), "bytevector-length")?;
            let res = ctx.alloc_exact_i64(len)?;
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "bytevector-u8-ref",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let idx = as_exact_index(ctx.arena, args[1], "bytevector-u8-ref")?;
            let bv = ctx.arena.as_bytevector(args[0]).ok_or_else(|| {
                ArrivalError::type_error(
                    "bytevector",
                    ctx.arena.kind(args[0]).as_str(),
                    "bytevector-u8-ref: expected bytevector",
                )
            })?;
            let Some(&byte) = bv.get(idx) else {
                return Err(ArrivalError::type_error(
                    format!("index < {}", bv.len()),
                    idx.to_string(),
                    format!("bytevector-u8-ref: index {idx} out of bounds"),
                ));
            };
            let res = ctx.alloc_exact_i64(i64::from(byte))?;
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "bytevector-copy",
        1,
        Some(3),
        Arc::new(|ctx, args| {
            let bv = require_bytevector(ctx.arena, args[0], "bytevector-copy")?;
            let (start, end) =
                optional_slice_bounds(ctx.arena, args, bv.len(), 1, "bytevector-copy")?;
            let res = ctx.arena.alloc_bytevector(&bv[start..end]);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "bytevector-append",
        0,
        None,
        Arc::new(|ctx, args| {
            let mut out = Vec::new();
            for &arg in args {
                out.extend(require_bytevector(ctx.arena, arg, "bytevector-append")?);
            }
            let res = ctx.arena.alloc_bytevector(&out);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "utf8->string",
        1,
        Some(3),
        Arc::new(|ctx, args| {
            let bv = require_bytevector(ctx.arena, args[0], "utf8->string")?;
            let (start, end) =
                optional_slice_bounds(ctx.arena, args, bv.len(), 1, "utf8->string")?;
            let s = String::from_utf8(bv[start..end].to_vec()).map_err(|e| {
                ArrivalError::type_error(
                    "valid UTF-8 bytevector",
                    e.to_string(),
                    format!("utf8->string: invalid UTF-8 sequence: {e}"),
                )
            })?;
            let res = ctx.arena.alloc_string(s);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "string->utf8",
        1,
        Some(3),
        Arc::new(|ctx, args| {
            let s = require_string(ctx.arena, args[0], "string->utf8")?;
            let char_len = s.chars().count();
            let (start, end) =
                optional_slice_bounds(ctx.arena, args, char_len, 1, "string->utf8")?;
            let slice: String = s.chars().skip(start).take(end - start).collect();
            let res = ctx.arena.alloc_bytevector(slice.as_bytes());
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b.build()
}

/// `scheme/r7rs/booleans` — R7RS §6.3 booleans with `ValueExtension` algebraic `not`.
pub fn booleans_capability() -> RustCapability {
    let mut b = RustCapability::define("scheme/r7rs/booleans");

    b = b.native(
        "boolean?",
        1,
        Some(1),
        SymbolContractManifest::pure_fn("boolean?", true)
            .with_narrows(true)
            .with_ref_policy(RefPolicy::Eta),
        Arc::new(|ctx, args| {
            let ok = matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Bool(_));
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    b = b.native_pure(
        "boolean=?",
        2,
        None,
        Arc::new(|ctx, args| {
            let Some(first) = ctx.arena.as_bool(args[0]) else {
                return Err(ArrivalError::type_error(
                    "boolean",
                    ctx.arena.kind(args[0]).as_str(),
                    "boolean=?: expected boolean",
                ));
            };
            let mut ok = true;
            for &arg in &args[1..] {
                let Some(v) = ctx.arena.as_bool(arg) else {
                    return Err(ArrivalError::type_error(
                        "boolean",
                        ctx.arena.kind(arg).as_str(),
                        "boolean=?: expected boolean",
                    ));
                };
                if v != first {
                    ok = false;
                    break;
                }
            }
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    b = b.native_pure(
        "not",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let operand = args[0];
            let flipped = !ctx.is_truthy(operand);
            let res = if ctx.arena.extension_of(operand).is_some() {
                let fresh = ctx.arena.alloc_bool_fresh(flipped);
                ctx.propagate_unary_ext("not", operand, fresh);
                fresh
            } else {
                ctx.arena.bool_val(flipped)
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b.build()
}

/// `scheme/r7rs/equality` — equality predicates, procedure/keyword predicates,
/// immutable dicts, and `@`/`@?`/`@keys` member access.
pub fn equality_capability() -> RustCapability {
    let mut b = RustCapability::define("scheme/r7rs/equality");

    b = b.native_pure(
        "eq?",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let ok = ctx.arena.eq(args[0], args[1]);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "eqv?",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let ok = ctx.arena.eqv(args[0], args[1]);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "equal?",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let ok = ctx.arena.equal(args[0], args[1]);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    b = b.native_pure(
        "procedure?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = matches!(
                ctx.arena.slot(args[0]).payload,
                ValuePayload::Lambda(_) | ValuePayload::NativeProc(_) | ValuePayload::HostProc(_)
            );
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    b = b.native(
        "keyword?",
        1,
        Some(1),
        SymbolContractManifest::pure_fn("keyword?", true)
            .with_narrows(true)
            .with_ref_policy(RefPolicy::Eta),
        Arc::new(|ctx, args| {
            let ok = matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Keyword(_));
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    b = b.native_pure(
        "keyword->string",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let Some(sym) = ctx.arena.as_keyword(args[0]) else {
                return Err(ArrivalError::type_error(
                    "keyword",
                    ctx.arena.kind(args[0]).as_str(),
                    "keyword->string: expected keyword",
                ));
            };
            let name = ctx.arena.symbol_name(sym).to_owned();
            let res = ctx.arena.alloc_string(name);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "string->keyword",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let s = require_string(ctx.arena, args[0], "string->keyword")?.to_owned();
            let res = ctx.arena.alloc_keyword(&s);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native(
        "dict?",
        1,
        Some(1),
        SymbolContractManifest::pure_fn("dict?", true)
            .with_narrows(true)
            .with_ref_policy(RefPolicy::Eta),
        Arc::new(|ctx, args| {
            let ok = matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Dict { .. });
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    b = b.native_pure(
        "dict",
        0,
        None,
        Arc::new(|ctx, args| {
            if args.len() % 2 != 0 {
                return Err(ArrivalError::type_error(
                    "even number of key/value arguments",
                    format!("{} arguments", args.len()),
                    "dict: expected an even number of arguments",
                ));
            }
            let mut pairs = Vec::with_capacity(args.len() / 2);
            let mut i = 0;
            while i < args.len() {
                pairs.push((args[i], args[i + 1]));
                i += 2;
            }
            let entries = dict_assoc_entries(ctx.arena, Vec::new(), &pairs);
            let d = ctx.arena.alloc_dict(&entries, ValueFlags::NONE);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, d)))
        }),
    );

    b = b.native_pure(
        "dict-ref",
        2,
        Some(3),
        Arc::new(|ctx, args| {
            let entries = ctx.arena.as_dict(args[0]).ok_or_else(|| {
                ArrivalError::type_error(
                    "dict",
                    ctx.arena.kind(args[0]).as_str(),
                    "dict-ref: expected dict",
                )
            })?;
            let found = entries
                .iter()
                .rev()
                .find(|(k, _)| dict_key_matches(ctx.arena, *k, args[1]))
                .map(|(_, v)| *v);
            let val = found.unwrap_or_else(|| {
                if args.len() == 3 {
                    args[2]
                } else {
                    ctx.arena.nil()
                }
            });
            Ok(NativeOutcome::Value(ctx.merge_prov(&[args[0], val], val)))
        }),
    );

    b = b.native_pure(
        "dict-keys",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let entries = require_dict(ctx.arena, args[0], "dict-keys")?;
            let keys: Vec<ValueId> = entries.into_iter().map(|(k, _)| k).collect();
            let res = ctx.arena.alloc_list(&keys);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "dict-values",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let entries = require_dict(ctx.arena, args[0], "dict-values")?;
            let vals: Vec<ValueId> = entries.into_iter().map(|(_, v)| v).collect();
            let res = ctx.arena.alloc_list(&vals);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    for name in ["dict-has-key?", "dict-has?"] {
        b = b.native_pure(
            name,
            2,
            Some(2),
            Arc::new(move |ctx, args| {
                let entries = ctx.arena.as_dict(args[0]).ok_or_else(|| {
                    ArrivalError::type_error(
                        "dict",
                        ctx.arena.kind(args[0]).as_str(),
                        format!("{name}: expected dict"),
                    )
                })?;
                let ok = entries
                    .iter()
                    .any(|(k, _)| dict_key_matches(ctx.arena, *k, args[1]));
                Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
            }),
        );
    }

    b = b.native_pure(
        "dict-count",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let entries = ctx.arena.as_dict(args[0]).ok_or_else(|| {
                ArrivalError::type_error(
                    "dict",
                    ctx.arena.kind(args[0]).as_str(),
                    "dict-count: expected dict",
                )
            })?;
            let len = require_len_i64(entries.len(), "dict-count")?;
            let res = ctx.alloc_exact_i64(len)?;
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "dict-assoc",
        3,
        None,
        Arc::new(|ctx, args| {
            if (args.len() - 1) % 2 != 0 {
                return Err(ArrivalError::type_error(
                    "dict followed by key/value pairs",
                    format!("{} arguments", args.len()),
                    "dict-assoc: expected an even number of key/value arguments",
                ));
            }
            let existing = if matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Nil) {
                Vec::new()
            } else {
                require_dict(ctx.arena, args[0], "dict-assoc")?
            };
            let mut pairs = Vec::with_capacity((args.len() - 1) / 2);
            let mut i = 1;
            while i < args.len() {
                pairs.push((args[i], args[i + 1]));
                i += 2;
            }
            let updated = dict_assoc_entries(ctx.arena, existing, &pairs);
            let res = ctx.arena.alloc_dict(&updated, ValueFlags::NONE);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "dict-set",
        3,
        Some(3),
        Arc::new(|ctx, args| {
            let existing = require_dict(ctx.arena, args[0], "dict-set")?;
            let updated = dict_assoc_entries(ctx.arena, existing, &[(args[1], args[2])]);
            let res = ctx.arena.alloc_dict(&updated, ValueFlags::NONE);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "dict-dissoc",
        1,
        None,
        Arc::new(|ctx, args| {
            let existing = require_dict(ctx.arena, args[0], "dict-dissoc")?;
            let remove_keys = &args[1..];
            let updated: Vec<(ValueId, ValueId)> = existing
                .into_iter()
                .filter(|(k, _)| !remove_keys.iter().any(|&rk| dict_key_matches(ctx.arena, *k, rk)))
                .collect();
            let res = ctx.arena.alloc_dict(&updated, ValueFlags::NONE);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "dict-merge",
        0,
        None,
        Arc::new(|ctx, args| {
            let mut acc: Vec<(ValueId, ValueId)> = Vec::new();
            for &arg in args {
                if matches!(ctx.arena.slot(arg).payload, ValuePayload::Nil) {
                    continue;
                }
                let entries = require_dict(ctx.arena, arg, "dict-merge")?;
                acc = dict_assoc_entries(ctx.arena, acc, &entries);
            }
            let res = ctx.arena.alloc_dict(&acc, ValueFlags::NONE);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "alist->dict",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let items = require_proper_list(ctx.arena, args[0], "alist->dict")?;
            let mut pairs = Vec::with_capacity(items.len());
            for entry in items {
                let Some((k, v)) = ctx.arena.as_pair(entry) else {
                    return Err(ArrivalError::type_error(
                        "alist pair",
                        ctx.arena.kind(entry).as_str(),
                        "alist->dict: expected list of pairs",
                    ));
                };
                pairs.push((k, v));
            }
            let entries = dict_assoc_entries(ctx.arena, Vec::new(), &pairs);
            let res = ctx.arena.alloc_dict(&entries, ValueFlags::NONE);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "dict->alist",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let entries = require_dict(ctx.arena, args[0], "dict->alist")?;
            let pairs: Vec<ValueId> = entries
                .into_iter()
                .map(|(k, v)| ctx.arena.cons(k, v))
                .collect();
            let res = ctx.arena.alloc_list(&pairs);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    // Origin-agnostic member access primitives (`@`, `@?`, `@keys`)
    b = b.native_pure(
        "@",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let target = args[0];
            let key = args[1];
            let val = match ctx.arena.slot(target).payload {
                ValuePayload::Dict { .. } => ctx
                    .arena
                    .as_dict(target)
                    .and_then(|entries| {
                        entries
                            .iter()
                            .rev()
                            .find(|(k, _)| dict_key_matches(ctx.arena, *k, key))
                            .map(|(_, v)| *v)
                    })
                    .unwrap_or_else(|| ctx.arena.nil()),
                ValuePayload::Vector { .. } => {
                    if let Ok(idx) = as_exact_index(ctx.arena, key, "@") {
                        ctx.arena
                            .as_vector(target)
                            .and_then(|v| v.get(idx).copied())
                            .unwrap_or_else(|| ctx.arena.nil())
                    } else {
                        ctx.arena.nil()
                    }
                }
                ValuePayload::HostObject(handle) => {
                    if let Some(name) = dict_key_name(ctx.arena, key) {
                        let sym = ctx.arena.intern_symbol(&name);
                        return Ok(NativeOutcome::YieldReadField { handle, key: sym });
                    }
                    ctx.arena.nil()
                }
                _ => ctx.arena.nil(),
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(&[target, val], val)))
        }),
    );

    b = b.native_pure(
        "@?",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let target = args[0];
            let key = args[1];
            let ok = match ctx.arena.slot(target).payload {
                ValuePayload::Dict { .. } => ctx
                    .arena
                    .as_dict(target)
                    .is_some_and(|entries| entries.iter().any(|(k, _)| dict_key_matches(ctx.arena, *k, key))),
                ValuePayload::Vector { len, .. } => as_exact_index(ctx.arena, key, "@?")
                    .is_ok_and(|idx| idx < len as usize),
                _ => false,
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    b = b.native_pure(
        "@keys",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let key_names: Vec<String> = match ctx.arena.slot(args[0]).payload {
                ValuePayload::Dict { .. } => ctx
                    .arena
                    .as_dict(args[0])
                    .map(|entries| {
                        entries
                            .iter()
                            .map(|(k, _)| {
                                dict_key_name(ctx.arena, *k)
                                    .unwrap_or_else(|| ctx.arena.format_datum(*k))
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                _ => Vec::new(),
            };
            let ids: Vec<ValueId> = key_names
                .into_iter()
                .map(|name| ctx.arena.alloc_string(name))
                .collect();
            let res = ctx.arena.alloc_vector(&ids, ValueFlags::NONE);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "void",
        0,
        Some(0),
        Arc::new(|ctx, _| Ok(NativeOutcome::Value(ctx.arena.void()))),
    );

    b.build()
}

/// `scheme/r7rs/exceptions` — R7RS §6.11 error objects.
pub fn exceptions_capability() -> RustCapability {
    let mut b = RustCapability::define("scheme/r7rs/exceptions");

    b = b.native_pure(
        "error",
        1,
        None,
        Arc::new(|ctx, args| {
            let msg = match ctx.arena.as_string(args[0]) {
                Some(s) => s.to_owned(),
                None => ctx.arena.format_datum(args[0]),
            };
            let err_kw = ctx.arena.alloc_keyword("error");
            let msg_kw = ctx.arena.alloc_keyword("message");
            let msg_val = ctx.arena.alloc_string(msg);
            let irritants_kw = ctx.arena.alloc_keyword("irritants");
            let irritants = ctx.arena.alloc_list(&args[1..]);
            let obj = ctx.arena.alloc_dict(
                &[
                    (err_kw, ctx.arena.bool_val(true)),
                    (msg_kw, msg_val),
                    (irritants_kw, irritants),
                ],
                ValueFlags::NONE,
            );
            Ok(NativeOutcome::Value(ctx.merge_prov(args, obj)))
        }),
    );

    b = b.native_pure(
        "error-object?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = ctx.arena.as_dict(args[0]).is_some_and(|entries| {
                entries.iter().any(|(k, v)| {
                    ctx.arena
                        .as_keyword(*k)
                        .is_some_and(|s| ctx.arena.symbol_name(s) == "error")
                        && ctx.arena.as_bool(*v) == Some(true)
                })
            });
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    b = b.native_pure(
        "error-object-message",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let entries = ctx.arena.as_dict(args[0]).ok_or_else(|| {
                ArrivalError::type_error(
                    "error object",
                    ctx.arena.kind(args[0]).as_str(),
                    "error-object-message: expected error object",
                )
            })?;
            for &(k, v) in entries {
                if ctx
                    .arena
                    .as_keyword(k)
                    .is_some_and(|s| ctx.arena.symbol_name(s) == "message")
                {
                    return Ok(NativeOutcome::Value(v));
                }
            }
            Ok(NativeOutcome::Value(ctx.arena.alloc_string("")))
        }),
    );

    b = b.native_pure(
        "error-object-irritants",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let entries = ctx.arena.as_dict(args[0]).ok_or_else(|| {
                ArrivalError::type_error(
                    "error object",
                    ctx.arena.kind(args[0]).as_str(),
                    "error-object-irritants: expected error object",
                )
            })?;
            for &(k, v) in entries {
                if ctx
                    .arena
                    .as_keyword(k)
                    .is_some_and(|s| ctx.arena.symbol_name(s) == "irritants")
                {
                    return Ok(NativeOutcome::Value(v));
                }
            }
            Ok(NativeOutcome::Value(ctx.arena.nil()))
        }),
    );

    b.build()
}

/// `scheme/r7rs/binding` — prohibited mutation, continuation, and multi-return doors.
pub fn binding_capability() -> RustCapability {
    let mut b = RustCapability::define("scheme/r7rs/binding");

    for (name, reason) in [
        (
            "set!",
            "mutable variable assignment is prohibited in Arrival; bind a fresh name with let or define",
        ),
        (
            "vector-set!",
            "vector mutation is prohibited in Arrival; construct a new vector instead",
        ),
        (
            "string-set!",
            "string mutation is prohibited in Arrival; construct a new string with string-append or substring",
        ),
        (
            "bytevector-u8-set!",
            "bytevector mutation is prohibited in Arrival; construct a new bytevector instead",
        ),
        (
            "call/cc",
            "first-class continuations (call/cc) are prohibited in Arrival",
        ),
        (
            "call-with-current-continuation",
            "first-class continuations (call/cc) are prohibited in Arrival",
        ),
        (
            "dynamic-wind",
            "dynamic-wind is prohibited in Arrival; use try/finally or guard",
        ),
        (
            "receive",
            "multi-return receive (SRFI-8) is prohibited in Arrival; return a list or dict instead",
        ),
    ] {
        b = b.door(name, prohibited_door(reason));
    }

    b.build()
}
