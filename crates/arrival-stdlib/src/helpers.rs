//! Shared extraction, formatting, dict-key normalization, and door helpers for
//! `arrival-stdlib` native capability packs.

use arrival_core::{
    AExact, ArrivalError, OriginId, SchemeNumber, ValueArena, ValueFlags, ValueId, ValuePayload,
};
use arrival_eval::{EvalContext, NativeOutcome};
use arrival_semantic_model::{DoorCategory, DoorMeta};
use std::cmp::Ordering;
use std::collections::HashSet;

/// Allocation cap matching TS `op-helpers.ts` (`1 << 24`).
/// Prevents DoS allocations on size-parameterized constructors (`make-string`,
/// `make-vector`, `make-bytevector`, `make-list`).
pub(crate) const ALLOCATION_LIMIT: usize = 1 << 24;

pub(crate) fn assert_allocatable(len: usize, op: &str) -> Result<(), ArrivalError> {
    if len > ALLOCATION_LIMIT {
        return Err(ArrivalError::door_with_code(
            "E-ALLOC-LIMIT",
            format!("{op}: requested length {len} exceeds allocation limit {ALLOCATION_LIMIT}"),
        ));
    }
    Ok(())
}

/// Detect a cyclic pair spine using Floyd's tortoise-and-hare algorithm (O(n) time, O(1) space).
pub(crate) fn is_circular_list(arena: &ValueArena, id: ValueId) -> bool {
    let mut slow = id;
    let mut fast = id;
    loop {
        let Some((_, f1)) = arena.as_pair(fast) else {
            return false;
        };
        let Some((_, f2)) = arena.as_pair(f1) else {
            return false;
        };
        let Some((_, s1)) = arena.as_pair(slow) else {
            return false;
        };
        slow = s1;
        fast = f2;
        if slow == fast {
            return true;
        }
    }
}

pub(crate) fn circular_list_error(op: &str) -> ArrivalError {
    ArrivalError::type_error(
        "proper list",
        "circular list",
        format!("{op}: circular list is not allowed"),
    )
}

pub(crate) fn owned_door(owner: &str, reason: &str) -> DoorMeta {
    DoorMeta {
        category: DoorCategory::ProhibitedDynamics,
        reason: reason.to_string(),
        owner: Some(owner.to_string()),
        needs_config: None,
    }
}

pub(crate) fn as_slice_index(
    arena: &ValueArena,
    id: ValueId,
    op: &str,
) -> Result<usize, ArrivalError> {
    match arena.slot(id).payload {
        ValuePayload::Exact(e) if e.is_integer() => {
            let n = e.num();
            if n < 0 {
                return Err(ArrivalError::type_error(
                    "non-negative exact integer",
                    n.to_string(),
                    format!("{op}: index out of range: {n}"),
                ));
            }
            usize::try_from(n).map_err(|_| {
                ArrivalError::type_error(
                    "usize index",
                    n.to_string(),
                    format!("{op}: index out of range: {n}"),
                )
            })
        }
        ValuePayload::Exact(e) => Err(ArrivalError::type_error(
            "non-negative exact integer",
            e.to_string(),
            format!("{op}: index {e} out of range (expected non-negative exact integer)"),
        )),
        ValuePayload::Inexact(i) => Err(ArrivalError::type_error(
            "non-negative exact integer",
            i.to_string(),
            format!("{op}: index {i} out of range (expected non-negative exact integer)"),
        )),
        other => Err(ArrivalError::type_error(
            "non-negative exact integer",
            other.kind().as_str(),
            format!("{op}: expected exact integer, got {}", other.kind().as_str()),
        )),
    }
}

pub(crate) fn as_number(
    arena: &ValueArena,
    id: ValueId,
    op: &str,
) -> Result<SchemeNumber, ArrivalError> {
    match arena.slot(id).payload {
        ValuePayload::Exact(e) => Ok(SchemeNumber::Exact(e)),
        ValuePayload::Inexact(i) => Ok(SchemeNumber::Inexact(i)),
        other => Err(ArrivalError::type_error(
            "number",
            other.kind().as_str(),
            format!("{op}: expected number, got {}", other.kind().as_str()),
        )),
    }
}

