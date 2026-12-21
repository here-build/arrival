//! Pure numeric algebra tests ported from:
//! - `packages/arrival/src/values/primitives/__tests__/numbers.spec.ts`
//! - `packages/arrival/src/values/primitives/__tests__/numbers-algebra.test.ts`
//! - `packages/arrival/src/values/primitives/__tests__/numbers-div-by-zero.test.ts`
//! - `packages/arrival/src/values/primitives/__tests__/coerce-numeric.spec.ts` (pure Rust safe-int/exact/inexact rules)

mod common;

use arrival_core::{AExact, AInexact, MAX_SAFE_INT, MIN_SAFE_INT, SchemeNumber, ValueArena};
use common::{Rng, assert_setoid_laws};

fn gen_exact(rng: &mut Rng) -> AExact {
    let num = rng.next_i64_range(-50, 50);
    let denom = rng.next_i64_range(1, 50);
    AExact::new(num, denom).unwrap()
}

fn gen_inexact(rng: &mut Rng) -> AInexact {
    // Include NaN, ±0.0, ±Infinity, subnormals, and normal floats so reflexivity bites.
    const SPECIALS: &[f64] = &[
        0.0,
        -0.0,
        1.0,
        -1.0,
        0.5,
        -0.5,
        2.5,
        3.5,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        f64::MIN_POSITIVE,
        1e-300,
        1e300,
    ];
    if rng.next_usize(3) == 0 {
        AInexact(*rng.choose(SPECIALS))
    } else {
        let mant = rng.next_i64_range(-10_000, 10_000) as f64;
        let div = rng.next_i64_range(1, 100) as f64;
        AInexact(mant / div)
    }
}

// ---------------------------------------------------------------------------
// numbers-algebra.test.ts
// ---------------------------------------------------------------------------

#[test]
fn aexact_setoid_laws() {
    assert_setoid_laws(
        "SchemeExact",
        250,
        gen_exact,
        Some(|a: &AExact| AExact::new(a.num(), a.denom()).unwrap()),
        |a, b| a == b,
    );
}

#[test]
fn ainexact_setoid_laws() {
    assert_setoid_laws(
        "SchemeInexact",
        250,
        gen_inexact,
        Some(|a: &AInexact| AInexact(a.value())),
        |a, b| a.eqv(*b),
    );
}

#[test]
fn number_setoid_exactness_boundary() {
    let one = SchemeNumber::Exact(AExact::ONE);
    let one_float = SchemeNumber::Inexact(AInexact(1.0));
    assert!(!one.eqv(one_float));
    assert!(!one_float.eqv(one));

    let mut arena = ValueArena::new();
    let e1 = arena.alloc_exact(AExact::ONE);
    let e1_b = arena.alloc_exact(AExact::ONE);
    let i1 = arena.alloc_inexact(AInexact(1.0));
    let i1_b = arena.alloc_inexact(AInexact(1.0));
    assert!(!arena.equal(e1, i1));
    assert!(!arena.equal(i1, e1));
    assert!(arena.equal(e1, e1_b));
    assert!(arena.equal(i1, i1_b));
}

#[test]
fn nan_reflexivity_holds_via_eqv() {
    let nan = AInexact::NAN;
    assert!(nan.eqv(AInexact::NAN));
    let mut arena = ValueArena::new();
    let a = arena.alloc_inexact(AInexact::NAN);
    let b = arena.alloc_inexact(AInexact::NAN);
    assert!(arena.eqv(a, b));
    assert!(arena.equal(a, b));
}

// ---------------------------------------------------------------------------
// numbers-div-by-zero.test.ts
// ---------------------------------------------------------------------------

