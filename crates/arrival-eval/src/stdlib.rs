//! Built-in Arrival Scheme core capability (`scheme/core`).
//!
//! Registers pure R7RS/Arrival primitives with `ValueExtension` algebraic/drop hooks,
//! provenance unioning (P10/P11), and prohibited-dynamics doors (`set!`, `set-car!`,
//! `set-cdr!`, `vector-set!`, `string-set!`, `call/cc`, `dynamic-wind`).

use crate::capability::{EvalContext, NativeOutcome, RustCapability, StampedValue};
use arrival_core::{
    AExact, AInexact, ArrivalError, SchemeNumber, ValueArena, ValueFlags, ValueId, ValuePayload,
    parse_scheme_number_with_radix,
};
use arrival_semantic_model::{DoorCategory, DoorMeta, RefPolicy, SymbolContractManifest};
use std::cmp::Ordering;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

fn prohibited_door(reason: &str) -> DoorMeta {
    DoorMeta {
        category: DoorCategory::ProhibitedDynamics,
        reason: reason.to_string(),
        owner: Some("arrival-eval".to_string()),
        needs_config: None,
    }
}

fn as_number(arena: &ValueArena, id: ValueId, op: &str) -> Result<SchemeNumber, ArrivalError> {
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

fn alloc_number(arena: &mut ValueArena, num: SchemeNumber) -> ValueId {
    match num {
        SchemeNumber::Exact(e) => arena.alloc_exact(e),
        SchemeNumber::Inexact(i) => arena.alloc_inexact(i),
    }
}

fn as_exact_index(arena: &ValueArena, id: ValueId, op: &str) -> Result<usize, ArrivalError> {
    let Some(e) = arena.as_exact(id) else {
        return Err(ArrivalError::type_error(
            "exact integer",
            arena.kind(id).as_str(),
            format!("{op}: index must be an exact non-negative integer"),
        ));
    };
    if !e.is_integer() || e.is_negative() {
        return Err(ArrivalError::type_error(
            "non-negative exact integer",
            e.to_string(),
            format!("{op}: index out of range: {e}"),
        ));
    }
    usize::try_from(e.num()).map_err(|_| {
        ArrivalError::type_error("usize index", e.to_string(), format!("{op}: index too large"))
    })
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

fn apply_numeric_cmp(
    ctx: &mut EvalContext<'_>,
    args: &[ValueId],
    op: &str,
    pred: fn(Ordering) -> bool,
) -> Result<NativeOutcome, ArrivalError> {
    if args.len() < 2 {
        return Err(ArrivalError::type_error(
            "at least 2 numbers",
            format!("{} argument(s)", args.len()),
            format!("{op}: expected at least 2 arguments"),
        ));
    }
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

fn apply_cxr(
    ctx: &mut EvalContext<'_>,
    args: &[ValueId],
    ops: &[char],
    name: &str,
) -> Result<NativeOutcome, ArrivalError> {
    let mut cur = args[0];
    let mut sources = vec![args[0]];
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
                    format!("{name}: expected pair, got {}", other.kind().as_str()),
                ));
            }
        }
    }
    Ok(NativeOutcome::Value(ctx.merge_prov(&sources, cur)))
}

fn dict_key_matches(arena: &ValueArena, candidate: ValueId, key: ValueId) -> bool {
    if arena.equal(candidate, key) {
        return true;
    }
    match (arena.slot(candidate).payload, arena.slot(key).payload) {
        (ValuePayload::Keyword(ks), ValuePayload::String(_)) => {
            arena.as_string(key) == Some(arena.symbol_name(ks))
        }
        (ValuePayload::String(_), ValuePayload::Keyword(ks)) => {
            arena.as_string(candidate) == Some(arena.symbol_name(ks))
        }
        _ => false,
    }
}

fn stub_trampoline_builtin(name: &'static str) -> crate::capability::NativeFn {
    Arc::new(move |_ctx, _args| {
        Err(ArrivalError::door_with_code(
            "E-INTERNAL-BUILTIN",
            format!("builtin '{name}' must be dispatched by the trampoline evaluator"),
        ))
    })
}