pub(crate) fn alloc_number(arena: &mut ValueArena, num: SchemeNumber) -> ValueId {
    match num {
        SchemeNumber::Exact(e) => arena.alloc_exact(e),
        SchemeNumber::Inexact(i) => arena.alloc_inexact(i),
    }
}

pub(crate) fn as_exact_int(
    arena: &ValueArena,
    id: ValueId,
    op: &str,
) -> Result<i64, ArrivalError> {
    let Some(e) = arena.as_exact(id) else {
        return Err(ArrivalError::type_error(
            "exact integer",
            arena.kind(id).as_str(),
            format!("{op}: expected exact integer, got {}", arena.kind(id).as_str()),
        ));
    };
    if !e.is_integer() {
        return Err(ArrivalError::type_error(
            "exact integer",
            e.to_string(),
            format!("{op}: expected exact integer, got {e}"),
        ));
    }
    Ok(e.num())
}

pub(crate) fn as_exact_index(
    arena: &ValueArena,
    id: ValueId,
    op: &str,
) -> Result<usize, ArrivalError> {
    let n = as_exact_int(arena, id, op)?;
    if n < 0 {
        return Err(ArrivalError::type_error(
            "non-negative exact integer",
            n.to_string(),
            format!("{op}: index out of range: {n}"),
        ));
    }
    usize::try_from(n).map_err(|_| {
        ArrivalError::type_error(
            "usize index",
            n.to_string(),
            format!("{op}: index too large: {n}"),
        )
    })
}

pub(crate) fn as_u8(arena: &ValueArena, id: ValueId, op: &str) -> Result<u8, ArrivalError> {
    let n = as_exact_int(arena, id, op)?;
    u8::try_from(n).map_err(|_| {
        ArrivalError::type_error(
            "byte (0..=255)",
            n.to_string(),
            format!("{op}: expected byte integer in 0..=255, got {n}"),
        )
    })
}

pub(crate) fn require_string<'a>(
    arena: &'a ValueArena,
    id: ValueId,
    op: &str,
) -> Result<&'a str, ArrivalError> {
    arena.as_string(id).ok_or_else(|| {
        ArrivalError::type_error(
            "string",
            arena.kind(id).as_str(),
            format!("{op}: expected string, got {}", arena.kind(id).as_str()),
        )
    })
}

pub(crate) fn require_char(
    arena: &ValueArena,
    id: ValueId,
    op: &str,
) -> Result<char, ArrivalError> {
    arena.as_char(id).ok_or_else(|| {
        ArrivalError::type_error(
            "char",
            arena.kind(id).as_str(),
            format!("{op}: expected char, got {}", arena.kind(id).as_str()),
        )
    })
}

pub(crate) fn require_vector(
    arena: &ValueArena,
    id: ValueId,
    op: &str,
) -> Result<Vec<ValueId>, ArrivalError> {
    arena.as_vector(id).map(|s| s.to_vec()).ok_or_else(|| {
        ArrivalError::type_error(
            "vector",
            arena.kind(id).as_str(),
            format!("{op}: expected vector, got {}", arena.kind(id).as_str()),
        )
    })
}

pub(crate) fn require_bytevector(
    arena: &ValueArena,
    id: ValueId,
    op: &str,
) -> Result<Vec<u8>, ArrivalError> {
    arena.as_bytevector(id).map(|s| s.to_vec()).ok_or_else(|| {
        ArrivalError::type_error(
            "bytevector",
            arena.kind(id).as_str(),
            format!("{op}: expected bytevector, got {}", arena.kind(id).as_str()),
        )
    })
}

pub(crate) fn carrier_phrase(arena: &ValueArena, id: ValueId) -> &'static str {
    match arena.slot(id).payload {
        ValuePayload::Pair { .. } => "a pair/list",
        ValuePayload::Vector { .. } => "a vector",
        ValuePayload::String(_) => "a string",
        ValuePayload::Exact(_) | ValuePayload::Inexact(_) => "a number",
        ValuePayload::Nil => "'() (empty list)",
        ValuePayload::Lambda(_) | ValuePayload::NativeProc(_) | ValuePayload::HostProc(_) => {
            "a procedure"
        }
        _ => "a foreign/membrane value",
    }
}