#[test]
fn inexact_real_div_and_mul_by_zero_r7rs_infinities() {
    let cases: &[(&str, f64, f64, &str, &str)] = &[
        ("1.0 / 0.0 -> +inf.0", 1.0, 0.0, "div", "+inf.0"),
        ("-1.0 / 0.0 -> -inf.0", -1.0, 0.0, "div", "-inf.0"),
        ("0.0 / 0.0 -> +nan.0", 0.0, 0.0, "div", "+nan.0"),
        ("+inf.0 * 0.0 -> +nan.0", f64::INFINITY, 0.0, "mul", "+nan.0"),
        ("2.0 / 4.0 -> 0.5", 2.0, 4.0, "div", "0.5"),
    ];
    for (name, a, b, op, expected) in cases {
        let res = match *op {
            "div" => AInexact(*a).div(AInexact(*b)),
            "mul" => AInexact(*a).mul(AInexact(*b)),
            other => panic!("unknown op {other}"),
        };
        assert_eq!(res.to_string(), *expected, "{name}");
    }
}

// ---------------------------------------------------------------------------
// numbers.spec.ts
// ---------------------------------------------------------------------------

#[test]
fn exact_number_creates_integers() {
    let n = AExact::from_int(42).unwrap();
    assert_eq!(n.num(), 42);
    assert_eq!(n.denom(), 1);
    assert!(n.is_integer());
    assert!(SchemeNumber::Exact(n).is_exact());
    assert_eq!(n.to_string(), "42");
}

#[test]
fn exact_number_creates_and_normalizes_rationals() {
    let n = AExact::new(6, 4).unwrap();
    assert_eq!(n.num(), 3);
    assert_eq!(n.denom(), 2);
    assert!(!n.is_integer());
    assert_eq!(n.to_string(), "3/2");
}

#[test]
fn exact_number_handles_negative_rationals() {
    let n1 = AExact::new(-6, 4).unwrap();
    assert_eq!(n1.num(), -3);
    assert_eq!(n1.denom(), 2);

    let n2 = AExact::new(6, -4).unwrap();
    assert_eq!(n2.num(), -3);
    assert_eq!(n2.denom(), 2);
}

#[test]
fn exact_number_performs_exact_arithmetic() {
    let a = AExact::new(1, 2).unwrap();
    let b = AExact::new(1, 3).unwrap();
    assert_eq!(a.add(b).unwrap().to_string(), "5/6");
    assert_eq!(a.sub(b).unwrap().to_string(), "1/6");
    assert_eq!(a.mul(b).unwrap().to_string(), "1/6");
    assert_eq!(a.div(b).unwrap().to_string(), "3/2");
}

#[test]
fn exact_number_tower_predicates() {
    let n = SchemeNumber::Exact(AExact::new(3, 4).unwrap());
    assert!(!n.is_integer());
    assert!(n.is_rational());
    assert!(n.is_exact());
    assert!(!n.is_inexact());
    assert!(n.is_finite());
    assert!(!n.is_infinite());
    assert!(!n.is_nan());
}

#[test]
fn exact_number_rounds_to_even_on_ties() {
    assert_eq!(AExact::new(5, 2).unwrap().round().unwrap().to_string(), "2");
    assert_eq!(AExact::new(7, 2).unwrap().round().unwrap().to_string(), "4");
    assert_eq!(AExact::new(-5, 2).unwrap().round().unwrap().to_string(), "-2");
    assert_eq!(AExact::new(-7, 2).unwrap().round().unwrap().to_string(), "-4");
}

#[test]
fn inexact_number_creates_reals_and_predicates() {
    let pi = AInexact(std::f64::consts::PI);
    assert_eq!(pi.value(), std::f64::consts::PI);
    assert!(pi.is_real());
    assert!(!SchemeNumber::Inexact(pi).is_exact());
    assert!(SchemeNumber::Inexact(pi).is_inexact());

    let real = AInexact(3.0);
    assert!(real.is_integer());
    assert!(real.is_rational());
    assert!(real.is_real());
}

#[test]
fn inexact_number_rounds_to_even_on_ties() {
    assert_eq!(AInexact(2.5).round().value(), 2.0);
    assert_eq!(AInexact(3.5).round().value(), 4.0);
    assert_eq!(AInexact(4.5).round().value(), 4.0);
    assert_eq!(AInexact(-2.5).round().value(), -2.0);
    assert_eq!(AInexact(-3.5).round().value(), -4.0);
}