/// Build the default `scheme/core` [`RustCapability`] containing Arrival's pure
/// primitives, predicates, container ops, exception doors, and prohibited-dynamics doors.
pub fn core_capability() -> RustCapability {
    let mut b = RustCapability::define("scheme/core");

    for kw in [
        "define",
        "define-syntax",
        "define-syntax-rule",
        "lambda",
        "case-lambda",
        "if",
        "cond",
        "case",
        "when",
        "unless",
        "and",
        "or",
        "let",
        "let*",
        "letrec",
        "letrec*",
        "let-syntax",
        "letrec-syntax",
        "do",
        "begin",
        "quote",
        "quasiquote",
        "unquote",
        "unquote-splicing",
        "else",
        "=>",
        "guard",
        "try",
        "catch",
        "finally",
        "delay",
        "delay-force",
        "force",
    ] {
        b = b.keyword(kw);
    }

    for kw in [
        "lambda",
        "let",
        "let*",
        "letrec",
        "letrec*",
        "cond",
        "case",
        "when",
        "unless",
        "and",
        "or",
        "begin",
        "if",
        "quote",
        "quasiquote",
        "do",
        "while",
        "try",
        "guard",
        "define",
        "case-lambda",
    ] {
        b = b.kernel_keyword(kw);
    }

    // Prohibited dynamics doors (Wave 0 / membrane law).
    for (name, reason) in [
        ("set!", "mutable variable assignment is prohibited in Arrival"),
        ("set-car!", "pair mutation is prohibited in Arrival; construct a new pair with cons"),
        ("set-cdr!", "pair mutation is prohibited in Arrival; construct a new pair with cons"),
        ("vector-set!", "vector mutation is prohibited in Arrival"),
        ("string-set!", "string mutation is prohibited in Arrival"),
        ("call/cc", "first-class continuations (call/cc) are prohibited in Arrival"),
        (
            "call-with-current-continuation",
            "first-class continuations (call/cc) are prohibited in Arrival",
        ),
        ("dynamic-wind", "dynamic-wind is prohibited in Arrival; use try/finally or guard"),
    ] {
        b = b.door(name, prohibited_door(reason));
    }

    let gensym_counter = Arc::new(AtomicU64::new(0));
    b = b.native_pure(
        "gensym",
        0,
        Some(1),
        Arc::new(move |ctx, args| {
            let prefix = match args.first() {
                None => "g".to_string(),
                Some(&v) => {
                    if let Some(s) = ctx.arena.as_string(v) {
                        s.to_owned()
                    } else if let Some(sym) = ctx.arena.as_symbol(v) {
                        ctx.arena.symbol_name(sym).to_owned()
                    } else {
                        return Err(ArrivalError::type_error(
                            "string or symbol",
                            ctx.arena.kind(v).as_str(),
                            "gensym: optional hint must be a string or symbol",
                        ));
                    }
                }
            };
            let n = gensym_counter.fetch_add(1, AtomicOrdering::Relaxed);
            let sym_name = format!("__gensym_{prefix}_{n}");
            let sym_id = ctx.arena.intern_symbol(&sym_name);
            let out = ctx.arena.alloc_symbol_id(sym_id);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, out)))
        }),
    );

    // Arithmetic.
    b = b.native_pure(
        "+",
        0,
        None,
        Arc::new(|ctx, args| {
            let mut acc = SchemeNumber::Exact(AExact::ZERO);
            for &arg in args {
                acc = acc.add(as_number(ctx.arena, arg, "+")?)?;
            }
            let res = alloc_number(ctx.arena, acc);
            if args.len() == 2 {
                ctx.propagate_binary_ext("+", args[0], args[1], res);
            }
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "-",
        1,
        None,
        Arc::new(|ctx, args| {
            let first = as_number(ctx.arena, args[0], "-")?;
            let acc = if args.len() == 1 {
                first.neg()?
            } else {
                let mut a = first;
                for &arg in &args[1..] {
                    a = a.sub(as_number(ctx.arena, arg, "-")?)?;
                }
                a
            };
            let res = alloc_number(ctx.arena, acc);
            if args.len() == 1 {
                ctx.propagate_unary_ext("-", args[0], res);
            } else if args.len() == 2 {
                ctx.propagate_binary_ext("-", args[0], args[1], res);
            }
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "*",
        0,
        None,
        Arc::new(|ctx, args| {
            let mut acc = SchemeNumber::Exact(AExact::ONE);
            for &arg in args {
                acc = acc.mul(as_number(ctx.arena, arg, "*")?)?;
            }
            let res = alloc_number(ctx.arena, acc);
            if args.len() == 2 {
                ctx.propagate_binary_ext("*", args[0], args[1], res);
            }
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "/",
        1,
        None,
        Arc::new(|ctx, args| {
            let first = as_number(ctx.arena, args[0], "/")?;
            let acc = if args.len() == 1 {
                SchemeNumber::Exact(AExact::ONE).div(first)?
            } else {
                let mut a = first;
                for &arg in &args[1..] {
                    a = a.div(as_number(ctx.arena, arg, "/")?)?;
                }
                a
            };
            let res = alloc_number(ctx.arena, acc);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "quotient",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let a = as_number(ctx.arena, args[0], "quotient")?;
            let c = as_number(ctx.arena, args[1], "quotient")?;
            let res = alloc_number(ctx.arena, a.quotient(c)?);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "remainder",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let a = as_number(ctx.arena, args[0], "remainder")?;
            let c = as_number(ctx.arena, args[1], "remainder")?;
            let res = alloc_number(ctx.arena, a.remainder(c)?);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "modulo",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let a = as_number(ctx.arena, args[0], "modulo")?;
            let c = as_number(ctx.arena, args[1], "modulo")?;
            let res = alloc_number(ctx.arena, a.modulo(c)?);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "abs",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let a = as_number(ctx.arena, args[0], "abs")?;
            let res = alloc_number(ctx.arena, a.abs()?);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "min",
        1,
        None,
        Arc::new(|ctx, args| {
            let mut best = as_number(ctx.arena, args[0], "min")?;
            let mut any_inexact = best.is_inexact();
            for &arg in &args[1..] {
                let cur = as_number(ctx.arena, arg, "min")?;
                any_inexact |= cur.is_inexact();
                if best.is_nan() || cur.is_nan() {
                    best = SchemeNumber::Inexact(AInexact::NAN);
                } else if cur.numeric_cmp(best) == Some(Ordering::Less) {
                    best = cur;
                }
            }
            if any_inexact {
                best = SchemeNumber::Inexact(best.to_inexact());
            }
            let res = alloc_number(ctx.arena, best);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "max",
        1,
        None,
        Arc::new(|ctx, args| {
            let mut best = as_number(ctx.arena, args[0], "max")?;
            let mut any_inexact = best.is_inexact();
            for &arg in &args[1..] {
                let cur = as_number(ctx.arena, arg, "max")?;
                any_inexact |= cur.is_inexact();
                if best.is_nan() || cur.is_nan() {
                    best = SchemeNumber::Inexact(AInexact::NAN);
                } else if cur.numeric_cmp(best) == Some(Ordering::Greater) {
                    best = cur;
                }
            }
            if any_inexact {
                best = SchemeNumber::Inexact(best.to_inexact());
            }
            let res = alloc_number(ctx.arena, best);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "floor",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let res = alloc_number(ctx.arena, as_number(ctx.arena, args[0], "floor")?.floor()?);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "ceiling",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let res = alloc_number(ctx.arena, as_number(ctx.arena, args[0], "ceiling")?.ceiling()?);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "truncate",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let res = alloc_number(
                ctx.arena,
                as_number(ctx.arena, args[0], "truncate")?.truncate()?,
            );
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "round",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let res = alloc_number(ctx.arena, as_number(ctx.arena, args[0], "round")?.round()?);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "sqrt",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let res = alloc_number(ctx.arena, as_number(ctx.arena, args[0], "sqrt")?.sqrt()?);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "expt",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let a = as_number(ctx.arena, args[0], "expt")?;
            let e = as_number(ctx.arena, args[1], "expt")?;
            let res = alloc_number(ctx.arena, a.expt(e)?);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "gcd",
        0,
        None,
        Arc::new(|ctx, args| {
            let mut acc = SchemeNumber::Exact(AExact::ZERO);
            for &arg in args {
                acc = acc.gcd(as_number(ctx.arena, arg, "gcd")?)?;
            }
            let res = alloc_number(ctx.arena, acc);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "lcm",
        0,
        None,
        Arc::new(|ctx, args| {
            let mut acc = SchemeNumber::Exact(AExact::ONE);
            for &arg in args {
                acc = acc.lcm(as_number(ctx.arena, arg, "lcm")?)?;
            }
            let res = alloc_number(ctx.arena, acc);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "exact->inexact",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let n = as_number(ctx.arena, args[0], "exact->inexact")?;
            let res = ctx.arena.alloc_inexact(n.to_inexact());
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "inexact->exact",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let n = as_number(ctx.arena, args[0], "inexact->exact")?;
            let res = ctx.arena.alloc_exact(n.to_exact()?);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    // Numeric comparisons.
    b = b.native_pure("=", 2, None, Arc::new(|ctx, args| apply_numeric_cmp(ctx, args, "=", |o| o == Ordering::Equal)));
    b = b.native_pure("<", 2, None, Arc::new(|ctx, args| apply_numeric_cmp(ctx, args, "<", |o| o == Ordering::Less)));
    b = b.native_pure("<=", 2, None, Arc::new(|ctx, args| apply_numeric_cmp(ctx, args, "<=", |o| o != Ordering::Greater)));
    b = b.native_pure(">", 2, None, Arc::new(|ctx, args| apply_numeric_cmp(ctx, args, ">", |o| o == Ordering::Greater)));
    b = b.native_pure(">=", 2, None, Arc::new(|ctx, args| apply_numeric_cmp(ctx, args, ">=", |o| o != Ordering::Less)));

    // Numeric predicates.
    b = b.native(
        "number?",
        1,
        Some(1),
        SymbolContractManifest::pure_fn("number?", true).with_narrows(true),
        Arc::new(|ctx, args| {
            let ok = matches!(
                ctx.arena.slot(args[0]).payload,
                ValuePayload::Exact(_) | ValuePayload::Inexact(_)
            );
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "exact?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Exact(_));
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "inexact?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Inexact(_));
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "integer?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = match ctx.arena.slot(args[0]).payload {
                ValuePayload::Exact(e) => e.is_integer(),
                ValuePayload::Inexact(i) => i.is_integer(),
                _ => false,
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "zero?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = as_number(ctx.arena, args[0], "zero?")?.is_zero();
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "positive?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let n = as_number(ctx.arena, args[0], "positive?")?;
            let ok = match n {
                SchemeNumber::Exact(e) => e.is_positive(),
                SchemeNumber::Inexact(i) => i.is_positive(),
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "negative?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let n = as_number(ctx.arena, args[0], "negative?")?;
            let ok = match n {
                SchemeNumber::Exact(e) => e.is_negative(),
                SchemeNumber::Inexact(i) => i.is_negative(),
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "even?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let n = as_number(ctx.arena, args[0], "even?")?;
            if !n.is_integer() {
                return Err(ArrivalError::type_error("integer", n.to_string(), "even?: expected integer"));
            }
            let ok = match n {
                SchemeNumber::Exact(e) => e.num() % 2 == 0,
                SchemeNumber::Inexact(i) => i.value() % 2.0 == 0.0,
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "odd?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let n = as_number(ctx.arena, args[0], "odd?")?;
            if !n.is_integer() {
                return Err(ArrivalError::type_error("integer", n.to_string(), "odd?: expected integer"));
            }
            let ok = match n {
                SchemeNumber::Exact(e) => e.num() % 2 != 0,
                SchemeNumber::Inexact(i) => i.value() % 2.0 != 0.0,
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    // `not` with ValueExtension algebraic unary propagation (e.g., JevBool flipping alternatives).
    b = b.native_pure(
        "not",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let operand = args[0];
            let flipped = !ctx.is_truthy(operand);
            let has_ext = ctx.arena.extension_of(operand).is_some();
            let res = if has_ext {
                let fresh = ctx.arena.alloc_bool_fresh(flipped);
                ctx.propagate_unary_ext("not", operand, fresh);
                fresh
            } else {
                ctx.arena.bool_val(flipped)
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "boolean?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Bool(_));
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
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

    // Pairs & lists.
    b = b.native_pure(
        "cons",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let pair = ctx.arena.cons(args[0], args[1]);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, pair)))
        }),
    );
    b = b.native(
        "car",
        1,
        Some(1),
        SymbolContractManifest::pure_fn("car", true).with_ref_policy(RefPolicy::Eta),
        Arc::new(|ctx, args| apply_cxr(ctx, args, &['a'], "car")),
    );
    b = b.native(
        "cdr",
        1,
        Some(1),
        SymbolContractManifest::pure_fn("cdr", true).with_ref_policy(RefPolicy::Eta),
        Arc::new(|ctx, args| apply_cxr(ctx, args, &['d'], "cdr")),
    );
    for (name, ops) in [
        ("caar", &['a', 'a'][..]),
        ("cadr", &['a', 'd'][..]),
        ("cdar", &['d', 'a'][..]),
        ("cddr", &['d', 'd'][..]),
        ("caddr", &['a', 'd', 'd'][..]),
        ("cadddr", &['a', 'd', 'd', 'd'][..]),
    ] {
        b = b.native_pure(name, 1, Some(1), Arc::new(move |ctx, args| apply_cxr(ctx, args, ops, name)));
    }
    b = b.native_pure(
        "list",
        0,
        None,
        Arc::new(|ctx, args| {
            let list = ctx.arena.alloc_list(args);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, list)))
        }),
    );
    b = b.native_pure(
        "length",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let (items, tail) = ctx.arena.split_list(args[0]);
            if !matches!(ctx.arena.slot(tail).payload, ValuePayload::Nil) {
                return Err(ArrivalError::type_error("proper list", ctx.arena.kind(tail).as_str(), "length: expected proper list"));
            }
            let len = i64::try_from(items.len()).map_err(|_| ArrivalError::numeric_overflow("length", "list too long"))?;
            let res = ctx.alloc_exact_i64(len)?;
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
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
            for &list_id in &args[..args.len() - 1] {
                let (items, tail) = ctx.arena.split_list(list_id);
                if !matches!(ctx.arena.slot(tail).payload, ValuePayload::Nil) {
                    return Err(ArrivalError::type_error("proper list", ctx.arena.kind(tail).as_str(), "append: expected proper list"));
                }
                prefix.extend(items);
            }
            let last = args[args.len() - 1];
            let res = if prefix.is_empty() {
                last
            } else {
                ctx.arena.alloc_improper_list(&prefix, last)
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );
    b = b.native_pure(
        "reverse",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let (mut items, tail) = ctx.arena.split_list(args[0]);
            if !matches!(ctx.arena.slot(tail).payload, ValuePayload::Nil) {
                return Err(ArrivalError::type_error("proper list", ctx.arena.kind(tail).as_str(), "reverse: expected proper list"));
            }
            items.reverse();
            let res = ctx.arena.alloc_list(&items);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );
    b = b.native_pure(
        "list-ref",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let idx = as_exact_index(ctx.arena, args[1], "list-ref")?;
            let (items, tail) = ctx.arena.split_list(args[0]);
            if idx < items.len() {
                let val = items[idx];
                Ok(NativeOutcome::Value(ctx.merge_prov(&[args[0], val], val)))
            } else {
                Err(ArrivalError::type_error(
                    format!("list of length > {idx}"),
                    format!("length {} (tail {})", items.len(), ctx.arena.kind(tail).as_str()),
                    format!("list-ref: index {idx} out of bounds"),
                ))
            }
        }),
    );
    b = b.native_pure(
        "list-tail",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let idx = as_exact_index(ctx.arena, args[1], "list-tail")?;
            let mut cur = args[0];
            for _ in 0..idx {
                let Some((_, cdr)) = ctx.arena.as_pair(cur) else {
                    return Err(ArrivalError::type_error("pair", ctx.arena.kind(cur).as_str(), format!("list-tail: index {idx} out of bounds")));
                };
                cur = cdr;
            }
            Ok(NativeOutcome::Value(ctx.merge_prov(args, cur)))
        }),
    );

    // Search helpers.
    for (name, mode) in [
        ("memq", 0u8),
        ("memv", 1u8),
        ("member", 2u8),
    ] {
        b = b.native_pure(
            name,
            2,
            Some(2),
            Arc::new(move |ctx, args| {
                let needle = args[0];
                let mut cur = args[1];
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
                }
                Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(false))))
            }),
        );
    }
    for (name, mode) in [
        ("assq", 0u8),
        ("assv", 1u8),
        ("assoc", 2u8),
    ] {
        b = b.native_pure(
            name,
            2,
            Some(2),
            Arc::new(move |ctx, args| {
                let needle = args[0];
                let mut cur = args[1];
                while let Some((car, cdr)) = ctx.arena.as_pair(cur) {
                    let Some((k, _)) = ctx.arena.as_pair(car) else {
                        return Err(ArrivalError::type_error("pair entry", ctx.arena.kind(car).as_str(), format!("{name}: expected alist pair")));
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
                }
                Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(false))))
            }),
        );
    }

    // Type predicates.
    b = b.native(
        "null?",
        1,
        Some(1),
        SymbolContractManifest::pure_fn("null?", true).with_narrows(true),
        Arc::new(|ctx, args| {
            let ok = matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Nil);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native(
        "pair?",
        1,
        Some(1),
        SymbolContractManifest::pure_fn("pair?", true).with_narrows(true),
        Arc::new(|ctx, args| {
            let ok = matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Pair { .. });
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native(
        "list?",
        1,
        Some(1),
        SymbolContractManifest::pure_fn("list?", true).with_narrows(true),
        Arc::new(|ctx, args| {
            let (_, tail) = ctx.arena.split_list(args[0]);
            let ok = matches!(ctx.arena.slot(tail).payload, ValuePayload::Nil);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "empty?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = match ctx.arena.slot(args[0]).payload {
                ValuePayload::Nil => true,
                ValuePayload::String(_) => ctx.arena.as_string(args[0]).is_some_and(str::is_empty),
                ValuePayload::Vector { len, .. } => len == 0,
                ValuePayload::Dict { len, .. } => len == 0,
                ValuePayload::Bytevector { len, .. } => len == 0,
                _ => false,
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "string?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = matches!(ctx.arena.slot(args[0]).payload, ValuePayload::String(_));
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "symbol?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Symbol(_));
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "keyword?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Keyword(_));
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "char?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Char(_));
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "vector?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Vector { .. });
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "bytevector?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Bytevector { .. });
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "dict?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = matches!(
                ctx.arena.slot(args[0]).payload,
                ValuePayload::Dict { .. } | ValuePayload::HostObject(_)
            );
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

    // Strings & conversions.
    b = b.native_pure(
        "string-length",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let Some(s) = ctx.arena.as_string(args[0]) else {
                return Err(ArrivalError::type_error("string", ctx.arena.kind(args[0]).as_str(), "string-length: expected string"));
            };
            let len = i64::try_from(s.chars().count()).map_err(|_| ArrivalError::numeric_overflow("string-length", "string too long"))?;
            let res = ctx.alloc_exact_i64(len)?;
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
                let Some(s) = ctx.arena.as_string(arg) else {
                    return Err(ArrivalError::type_error("string", ctx.arena.kind(arg).as_str(), "string-append: expected string"));
                };
                out.push_str(s);
            }
            let res = ctx.arena.alloc_string(out);
            // Deliberately drops DropOnDerive extensions (e.g. FilePath); invokes algebraic hooks if registered.
            if args.len() == 2 {
                ctx.propagate_binary_ext("string-append", args[0], args[1], res);
            }
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );
    b = b.native_pure(
        "string=?",
        2,
        None,
        Arc::new(|ctx, args| {
            let Some(first) = ctx.arena.as_string(args[0]) else {
                return Err(ArrivalError::type_error("string", ctx.arena.kind(args[0]).as_str(), "string=?: expected string"));
            };
            let mut ok = true;
            for &arg in &args[1..] {
                let Some(s) = ctx.arena.as_string(arg) else {
                    return Err(ArrivalError::type_error("string", ctx.arena.kind(arg).as_str(), "string=?: expected string"));
                };
                if s != first {
                    ok = false;
                    break;
                }
            }
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "substring",
        3,
        Some(3),
        Arc::new(|ctx, args| {
            let Some(s) = ctx.arena.as_string(args[0]) else {
                return Err(ArrivalError::type_error("string", ctx.arena.kind(args[0]).as_str(), "substring: expected string"));
            };
            let start = as_exact_index(ctx.arena, args[1], "substring")?;
            let end = as_exact_index(ctx.arena, args[2], "substring")?;
            if start > end {
                return Err(ArrivalError::type_error("start <= end", format!("{start} > {end}"), "substring: start exceeds end"));
            }
            let slice: String = s.chars().skip(start).take(end - start).collect();
            let res = ctx.arena.alloc_string(slice);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );
    b = b.native_pure(
        "number->string",
        1,
        Some(2),
        Arc::new(|ctx, args| {
            let n = as_number(ctx.arena, args[0], "number->string")?;
            let s = n.to_string();
            let res = ctx.arena.alloc_string(s);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );
    b = b.native_pure(
        "string->number",
        1,
        Some(2),
        Arc::new(|ctx, args| {
            let Some(s) = ctx.arena.as_string(args[0]) else {
                return Err(ArrivalError::type_error("string", ctx.arena.kind(args[0]).as_str(), "string->number: expected string"));
            };
            let radix = if args.len() == 2 {
                let r = as_exact_index(ctx.arena, args[1], "string->number")?;
                u32::try_from(r).unwrap_or(10)
            } else {
                10
            };
            let res = match parse_scheme_number_with_radix(s, radix) {
                Ok(n) => alloc_number(ctx.arena, n),
                Err(_) => ctx.arena.bool_val(false),
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );
    b = b.native_pure(
        "symbol->string",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let Some(sym) = ctx.arena.as_symbol(args[0]) else {
                return Err(ArrivalError::type_error("symbol", ctx.arena.kind(args[0]).as_str(), "symbol->string: expected symbol"));
            };
            let name = ctx.arena.symbol_name(sym).to_owned();
            let res = ctx.arena.alloc_string(name);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );
    b = b.native_pure(
        "string->symbol",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let Some(s) = ctx.arena.as_string(args[0]) else {
                return Err(ArrivalError::type_error("string", ctx.arena.kind(args[0]).as_str(), "string->symbol: expected string"));
            };
            let s = s.to_owned();
            let res = ctx.arena.alloc_symbol(&s);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );
    b = b.native_pure(
        "keyword->string",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let Some(sym) = ctx.arena.as_keyword(args[0]) else {
                return Err(ArrivalError::type_error("keyword", ctx.arena.kind(args[0]).as_str(), "keyword->string: expected keyword"));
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
            let Some(s) = ctx.arena.as_string(args[0]) else {
                return Err(ArrivalError::type_error("string", ctx.arena.kind(args[0]).as_str(), "string->keyword: expected string"));
            };
            let s = s.to_owned();
            let res = ctx.arena.alloc_keyword(&s);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    // Vectors.
    b = b.native_pure(
        "vector",
        0,
        None,
        Arc::new(|ctx, args| {
            let v = ctx.arena.alloc_vector(args, ValueFlags::NONE);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, v)))
        }),
    );
    b = b.native_pure(
        "vector-length",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let Some(v) = ctx.arena.as_vector(args[0]) else {
                return Err(ArrivalError::type_error("vector", ctx.arena.kind(args[0]).as_str(), "vector-length: expected vector"));
            };
            let len = i64::try_from(v.len()).map_err(|_| ArrivalError::numeric_overflow("vector-length", "vector too long"))?;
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
            let Some(v) = ctx.arena.as_vector(args[0]) else {
                return Err(ArrivalError::type_error("vector", ctx.arena.kind(args[0]).as_str(), "vector-ref: expected vector"));
            };
            let Some(&elem) = v.get(idx) else {
                return Err(ArrivalError::type_error(
                    format!("index < {}", v.len()),
                    idx.to_string(),
                    format!("vector-ref: index {idx} out of bounds"),
                ));
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(&[args[0], elem], elem)))
        }),
    );
    b = b.native_pure(
        "list->vector",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let (items, tail) = ctx.arena.split_list(args[0]);
            if !matches!(ctx.arena.slot(tail).payload, ValuePayload::Nil) {
                return Err(ArrivalError::type_error("proper list", ctx.arena.kind(tail).as_str(), "list->vector: expected proper list"));
            }
            let v = ctx.arena.alloc_vector(&items, ValueFlags::NONE);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, v)))
        }),
    );
    b = b.native_pure(
        "vector->list",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            if !ctx.strict && matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Nil) {
                let nil = ctx.arena.nil();
                return Ok(NativeOutcome::Value(ctx.merge_prov(args, nil)));
            }
            let Some(elems) = ctx.arena.as_vector(args[0]).map(|s| s.to_vec()) else {
                return Err(ArrivalError::type_error("vector", ctx.arena.kind(args[0]).as_str(), "vector->list: expected vector"));
            };
            let list = ctx.arena.alloc_list(&elems);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, list)))
        }),
    );
    b = b.native_pure(
        "bytevector-length",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let Some(bv) = ctx.arena.as_bytevector(args[0]) else {
                return Err(ArrivalError::type_error("bytevector", ctx.arena.kind(args[0]).as_str(), "bytevector-length: expected bytevector"));
            };
            let len = i64::try_from(bv.len()).map_err(|_| ArrivalError::numeric_overflow("bytevector-length", "bytevector too long"))?;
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
            let Some(bv) = ctx.arena.as_bytevector(args[0]) else {
                return Err(ArrivalError::type_error("bytevector", ctx.arena.kind(args[0]).as_str(), "bytevector-u8-ref: expected bytevector"));
            };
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

    // Dicts.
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
            let mut entries = Vec::with_capacity(args.len() / 2);
            let mut i = 0;
            while i < args.len() {
                entries.push((args[i], args[i + 1]));
                i += 2;
            }
            let d = ctx.arena.alloc_dict(&entries, ValueFlags::NONE);
            Ok(NativeOutcome::Value(StampedValue::unstamped(d)))
        }),
    );
    b = b.native_pure(
        "dict-ref",
        2,
        Some(3),
        Arc::new(|ctx, args| {
            let Some(entries) = ctx.arena.as_dict(args[0]) else {
                return Err(ArrivalError::type_error("dict", ctx.arena.kind(args[0]).as_str(), "dict-ref: expected dict"));
            };
            let key = args[1];
            let found = entries
                .iter()
                .rev()
                .find(|(k, _)| dict_key_matches(ctx.arena, *k, key))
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
        "dict-has?",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let Some(entries) = ctx.arena.as_dict(args[0]) else {
                return Err(ArrivalError::type_error("dict", ctx.arena.kind(args[0]).as_str(), "dict-has?: expected dict"));
            };
            let ok = entries.iter().any(|(k, _)| dict_key_matches(ctx.arena, *k, args[1]));
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "dict-keys",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let Some(entries) = ctx.arena.as_dict(args[0]) else {
                return Err(ArrivalError::type_error("dict", ctx.arena.kind(args[0]).as_str(), "dict-keys: expected dict"));
            };
            let keys: Vec<ValueId> = entries.iter().map(|(k, _)| *k).collect();
            let res = ctx.arena.alloc_list(&keys);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );
    b = b.native_pure(
        "dict-values",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let Some(entries) = ctx.arena.as_dict(args[0]) else {
                return Err(ArrivalError::type_error("dict", ctx.arena.kind(args[0]).as_str(), "dict-values: expected dict"));
            };
            let vals: Vec<ValueId> = entries.iter().map(|(_, v)| *v).collect();
            let res = ctx.arena.alloc_list(&vals);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );
    b = b.native_pure(
        "dict-set",
        3,
        Some(3),
        Arc::new(|ctx, args| {
            let Some(existing) = ctx.arena.as_dict(args[0]).map(|s| s.to_vec()) else {
                return Err(ArrivalError::type_error("dict", ctx.arena.kind(args[0]).as_str(), "dict-set: expected dict"));
            };
            let key = args[1];
            let val = args[2];
            let mut updated = Vec::with_capacity(existing.len() + 1);
            let mut replaced = false;
            for (k, v) in existing {
                if !replaced && dict_key_matches(ctx.arena, k, key) {
                    updated.push((k, val));
                    replaced = true;
                } else {
                    updated.push((k, v));
                }
            }
            if !replaced {
                updated.push((key, val));
            }
            let res = ctx.arena.alloc_dict(&updated, ValueFlags::NONE);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    // Misc & error objects.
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
    b = b.native_pure(
        "identity",
        1,
        Some(1),
        Arc::new(|_, args| Ok(NativeOutcome::Value(StampedValue::unstamped(args[0])))),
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
            let ok = if let Some(entries) = ctx.arena.as_dict(args[0]) {
                entries.iter().any(|(k, v)| {
                    ctx.arena
                        .as_keyword(*k)
                        .is_some_and(|s| ctx.arena.symbol_name(s) == "error")
                        && ctx.arena.as_bool(*v) == Some(true)
                })
            } else {
                false
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "error-object-message",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let Some(entries) = ctx.arena.as_dict(args[0]) else {
                return Err(ArrivalError::type_error("error object", ctx.arena.kind(args[0]).as_str(), "error-object-message: expected error object"));
            };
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

    // First-class trampoline-dispatched builtins (registered in vocab so they can be
    // passed as values, stored in lists, and listed in CapabilityManifest).
    b = b.native_pure("apply", 2, None, stub_trampoline_builtin("apply"));
    b = b.native_pure("values", 0, None, stub_trampoline_builtin("values"));
    b = b.native_pure("raise", 1, Some(1), stub_trampoline_builtin("raise"));
    b = b.native_pure("raise-continuable", 1, Some(1), stub_trampoline_builtin("raise-continuable"));
    b = b.native_pure("with-exception-handler", 2, Some(2), stub_trampoline_builtin("with-exception-handler"));
    b = b.native_pure("force", 1, Some(1), stub_trampoline_builtin("force"));
    b = b.native("map", 2, Some(2), SymbolContractManifest::fan_fn("map", true), stub_trampoline_builtin("map"));
    b = b.native("filter", 2, Some(2), SymbolContractManifest::fan_fn("filter", true), stub_trampoline_builtin("filter"));
    b = b.native("for-each", 2, None, SymbolContractManifest::fan_fn("for-each", true), stub_trampoline_builtin("for-each"));
    b = b.native_pure("fold", 3, Some(3), stub_trampoline_builtin("fold"));
    b = b.native_pure("foldl", 3, Some(3), stub_trampoline_builtin("foldl"));

    b.build()
}