pub(crate) fn require_dict_guarded<'a>(
    arena: &'a ValueArena,
    id: ValueId,
    op: &str,
) -> Result<&'a [(ValueId, ValueId)], ArrivalError> {
    arena.as_dict(id).ok_or_else(|| {
        let carrier = carrier_phrase(arena, id);
        ArrivalError::type_error(
            "dict",
            carrier,
            format!(
                "{op}: expected a dict (native {{…}} / (dict …) record), got {carrier} — {op} guards the dict shape so a wrong-shaped argument fails loudly instead of silently reading nil; use @ for an origin-agnostic read across dict/array/foreign values instead"
            ),
        )
    })
}

pub(crate) fn require_dict(
    arena: &ValueArena,
    id: ValueId,
    op: &str,
) -> Result<Vec<(ValueId, ValueId)>, ArrivalError> {
    require_dict_guarded(arena, id, op).map(|s| s.to_vec())
}

pub(crate) fn require_proper_list(
    arena: &ValueArena,
    id: ValueId,
    op: &str,
) -> Result<Vec<ValueId>, ArrivalError> {
    if (arena.slot(id).flags & ValueFlags::BORROWED_JS_ARRAY) != 0 {
        if let Some(elems) = arena.as_vector(id) {
            return Ok(elems.to_vec());
        }
    }
    if is_circular_list(arena, id) {
        return Err(circular_list_error(op));
    }
    let (items, tail) = arena.split_list(id);
    if !matches!(arena.slot(tail).payload, ValuePayload::Nil) {
        return Err(ArrivalError::type_error(
            "proper list",
            arena.kind(tail).as_str(),
            format!(
                "{op}: expected proper list, got improper list (tail {})",
                arena.kind(tail).as_str()
            ),
        ));
    }
    Ok(items)
}

/// Unified list-like element extractor agreeing across lists, loose-mode vectors,
/// and borrowed JS array vectors.
pub(crate) fn as_loose_list_elems(
    arena: &ValueArena,
    id: ValueId,
    strict: bool,
    op: &str,
) -> Result<Vec<ValueId>, ArrivalError> {
    let slot = arena.slot(id);
    if let ValuePayload::Vector { .. } = slot.payload {
        if !strict || (slot.flags & ValueFlags::BORROWED_JS_ARRAY) != 0 {
            return Ok(arena.as_vector(id).unwrap_or(&[]).to_vec());
        }
    }
    require_proper_list(arena, id, op)
}

/// Collect the structural spine provenance of a proper list (union of all pair cells
/// plus the `Nil` terminator) or a vector (`arena.prov(head)`).
pub(crate) fn list_spine_prov(
    arena: &mut ValueArena,
    head: ValueId,
) -> arrival_core::ProvSetId {
    if matches!(arena.slot(head).payload, ValuePayload::Vector { .. }) {
        return arena.prov(head);
    }
    let mut acc = arrival_core::EMPTY_PROVENANCE;
    let mut cur = head;
    let mut steps = 0usize;
    let max_steps = arena.slot_count().saturating_add(1);
    while let Some((_, cdr)) = arena.as_pair(cur) {
        let p = arena.prov(cur);
        if p != arrival_core::EMPTY_PROVENANCE {
            acc = arena.prov.union(acc, p);
        }
        cur = cdr;
        steps += 1;
        if steps > max_steps {
            break;
        }
    }
    let tail_p = arena.prov(cur);
    if tail_p != arrival_core::EMPTY_PROVENANCE {
        acc = arena.prov.union(acc, tail_p);
    }
    acc
}

/// Allocate a proper list whose spine cells and `Nil` terminator all carry `spine_prov`.
pub(crate) fn alloc_list_with_spine_prov(
    arena: &mut ValueArena,
    items: &[ValueId],
    spine_prov: arrival_core::ProvSetId,
    prov_armed: bool,
) -> ValueId {
    let mut cur = if prov_armed && spine_prov != arrival_core::EMPTY_PROVENANCE {
        arena.merge_provenance(ValueArena::NIL_ID, spine_prov)
    } else {
        ValueArena::NIL_ID
    };
    for &item in items.iter().rev() {
        cur = arena.cons(item, cur);
        if prov_armed && spine_prov != arrival_core::EMPTY_PROVENANCE {
            cur = arena.merge_provenance(cur, spine_prov);
        }
    }
    cur
}