#[test]
fn inexact_number_handles_special_values() {
    assert_eq!(AInexact::POS_INF.to_string(), "+inf.0");
    assert_eq!(AInexact::NEG_INF.to_string(), "-inf.0");
    assert_eq!(AInexact::NAN.to_string(), "+nan.0");
    assert!(AInexact::POS_INF.is_infinite());
    assert!(!AInexact::POS_INF.is_rational());
    assert!(!AInexact::NAN.is_finite());
    assert!(!AInexact::NAN.is_rational());
}

#[test]
fn complex_numbers_are_doored_at_numeric_boundary() {
    assert_eq!(
        AInexact(-1.0).sqrt().unwrap_err().code(),
        "E-COMPLEX-UNSUPPORTED"
    );
    assert_eq!(
        SchemeNumber::Exact(AExact::from_int(-4).unwrap())
            .sqrt()
            .unwrap_err()
            .code(),
        "E-COMPLEX-UNSUPPORTED"
    );
}

// ---------------------------------------------------------------------------
// coerce-numeric.spec.ts (pure Rust safe-int / exact / inexact boundary checks)
// ---------------------------------------------------------------------------

#[test]
fn safe_integer_bounds_and_passthrough() {
    let max = AExact::from_int(MAX_SAFE_INT).unwrap();
    let min = AExact::from_int(MIN_SAFE_INT).unwrap();
    assert_eq!(max.num(), MAX_SAFE_INT);
    assert_eq!(min.num(), MIN_SAFE_INT);
    assert_eq!(
        AExact::from_int(MAX_SAFE_INT + 1).unwrap_err().code(),
        "E-NUMERIC-OVERFLOW"
    );
    assert_eq!(
        AExact::from_int(MIN_SAFE_INT - 1).unwrap_err().code(),
        "E-NUMERIC-OVERFLOW"
    );

    let exact_42 = AExact::from_int(42).unwrap();
    assert_eq!(exact_42.num(), 42);
    assert_eq!(exact_42.denom(), 1);
    assert_eq!(SchemeNumber::Exact(exact_42).to_exact().unwrap(), exact_42);

    let inexact_pi = AInexact(3.14);
    assert_eq!(
        SchemeNumber::Inexact(inexact_pi).to_inexact().value(),
        3.14
    );
    assert_eq!(inexact_pi.to_exact().unwrap(), AExact::new(157, 50).unwrap());

    assert_eq!(AInexact::NAN.to_exact().unwrap_err().code(), "E-INEXACT-TO-EXACT");
    assert_eq!(AInexact::POS_INF.to_exact().unwrap_err().code(), "E-INEXACT-TO-EXACT");
    assert_eq!(AInexact::NEG_INF.to_exact().unwrap_err().code(), "E-INEXACT-TO-EXACT");
}

#[test]
fn exact_div_by_zero_doors_cleanly() {
    assert_eq!(AExact::new(1, 0).unwrap_err().code(), "E-DIV-BY-ZERO");
    assert_eq!(
        AExact::ONE.div(AExact::ZERO).unwrap_err().code(),
        "E-DIV-BY-ZERO"
    );
    assert_eq!(
        AExact::ONE.quotient(AExact::ZERO).unwrap_err().code(),
        "E-DIV-BY-ZERO"
    );
    assert_eq!(
        AExact::ONE.remainder(AExact::ZERO).unwrap_err().code(),
        "E-DIV-BY-ZERO"
    );
    assert_eq!(
        AExact::ONE.modulo(AExact::ZERO).unwrap_err().code(),
        "E-DIV-BY-ZERO"
    );
    assert_eq!(
        AExact::ZERO.expt_int(-1).unwrap_err().code(),
        "E-DIV-BY-ZERO"
    );
}
