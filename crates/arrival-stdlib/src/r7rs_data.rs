//! R7RS data capabilities: strings, characters, vectors, bytevectors, booleans,
//! equality/dicts/member-access, exceptions, and prohibited binding/mutation doors.

use crate::helpers::{
    as_exact_index, as_u8, assert_allocatable, cmp_char_chain, cmp_str_chain, dict_assoc_entries,
    dict_key_matches, dict_key_name, optional_slice_bounds, owned_door, propagate_nary_ext,
    require_bytevector, require_char, require_dict, require_dict_guarded, require_len_i64,
    require_proper_list, require_string, require_vector, unicode_fold_char, unicode_fold_string,
};
use arrival_core::{ArrivalError, ValueFlags, ValueId, ValuePayload};
use arrival_eval::{NativeOutcome, RustCapability, StampedValue};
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
            assert_allocatable(k, "make-string")?;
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

    for (name, reason) in [
        (
            "string-fill!",
            "string-fill!: every value is frozen by design — mutating it after construction would falsify the provenance lineage it carries; construct a new value instead (make-string with the fill)",
        ),
        (
            "string-copy!",
            "string-copy!: every value is frozen by design — mutating its destination would falsify the provenance lineage it carries; construct a new value instead (string-copy returns a fresh string)",
        ),
    ] {
        b = b.door(name, owned_door("scheme/strings", reason));
    }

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
            if start == end {
                return Ok(NativeOutcome::Value(ctx.merge_prov(&args[1..], res)));
            }
            ctx.propagate_unary_ext("substring", args[0], res);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "string-append",
        0,
        None,
        Arc::new(|ctx, args| {
            let mut total_len: usize = 0;
            for &arg in args {
                let piece = require_string(ctx.arena, arg, "string-append")?;
                total_len = total_len.saturating_add(piece.len());
            }
            assert_allocatable(total_len, "string-append")?;
            let mut out = String::with_capacity(total_len);
            for &arg in args {
                out.push_str(require_string(ctx.arena, arg, "string-append")?);
            }
            let res = ctx.arena.alloc_string(out);
            if args.len() >= 2 {
                propagate_nary_ext(ctx, "string-append", args, res);
            }
            if !ctx.prov_armed {
                return Ok(NativeOutcome::Value(StampedValue::unstamped(res)));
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
            if start == end && args.len() > 1 {
                return Ok(NativeOutcome::Value(ctx.merge_prov(&args[1..], res)));
            }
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
            let sep = if let Some(sp) = ctx.arena.as_string(args[1]) {
                sp.to_owned()
            } else if let Some(ch) = ctx.arena.as_char(args[1]) {
                ch.to_string()
            } else {
                return Err(ArrivalError::type_error(
                    "string or char",
                    ctx.arena.kind(args[1]).as_str(),
                    format!(
                        "string-split: delimiter must be a string or char, got {}",
                        ctx.arena.kind(args[1]).as_str()
                    ),
                ));
            };
            let parts: Vec<String> = if s.is_empty() {
                Vec::new()
            } else if sep.is_empty() {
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
                ctx.arena.as_string(args[1]).map(ToOwned::to_owned).ok_or_else(|| {
                    ArrivalError::type_error(
                        "string",
                        ctx.arena.kind(args[1]).as_str(),
                        format!(
                            "string-join: delimiter must be a string, got {}",
                            ctx.arena.kind(args[1]).as_str()
                        ),
                    )
                })?
            } else {
                " ".to_owned()
            };
            let mut parts = Vec::with_capacity(items.len());
            for (idx, item) in items.into_iter().enumerate() {
                let s = ctx.arena.as_string(item).ok_or_else(|| {
                    ArrivalError::type_error(
                        "string",
                        ctx.arena.kind(item).as_str(),
                        format!(
                            "string-join: element {idx} must be a string, got {}",
                            ctx.arena.kind(item).as_str()
                        ),
                    )
                })?;
                parts.push(s.to_owned());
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
                .trim_start()
                .to_owned();
            let res = ctx.arena.alloc_string(out);
            ctx.propagate_unary_ext("string-trim", args[0], res);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "string-contains",
        2,
        Some(6),
        Arc::new(|ctx, args| {
            let haystack = require_string(ctx.arena, args[0], "string-contains")?;
            let needle = require_string(ctx.arena, args[1], "string-contains")?;
            let h_chars: Vec<char> = haystack.chars().collect();
            let n_chars: Vec<char> = needle.chars().collect();
            let (start1, end1) =
                optional_slice_bounds(ctx.arena, args, h_chars.len(), 2, "string-contains")?;
            let (start2, end2) =
                optional_slice_bounds(ctx.arena, args, n_chars.len(), 4, "string-contains")?;
            let h_slice = &h_chars[start1..end1];
            let n_slice = &n_chars[start2..end2];
            let found = if n_slice.is_empty() {
                Some(start1)
            } else {
                h_slice
                    .windows(n_slice.len())
                    .position(|w| w == n_slice)
                    .map(|rel| start1 + rel)
            };
            let res = match found {
                Some(char_idx) => {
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
            let est_len = if old.is_empty() {
                s.len()
                    .saturating_add((s.chars().count().saturating_add(1)).saturating_mul(new.len()))
            } else {
                let count = s.matches(old).count();
                s.len()
                    .saturating_sub(count.saturating_mul(old.len()))
                    .saturating_add(count.saturating_mul(new.len()))
            };
            assert_allocatable(est_len, "string-replace")?;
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
            let mut it = c.to_uppercase();
            let first = it.next().unwrap_or(c);
            let up = if it.next().is_some() { c } else { first };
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
            let mut it = c.to_lowercase();
            let first = it.next().unwrap_or(c);
            let low = if it.next().is_some() { c } else { first };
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
            assert_allocatable(k, "make-vector")?;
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

    for (name, reason) in [
        (
            "vector-fill!",
            "vector-fill!: every value is frozen by design — mutating it after construction would falsify the provenance lineage it carries; construct a new value instead (make-vector with the fill / vector-map)",
        ),
        (
            "vector-copy!",
            "vector-copy!: every value is frozen by design — mutating its destination would falsify the provenance lineage it carries; construct a new value instead (vector-copy returns a fresh vector)",
        ),
    ] {
        b = b.door(name, owned_door("scheme/vectors", reason));
    }

    b = b.native_pure(
        "vector",
        0,
        None,
        Arc::new(|ctx, args| {
            // Decision D2: constructors carry `∅` structural provenance; elements keep their own.
            let res = ctx.arena.alloc_vector(args, ValueFlags::NONE);
            Ok(NativeOutcome::Value(StampedValue::unstamped(res)))
        }),
    );

    b = b.native_pure(
        "vector-length",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            if let ValuePayload::HostArray(handle) | ValuePayload::OpaqueHandle(handle) =
                ctx.arena.slot(args[0]).payload
            {
                let key = ctx.arena.intern_symbol("\0__length__");
                return Ok(NativeOutcome::YieldReadField { handle, key });
            }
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
            if let ValuePayload::HostArray(handle) | ValuePayload::OpaqueHandle(handle) =
                ctx.arena.slot(args[0]).payload
            {
                let key = ctx.arena.intern_symbol(&format!("\0__vref__:{idx}"));
                return Ok(NativeOutcome::YieldReadField { handle, key });
            }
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
            let elems = if !ctx.strict && matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Nil)
            {
                Vec::new()
            } else {
                require_vector(ctx.arena, args[0], "vector->list")?
            };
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
            let mut total_len: usize = 0;
            for &arg in args {
                let v = ctx.arena.as_vector(arg).ok_or_else(|| {
                    ArrivalError::type_error(
                        "vector",
                        ctx.arena.kind(arg).as_str(),
                        format!(
                            "vector-append: expected vector, got {}",
                            ctx.arena.kind(arg).as_str()
                        ),
                    )
                })?;
                total_len = total_len.saturating_add(v.len());
            }
            assert_allocatable(total_len, "vector-append")?;
            let mut out = Vec::with_capacity(total_len);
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
            assert_allocatable(k, "make-bytevector")?;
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

    for (name, reason) in [
        (
            "bytevector-copy!",
            "bytevector-copy!: every value is frozen by design — mutating its destination would falsify the provenance lineage it carries; construct a new value instead (bytevector-copy returns a fresh bytevector)",
        ),
        (
            "bytevector-fill!",
            "bytevector-fill!: every value is frozen by design — mutating it after construction would falsify the provenance lineage it carries; construct a new value instead (make-bytevector with the fill / bytevector-copy)",
        ),
    ] {
        b = b.door(name, owned_door("scheme/bytevectors", reason));
    }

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
                    format!("bytevector-u8-ref: index {idx} out of range"),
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
            let mut total_len: usize = 0;
            for &arg in args {
                let bv = ctx.arena.as_bytevector(arg).ok_or_else(|| {
                    ArrivalError::type_error(
                        "bytevector",
                        ctx.arena.kind(arg).as_str(),
                        format!(
                            "bytevector-append: expected bytevector, got {}",
                            ctx.arena.kind(arg).as_str()
                        ),
                    )
                })?;
                total_len = total_len.saturating_add(bv.len());
            }
            assert_allocatable(total_len, "bytevector-append")?;
            let mut out = Vec::with_capacity(total_len);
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
        "repr",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let s = ctx.arena.format_datum(args[0]);
            let res = ctx.arena.alloc_string(s);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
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
            let slot = ctx.arena.slot(args[0]);
            let ok = match slot.payload {
                ValuePayload::Dict { .. } => true,
                ValuePayload::HostObject(_) => {
                    (slot.flags & arrival_eval::trampoline::HOST_PLAIN_DICT_FLAG) != 0
                }
                _ => false,
            };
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
                    "dict: unpaired trailing key has no value (expected an even number of arguments)",
                ));
            }
            let mut pairs = Vec::with_capacity(args.len() / 2);
            let mut i = 0;
            while i < args.len() {
                pairs.push((args[i], args[i + 1]));
                i += 2;
            }
            let entries = dict_assoc_entries(ctx.arena, Vec::new(), &pairs);
            // Decision D2: constructors carry `∅` structural provenance; entries keep their own.
            let d = ctx.arena.alloc_dict(&entries, ValueFlags::NONE);
            Ok(NativeOutcome::Value(StampedValue::unstamped(d)))
        }),
    );

    for dict_ref_name in ["dict-ref", "assoc-ref"] {
        b = b.native_pure(
            dict_ref_name,
            2,
            None,
            Arc::new(|ctx, args| {
                let entries = require_dict_guarded(ctx.arena, args[0], "dict-ref")?;
                let found = entries
                    .iter()
                    .rev()
                    .find(|(k, _)| dict_key_matches(ctx.arena, *k, args[1]))
                    .map(|(_, v)| *v);
                let val = found.unwrap_or_else(|| {
                    if args.len() >= 3 {
                        args[2]
                    } else {
                        ctx.arena.nil()
                    }
                });
                Ok(NativeOutcome::Value(ctx.merge_prov(&[args[0], val], val)))
            }),
        );
    }

    b = b.native_pure(
        "dict-keys",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let entries = require_dict_guarded(ctx.arena, args[0], "dict-keys")?;
            let names: Vec<String> = entries
                .iter()
                .map(|(k, _)| {
                    dict_key_name(ctx.arena, *k)
                        .map(str::to_owned)
                        .unwrap_or_else(|| ctx.arena.format_datum(*k))
                })
                .collect();
            let keys: Vec<ValueId> = names
                .into_iter()
                .map(|name| ctx.arena.alloc_string(name))
                .collect();
            let res = ctx.arena.alloc_list(&keys);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "dict-values",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let entries = require_dict_guarded(ctx.arena, args[0], "dict-values")?.to_vec();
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
                let entries = require_dict_guarded(ctx.arena, args[0], name)?;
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
            let entries = require_dict_guarded(ctx.arena, args[0], "dict-count")?;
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
            let mut struct_sources = Vec::with_capacity(1 + (args.len() - 1) / 2);
            struct_sources.push(args[0]);
            let mut i = 1;
            while i < args.len() {
                struct_sources.push(args[i]);
                pairs.push((args[i], args[i + 1]));
                i += 2;
            }
            let updated = dict_assoc_entries(ctx.arena, existing, &pairs);
            let res = ctx.arena.alloc_dict(&updated, ValueFlags::NONE);
            // Decision D2: structural prov is `structural_prov(d) ∪ prov(k)`, excluding `prov(v)`.
            Ok(NativeOutcome::Value(ctx.merge_prov(&struct_sources, res)))
        }),
    );

    b = b.door(
        "dict-set",
        owned_door(
            "scheme/polyglot-racket",
            "dict-set is not provided — dicts are immutable here, and a 'set' verb implies in-place mutation, which never happens. Build a NEW dict and bind it: (define d2 (assoc-in d (list :key) value)) — the original d is unchanged.",
        ),
    );
    b = b.door(
        "dict-update",
        owned_door(
            "scheme/polyglot-racket",
            "dict-update is not provided — dicts are immutable here, and an 'update' verb implies in-place mutation, which never happens. Build a NEW dict and bind it: (define d2 (update-in d (list :key) updater)) — the original d is unchanged.",
        ),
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
            let entries: Vec<(String, ValueId)> = require_dict_guarded(ctx.arena, args[0], "dict->alist")?
                .iter()
                .map(|(k, v)| {
                    let name = dict_key_name(ctx.arena, *k)
                        .map(str::to_owned)
                        .unwrap_or_else(|| ctx.arena.format_datum(*k));
                    (name, *v)
                })
                .collect();
            let pairs: Vec<ValueId> = entries
                .into_iter()
                .map(|(name, v)| {
                    let k_str = ctx.arena.alloc_string(name);
                    ctx.arena.cons(k_str, v)
                })
                .collect();
            let res = ctx.arena.alloc_list(&pairs);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    // Origin-agnostic member access primitives (`@`, `@?`, `@keys`)
    let array_key_index = |arena: &arrival_core::ValueArena, key: ValueId, op: &str| -> Option<usize> {
        if let Ok(idx) = as_exact_index(arena, key, op) {
            return Some(idx);
        }
        if let Some(name) = dict_key_name(arena, key) {
            if !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit()) {
                return name.parse::<usize>().ok();
            }
        }
        None
    };

    b = b.native_pure(
        "@",
        2,
        Some(2),
        Arc::new(move |ctx, args| {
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
                    if let Some(idx) = array_key_index(ctx.arena, key, "@") {
                        ctx.arena
                            .as_vector(target)
                            .and_then(|v| v.get(idx).copied())
                            .unwrap_or_else(|| ctx.arena.nil())
                    } else {
                        ctx.arena.nil()
                    }
                }
                ValuePayload::HostObject(handle) => {
                    if let Some(name) = dict_key_name(ctx.arena, key).map(str::to_owned) {
                        let sym = ctx.arena.intern_symbol(&name);
                        return Ok(NativeOutcome::YieldReadField { handle, key: sym });
                    }
                    ctx.arena.nil()
                }
                ValuePayload::OpaqueHandle(handle) => {
                    if let Some(name) = dict_key_name(ctx.arena, key).map(str::to_owned) {
                        let sym = ctx.arena.intern_symbol(&name);
                        return Ok(NativeOutcome::YieldReadField { handle, key: sym });
                    }
                    if let Some(idx) = array_key_index(ctx.arena, key, "@") {
                        let sym = ctx.arena.intern_symbol(&format!("\0__elem__:{idx}"));
                        return Ok(NativeOutcome::YieldReadField { handle, key: sym });
                    }
                    ctx.arena.nil()
                }
                ValuePayload::HostArray(handle) => {
                    if let Some(idx) = array_key_index(ctx.arena, key, "@") {
                        let sym = ctx.arena.intern_symbol(&format!("\0__elem__:{idx}"));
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
        Arc::new(move |ctx, args| {
            let target = args[0];
            let key = args[1];
            let ok = match ctx.arena.slot(target).payload {
                ValuePayload::Dict { .. } => ctx
                    .arena
                    .as_dict(target)
                    .is_some_and(|entries| entries.iter().any(|(k, _)| dict_key_matches(ctx.arena, *k, key))),
                ValuePayload::Vector { len, .. } => array_key_index(ctx.arena, key, "@?")
                    .is_some_and(|idx| idx < len as usize),
                ValuePayload::HostObject(handle) => {
                    if let Some(name) = dict_key_name(ctx.arena, key).map(str::to_owned) {
                        let sym = ctx.arena.intern_symbol(&format!("\0__has__:{name}"));
                        return Ok(NativeOutcome::YieldReadField { handle, key: sym });
                    }
                    false
                }
                ValuePayload::OpaqueHandle(handle) => {
                    if let Some(name) = dict_key_name(ctx.arena, key).map(str::to_owned) {
                        let sym = ctx.arena.intern_symbol(&format!("\0__has__:{name}"));
                        return Ok(NativeOutcome::YieldReadField { handle, key: sym });
                    }
                    if let Some(idx) = array_key_index(ctx.arena, key, "@?") {
                        let sym = ctx.arena.intern_symbol(&format!("\0__has__:{idx}"));
                        return Ok(NativeOutcome::YieldReadField { handle, key: sym });
                    }
                    false
                }
                ValuePayload::HostArray(handle) => {
                    if let Some(idx) = array_key_index(ctx.arena, key, "@?") {
                        let sym = ctx.arena.intern_symbol(&format!("\0__has__:{idx}"));
                        return Ok(NativeOutcome::YieldReadField { handle, key: sym });
                    }
                    false
                }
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
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| ctx.arena.format_datum(*k))
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                ValuePayload::Vector { len, .. } => (0..len).map(|i| i.to_string()).collect(),
                ValuePayload::HostObject(handle)
                | ValuePayload::HostArray(handle)
                | ValuePayload::OpaqueHandle(handle) => {
                    let key = ctx.arena.intern_symbol("\0__keys__");
                    return Ok(NativeOutcome::YieldReadField { handle, key });
                }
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
        Arc::new(|ctx, _| {
            Ok(NativeOutcome::Value(StampedValue::unstamped(
                ctx.arena.void(),
            )))
        }),
    );

    b.build()
}

/// `scheme/r7rs/exceptions` — R7RS §6.11 error objects.
pub fn exceptions_capability() -> RustCapability {
    let mut b = RustCapability::define("scheme/r7rs/exceptions");

    b = b.native_pure(
        "make-error-object",
        1,
        None,
        Arc::new(|ctx, args| {
            let msg = require_string(ctx.arena, args[0], "make-error-object")?.to_owned();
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

    for (pred_name, kind_a, kind_b) in [
        ("read-error?", "read", "read-error"),
        ("file-error?", "file", "file-error"),
    ] {
        b = b.native_pure(
            pred_name,
            1,
            Some(1),
            Arc::new(move |ctx, args| {
                let ok = ctx.arena.as_dict(args[0]).is_some_and(|entries| {
                    let is_err = entries.iter().any(|(k, v)| {
                        ctx.arena
                            .as_keyword(*k)
                            .is_some_and(|s| ctx.arena.symbol_name(s) == "error")
                            && ctx.arena.as_bool(*v) == Some(true)
                    });
                    is_err
                        && entries.iter().any(|(k, v)| {
                            ctx.arena
                                .as_keyword(*k)
                                .is_some_and(|s| ctx.arena.symbol_name(s) == "kind")
                                && ctx
                                    .arena
                                    .as_string(*v)
                                    .is_some_and(|s| s == kind_a || s == kind_b)
                        })
                });
                Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
            }),
        );
    }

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
            let found = entries.iter().find_map(|&(k, v)| {
                ctx.arena
                    .as_keyword(k)
                    .is_some_and(|s| ctx.arena.symbol_name(s) == "message")
                    .then_some(v)
            });
            let res = found.unwrap_or_else(|| ctx.arena.alloc_string(""));
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "error-object-irritants",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let Some(entries) = ctx.arena.as_dict(args[0]) else {
                return Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.nil())));
            };
            let is_err = entries.iter().any(|(k, v)| {
                ctx.arena
                    .as_keyword(*k)
                    .is_some_and(|s| ctx.arena.symbol_name(s) == "error")
                    && ctx.arena.as_bool(*v) == Some(true)
            });
            if !is_err {
                return Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.nil())));
            }
            let found = entries.iter().find_map(|&(k, v)| {
                ctx.arena
                    .as_keyword(k)
                    .is_some_and(|s| ctx.arena.symbol_name(s) == "irritants")
                    .then_some(v)
            });
            let res = found.unwrap_or_else(|| ctx.arena.nil());
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b.build()
}

/// `scheme/r7rs/binding` — prohibited mutation, continuation, multi-return, dynamic,
/// eval, and syntax doors (each tagged with its exact owning capability pack name).
pub fn binding_capability() -> RustCapability {
    const CONTINUATION: &str = "first-class continuations are omitted from arrival by design — non-local re-entry severs value provenance, leaving no single construction site to root lineage at; for early exit use guard / raise (R7RS §6.11, supported)";
    const DYNAMIC_BINDING: &str = "dynamic binding is omitted from arrival by design — it ties a value's identity to call-time extent, not to where it was constructed; pass the value explicitly / thread it through your dataflow";
    const DELAYED_EVALUATION: &str = "delayed evaluation is omitted from arrival by design — it defers a value's identity to force-time and the dynamic extent alive then, not to where it was constructed; compute the value where you need it";
    const MULTI_RETURN: &str = "multiple-value returns are omitted from arrival by design — free multi-return packaging and its binders are the weak form of continuation arity (R7RS §6.10 / §4.2.2 / §5.3.3, same family as call/cc); a value's identity is a single construction site, not a multi-return package. Return a list / vector / dict (one structured product) instead";
    const EVAL_REASON: &str = "eval is omitted from arrival by design — evaluating reified code at runtime mints values with no construction-site lineage and escapes the closed sandbox surface; compose dataflow over known procedures instead";
    const REIFY_REASON: &str = "environment reification is omitted from arrival by design — a first-class environment object would expose and re-enter the binding plane as ambient state with no construction-site lineage; the assembled capability env is the only surface, not a reifiable value";
    const INCLUDE_REASON: &str = "file inclusion is omitted from this sandbox — source arrives through tools, not ambient include paths; inline the text or pass it in via a bound filesystem tool instead";
    const LIBRARY_REASON: &str = "library forms are omitted from arrival by design — define-library / import reify a module plane as ambient state outside the closed capability surface; assemble EnvCapability packs instead";
    const COND_EXPAND_REASON: &str = "cond-expand is not yet implemented — feature-based conditional expansion needs a declared features set arrival does not reify (features itself is a host door); pick one branch at authoring time instead";
    const SYNTAX_ERROR_REASON: &str = "syntax-error is not yet implemented — raise a static/teaching failure via error / raise at expansion or run time, or fail the capability bake, instead of a dedicated expand-time form";

    let mut b = RustCapability::define("scheme/r7rs/binding");

    for (owner, name, reason) in [
        (
            "scheme/r7rs/binding",
            "set!",
            "set!: set! mutates — violates value provenance (R7RS §4.1.6 omitted) — arrival is pure dataflow; rebinding a variable severs the lineage a value carries from its binding site. Bind a fresh name (let / letrec / define in a new scope) or thread the value through your dataflow instead".to_string(),
        ),
        (
            "scheme/vectors",
            "vector-set!",
            "vector-set!: every value is frozen by design — mutating it after construction would falsify the provenance lineage it carries; construct a new value instead (vector-map / vector-copy / a fresh vector)".to_string(),
        ),
        (
            "scheme/strings",
            "string-set!",
            "string-set!: every value is frozen by design — mutating it after construction would falsify the provenance lineage it carries; construct a new value instead (string-append / substring / a fresh string)".to_string(),
        ),
        (
            "scheme/bytevectors",
            "bytevector-u8-set!",
            "bytevector-u8-set!: every value is frozen by design — mutating it after construction would falsify the provenance lineage it carries; construct a new value instead (bytevector-copy / a fresh bytevector)".to_string(),
        ),
        ("scheme/r7rs/control", "call/cc", format!("call/cc: {CONTINUATION}")),
        (
            "scheme/r7rs/control",
            "call-with-current-continuation",
            format!("call-with-current-continuation: {CONTINUATION}"),
        ),
        (
            "scheme/r7rs/control",
            "dynamic-wind",
            "dynamic-wind: omitted from arrival by design — degenerate without call/cc, and its before/after extent is dynamic state the dataflow engine cannot linearize; for teardown use (guard (e (#t (cleanup) (raise e))) ...)".to_string(),
        ),
        ("scheme/r7rs/control", "make-parameter", format!("make-parameter: {DYNAMIC_BINDING}")),
        ("scheme/r7rs/control", "parameterize", format!("parameterize: {DYNAMIC_BINDING}")),
        ("scheme/r7rs/control", "delay", format!("delay: {DELAYED_EVALUATION}")),
        ("scheme/r7rs/control", "force", format!("force: {DELAYED_EVALUATION}")),
        ("scheme/r7rs/control", "make-promise", format!("make-promise: {DELAYED_EVALUATION}")),
        ("scheme/r7rs/control", "delay-force", format!("delay-force: {DELAYED_EVALUATION}")),
        (
            "scheme/r7rs/control",
            "promise?",
            "promise?: delayed evaluation is omitted from arrival by design — with delay/force/make-promise/delay-force all doored (§4.2.5), no promise value can exist to test; there is nothing for this predicate to recognize".to_string(),
        ),
        ("scheme/r7rs/binding", "values", format!("values: {MULTI_RETURN}")),
        ("scheme/r7rs/binding", "call-with-values", format!("call-with-values: {MULTI_RETURN}")),
        ("scheme/r7rs/binding", "let-values", format!("let-values: {MULTI_RETURN}")),
        ("scheme/r7rs/binding", "let*-values", format!("let*-values: {MULTI_RETURN}")),
        ("scheme/r7rs/binding", "define-values", format!("define-values: {MULTI_RETURN}")),
        (
            "scheme/srfi-8",
            "receive",
            "receive: multiple-value returns are omitted from arrival by design — free multi-return packaging and its binders are the weak form of continuation arity (R7RS §6.10 / SRFI-8, same family as call/cc); a value's identity is a single construction site, not a multi-return package. Return a list / vector / dict and destructure with let / car+cdr instead".to_string(),
        ),
        // R7RS §6.12 Eval doors
        ("scheme/r7rs/eval", "eval", format!("eval: {EVAL_REASON}")),
        ("scheme/r7rs/eval", "environment", format!("environment: {REIFY_REASON}")),
        ("scheme/r7rs/eval", "null-environment", format!("null-environment: {REIFY_REASON}")),
        ("scheme/r7rs/eval", "scheme-report-environment", format!("scheme-report-environment: {REIFY_REASON}")),
        ("scheme/r7rs/eval", "interaction-environment", format!("interaction-environment: {REIFY_REASON}")),
        // R7RS syntax M4 doors
        ("scheme/r7rs/syntax", "include", format!("include: {INCLUDE_REASON}")),
        ("scheme/r7rs/syntax", "include-ci", format!("include-ci: {INCLUDE_REASON}")),
        ("scheme/r7rs/syntax", "cond-expand", format!("cond-expand: {COND_EXPAND_REASON}")),
        ("scheme/r7rs/syntax", "define-library", format!("define-library: {LIBRARY_REASON}")),
        ("scheme/r7rs/syntax", "import", format!("import: {LIBRARY_REASON}")),
        ("scheme/r7rs/syntax", "syntax-error", format!("syntax-error: {SYNTAX_ERROR_REASON}")),
        (
            "scheme/r7rs/syntax",
            "define-record-type",
            "define-record-type: record-type definitions are not implemented in arrival (R7RS §5.5) — use immutable association lists, tagged pairs, or dict literals ({:field value}) with explicit constructor/accessor functions instead".to_string(),
        ),
        (
            "scheme/r7rs/syntax",
            "define-macro",
            "define-macro: unhygienic procedural macros are omitted from the Scheme sandbox by design — unhygienic transformers can only be defined outside Scheme on the host; inside Scheme, define hygienic pattern macros with (define-syntax name (syntax-rules () ((name arg ...) template))) or (define-syntax-rule (name arg ...) template)".to_string(),
        ),
    ] {
        b = b.door(name, owned_door(owner, &reason));
    }

    b.build()
}

/// `scheme/r7rs/host` — R7RS §6.13 / §6.14 ports, files, and ambient system doors (totalized).
pub fn host_capability() -> RustCapability {
    const IO: &str = "ports & IO are omitted from arrival by design — it is a pure inference plane with no IO surface; an ambient read/write has no value-construction site for provenance. Return the value from your dataflow instead of streaming it out";
    const SYSTEM: &str = "the system interface is omitted from arrival by design — clock, environment, command line, features and exit are ambient and non-deterministic, with no construction-site to root a value's lineage at; pass any context you need in explicitly";
    const FILE: &str = "no file ports in this sandbox — files arrive through tools, not streams; call the filesystem tool bound in this environment (e.g. (filesystem/read_file :path \"...\")) and use the returned value directly";

    let mut b = RustCapability::define("scheme/r7rs/host");
    for (name, reason) in [
        ("port?", IO),
        ("input-port?", IO),
        ("output-port?", IO),
        ("textual-port?", IO),
        ("binary-port?", IO),
        ("input-port-open?", IO),
        ("output-port-open?", IO),
        ("close-port", IO),
        ("close-input-port", IO),
        ("close-output-port", IO),
        ("call-with-port", IO),
        ("current-input-port", IO),
        ("current-output-port", IO),
        ("current-error-port", IO),
        ("open-input-string", IO),
        ("open-output-string", IO),
        ("get-output-string", IO),
        ("open-input-bytevector", IO),
        ("open-output-bytevector", IO),
        ("get-output-bytevector", IO),
        ("call-with-input-file", FILE),
        ("call-with-output-file", FILE),
        ("with-input-from-file", FILE),
        ("with-output-to-file", FILE),
        ("open-input-file", FILE),
        ("open-output-file", FILE),
        ("open-binary-input-file", FILE),
        ("open-binary-output-file", FILE),
        ("eof-object", IO),
        ("eof-object?", IO),
        ("read", IO),
        ("read-char", IO),
        ("peek-char", IO),
        ("read-line", IO),
        ("read-string", IO),
        ("read-u8", IO),
        ("peek-u8", IO),
        ("read-bytevector", IO),
        ("read-bytevector!", IO),
        ("char-ready?", IO),
        ("u8-ready?", IO),
        ("write", IO),
        ("write-shared", IO),
        ("write-simple", IO),
        ("display", IO),
        ("newline", IO),
        ("write-char", IO),
        ("write-string", IO),
        ("write-u8", IO),
        ("write-bytevector", IO),
        ("flush-output-port", IO),
        ("file-exists?", FILE),
        ("delete-file", FILE),
        ("load", FILE),
        ("command-line", SYSTEM),
        ("exit", SYSTEM),
        ("emergency-exit", SYSTEM),
        ("get-environment-variable", SYSTEM),
        ("get-environment-variables", SYSTEM),
        ("current-second", SYSTEM),
        ("current-jiffy", SYSTEM),
        ("jiffies-per-second", SYSTEM),
        ("features", SYSTEM),
    ] {
        b = b.door(
            name,
            owned_door("scheme/r7rs/host", &format!("{name}: {reason}")),
        );
    }
    b.build()
}