pub(crate) fn optional_slice_bounds(
    arena: &ValueArena,
    args: &[ValueId],
    len: usize,
    start_idx: usize,
    op: &str,
) -> Result<(usize, usize), ArrivalError> {
    let start = if args.len() > start_idx {
        as_slice_index(arena, args[start_idx], op)?
    } else {
        0
    };
    let end = if args.len() > start_idx + 1 {
        as_slice_index(arena, args[start_idx + 1], op)?
    } else {
        len
    };
    if start > end || end > len {
        return Err(ArrivalError::type_error(
            format!("0 <= start <= end <= {len}"),
            format!("start={start}, end={end}"),
            format!("{op}: slice bounds [{start}, {end}) out of range for length {len}"),
        ));
    }
    Ok((start, end))
}

pub(crate) fn dict_key_name<'a>(arena: &'a ValueArena, id: ValueId) -> Option<&'a str> {
    match arena.slot(id).payload {
        ValuePayload::Keyword(sym) | ValuePayload::Symbol(sym) => Some(arena.symbol_name(sym)),
        ValuePayload::String(_) => arena
            .as_string(id)
            .map(|s| s.strip_prefix(':').unwrap_or(s)),
        _ => None,
    }
}

/// Propagate a binary `ValueExtension` hook across `args` when `args.len() >= 2`.
pub(crate) fn propagate_nary_ext(
    ctx: &mut EvalContext<'_>,
    op: &str,
    args: &[ValueId],
    result: ValueId,
) {
    if args.len() < 2 {
        return;
    }
    if args.len() == 2 {
        ctx.propagate_binary_ext(op, args[0], args[1], result);
        return;
    }
    let Some(mut acc) = ctx.arena.extension_of(args[0]).cloned() else {
        return;
    };
    for &arg in &args[1..] {
        let Some(rhs) = ctx.arena.extension_of(arg).cloned() else {
            return;
        };
        let Some(next) = ctx.extensions.propagate_binary(op, &acc, &rhs) else {
            return;
        };
        acc = next;
    }
    ctx.arena.attach_extension(result, acc);
}

pub(crate) fn dict_key_matches(arena: &ValueArena, candidate: ValueId, key: ValueId) -> bool {
    if arena.equal(candidate, key) {
        return true;
    }
    if let (Some(a), Some(b)) = (dict_key_name(arena, candidate), dict_key_name(arena, key)) {
        return a == b;
    }
    false
}

pub(crate) fn dict_assoc_entries(
    arena: &ValueArena,
    existing: Vec<(ValueId, ValueId)>,
    pairs: &[(ValueId, ValueId)],
) -> Vec<(ValueId, ValueId)> {
    let mut updated = existing;
    for &(key, val) in pairs {
        if let Some(slot) = updated
            .iter_mut()
            .find(|(k, _)| dict_key_matches(arena, *k, key))
        {
            slot.1 = val;
        } else {
            updated.push((key, val));
        }
    }
    updated
}

fn loose_pair_cmp(
    arena: &ValueArena,
    a: ValueId,
    b: ValueId,
    op: &str,
) -> Result<Option<Ordering>, ArrivalError> {
    let a_nil = matches!(arena.slot(a).payload, ValuePayload::Nil);
    let b_nil = matches!(arena.slot(b).payload, ValuePayload::Nil);
    if a_nil || b_nil {
        return Ok(Some(match (a_nil, b_nil) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            _ => unreachable!(),
        }));
    }
    match (arena.slot(a).payload, arena.slot(b).payload) {
        (ValuePayload::Exact(ea), ValuePayload::Exact(eb)) => {
            Ok(SchemeNumber::Exact(ea).numeric_cmp(SchemeNumber::Exact(eb)))
        }
        (ValuePayload::Exact(ea), ValuePayload::Inexact(ib)) => {
            Ok(SchemeNumber::Exact(ea).numeric_cmp(SchemeNumber::Inexact(ib)))
        }
        (ValuePayload::Inexact(ia), ValuePayload::Exact(eb)) => {
            Ok(SchemeNumber::Inexact(ia).numeric_cmp(SchemeNumber::Exact(eb)))
        }
        (ValuePayload::Inexact(ia), ValuePayload::Inexact(ib)) => {
            Ok(SchemeNumber::Inexact(ia).numeric_cmp(SchemeNumber::Inexact(ib)))
        }
        (ValuePayload::String(_), ValuePayload::String(_)) => {
            let sa = arena.as_string(a).unwrap_or("");
            let sb = arena.as_string(b).unwrap_or("");
            Ok(Some(sa.cmp(sb)))
        }
        (ValuePayload::Char(ca), ValuePayload::Char(cb)) => Ok(Some(ca.cmp(&cb))),
        (ValuePayload::Symbol(sa), ValuePayload::Symbol(sb)) => {
            Ok(Some(arena.symbol_name(sa).cmp(arena.symbol_name(sb))))
        }
        (pa, pb) => Err(ArrivalError::type_error(
            "comparable values of the same order",
            format!("{} and {}", pa.kind().as_str(), pb.kind().as_str()),
            format!(
                "{op}: cannot compare {} and {} — incompatible types",
                pa.kind().as_str(),
                pb.kind().as_str()
            ),
        )),
    }
}

