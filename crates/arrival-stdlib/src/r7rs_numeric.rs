//! R7RS §6.2 numeric tower capability (`scheme/r7rs/numeric`).

use crate::helpers::{
    alloc_number, apply_numeric_cmp, as_exact_index, as_number, format_float_radix,
    format_int_radix, owned_door, propagate_nary_ext,
};
use arrival_core::{
    AExact, AInexact, ArrivalError, SchemeNumber, ValuePayload, numbers::complex_door,
    parse_scheme_number_with_radix,
};
use arrival_eval::{NativeOutcome, RustCapability};
use arrival_semantic_model::{RefPolicy, SymbolContractManifest};
use std::cmp::Ordering;
use std::sync::Arc;

/// Simplest rational within closed interval `[lo, hi]` with `0 <= lo <= hi` (R7RS §6.2.6).
fn simplest_rational_nonneg(lo: AExact, hi: AExact) -> Result<AExact, ArrivalError> {
    let flo = lo.floor()?;
    let fhi = hi.floor()?;
    if flo.cmp_exact(lo) == Ordering::Equal {
        return Ok(lo);
    }
    if flo.cmp_exact(fhi) != Ordering::Equal {
        return flo.add(AExact::ONE);
    }
    let lo_frac = lo.sub(flo)?;
    let hi_frac = hi.sub(flo)?;
    let inv = simplest_rational_nonneg(hi_frac.inverse()?, lo_frac.inverse()?)?;
    flo.add(inv.inverse()?)
}

fn rationalize_exact(x: AExact, y: AExact) -> Result<AExact, ArrivalError> {
    let eps = y.abs()?;
    let lo = x.sub(eps)?;
    let hi = x.add(eps)?;
    if lo.cmp_exact(hi) == Ordering::Greater {
        return Ok(x);
    }
    if !lo.is_negative() {
        simplest_rational_nonneg(lo, hi)
    } else if !hi.is_negative() {
        Ok(AExact::ZERO)
    } else {
        simplest_rational_nonneg(hi.neg()?, lo.neg()?)?.neg()
    }
}

fn floor_quotient(a: SchemeNumber, b: SchemeNumber) -> Result<SchemeNumber, ArrivalError> {
    match (a, b) {
        (SchemeNumber::Exact(ea), SchemeNumber::Exact(eb)) => {
            if !ea.is_integer() || !eb.is_integer() {
                return Err(ArrivalError::type_error(
                    "exact integer",
                    format!("{ea}, {eb}"),
                    "floor-quotient: expected exact integers",
                ));
            }
            Ok(SchemeNumber::Exact(ea.div(eb)?.floor()?))
        }
        (x, y) => {
            let fx = x.to_exact()?;
            let fy = y.to_exact()?;
            Ok(SchemeNumber::Inexact(fx.div(fy)?.floor()?.exact_to_inexact()))
        }
    }
}

