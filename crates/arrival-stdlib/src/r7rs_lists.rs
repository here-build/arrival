//! R7RS §6.4 pairs and lists capability (`scheme/lists`).

use crate::helpers::{
    alloc_list_with_spine_prov, apply_cxr, as_exact_index, as_loose_list_elems, assert_allocatable,
    circular_list_error, is_circular_list, list_spine_prov, owned_door, require_len_i64,
};
use arrival_core::{ArrivalError, ValueFlags, ValuePayload};
use arrival_eval::{NativeOutcome, RustCapability, StampedValue};
use arrival_semantic_model::{RefPolicy, SymbolContractManifest};
use std::sync::Arc;

const CXR_28: &[(&str, &[char])] = &[
    // 2-level
    ("caar", &['a', 'a']),
    ("cadr", &['a', 'd']),
    ("cdar", &['d', 'a']),
    ("cddr", &['d', 'd']),
    // 3-level
    ("caaar", &['a', 'a', 'a']),
    ("caadr", &['a', 'a', 'd']),
    ("cadar", &['a', 'd', 'a']),
    ("caddr", &['a', 'd', 'd']),
    ("cdaar", &['d', 'a', 'a']),
    ("cdadr", &['d', 'a', 'd']),
    ("cddar", &['d', 'd', 'a']),
    ("cdddr", &['d', 'd', 'd']),
    // 4-level
    ("caaaar", &['a', 'a', 'a', 'a']),
    ("caaadr", &['a', 'a', 'a', 'd']),
    ("caadar", &['a', 'a', 'd', 'a']),
    ("caaddr", &['a', 'a', 'd', 'd']),
    ("cadaar", &['a', 'd', 'a', 'a']),
    ("cadadr", &['a', 'd', 'a', 'd']),
    ("caddar", &['a', 'd', 'd', 'a']),
    ("cadddr", &['a', 'd', 'd', 'd']),
    ("cdaaar", &['d', 'a', 'a', 'a']),
    ("cdaadr", &['d', 'a', 'a', 'd']),
    ("cdadar", &['d', 'a', 'd', 'a']),
    ("cdaddr", &['d', 'a', 'd', 'd']),
    ("cddaar", &['d', 'd', 'a', 'a']),
    ("cddadr", &['d', 'd', 'a', 'd']),
    ("cdddar", &['d', 'd', 'd', 'a']),
    ("cddddr", &['d', 'd', 'd', 'd']),
];