pub(crate) fn apply_numeric_cmp(
    ctx: &mut EvalContext<'_>,
    args: &[ValueId],
    op: &str,
    pred: fn(Ordering) -> bool,
) -> Result<NativeOutcome, ArrivalError> {
    if ctx.strict {
        let mut prev = as_number(ctx.arena, args[0], op)?;
        let mut ok = true;
        for &arg in &args[1..] {
            let cur = as_number(ctx.arena, arg, op)?;
            match prev.numeric_cmp(cur) {
                Some(ord) if pred(ord) => prev = cur,
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        let res = ctx.arena.bool_val(ok);
        return Ok(NativeOutcome::Value(ctx.merge_prov(args, res)));
    }
    let has_nil = args
        .iter()
        .any(|&id| matches!(ctx.arena.slot(id).payload, ValuePayload::Nil));
    if op == "=" {
        if has_nil {
            let all_nil = args
                .iter()
                .all(|&id| matches!(ctx.arena.slot(id).payload, ValuePayload::Nil));
            let res = ctx.arena.bool_val(all_nil);
            return Ok(NativeOutcome::Value(ctx.merge_prov(args, res)));
        }
        let mut prev = as_number(ctx.arena, args[0], op)?;
        let mut ok = true;
        for &arg in &args[1..] {
            let cur = as_number(ctx.arena, arg, op)?;
            match prev.numeric_cmp(cur) {
                Some(ord) if pred(ord) => prev = cur,
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        let res = ctx.arena.bool_val(ok);
        return Ok(NativeOutcome::Value(ctx.merge_prov(args, res)));
    }
    let mut ok = true;
    for pair in args.windows(2) {
        match loose_pair_cmp(ctx.arena, pair[0], pair[1], op)? {
            Some(ord) if pred(ord) => {}
            _ => {
                ok = false;
                break;
            }
        }
    }
    let res = ctx.arena.bool_val(ok);
    Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
}

pub(crate) fn apply_cxr(
    ctx: &mut EvalContext<'_>,
    args: &[ValueId],
    ops: &[char],
    name: &str,
) -> Result<NativeOutcome, ArrivalError> {
    let mut cur = args[0];
    let mut sources = Vec::with_capacity(ops.len() + 1);
    sources.push(args[0]);
    for &ch in ops.iter().rev() {
        match ctx.arena.slot(cur).payload {
            ValuePayload::Pair { car, cdr } => {
                cur = if ch == 'a' { car } else { cdr };
                sources.push(cur);
            }
            ValuePayload::Nil if !ctx.strict => {
                cur = ctx.arena.nil();
            }
            ValuePayload::Vector { .. } if !ctx.strict => {
                let flags = ctx.arena.slot(cur).flags;
                let elems = ctx.arena.as_vector(cur).unwrap_or(&[]).to_vec();
                cur = if ch == 'a' {
                    elems.first().copied().unwrap_or_else(|| ctx.arena.nil())
                } else if elems.len() <= 1 {
                    ctx.arena.nil()
                } else {
                    ctx.arena.alloc_vector(&elems[1..], flags)
                };
                sources.push(cur);
            }
            other => {
                return Err(ArrivalError::type_error(
                    "pair",
                    other.kind().as_str(),
                    format!("{name}: not a pair (expected pair, got {})", other.kind().as_str()),
                ));
            }
        }
    }
    Ok(NativeOutcome::Value(ctx.merge_prov(&sources, cur)))
}

pub(crate) fn add_exact_delta(
    ctx: &mut EvalContext<'_>,
    args: &[ValueId],
    delta: i64,
    op: &str,
) -> Result<NativeOutcome, ArrivalError> {
    let n = as_number(ctx.arena, args[0], op)?;
    let d = SchemeNumber::Exact(AExact::from_int(delta)?);
    let res = alloc_number(ctx.arena, n.add(d)?);
    Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
}

pub(crate) fn format_datum_display(arena: &ValueArena, id: ValueId) -> String {
    let mut active = HashSet::new();
    format_datum_display_inner(arena, id, &mut active)
}

fn format_datum_display_inner(
    arena: &ValueArena,
    id: ValueId,
    active: &mut HashSet<OriginId>,
) -> String {
    let slot = arena.slot(id);
    match slot.payload {
        ValuePayload::String(_) => arena.as_string(id).unwrap_or("").to_owned(),
        ValuePayload::Char(c) => c.to_string(),
        ValuePayload::Pair { .. } => {
            if !active.insert(slot.origin) {
                return "#<cycle>".to_owned();
            }
            let mut out = String::from("(");
            let mut cur = id;
            let mut first = true;
            let mut visited_spine = vec![slot.origin];
            while let Some((car, cdr)) = arena.as_pair(cur) {
                if !first {
                    let cur_origin = arena.origin(cur);
                    if !active.insert(cur_origin) {
                        out.push_str(" . #<cycle>)");
                        for o in visited_spine {
                            active.remove(&o);
                        }
                        return out;
                    }
                    visited_spine.push(cur_origin);
                    out.push(' ');
                }
                first = false;
                out.push_str(&format_datum_display_inner(arena, car, active));
                cur = cdr;
            }
            if !matches!(arena.slot(cur).payload, ValuePayload::Nil) {
                out.push_str(" . ");
                out.push_str(&format_datum_display_inner(arena, cur, active));
            }
            out.push(')');
            for o in visited_spine {
                active.remove(&o);
            }
            out
        }
        ValuePayload::Vector { .. } => {
            if !active.insert(slot.origin) {
                return "#<cycle>".to_owned();
            }
            let elems = arena.as_vector(id).unwrap_or(&[]);
            let mut out = String::from("#(");
            for (i, &e) in elems.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                out.push_str(&format_datum_display_inner(arena, e, active));
            }
            out.push(')');
            active.remove(&slot.origin);
            out
        }
        ValuePayload::Nil => "()".to_owned(),
        _ => arena.format_datum(id),
    }
}

pub(crate) fn format_datum_write(arena: &ValueArena, id: ValueId) -> String {
    arena.format_datum(id)
}

pub(crate) fn format_int_radix(n: i64, radix: u32) -> String {
    let mut mag = n.unsigned_abs();
    if mag == 0 {
        return "0".to_owned();
    }
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let base = u64::from(radix);
    let mut buf = Vec::new();
    while mag > 0 {
        let d = (mag % base) as usize;
        buf.push(DIGITS[d] as char);
        mag /= base;
    }
    if n < 0 {
        buf.push('-');
    }
    buf.into_iter().rev().collect()
}

pub(crate) fn format_float_radix(x: f64, radix: u32) -> String {
    if radix == 10 {
        return format!("{x}");
    }
    if x.is_nan() {
        return "+nan.0".to_owned();
    }
    if x.is_infinite() {
        return if x.is_sign_negative() {
            "-inf.0".to_owned()
        } else {
            "+inf.0".to_owned()
        };
    }
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let base = f64::from(radix);
    let mut out = String::new();
    if x.is_sign_negative() {
        out.push('-');
    }
    let abs = x.abs();
    let int_part = abs.trunc();
    let mut frac = abs - int_part;
    if int_part == 0.0 {
        out.push('0');
    } else {
        let mut q = int_part;
        let mut buf = Vec::new();
        while q > 0.0 {
            let rem = (q % base) as usize;
            buf.push(DIGITS[rem] as char);
            q = (q / base).trunc();
        }
        out.extend(buf.into_iter().rev());
    }
    if frac > 0.0 {
        out.push('.');
        let max_digits = if radix == 2 { 53 } else { 32 };
        for _ in 0..max_digits {
            if frac <= 0.0 {
                break;
            }
            frac *= base;
            let digit = frac.trunc() as usize;
            out.push(DIGITS[digit.min(radix as usize - 1)] as char);
            frac -= digit as f64;
        }
    }
    out
}

pub(crate) fn require_len_i64(len: usize, op: &str) -> Result<i64, ArrivalError> {
    i64::try_from(len)
        .map_err(|_| ArrivalError::numeric_overflow(op, format!("{op}: length {len} exceeds i64")))
}

/// Single-character Unicode case-folding per R7RS §6.6 (`char-foldcase`).
pub(crate) fn unicode_fold_char(c: char) -> char {
    match c {
        // Latin small letter long s -> 's'
        '\u{017F}' => 's',
        // Greek final sigma -> medial sigma
        '\u{03C2}' | '\u{03A3}' => '\u{03C3}',
        // Kelvin sign -> 'k'
        '\u{212A}' => 'k',
        // Angstrom sign -> 'å'
        '\u{212B}' => '\u{00E5}',
        _ => c.to_lowercase().next().unwrap_or(c),
    }
}

/// Full Unicode case-folding per R7RS §6.7 (`string-foldcase`).
pub(crate) fn unicode_fold_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            // Sharp s / capital sharp s -> "ss"
            '\u{00DF}' | '\u{1E9E}' => out.push_str("ss"),
            // Latin capital letter I with dot above -> "i" + combining dot above
            '\u{0130}' => out.push_str("i\u{0307}"),
            // Latin small letter long s -> 's'
            '\u{017F}' => out.push('s'),
            // Greek sigma / final sigma -> medial lowercase sigma (U+03C3)
            '\u{03A3}' | '\u{03C2}' => out.push('\u{03C3}'),
            // Kelvin sign -> 'k'
            '\u{212A}' => out.push('k'),
            // Angstrom sign -> 'å'
            '\u{212B}' => out.push('\u{00E5}'),
            // Armenian small ligatures
            '\u{FB13}' => out.push_str("\u{0574}\u{0576}"),
            '\u{FB14}' => out.push_str("\u{0574}\u{0565}"),
            '\u{FB15}' => out.push_str("\u{0574}\u{056B}"),
            '\u{FB16}' => out.push_str("\u{057E}\u{0576}"),
            '\u{FB17}' => out.push_str("\u{0574}\u{056D}"),
            // Latin small ligatures
            '\u{FB00}' => out.push_str("ff"),
            '\u{FB01}' => out.push_str("fi"),
            '\u{FB02}' => out.push_str("fl"),
            '\u{FB03}' => out.push_str("ffi"),
            '\u{FB04}' => out.push_str("ffl"),
            '\u{FB05}' | '\u{FB06}' => out.push_str("st"),
            _ => {
                for lc in c.to_lowercase() {
                    out.push(lc);
                }
            }
        }
    }
    out
}