/// Build the `scheme/r7rs/numeric` capability containing the full R7RS §6.2 numeric tower.
pub fn numeric_capability() -> RustCapability {
    let mut b = RustCapability::define("scheme/r7rs/numeric");

    // Arithmetic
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
            if args.len() >= 2 {
                propagate_nary_ext(ctx, "+", args, res);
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
            } else if args.len() >= 2 {
                propagate_nary_ext(ctx, "-", args, res);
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
            if args.len() >= 2 {
                propagate_nary_ext(ctx, "*", args, res);
            }
            // Galois annihilation: exact `(* 0 x)` yields exact 0 independent of `x`,
            // so only provenance carried by exact-zero operand(s) flows into the result.
            if matches!(acc, SchemeNumber::Exact(e) if e.is_zero()) {
                let zero_args: Vec<_> = args
                    .iter()
                    .copied()
                    .filter(|&a| matches!(ctx.arena.as_exact(a), Some(e) if e.is_zero()))
                    .collect();
                if !zero_args.is_empty() {
                    return Ok(NativeOutcome::Value(ctx.merge_prov(&zero_args, res)));
                }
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
        "abs",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let a = as_number(ctx.arena, args[0], "abs")?;
            let res = alloc_number(ctx.arena, a.abs()?);
            ctx.propagate_unary_ext("abs", args[0], res);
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
        "floor-quotient",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let a = as_number(ctx.arena, args[0], "floor-quotient")?;
            let c = as_number(ctx.arena, args[1], "floor-quotient")?;
            let res = alloc_number(ctx.arena, floor_quotient(a, c)?);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "floor-remainder",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let a = as_number(ctx.arena, args[0], "floor-remainder")?;
            let c = as_number(ctx.arena, args[1], "floor-remainder")?;
            let res = alloc_number(ctx.arena, a.modulo(c)?);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "truncate-quotient",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let a = as_number(ctx.arena, args[0], "truncate-quotient")?;
            let c = as_number(ctx.arena, args[1], "truncate-quotient")?;
            let res = alloc_number(ctx.arena, a.quotient(c)?);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "floor/",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let a = as_number(ctx.arena, args[0], "floor/")?;
            let c = as_number(ctx.arena, args[1], "floor/")?;
            let q = alloc_number(ctx.arena, floor_quotient(a, c)?);
            let r = alloc_number(ctx.arena, a.modulo(c)?);
            let pair = ctx.arena.cons(q, r);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, pair)))
        }),
    );

    b = b.native_pure(
        "truncate/",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let a = as_number(ctx.arena, args[0], "truncate/")?;
            let c = as_number(ctx.arena, args[1], "truncate/")?;
            let q = alloc_number(ctx.arena, a.quotient(c)?);
            let r = alloc_number(ctx.arena, a.remainder(c)?);
            let pair = ctx.arena.cons(q, r);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, pair)))
        }),
    );

    b = b.native_pure(
        "exact-integer-sqrt",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let n = as_exact_index(ctx.arena, args[0], "exact-integer-sqrt")? as u128;
            let mut s = (n as f64).sqrt() as u128;
            while (s + 1) * (s + 1) <= n {
                s += 1;
            }
            while s * s > n {
                s -= 1;
            }
            let r = n - s * s;
            let s_val = ctx.alloc_exact_i64(i64::try_from(s).map_err(|_| {
                ArrivalError::numeric_overflow("exact-integer-sqrt", "sqrt overflows i64")
            })?)?;
            let r_val = ctx.alloc_exact_i64(i64::try_from(r).map_err(|_| {
                ArrivalError::numeric_overflow("exact-integer-sqrt", "remainder overflows i64")
            })?)?;
            let pair = ctx.arena.cons(s_val, r_val);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, pair)))
        }),
    );

    b = b.native_pure(
        "truncate-remainder",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let a = as_number(ctx.arena, args[0], "truncate-remainder")?;
            let c = as_number(ctx.arena, args[1], "truncate-remainder")?;
            let res = alloc_number(ctx.arena, a.remainder(c)?);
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
        "numerator",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let n = as_number(ctx.arena, args[0], "numerator")?;
            let out = match n {
                SchemeNumber::Exact(e) => SchemeNumber::Exact(AExact::from_int(e.num())?),
                SchemeNumber::Inexact(i) => {
                    if i.is_zero() || !i.is_finite() {
                        SchemeNumber::Inexact(i)
                    } else {
                        let e = i.to_exact()?;
                        SchemeNumber::Inexact(AExact::from_int(e.num())?.exact_to_inexact())
                    }
                }
            };
            let res = alloc_number(ctx.arena, out);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "denominator",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let n = as_number(ctx.arena, args[0], "denominator")?;
            let out = match n {
                SchemeNumber::Exact(e) => SchemeNumber::Exact(AExact::from_int(e.denom())?),
                SchemeNumber::Inexact(i) => {
                    if i.is_zero() {
                        SchemeNumber::Inexact(AInexact(1.0))
                    } else if !i.is_finite() {
                        SchemeNumber::Inexact(if i.is_nan() { AInexact::NAN } else { AInexact(1.0) })
                    } else {
                        let e = i.to_exact()?;
                        SchemeNumber::Inexact(AExact::from_int(e.denom())?.exact_to_inexact())
                    }
                }
            };
            let res = alloc_number(ctx.arena, out);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    // Rounding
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
        "rationalize",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let x = as_number(ctx.arena, args[0], "rationalize")?;
            let y = as_number(ctx.arena, args[1], "rationalize")?;
            let exact = matches!(
                (x, y),
                (SchemeNumber::Exact(_), SchemeNumber::Exact(_))
            );
            let res_num = if exact {
                match (x, y) {
                    (SchemeNumber::Exact(ex), SchemeNumber::Exact(ey)) => {
                        SchemeNumber::Exact(rationalize_exact(ex, ey)?)
                    }
                    _ => unreachable!(),
                }
            } else {
                let fx = x.to_inexact();
                let fy = y.to_inexact();
                if !fx.is_finite() {
                    SchemeNumber::Inexact(fx)
                } else if fy.is_nan() {
                    SchemeNumber::Inexact(AInexact::NAN)
                } else if fy.is_infinite() {
                    SchemeNumber::Inexact(AExact::ZERO.exact_to_inexact())
                } else {
                    let rx = rationalize_exact(x.to_exact()?, y.to_exact()?)?;
                    SchemeNumber::Inexact(rx.exact_to_inexact())
                }
            };
            let res = alloc_number(ctx.arena, res_num);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    // Exactness conversions
    for name in ["exact", "inexact->exact"] {
        b = b.native_pure(
            name,
            1,
            Some(1),
            Arc::new(move |ctx, args| {
                let n = as_number(ctx.arena, args[0], name)?;
                let res = ctx.arena.alloc_exact(n.to_exact()?);
                Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
            }),
        );
    }
    for name in ["inexact", "exact->inexact"] {
        b = b.native_pure(
            name,
            1,
            Some(1),
            Arc::new(move |ctx, args| {
                let n = as_number(ctx.arena, args[0], name)?;
                let res = ctx.arena.alloc_inexact(n.to_inexact());
                Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
            }),
        );
    }

    // Predicates
    b = b.native(
        "number?",
        1,
        Some(1),
        SymbolContractManifest::pure_fn("number?", true)
            .with_narrows(true)
            .with_ref_policy(RefPolicy::Eta),
        Arc::new(|ctx, args| {
            let ok = matches!(
                ctx.arena.slot(args[0]).payload,
                ValuePayload::Exact(_) | ValuePayload::Inexact(_)
            );
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native(
        "real?",
        1,
        Some(1),
        SymbolContractManifest::pure_fn("real?", true).with_narrows(true),
        Arc::new(|ctx, args| {
            let ok = matches!(
                ctx.arena.slot(args[0]).payload,
                ValuePayload::Exact(_) | ValuePayload::Inexact(_)
            );
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native(
        "rational?",
        1,
        Some(1),
        SymbolContractManifest::pure_fn("rational?", true).with_narrows(true),
        Arc::new(|ctx, args| {
            let ok = match ctx.arena.slot(args[0]).payload {
                ValuePayload::Exact(_) => true,
                ValuePayload::Inexact(i) => i.is_rational(),
                _ => false,
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native(
        "integer?",
        1,
        Some(1),
        SymbolContractManifest::pure_fn("integer?", true).with_narrows(true),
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
        "exact-integer?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = match ctx.arena.slot(args[0]).payload {
                ValuePayload::Exact(e) => e.is_integer(),
                _ => false,
            };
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
        "finite?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = as_number(ctx.arena, args[0], "finite?")?.is_finite();
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "infinite?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = as_number(ctx.arena, args[0], "infinite?")?.is_infinite();
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "nan?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = as_number(ctx.arena, args[0], "nan?")?.is_nan();
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native(
        "zero?",
        1,
        Some(1),
        SymbolContractManifest::pure_fn("zero?", true)
            .with_narrows(true)
            .with_ref_policy(RefPolicy::Eta),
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
            let ok = match as_number(ctx.arena, args[0], "positive?")? {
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
            let ok = match as_number(ctx.arena, args[0], "negative?")? {
                SchemeNumber::Exact(e) => e.is_negative(),
                SchemeNumber::Inexact(i) => i.is_negative(),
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
                return Err(ArrivalError::type_error(
                    "integer",
                    n.to_string(),
                    "odd?: expected integer",
                ));
            }
            let ok = match n {
                SchemeNumber::Exact(e) => e.num() % 2 != 0,
                SchemeNumber::Inexact(i) => i.value() % 2.0 != 0.0,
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
                return Err(ArrivalError::type_error(
                    "integer",
                    n.to_string(),
                    "even?: expected integer",
                ));
            }
            let ok = match n {
                SchemeNumber::Exact(e) => e.num() % 2 == 0,
                SchemeNumber::Inexact(i) => i.value() % 2.0 == 0.0,
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    // Min / Max / Square / Powers / Transcendentals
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
        "square",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let n = as_number(ctx.arena, args[0], "square")?;
            let res = alloc_number(ctx.arena, n.mul(n)?);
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
            if a.to_inexact().value() < 0.0 && !e.is_integer() {
                return Err(complex_door());
            }
            let res = alloc_number(ctx.arena, a.expt(e)?);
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
        "exp",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let x = as_number(ctx.arena, args[0], "exp")?.to_inexact();
            let res = ctx.arena.alloc_inexact(x.exp());
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );
    b = b.native_pure(
        "log",
        1,
        Some(2),
        Arc::new(|ctx, args| {
            let x = as_number(ctx.arena, args[0], "log")?.to_inexact();
            if x.value() < 0.0 {
                return Err(complex_door());
            }
            let out = if args.len() == 2 {
                let base = as_number(ctx.arena, args[1], "log")?.to_inexact();
                if base.value() < 0.0 {
                    return Err(complex_door());
                }
                AInexact(x.value().ln() / base.value().ln())
            } else {
                x.log()
            };
            let res = ctx.arena.alloc_inexact(out);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );
    b = b.native_pure(
        "sin",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let x = as_number(ctx.arena, args[0], "sin")?.to_inexact();
            let res = ctx.arena.alloc_inexact(x.sin());
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );
    b = b.native_pure(
        "cos",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let x = as_number(ctx.arena, args[0], "cos")?.to_inexact();
            let res = ctx.arena.alloc_inexact(x.cos());
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );
    b = b.native_pure(
        "tan",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let x = as_number(ctx.arena, args[0], "tan")?.to_inexact();
            let res = ctx.arena.alloc_inexact(x.tan());
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );
    b = b.native_pure(
        "asin",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let x = as_number(ctx.arena, args[0], "asin")?.to_inexact();
            if x.value().abs() > 1.0 {
                return Err(complex_door());
            }
            let res = ctx.arena.alloc_inexact(AInexact(x.value().asin()));
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );
    b = b.native_pure(
        "acos",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let x = as_number(ctx.arena, args[0], "acos")?.to_inexact();
            if x.value().abs() > 1.0 {
                return Err(complex_door());
            }
            let res = ctx.arena.alloc_inexact(AInexact(x.value().acos()));
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );
    b = b.native_pure(
        "atan",
        1,
        Some(2),
        Arc::new(|ctx, args| {
            let y = as_number(ctx.arena, args[0], "atan")?.to_inexact();
            let out = if args.len() == 2 {
                let x = as_number(ctx.arena, args[1], "atan")?.to_inexact();
                AInexact(y.value().atan2(x.value()))
            } else {
                AInexact(y.value().atan())
            };
            let res = ctx.arena.alloc_inexact(out);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    // String conversions
    b = b.native_pure(
        "number->string",
        1,
        Some(2),
        Arc::new(|ctx, args| {
            let n = as_number(ctx.arena, args[0], "number->string")?;
            let radix = if args.len() == 2 {
                let r = as_exact_index(ctx.arena, args[1], "number->string")?;
                if (2..=36).contains(&r) {
                    u32::try_from(r).unwrap_or(10)
                } else {
                    return Err(ArrivalError::type_error(
                        "radix 2..=36",
                        r.to_string(),
                        format!("number->string: invalid radix {r}"),
                    ));
                }
            } else {
                10
            };
            let s = match n {
                SchemeNumber::Exact(e) if radix != 10 => {
                    if e.is_integer() {
                        format_int_radix(e.num(), radix)
                    } else {
                        format!(
                            "{}/{}",
                            format_int_radix(e.num(), radix),
                            format_int_radix(e.denom(), radix)
                        )
                    }
                }
                SchemeNumber::Inexact(i) if radix != 10 => format_float_radix(i.value(), radix),
                other => other.to_string(),
            };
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
                return Err(ArrivalError::type_error(
                    "string",
                    ctx.arena.kind(args[0]).as_str(),
                    "string->number: expected string",
                ));
            };
            let radix = if args.len() == 2 {
                let r = as_exact_index(ctx.arena, args[1], "string->number")?;
                match r {
                    2 | 8 | 10 | 16 => u32::try_from(r).unwrap_or(10),
                    _ => {
                        return Err(ArrivalError::type_error(
                            "radix 2, 8, 10, or 16",
                            r.to_string(),
                            format!("string->number: invalid radix {r}"),
                        ));
                    }
                }
            } else {
                10
            };
            let res = match parse_scheme_number_with_radix(s.trim(), radix) {
                Ok(n) => alloc_number(ctx.arena, n),
                Err(_) => ctx.arena.bool_val(false),
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    // Comparisons
    b = b.native_pure(
        "=",
        2,
        None,
        Arc::new(|ctx, args| apply_numeric_cmp(ctx, args, "=", |o| o == Ordering::Equal)),
    );
    b = b.native_pure(
        "<",
        2,
        None,
        Arc::new(|ctx, args| apply_numeric_cmp(ctx, args, "<", |o| o == Ordering::Less)),
    );
    b = b.native_pure(
        ">",
        2,
        None,
        Arc::new(|ctx, args| apply_numeric_cmp(ctx, args, ">", |o| o == Ordering::Greater)),
    );
    b = b.native_pure(
        "<=",
        2,
        None,
        Arc::new(|ctx, args| apply_numeric_cmp(ctx, args, "<=", |o| o != Ordering::Greater)),
    );
    b = b.native_pure(
        ">=",
        2,
        None,
        Arc::new(|ctx, args| apply_numeric_cmp(ctx, args, ">=", |o| o != Ordering::Less)),
    );

    const BITWISE_DOOR: &str = "doored under the one-number representation (safe-integer exacts, no bigints): JS bitwise operators truncate to 32 bits — silent corruption above 2^31; here lieth the dragons. See the Bitwise section note in env/r7rs/numeric.ts";
    for name in [
        "bitwise-and",
        "bitwise-ior",
        "bitwise-xor",
        "bitwise-not",
        "arithmetic-shift",
    ] {
        b = b.door(
            name,
            owned_door("scheme/numeric", &format!("{name}: {BITWISE_DOOR}")),
        );
    }

    const COMPLEX_DOOR: &str = "complex numbers are not supported — arrival implements the real numeric tower only (exact integers, rationals, and inexact IEEE-754 reals); represent 2D/complex values explicitly as pairs, vectors, or dicts";
    for name in [
        "complex?",
        "real-part",
        "imag-part",
        "magnitude",
        "angle",
        "make-rectangular",
        "make-polar",
    ] {
        b = b.door(
            name,
            owned_door("scheme/numeric", &format!("{name}: {COMPLEX_DOOR}")),
        );
    }

    b.build()
}