/// Build the `scheme/lists` capability covering R7RS §6.4 pairs, lists, all 28 `c[ad]{2,4}r`
/// compositions, search procedures, and prohibited list-mutation doors.
pub fn lists_capability() -> RustCapability {
    let mut b = RustCapability::define("scheme/lists");

    // Prohibited mutation doors
    for (name, reason) in [
        (
            "set-car!",
            "set-car!: every value is frozen by design — mutating it after construction would falsify the provenance lineage it carries; construct a new value instead (cons / list)",
        ),
        (
            "set-cdr!",
            "set-cdr!: every value is frozen by design — mutating it after construction would falsify the provenance lineage it carries; construct a new value instead (cons / list)",
        ),
        (
            "append!",
            "append!: every value is frozen by design — mutating it after construction would falsify the provenance lineage it carries; construct a new value instead (append, which builds a fresh list)",
        ),
        (
            "list-set!",
            "list-set!: every value is frozen by design — mutating a list in place would falsify the provenance lineage its spine carries; build the updated list instead (e.g. (append (list-head lst k) (list obj) (list-tail lst (+ k 1))))",
        ),
    ] {
        b = b.door(name, owned_door("scheme/lists", reason));
    }

    b = b.native(
        "pair?",
        1,
        Some(1),
        SymbolContractManifest::pure_fn("pair?", true)
            .with_narrows(true)
            .with_ref_policy(RefPolicy::Eta),
        Arc::new(|ctx, args| {
            let ok = matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Pair { .. });
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    b = b.native_pure(
        "cons",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            // Decision D2: constructors carry `∅` structural provenance; elements keep their own.
            let pair = ctx.arena.cons(args[0], args[1]);
            Ok(NativeOutcome::Value(StampedValue::unstamped(pair)))
        }),
    );

    b = b.native(
        "car",
        1,
        Some(1),
        SymbolContractManifest::pure_fn("car", true).with_ref_policy(RefPolicy::Eta),
        Arc::new(|ctx, args| {
            if let ValuePayload::OpaqueHandle(handle) | ValuePayload::HostArray(handle) =
                ctx.arena.slot(args[0]).payload
            {
                let key = ctx.arena.intern_symbol("\0__car__");
                return Ok(NativeOutcome::YieldReadField { handle, key });
            }
            apply_cxr(ctx, args, &['a'], "car")
        }),
    );

    b = b.native(
        "cdr",
        1,
        Some(1),
        SymbolContractManifest::pure_fn("cdr", true).with_ref_policy(RefPolicy::Eta),
        Arc::new(|ctx, args| {
            if let ValuePayload::OpaqueHandle(handle) | ValuePayload::HostArray(handle) =
                ctx.arena.slot(args[0]).payload
            {
                let key = ctx.arena.intern_symbol("\0__cdr__");
                return Ok(NativeOutcome::YieldReadField { handle, key });
            }
            apply_cxr(ctx, args, &['d'], "cdr")
        }),
    );

    for &(name, ops) in CXR_28 {
        b = b.native(
            name,
            1,
            Some(1),
            SymbolContractManifest::pure_fn(name, true).with_ref_policy(RefPolicy::Eta),
            Arc::new(move |ctx, args| apply_cxr(ctx, args, ops, name)),
        );
    }

    b = b.native(
        "null?",
        1,
        Some(1),
        SymbolContractManifest::pure_fn("null?", true)
            .with_narrows(true)
            .with_ref_policy(RefPolicy::Eta),
        Arc::new(|ctx, args| {
            let slot = ctx.arena.slot(args[0]);
            let ok = match slot.payload {
                ValuePayload::Nil => true,
                ValuePayload::Vector { len: 0, .. }
                    if (slot.flags & ValueFlags::BORROWED_JS_ARRAY) != 0 =>
                {
                    if ctx.strict {
                        return Err(ArrivalError::type_error(
                            "list",
                            "vector",
                            "null?: an empty borrowed JSON array is a VECTOR, and `null?` holds only of the empty LIST — test `(vector? x)` / `(= 0 (vector-length x))`, or adopt the list chart first",
                        ));
                    }
                    true
                }
                _ => false,
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    b = b.native(
        "list?",
        1,
        Some(1),
        SymbolContractManifest::pure_fn("list?", true)
            .with_narrows(true)
            .with_ref_policy(RefPolicy::Eta),
        Arc::new(|ctx, args| {
            // Single-pass Floyd tortoise-and-hare proper-list check with zero Vec allocation.
            let mut slow = args[0];
            let mut fast = args[0];
            let ok = loop {
                match ctx.arena.as_pair(fast) {
                    Some((_, f1)) => match ctx.arena.as_pair(f1) {
                        Some((_, f2)) => {
                            let Some((_, s1)) = ctx.arena.as_pair(slow) else {
                                break false;
                            };
                            slow = s1;
                            fast = f2;
                            if slow == fast {
                                break false;
                            }
                        }
                        None => break matches!(ctx.arena.slot(f1).payload, ValuePayload::Nil),
                    },
                    None => break matches!(ctx.arena.slot(fast).payload, ValuePayload::Nil),
                }
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    b = b.native_pure(
        "make-list",
        1,
        Some(2),
        Arc::new(|ctx, args| {
            let k = as_exact_index(ctx.arena, args[0], "make-list")?;
            assert_allocatable(k, "make-list")?;
            let fill = if args.len() == 2 {
                args[1]
            } else {
                ctx.arena.void()
            };
            let mut list = ctx.arena.nil();
            for _ in 0..k {
                list = ctx.arena.cons(fill, list);
            }
            Ok(NativeOutcome::Value(ctx.merge_prov(args, list)))
        }),
    );

    b = b.native_pure(
        "list",
        0,
        None,
        Arc::new(|ctx, args| {
            // Decision D2: constructors carry `∅` structural provenance; elements keep their own.
            let list = ctx.arena.alloc_list(args);
            Ok(NativeOutcome::Value(StampedValue::unstamped(list)))
        }),
    );

    b = b.native_pure(
        "length",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let slot = ctx.arena.slot(args[0]);
            if let ValuePayload::HostArray(handle) | ValuePayload::OpaqueHandle(handle) =
                slot.payload
            {
                let key = ctx.arena.intern_symbol("\0__length__");
                return Ok(NativeOutcome::YieldReadField { handle, key });
            }
            if let ValuePayload::Vector { .. } = slot.payload
                && (!ctx.strict || (slot.flags & ValueFlags::BORROWED_JS_ARRAY) != 0)
            {
                let count = ctx.arena.as_vector(args[0]).map_or(0, <[arrival_core::ValueId]>::len);
                let len = require_len_i64(count, "length")?;
                let res = ctx.alloc_exact_i64(len)?;
                let out = if ctx.prov_armed {
                    let spine_prov = ctx.arena.prov(args[0]);
                    if spine_prov != arrival_core::EMPTY_PROVENANCE {
                        ctx.arena.merge_provenance(res, spine_prov)
                    } else {
                        res
                    }
                } else {
                    res
                };
                return Ok(NativeOutcome::Value(StampedValue::unstamped(out)));
            }
            // Single-pass length with Floyd's cycle guard and fused provenance union (zero Vec alloc).
            let mut cur = args[0];
            let mut fast = args[0];
            let mut count = 0usize;
            let mut spine_prov = arrival_core::EMPTY_PROVENANCE;
            while let Some((_, cdr)) = ctx.arena.as_pair(cur) {
                if ctx.prov_armed {
                    let p = ctx.arena.prov(cur);
                    if p != arrival_core::EMPTY_PROVENANCE {
                        spine_prov = ctx.arena.prov.union(spine_prov, p);
                    }
                }
                count += 1;
                cur = cdr;
                if let Some((_, f1)) = ctx.arena.as_pair(fast) {
                    if let Some((_, f2)) = ctx.arena.as_pair(f1) {
                        fast = f2;
                        if fast == cur {
                            return Err(circular_list_error("length"));
                        }
                    } else {
                        fast = f1;
                    }
                }
            }
            if !matches!(ctx.arena.slot(cur).payload, ValuePayload::Nil) {
                return Err(ArrivalError::type_error(
                    "proper list",
                    ctx.arena.kind(cur).as_str(),
                    format!(
                        "length: expected proper list, got improper list (tail {})",
                        ctx.arena.kind(cur).as_str()
                    ),
                ));
            }
            if ctx.prov_armed {
                let tail_p = ctx.arena.prov(cur);
                if tail_p != arrival_core::EMPTY_PROVENANCE {
                    spine_prov = ctx.arena.prov.union(spine_prov, tail_p);
                }
            }
            let len = require_len_i64(count, "length")?;
            let res = ctx.alloc_exact_i64(len)?;
            let out = if ctx.prov_armed && spine_prov != arrival_core::EMPTY_PROVENANCE {
                ctx.arena.merge_provenance(res, spine_prov)
            } else {
                res
            };
            Ok(NativeOutcome::Value(StampedValue::unstamped(out)))
        }),
    );

    b = b.native_pure(
        "append",
        0,
        None,
        Arc::new(|ctx, args| {
            if args.is_empty() {
                return Ok(NativeOutcome::Value(StampedValue::unstamped(
                    ctx.arena.nil(),
                )));
            }
            let mut prefix = Vec::new();
            let mut prefix_spine_prov = arrival_core::EMPTY_PROVENANCE;
            for &list_id in &args[..args.len() - 1] {
                let slot = ctx.arena.slot(list_id);
                if matches!(slot.payload, ValuePayload::Vector { .. })
                    && (!ctx.strict || (slot.flags & ValueFlags::BORROWED_JS_ARRAY) != 0)
                {
                    if let Some(elems) = ctx.arena.as_vector(list_id) {
                        prefix.extend_from_slice(elems);
                    }
                    if ctx.prov_armed {
                        let sp = ctx.arena.prov(list_id);
                        if sp != arrival_core::EMPTY_PROVENANCE {
                            prefix_spine_prov = ctx.arena.prov.union(prefix_spine_prov, sp);
                        }
                    }
                    continue;
                }
                let mut cur = list_id;
                let mut fast = list_id;
                while let Some((car, cdr)) = ctx.arena.as_pair(cur) {
                    if ctx.prov_armed {
                        let p = ctx.arena.prov(cur);
                        if p != arrival_core::EMPTY_PROVENANCE {
                            prefix_spine_prov = ctx.arena.prov.union(prefix_spine_prov, p);
                        }
                    }
                    prefix.push(car);
                    cur = cdr;
                    if let Some((_, f1)) = ctx.arena.as_pair(fast) {
                        if let Some((_, f2)) = ctx.arena.as_pair(f1) {
                            fast = f2;
                            if fast == cur {
                                return Err(circular_list_error("append"));
                            }
                        } else {
                            fast = f1;
                        }
                    }
                }
                if !matches!(ctx.arena.slot(cur).payload, ValuePayload::Nil) {
                    return Err(ArrivalError::type_error(
                        "proper list",
                        ctx.arena.kind(cur).as_str(),
                        format!(
                            "append: expected proper list, got improper list (tail {})",
                            ctx.arena.kind(cur).as_str()
                        ),
                    ));
                }
                if ctx.prov_armed {
                    let tail_p = ctx.arena.prov(cur);
                    if tail_p != arrival_core::EMPTY_PROVENANCE {
                        prefix_spine_prov = ctx.arena.prov.union(prefix_spine_prov, tail_p);
                    }
                }
            }
            let last = args[args.len() - 1];
            let res = if prefix.is_empty() {
                if ctx.prov_armed && prefix_spine_prov != arrival_core::EMPTY_PROVENANCE {
                    ctx.arena.merge_provenance(last, prefix_spine_prov)
                } else {
                    last
                }
            } else {
                let mut cur = last;
                for &item in prefix.iter().rev() {
                    cur = ctx.arena.cons(item, cur);
                    if ctx.prov_armed && prefix_spine_prov != arrival_core::EMPTY_PROVENANCE {
                        cur = ctx.arena.merge_provenance(cur, prefix_spine_prov);
                    }
                }
                cur
            };
            Ok(NativeOutcome::Value(StampedValue::unstamped(res)))
        }),
    );

    b = b.native_pure(
        "reverse",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let slot = ctx.arena.slot(args[0]);
            if !ctx.prov_armed
                && matches!(slot.payload, ValuePayload::Pair { .. } | ValuePayload::Nil)
            {
                // Single-pass zero-Vec-allocation reverse with Floyd's cycle guard.
                let mut cur = args[0];
                let mut fast = args[0];
                let mut acc = ctx.arena.nil();
                while let Some((car, cdr)) = ctx.arena.as_pair(cur) {
                    acc = ctx.arena.cons(car, acc);
                    cur = cdr;
                    if let Some((_, f1)) = ctx.arena.as_pair(fast) {
                        if let Some((_, f2)) = ctx.arena.as_pair(f1) {
                            fast = f2;
                            if fast == cur {
                                return Err(circular_list_error("reverse"));
                            }
                        } else {
                            fast = f1;
                        }
                    }
                }
                if !matches!(ctx.arena.slot(cur).payload, ValuePayload::Nil) {
                    return Err(ArrivalError::type_error(
                        "proper list",
                        ctx.arena.kind(cur).as_str(),
                        format!(
                            "reverse: expected proper list, got improper list (tail {})",
                            ctx.arena.kind(cur).as_str()
                        ),
                    ));
                }
                return Ok(NativeOutcome::Value(StampedValue::unstamped(acc)));
            }
            let mut items = as_loose_list_elems(ctx.arena, args[0], ctx.strict, "reverse")?;
            let spine_prov = if ctx.prov_armed {
                list_spine_prov(ctx.arena, args[0])
            } else {
                arrival_core::EMPTY_PROVENANCE
            };
            items.reverse();
            let res = alloc_list_with_spine_prov(ctx.arena, &items, spine_prov, ctx.prov_armed);
            Ok(NativeOutcome::Value(StampedValue::unstamped(res)))
        }),
    );

    b = b.native_pure(
        "list-tail",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let k = as_exact_index(ctx.arena, args[1], "list-tail")?;
            let slot0 = ctx.arena.slot(args[0]);
            if matches!(slot0.payload, ValuePayload::Vector { .. })
                && (!ctx.strict || (slot0.flags & ValueFlags::BORROWED_JS_ARRAY) != 0)
            {
                let elems = ctx.arena.as_vector(args[0]).unwrap_or(&[]);
                if k <= elems.len() {
                    let tail_slice = elems[k..].to_vec();
                    let tail = ctx.arena.alloc_list(&tail_slice);
                    return Ok(NativeOutcome::Value(ctx.merge_prov(args, tail)));
                }
                return Err(ArrivalError::type_error(
                    "pair",
                    "vector",
                    format!("list-tail: index {k} out of bounds"),
                ));
            }
            let mut cur = args[0];
            for _ in 0..k {
                let Some((_, cdr)) = ctx.arena.as_pair(cur) else {
                    return Err(ArrivalError::type_error(
                        "pair",
                        ctx.arena.kind(cur).as_str(),
                        format!("list-tail: index {k} out of bounds"),
                    ));
                };
                cur = cdr;
            }
            Ok(NativeOutcome::Value(ctx.merge_prov(args, cur)))
        }),
    );

    b = b.native_pure(
        "list-ref",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let idx = as_exact_index(ctx.arena, args[1], "list-ref")?;
            let slot0 = ctx.arena.slot(args[0]);
            if matches!(slot0.payload, ValuePayload::Vector { .. })
                && (!ctx.strict || (slot0.flags & ValueFlags::BORROWED_JS_ARRAY) != 0)
            {
                let elems = ctx.arena.as_vector(args[0]).unwrap_or(&[]);
                if let Some(&val) = elems.get(idx) {
                    return Ok(NativeOutcome::Value(ctx.merge_prov(&[args[0], args[1], val], val)));
                }
                return Err(ArrivalError::type_error(
                    format!("list of length > {idx}"),
                    format!("length {}", elems.len()),
                    format!("list-ref: index {idx} out of bounds"),
                ));
            }
            let mut cur = args[0];
            for _ in 0..idx {
                let Some((_, cdr)) = ctx.arena.as_pair(cur) else {
                    return Err(ArrivalError::type_error(
                        format!("list of length > {idx}"),
                        ctx.arena.kind(cur).as_str(),
                        format!("list-ref: index {idx} out of bounds"),
                    ));
                };
                cur = cdr;
            }
            let Some((car, _)) = ctx.arena.as_pair(cur) else {
                return Err(ArrivalError::type_error(
                    format!("list of length > {idx}"),
                    ctx.arena.kind(cur).as_str(),
                    format!("list-ref: index {idx} out of bounds"),
                ));
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(&[args[0], car], car)))
        }),
    );

    b = b.native_pure(
        "list-copy",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            if is_circular_list(ctx.arena, args[0]) {
                return Err(circular_list_error("list-copy"));
            }
            let (items, tail) = ctx.arena.split_list(args[0]);
            let res = if items.is_empty() {
                tail
            } else {
                ctx.arena.alloc_improper_list(&items, tail)
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    for (name, mode) in [("memq", 0u8), ("memv", 1u8), ("member", 2u8)] {
        b = b.native_pure(
            name,
            2,
            Some(2),
            Arc::new(move |ctx, args| {
                let needle = args[0];
                if let Some(elems) = ctx.arena.as_vector(args[1]) {
                    let found_idx = elems.iter().position(|&el| match mode {
                        0 => ctx.arena.eq(el, needle),
                        1 => ctx.arena.eqv(el, needle),
                        _ => ctx.arena.equal(el, needle),
                    });
                    if let Some(i) = found_idx {
                        let tail_slice = elems[i..].to_vec();
                        let tail = ctx.arena.alloc_list(&tail_slice);
                        return Ok(NativeOutcome::Value(ctx.merge_prov(args, tail)));
                    }
                    return Ok(NativeOutcome::Value(
                        ctx.merge_prov(args, ctx.arena.bool_val(false)),
                    ));
                }
                let mut cur = args[1];
                let mut fast = Some(args[1]);
                while let Some((car, cdr)) = ctx.arena.as_pair(cur) {
                    let matched = match mode {
                        0 => ctx.arena.eq(car, needle),
                        1 => ctx.arena.eqv(car, needle),
                        _ => ctx.arena.equal(car, needle),
                    };
                    if matched {
                        return Ok(NativeOutcome::Value(ctx.merge_prov(args, cur)));
                    }
                    cur = cdr;
                    fast = fast.and_then(|f| {
                        let (_, f1) = ctx.arena.as_pair(f)?;
                        let (_, f2) = ctx.arena.as_pair(f1)?;
                        Some(f2)
                    });
                    if fast == Some(cur) {
                        return Err(circular_list_error(name));
                    }
                }
                Ok(NativeOutcome::Value(
                    ctx.merge_prov(args, ctx.arena.bool_val(false)),
                ))
            }),
        );
    }

    for (name, mode) in [("assq", 0u8), ("assv", 1u8), ("assoc", 2u8)] {
        b = b.native_pure(
            name,
            2,
            Some(2),
            Arc::new(move |ctx, args| {
                let needle = args[0];
                let mut cur = args[1];
                let mut fast = Some(args[1]);
                while let Some((car, cdr)) = ctx.arena.as_pair(cur) {
                    let Some((k, _)) = ctx.arena.as_pair(car) else {
                        return Err(ArrivalError::type_error(
                            "pair entry",
                            ctx.arena.kind(car).as_str(),
                            format!("{name}: expected alist pair"),
                        ));
                    };
                    let matched = match mode {
                        0 => ctx.arena.eq(k, needle),
                        1 => ctx.arena.eqv(k, needle),
                        _ => ctx.arena.equal(k, needle),
                    };
                    if matched {
                        return Ok(NativeOutcome::Value(ctx.merge_prov(args, car)));
                    }
                    cur = cdr;
                    fast = fast.and_then(|f| {
                        let (_, f1) = ctx.arena.as_pair(f)?;
                        let (_, f2) = ctx.arena.as_pair(f1)?;
                        Some(f2)
                    });
                    if fast == Some(cur) {
                        return Err(circular_list_error(name));
                    }
                }
                Ok(NativeOutcome::Value(
                    ctx.merge_prov(args, ctx.arena.bool_val(false)),
                ))
            }),
        );
    }

    b.build()
}