pub(crate) fn cmp_str_chain(
    ctx: &mut EvalContext<'_>,
    args: &[ValueId],
    op: &str,
    ci: bool,
    pred: fn(Ordering) -> bool,
) -> Result<NativeOutcome, ArrivalError> {
    let mut prev = require_string(ctx.arena, args[0], op)?.to_owned();
    if ci {
        prev = unicode_fold_string(&prev);
    }
    let mut ok = true;
    for &arg in &args[1..] {
        let raw = require_string(ctx.arena, arg, op)?;
        let cur = if ci {
            unicode_fold_string(raw)
        } else {
            raw.to_owned()
        };
        if pred(prev.cmp(&cur)) {
            prev = cur;
        } else {
            ok = false;
            break;
        }
    }
    let res = ctx.arena.bool_val(ok);
    Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
}

pub(crate) fn cmp_char_chain(
    ctx: &mut EvalContext<'_>,
    args: &[ValueId],
    op: &str,
    ci: bool,
    pred: fn(Ordering) -> bool,
) -> Result<NativeOutcome, ArrivalError> {
    let fold = |c: char| if ci { unicode_fold_char(c) } else { c };
    let mut prev = fold(require_char(ctx.arena, args[0], op)?);
    let mut ok = true;
    for &arg in &args[1..] {
        let cur = fold(require_char(ctx.arena, arg, op)?);
        if pred(prev.cmp(&cur)) {
            prev = cur;
        } else {
            ok = false;
            break;
        }
    }
    let res = ctx.arena.bool_val(ok);
    Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
}
