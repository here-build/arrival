//! Arrival's safe-integer exact rational tower (`AExact`) + IEEE-754 double (`AInexact`).
//!
//! No bigints anywhere: both `num` and `denom` of `AExact` stay inside
//! `±(2^53 - 1)` at all times (`denom > 0`, `gcd(|num|, denom) == 1`, no `-0`).
//! Any intermediate or result leaving safe range returns `ArrivalError::NumericOverflow`.

use crate::error::ArrivalError;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fmt;

/// Maximum JS safe integer: `2^53 - 1 = 9_007_199_254_740_991`.
pub const MAX_SAFE_INT: i64 = (1i64 << 53) - 1;
/// Minimum JS safe integer: `-(2^53 - 1) = -9_007_199_254_740_991`.
pub const MIN_SAFE_INT: i64 = -MAX_SAFE_INT;

const MAX_SAFE_I128: i128 = MAX_SAFE_INT as i128;

fn is_safe_i128(v: i128) -> bool {
    v >= -MAX_SAFE_I128 && v <= MAX_SAFE_I128
}

fn check_safe_i128(v: i128, op: &str) -> Result<i64, ArrivalError> {
    if !is_safe_i128(v) {
        return Err(ArrivalError::numeric_overflow(
            op,
            format!("exact overflow in {op}: {v} exceeds safe integer range ±{MAX_SAFE_INT}"),
        ));
    }
    i64::try_from(v).map_err(|_| {
        ArrivalError::numeric_overflow(
            op,
            format!("exact overflow in {op}: {v} exceeds safe integer range ±{MAX_SAFE_INT}"),
        )
    })
}

fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let t = b;
        b = a % b;
        a = t;
    }
    a
}

fn abs_i64_to_u64(n: i64) -> u64 {
    n.unsigned_abs()
}

/// Exact gcd-normalized rational over JS safe integers.
///
/// Private fields enforce the invariant:
/// - `denom > 0`
/// - `gcd(|num|, denom) == 1`
/// - `|num| <= MAX_SAFE_INT` and `denom <= MAX_SAFE_INT`
/// - zero is always `0/1`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AExact {
    num: i64,
    denom: i64,
}

impl AExact {
    pub const ZERO: Self = Self { num: 0, denom: 1 };
    pub const ONE: Self = Self { num: 1, denom: 1 };

    /// Construct a normalized exact rational, checking safe-integer bounds and non-zero denominator.
    pub fn new(num: i64, denom: i64) -> Result<Self, ArrivalError> {
        Self::mint(num, denom, "exact")
    }

    pub fn mint(mut num: i64, mut denom: i64, op: &str) -> Result<Self, ArrivalError> {
        if denom == 0 {
            return Err(ArrivalError::door_with_code(
                "E-DIV-BY-ZERO",
                format!("division by zero in {op}"),
            ));
        }
        check_safe_i128(num as i128, op)?;
        check_safe_i128(denom as i128, op)?;
        if denom < 0 {
            num = -num;
            denom = -denom;
        }
        if num == 0 {
            return Ok(Self::ZERO);
        }
        let g = gcd_u64(abs_i64_to_u64(num), abs_i64_to_u64(denom));
        let g_i64 = i64::try_from(g).unwrap_or(1);
        Ok(Self {
            num: num / g_i64,
            denom: denom / g_i64,
        })
    }

    pub fn from_int(n: i64) -> Result<Self, ArrivalError> {
        Self::mint(n, 1, "exact integer")
    }

    pub const fn num(self) -> i64 {
        self.num
    }

    pub const fn denom(self) -> i64 {
        self.denom
    }

    pub const fn is_integer(self) -> bool {
        self.denom == 1
    }

    pub const fn is_zero(self) -> bool {
        self.num == 0
    }

    pub const fn is_positive(self) -> bool {
        self.num > 0
    }

    pub const fn is_negative(self) -> bool {
        self.num < 0
    }

    pub fn exact_to_inexact(self) -> AInexact {
        AInexact(self.num as f64 / self.denom as f64)
    }

    pub fn mint_i128(mut num: i128, mut denom: i128, op: &str) -> Result<Self, ArrivalError> {
        if denom == 0 {
            return Err(ArrivalError::door_with_code(
                "E-DIV-BY-ZERO",
                format!("division by zero in {op}"),
            ));
        }
        if denom < 0 {
            num = num.checked_neg().ok_or_else(|| {
                ArrivalError::numeric_overflow(op, format!("exact overflow in {op}"))
            })?;
            denom = denom.checked_neg().ok_or_else(|| {
                ArrivalError::numeric_overflow(op, format!("exact overflow in {op}"))
            })?;
        }
        if num == 0 {
            return Ok(Self::ZERO);
        }
        let g = gcd_u128(num.unsigned_abs(), denom.unsigned_abs()) as i128;
        let red_num = num / g;
        let red_denom = denom / g;
        let safe_num = check_safe_i128(red_num, op)?;
        let safe_denom = check_safe_i128(red_denom, op)?;
        Ok(Self {
            num: safe_num,
            denom: safe_denom,
        })
    }

    pub fn add(self, other: Self) -> Result<Self, ArrivalError> {
        let num = (self.num as i128) * (other.denom as i128)
            + (other.num as i128) * (self.denom as i128);
        let denom = (self.denom as i128) * (other.denom as i128);
        Self::mint_i128(num, denom, "exact +")
    }

    pub fn sub(self, other: Self) -> Result<Self, ArrivalError> {
        let num = (self.num as i128) * (other.denom as i128)
            - (other.num as i128) * (self.denom as i128);
        let denom = (self.denom as i128) * (other.denom as i128);
        Self::mint_i128(num, denom, "exact -")
    }

    pub fn mul(self, other: Self) -> Result<Self, ArrivalError> {
        let num = (self.num as i128) * (other.num as i128);
        let denom = (self.denom as i128) * (other.denom as i128);
        Self::mint_i128(num, denom, "exact *")
    }

    pub fn div(self, other: Self) -> Result<Self, ArrivalError> {
        if other.num == 0 {
            return Err(ArrivalError::door_with_code(
                "E-DIV-BY-ZERO",
                "division by zero in exact /",
            ));
        }
        let num = (self.num as i128) * (other.denom as i128);
        let denom = (self.denom as i128) * (other.num as i128);
        Self::mint_i128(num, denom, "exact /")
    }

    pub fn neg(self) -> Result<Self, ArrivalError> {
        Self::mint(-self.num, self.denom, "exact negate")
    }

    pub fn abs(self) -> Result<Self, ArrivalError> {
        Self::mint(self.num.abs(), self.denom, "exact abs")
    }

    pub fn inverse(self) -> Result<Self, ArrivalError> {
        Self::mint(self.denom, self.num, "exact inverse")
    }

    pub fn cmp_exact(self, other: Self) -> Ordering {
        let left = (self.num as i128) * (other.denom as i128);
        let right = (other.num as i128) * (self.denom as i128);
        left.cmp(&right)
    }

    pub fn floor(self) -> Result<Self, ArrivalError> {
        if self.denom == 1 {
            return Ok(self);
        }
        let q = self.num / self.denom;
        let r = self.num % self.denom;
        if self.num < 0 && r != 0 {
            Self::mint(q - 1, 1, "exact floor")
        } else {
            Self::mint(q, 1, "exact floor")
        }
    }

    pub fn ceiling(self) -> Result<Self, ArrivalError> {
        if self.denom == 1 {
            return Ok(self);
        }
        let q = self.num / self.denom;
        let r = self.num % self.denom;
        if self.num > 0 && r != 0 {
            Self::mint(q + 1, 1, "exact ceiling")
        } else {
            Self::mint(q, 1, "exact ceiling")
        }
    }

    pub fn truncate(self) -> Result<Self, ArrivalError> {
        if self.denom == 1 {
            return Ok(self);
        }
        Self::mint(self.num / self.denom, 1, "exact truncate")
    }

    /// Round to nearest integer, ties to even (R7RS).
    pub fn round(self) -> Result<Self, ArrivalError> {
        if self.denom == 1 {
            return Ok(self);
        }
        let q = self.num / self.denom;
        let r = self.num % self.denom;
        let twice_abs_r = (r.unsigned_abs() as u128) * 2;
        let denom_u = self.denom.unsigned_abs() as u128;
        let res = match twice_abs_r.cmp(&denom_u) {
            Ordering::Less => q,
            Ordering::Greater => {
                if self.num < 0 {
                    q - 1
                } else {
                    q + 1
                }
            }
            Ordering::Equal => {
                if q % 2 == 0 {
                    q
                } else if self.num < 0 {
                    q - 1
                } else {
                    q + 1
                }
            }
        };
        Self::mint(res, 1, "exact round")
    }

    pub fn quotient(self, other: Self) -> Result<Self, ArrivalError> {
        self.require_integer("quotient")?;
        other.require_integer("quotient")?;
        if other.num == 0 {
            return Err(ArrivalError::door_with_code(
                "E-DIV-BY-ZERO",
                "division by zero in quotient",
            ));
        }
        Self::mint(self.num / other.num, 1, "quotient")
    }

    pub fn remainder(self, other: Self) -> Result<Self, ArrivalError> {
        self.require_integer("remainder")?;
        other.require_integer("remainder")?;
        if other.num == 0 {
            return Err(ArrivalError::door_with_code(
                "E-DIV-BY-ZERO",
                "division by zero in remainder",
            ));
        }
        Self::mint(self.num % other.num, 1, "remainder")
    }

    /// R7RS `modulo`: result has the sign of the divisor (or is zero).
    pub fn modulo(self, other: Self) -> Result<Self, ArrivalError> {
        self.require_integer("modulo")?;
        other.require_integer("modulo")?;
        if other.num == 0 {
            return Err(ArrivalError::door_with_code(
                "E-DIV-BY-ZERO",
                "division by zero in modulo",
            ));
        }
        let r = self.num % other.num;
        let m = if r != 0 && ((r < 0) != (other.num < 0)) {
            r + other.num
        } else {
            r
        };
        Self::mint(m, 1, "modulo")
    }

    pub fn gcd(self, other: Self) -> Result<Self, ArrivalError> {
        self.require_integer("gcd")?;
        other.require_integer("gcd")?;
        let g = gcd_u64(abs_i64_to_u64(self.num), abs_i64_to_u64(other.num));
        let g_i64 = i64::try_from(g).map_err(|_| {
            ArrivalError::numeric_overflow("gcd", format!("gcd result {g} exceeds safe range"))
        })?;
        Self::mint(g_i64, 1, "gcd")
    }

    pub fn lcm(self, other: Self) -> Result<Self, ArrivalError> {
        self.require_integer("lcm")?;
        other.require_integer("lcm")?;
        if self.num == 0 || other.num == 0 {
            return Ok(Self::ZERO);
        }
        let g = gcd_u64(abs_i64_to_u64(self.num), abs_i64_to_u64(other.num)) as i128;
        let a = self.num.unsigned_abs() as i128;
        let b = other.num.unsigned_abs() as i128;
        let val = (a / g) * b;
        let safe = check_safe_i128(val, "lcm")?;
        Self::mint(safe, 1, "lcm")
    }

    /// Exact integer exponentiation (negative exponents yield exact rationals).
    pub fn expt_int(self, exp: i64) -> Result<Self, ArrivalError> {
        if exp == 0 {
            return Ok(Self::ONE);
        }
        if self.num == 0 {
            if exp < 0 {
                return Err(ArrivalError::door_with_code(
                    "E-DIV-BY-ZERO",
                    "expt: 0 raised to a negative power",
                ));
            }
            return Ok(Self::ZERO);
        }
        let (base, mut e) = if exp < 0 {
            (self.inverse()?, exp.unsigned_abs())
        } else {
            (self, exp.unsigned_abs())
        };
        let mut acc = Self::ONE;
        let mut cur = base;
        while e > 0 {
            if e & 1 == 1 {
                acc = acc.mul(cur).map_err(|_| {
                    ArrivalError::numeric_overflow(
                        "expt",
                        format!("exact overflow in expt: ({self})^{exp}"),
                    )
                })?;
            }
            e >>= 1;
            if e > 0 {
                cur = cur.mul(cur).map_err(|_| {
                    ArrivalError::numeric_overflow(
                        "expt",
                        format!("exact overflow in expt: ({self})^{exp}"),
                    )
                })?;
            }
        }
        Ok(acc)
    }

    fn require_integer(self, op: &str) -> Result<(), ArrivalError> {
        if !self.is_integer() {
            return Err(ArrivalError::type_error(
                "exact integer",
                self.to_string(),
                format!("{op}: expected exact integer, got {self}"),
            ));
        }
        Ok(())
    }
}

impl Ord for AExact {
    fn cmp(&self, other: &Self) -> Ordering {
        self.cmp_exact(*other)
    }
}

impl PartialOrd for AExact {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for AExact {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.denom == 1 {
            write!(f, "{}", self.num)
        } else {
            write!(f, "{}/{}", self.num, self.denom)
        }
    }
}

/// IEEE-754 floating-point inexact number (reals only; complex numbers are doored).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct AInexact(pub f64);

impl AInexact {
    pub const NAN: Self = Self(f64::NAN);
    pub const POS_INF: Self = Self(f64::INFINITY);
    pub const NEG_INF: Self = Self(f64::NEG_INFINITY);

    pub const fn value(self) -> f64 {
        self.0
    }

    pub fn is_integer(self) -> bool {
        self.0.is_finite() && self.0.fract() == 0.0
    }

    pub fn is_rational(self) -> bool {
        self.0.is_finite()
    }

    pub const fn is_real(self) -> bool {
        true
    }

    pub fn is_zero(self) -> bool {
        self.0 == 0.0
    }

    pub fn is_positive(self) -> bool {
        self.0 > 0.0
    }

    pub fn is_negative(self) -> bool {
        self.0 < 0.0
    }

    pub fn is_nan(self) -> bool {
        self.0.is_nan()
    }

    pub fn is_infinite(self) -> bool {
        self.0.is_infinite()
    }

    pub fn is_finite(self) -> bool {
        self.0.is_finite()
    }

    /// R7RS `eqv?` semantics matching JS `Object.is`: `NaN` equals `NaN`, `+0.0` != `-0.0`.
    pub fn eqv(self, other: Self) -> bool {
        if self.0.is_nan() && other.0.is_nan() {
            true
        } else {
            self.0.to_bits() == other.0.to_bits()
        }
    }

    pub fn numeric_eq(self, other: Self) -> bool {
        self.0 == other.0
    }

    pub fn cmp_inexact(self, other: Self) -> Option<Ordering> {
        self.0.partial_cmp(&other.0)
    }

    pub fn add(self, other: Self) -> Self {
        Self(self.0 + other.0)
    }

    pub fn sub(self, other: Self) -> Self {
        Self(self.0 - other.0)
    }

    pub fn mul(self, other: Self) -> Self {
        Self(self.0 * other.0)
    }

    pub fn div(self, other: Self) -> Self {
        Self(self.0 / other.0)
    }

    pub fn neg(self) -> Self {
        Self(-self.0)
    }

    pub fn abs(self) -> Self {
        Self(self.0.abs())
    }

    pub fn floor(self) -> Self {
        Self(self.0.floor())
    }

    pub fn ceiling(self) -> Self {
        Self(self.0.ceil())
    }

    pub fn truncate(self) -> Self {
        Self(self.0.trunc())
    }

    /// Round to nearest integer, ties to even (R7RS).
    pub fn round(self) -> Self {
        if !self.0.is_finite() {
            return self;
        }
        let floored = self.0.floor();
        let diff = self.0 - floored;
        if diff < 0.5 {
            Self(floored)
        } else if diff > 0.5 {
            Self(floored + 1.0)
        } else if floored % 2.0 == 0.0 {
            Self(floored)
        } else {
            Self(floored + 1.0)
        }
    }

    pub fn sqrt(self) -> Result<Self, ArrivalError> {
        if self.0 < 0.0 {
            return Err(complex_door());
        }
        Ok(Self(self.0.sqrt()))
    }

    pub fn exp(self) -> Self {
        Self(self.0.exp())
    }

    pub fn log(self) -> Self {
        Self(self.0.ln())
    }

    pub fn sin(self) -> Self {
        Self(self.0.sin())
    }

    pub fn cos(self) -> Self {
        Self(self.0.cos())
    }

    pub fn tan(self) -> Self {
        Self(self.0.tan())
    }

    pub fn pow(self, exponent: Self) -> Result<Self, ArrivalError> {
        if self.0 == 0.0 {
            if exponent.0 == 0.0 {
                return Ok(Self(1.0));
            }
            if exponent.0 < 0.0 {
                return Err(ArrivalError::door_with_code(
                    "E-DIV-BY-ZERO",
                    "expt: 0 raised to a negative power",
                ));
            }
            return Ok(Self(0.0));
        }
        Ok(Self(self.0.powf(exponent.0)))
    }

    /// Convert finite float to exact rational, preserving clean short decimals and
    /// falling back to IEEE-754 binary64 bit decomposition (`mantissa * 2^exp`) + best
    /// safe-range convergent when the shortest decimal denominator exceeds `MAX_SAFE_INT`.
    pub fn to_exact(self) -> Result<AExact, ArrivalError> {
        if self.0.is_nan() {
            return Err(ArrivalError::door_with_code(
                "E-INEXACT-TO-EXACT",
                "NaN cannot be converted to exact",
            ));
        }
        if self.0.is_infinite() {
            return Err(ArrivalError::door_with_code(
                "E-INEXACT-TO-EXACT",
                "infinite number cannot be converted to exact",
            ));
        }
        if self.0 == 0.0 {
            return Ok(AExact::ZERO);
        }
        if self.0.abs() > MAX_SAFE_INT as f64 {
            return Err(ArrivalError::numeric_overflow(
                "inexact->exact",
                format!(
                    "exact overflow in inexact->exact: {} exceeds safe integer range ±{MAX_SAFE_INT}",
                    self.0
                ),
            ));
        }
        if self.0.fract() == 0.0 {
            let n = self.0 as i64;
            return AExact::mint(n, 1, "inexact->exact");
        }
        let s = format!("{}", self.0);
        if let Ok(exact) = parse_decimal_to_exact(&s, "inexact->exact") {
            return Ok(exact);
        }

        // Decompose IEEE-754 binary64 bits directly: value = (-1)^sign * mantissa * 2^exp2.
        let bits = self.0.to_bits();
        let neg = (bits >> 63) != 0;
        let exp_bits = ((bits >> 52) & 0x7ff) as i32;
        let frac_bits = bits & 0x000f_ffff_ffff_ffff;
        let (mut mantissa, mut exp2): (u64, i32) = if exp_bits == 0 {
            (frac_bits, 1 - 1023 - 52)
        } else {
            ((1u64 << 52) | frac_bits, exp_bits - 1023 - 52)
        };
        let tz = mantissa.trailing_zeros();
        mantissa >>= tz;
        exp2 += tz as i32;

        if exp2 >= 0 {
            let shifted = (mantissa as i128)
                .checked_shl(exp2 as u32)
                .ok_or_else(|| {
                    ArrivalError::numeric_overflow(
                        "inexact->exact",
                        format!("exact overflow in inexact->exact: {}", self.0),
                    )
                })?;
            let signed = if neg { -shifted } else { shifted };
            return AExact::mint_i128(signed, 1, "inexact->exact");
        }

        let shift = (-exp2) as u32;
        if shift <= 52 {
            let denom = 1i64 << shift;
            let num = if neg {
                -(mantissa as i64)
            } else {
                mantissa as i64
            };
            return AExact::mint(num, denom, "inexact->exact");
        }

        // Denominator 2^shift exceeds MAX_SAFE_INT (e.g. 1.0/3.0 has shift=54).
        // Compute the best continued-fraction convergent within ±MAX_SAFE_INT.
        if self.0.abs() < 1.0 / (MAX_SAFE_INT as f64) || shift > 126 {
            return Err(ArrivalError::numeric_overflow(
                "inexact->exact",
                format!(
                    "exact overflow in inexact->exact: {} cannot be represented within ±{MAX_SAFE_INT}",
                    self.0
                ),
            ));
        }

        let mut num = mantissa as u128;
        let mut den = 1u128 << shift;
        let mut p0: u128 = 0;
        let mut q0: u128 = 1;
        let mut p1: u128 = 1;
        let mut q1: u128 = 0;
        let max_safe = MAX_SAFE_INT as u128;
        while den != 0 {
            let a = num / den;
            let rem = num % den;
            let Some(p2) = a.checked_mul(p1).and_then(|v| v.checked_add(p0)) else {
                break;
            };
            let Some(q2) = a.checked_mul(q1).and_then(|v| v.checked_add(q0)) else {
                break;
            };
            if p2 > max_safe || q2 > max_safe {
                break;
            }
            p0 = p1;
            q0 = q1;
            p1 = p2;
            q1 = q2;
            num = den;
            den = rem;
        }
        if p1 == 0 || q1 == 0 {
            return Err(ArrivalError::numeric_overflow(
                "inexact->exact",
                format!(
                    "exact overflow in inexact->exact: {} cannot be represented within ±{MAX_SAFE_INT}",
                    self.0
                ),
            ));
        }
        let signed = if neg { -(p1 as i64) } else { p1 as i64 };
        AExact::mint(signed, q1 as i64, "inexact->exact")
    }
}

impl fmt::Display for AInexact {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_nan() {
            f.write_str("+nan.0")
        } else if self.0 == f64::INFINITY {
            f.write_str("+inf.0")
        } else if self.0 == f64::NEG_INFINITY {
            f.write_str("-inf.0")
        } else if self.0.fract() == 0.0 {
            if self.0 == 0.0 {
                if self.0.is_sign_negative() {
                    f.write_str("-0.0")
                } else {
                    f.write_str("0.0")
                }
            } else {
                write!(f, "{:.0}.0", self.0)
            }
        } else {
            write!(f, "{}", self.0)
        }
    }
}

pub fn complex_door() -> ArrivalError {
    ArrivalError::door_with_code(
        "E-COMPLEX-UNSUPPORTED",
        "complex numbers are not supported in arrival",
    )
}

/// Unified real Scheme number (either exact rational or inexact float).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum SchemeNumber {
    Exact(AExact),
    Inexact(AInexact),
}

impl SchemeNumber {
    pub const fn is_exact(self) -> bool {
        matches!(self, Self::Exact(_))
    }

    pub const fn is_inexact(self) -> bool {
        matches!(self, Self::Inexact(_))
    }

    pub fn is_integer(self) -> bool {
        match self {
            Self::Exact(e) => e.is_integer(),
            Self::Inexact(i) => i.is_integer(),
        }
    }

    pub fn is_rational(self) -> bool {
        match self {
            Self::Exact(_) => true,
            Self::Inexact(i) => i.is_rational(),
        }
    }

    pub fn is_zero(self) -> bool {
        match self {
            Self::Exact(e) => e.is_zero(),
            Self::Inexact(i) => i.is_zero(),
        }
    }

    pub fn is_nan(self) -> bool {
        match self {
            Self::Exact(_) => false,
            Self::Inexact(i) => i.is_nan(),
        }
    }

    pub fn is_infinite(self) -> bool {
        match self {
            Self::Exact(_) => false,
            Self::Inexact(i) => i.is_infinite(),
        }
    }

    pub fn is_finite(self) -> bool {
        match self {
            Self::Exact(_) => true,
            Self::Inexact(i) => i.is_finite(),
        }
    }

    pub fn to_inexact(self) -> AInexact {
        match self {
            Self::Exact(e) => e.exact_to_inexact(),
            Self::Inexact(i) => i,
        }
    }

    pub fn to_exact(self) -> Result<AExact, ArrivalError> {
        match self {
            Self::Exact(e) => Ok(e),
            Self::Inexact(i) => i.to_exact(),
        }
    }

    pub fn eqv(self, other: Self) -> bool {
        match (self, other) {
            (Self::Exact(a), Self::Exact(b)) => a == b,
            (Self::Inexact(a), Self::Inexact(b)) => a.eqv(b),
            _ => false,
        }
    }

    pub fn numeric_cmp(self, other: Self) -> Option<Ordering> {
        match (self, other) {
            (Self::Exact(a), Self::Exact(b)) => Some(a.cmp_exact(b)),
            (a, b) => a.to_inexact().cmp_inexact(b.to_inexact()),
        }
    }

    pub fn numeric_eq(self, other: Self) -> bool {
        self.numeric_cmp(other) == Some(Ordering::Equal)
    }

    pub fn add(self, other: Self) -> Result<Self, ArrivalError> {
        match (self, other) {
            (Self::Exact(a), Self::Exact(b)) => Ok(Self::Exact(a.add(b)?)),
            (a, b) => Ok(Self::Inexact(a.to_inexact().add(b.to_inexact()))),
        }
    }

    pub fn sub(self, other: Self) -> Result<Self, ArrivalError> {
        match (self, other) {
            (Self::Exact(a), Self::Exact(b)) => Ok(Self::Exact(a.sub(b)?)),
            (a, b) => Ok(Self::Inexact(a.to_inexact().sub(b.to_inexact()))),
        }
    }

    pub fn mul(self, other: Self) -> Result<Self, ArrivalError> {
        match (self, other) {
            (Self::Exact(a), Self::Exact(b)) => Ok(Self::Exact(a.mul(b)?)),
            (a, b) => Ok(Self::Inexact(a.to_inexact().mul(b.to_inexact()))),
        }
    }

    pub fn div(self, other: Self) -> Result<Self, ArrivalError> {
        match (self, other) {
            (Self::Exact(a), Self::Exact(b)) => Ok(Self::Exact(a.div(b)?)),
            (a, b) => Ok(Self::Inexact(a.to_inexact().div(b.to_inexact()))),
        }
    }

    pub fn neg(self) -> Result<Self, ArrivalError> {
        match self {
            Self::Exact(a) => Ok(Self::Exact(a.neg()?)),
            Self::Inexact(a) => Ok(Self::Inexact(a.neg())),
        }
    }

    pub fn abs(self) -> Result<Self, ArrivalError> {
        match self {
            Self::Exact(a) => Ok(Self::Exact(a.abs()?)),
            Self::Inexact(a) => Ok(Self::Inexact(a.abs())),
        }
    }

    pub fn floor(self) -> Result<Self, ArrivalError> {
        match self {
            Self::Exact(a) => Ok(Self::Exact(a.floor()?)),
            Self::Inexact(a) => Ok(Self::Inexact(a.floor())),
        }
    }

    pub fn ceiling(self) -> Result<Self, ArrivalError> {
        match self {
            Self::Exact(a) => Ok(Self::Exact(a.ceiling()?)),
            Self::Inexact(a) => Ok(Self::Inexact(a.ceiling())),
        }
    }

    pub fn truncate(self) -> Result<Self, ArrivalError> {
        match self {
            Self::Exact(a) => Ok(Self::Exact(a.truncate()?)),
            Self::Inexact(a) => Ok(Self::Inexact(a.truncate())),
        }
    }

    pub fn round(self) -> Result<Self, ArrivalError> {
        match self {
            Self::Exact(a) => Ok(Self::Exact(a.round()?)),
            Self::Inexact(a) => Ok(Self::Inexact(a.round())),
        }
    }

    pub fn quotient(self, other: Self) -> Result<Self, ArrivalError> {
        match (self, other) {
            (Self::Exact(a), Self::Exact(b)) => Ok(Self::Exact(a.quotient(b)?)),
            (a, b) => {
                let ea = a.to_exact()?;
                let eb = b.to_exact()?;
                Ok(Self::Inexact(ea.quotient(eb)?.exact_to_inexact()))
            }
        }
    }

    pub fn remainder(self, other: Self) -> Result<Self, ArrivalError> {
        match (self, other) {
            (Self::Exact(a), Self::Exact(b)) => Ok(Self::Exact(a.remainder(b)?)),
            (a, b) => {
                let ea = a.to_exact()?;
                let eb = b.to_exact()?;
                Ok(Self::Inexact(ea.remainder(eb)?.exact_to_inexact()))
            }
        }
    }

    pub fn modulo(self, other: Self) -> Result<Self, ArrivalError> {
        match (self, other) {
            (Self::Exact(a), Self::Exact(b)) => Ok(Self::Exact(a.modulo(b)?)),
            (a, b) => {
                let ea = a.to_exact()?;
                let eb = b.to_exact()?;
                Ok(Self::Inexact(ea.modulo(eb)?.exact_to_inexact()))
            }
        }
    }

    pub fn gcd(self, other: Self) -> Result<Self, ArrivalError> {
        match (self, other) {
            (Self::Exact(a), Self::Exact(b)) => Ok(Self::Exact(a.gcd(b)?)),
            (a, b) => {
                let ea = a.to_exact()?;
                let eb = b.to_exact()?;
                Ok(Self::Inexact(ea.gcd(eb)?.exact_to_inexact()))
            }
        }
    }

    pub fn lcm(self, other: Self) -> Result<Self, ArrivalError> {
        match (self, other) {
            (Self::Exact(a), Self::Exact(b)) => Ok(Self::Exact(a.lcm(b)?)),
            (a, b) => {
                let ea = a.to_exact()?;
                let eb = b.to_exact()?;
                Ok(Self::Inexact(ea.lcm(eb)?.exact_to_inexact()))
            }
        }
    }

    pub fn sqrt(self) -> Result<Self, ArrivalError> {
        match self {
            Self::Exact(e) => {
                if e.is_negative() {
                    return Err(complex_door());
                }
                if e.is_zero() {
                    return Ok(Self::Exact(AExact::ZERO));
                }
                let sn = integer_sqrt_exact(e.num().unsigned_abs());
                let sd = integer_sqrt_exact(e.denom().unsigned_abs());
                if let (Some(rn), Some(rd)) = (sn, sd) {
                    let rn_i = i64::try_from(rn).map_err(|_| {
                        ArrivalError::numeric_overflow("sqrt", "sqrt numerator overflow")
                    })?;
                    let rd_i = i64::try_from(rd).map_err(|_| {
                        ArrivalError::numeric_overflow("sqrt", "sqrt denominator overflow")
                    })?;
                    return Ok(Self::Exact(AExact::mint(rn_i, rd_i, "sqrt")?));
                }
                Ok(Self::Inexact(e.exact_to_inexact().sqrt()?))
            }
            Self::Inexact(i) => Ok(Self::Inexact(i.sqrt()?)),
        }
    }

    pub fn expt(self, exp: Self) -> Result<Self, ArrivalError> {
        match (self, exp) {
            (Self::Exact(base), Self::Exact(e)) if e.is_integer() => {
                Ok(Self::Exact(base.expt_int(e.num())?))
            }
            (a, b) => Ok(Self::Inexact(a.to_inexact().pow(b.to_inexact())?)),
        }
    }
}

impl fmt::Display for SchemeNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exact(e) => write!(f, "{e}"),
            Self::Inexact(i) => write!(f, "{i}"),
        }
    }
}

fn integer_sqrt_exact(n: u64) -> Option<u64> {
    if n <= 1 {
        return Some(n);
    }
    let root = (n as f64).sqrt().round() as u64;
    if (root as u128) * (root as u128) == (n as u128) {
        Some(root)
    } else {
        None
    }
}

/// Parse an exact decimal string (optional sign, optional `.`, optional `e`/`E` exponent)
/// into a normalized `AExact`, failing on overflow.
fn parse_decimal_to_exact(raw: &str, op: &str) -> Result<AExact, ArrivalError> {
    let s = raw;
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };

    let (mantissa, exp10): (&str, i64) =
        if let Some(pos) = rest.find(['e', 'E', 's', 'S', 'f', 'F', 'd', 'D', 'l', 'L']) {
            let e_str = &rest[pos + 1..];
            let e_val: i64 = e_str
                .parse()
                .map_err(|_| ArrivalError::syntax(format!("invalid exponent in number: {raw}")))?;
            (&rest[..pos], e_val)
        } else {
            (rest, 0)
        };

    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((a, b)) => (a, b),
        None => (mantissa, ""),
    };

    if int_part.is_empty() && frac_part.is_empty() {
        return Err(ArrivalError::syntax_with_code(
            "E-NUMERIC-CONSTANT",
            format!("empty mantissa in number: {raw}"),
        ));
    }

    let mut digits = String::with_capacity(int_part.len() + frac_part.len());
    digits.push_str(int_part);
    digits.push_str(frac_part);
    if !digits.bytes().all(|ch| ch.is_ascii_digit()) {
        return Err(ArrivalError::syntax(format!("invalid digit in number: {raw}")));
    }
    let trimmed = digits.trim_start_matches('0');
    if trimmed.is_empty() {
        return Ok(AExact::ZERO);
    }

    let mut scale: i64 = exp10.saturating_sub(frac_part.len() as i64);
    let mut sig = trimmed;
    while sig.ends_with('0') && scale < 0 {
        sig = &sig[..sig.len() - 1];
        scale = scale.saturating_add(1);
    }

    if scale.abs() > 40 {
        return Err(ArrivalError::numeric_overflow(
            op,
            format!("exact overflow in {op}: {raw} exceeds safe integer range ±{MAX_SAFE_INT}"),
        ));
    }

    let mut num: i128 = 0;
    for ch in sig.bytes() {
        num = num.checked_mul(10).and_then(|v| v.checked_add((ch - b'0') as i128)).ok_or_else(|| {
            ArrivalError::numeric_overflow(
                op,
                format!("exact overflow in {op}: {raw} exceeds safe integer range ±{MAX_SAFE_INT}"),
            )
        })?;
    }

    let mut denom: i128 = 1;
    if scale > 0 {
        for _ in 0..scale {
            num = num.checked_mul(10).ok_or_else(|| {
                ArrivalError::numeric_overflow(
                    op,
                    format!("exact overflow in {op}: {raw} exceeds safe integer range ±{MAX_SAFE_INT}"),
                )
            })?;
            if num > MAX_SAFE_I128 {
                return Err(ArrivalError::numeric_overflow(
                    op,
                    format!("exact overflow in {op}: {raw} exceeds safe integer range ±{MAX_SAFE_INT}"),
                ));
            }
        }
    } else if scale < 0 {
        for _ in 0..(-scale) {
            denom = denom.checked_mul(10).ok_or_else(|| {
                ArrivalError::numeric_overflow(
                    op,
                    format!("exact overflow in {op}: denominator of {raw} exceeds safe integer range"),
                )
            })?;
        }
    }

    if neg {
        num = -num;
    }

    AExact::mint_i128(num, denom, op)
}

fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let t = b;
        b = a % b;
        a = t;
    }
    a
}

fn parse_radix_int_i128(digits: &str, radix: u32, raw: &str) -> Result<i128, ArrivalError> {
    if digits.is_empty() {
        return Err(ArrivalError::syntax_with_code(
            "E-NUMERIC-CONSTANT",
            format!("missing digits in number: {raw}"),
        ));
    }
    let mut acc: i128 = 0;
    for b in digits.bytes() {
        let ch = b as char;
        let d = ch.to_digit(radix).ok_or_else(|| {
            ArrivalError::syntax_with_code(
                "E-NUMERIC-CONSTANT",
                format!("invalid base-{radix} digit '{ch}' in number: {raw}"),
            )
        })?;
        acc = acc
            .checked_mul(radix as i128)
            .and_then(|v| v.checked_add(d as i128))
            .ok_or_else(|| {
                ArrivalError::numeric_overflow(
                    "read-number",
                    format!("exact integer literal out of safe range: {raw}"),
                )
            })?;
        if acc > MAX_SAFE_I128 {
            return Err(ArrivalError::numeric_overflow(
                "read-number",
                format!("exact integer literal {raw} exceeds safe-integer range ±{MAX_SAFE_INT}"),
            ));
        }
    }
    Ok(acc)
}

fn parse_radix_int_f64(digits: &str, radix: u32, raw: &str) -> Result<f64, ArrivalError> {
    if digits.is_empty() {
        return Err(ArrivalError::syntax_with_code(
            "E-NUMERIC-CONSTANT",
            format!("missing digits in number: {raw}"),
        ));
    }
    let base = radix as f64;
    let mut acc = 0.0f64;
    for b in digits.bytes() {
        let ch = b as char;
        let d = ch.to_digit(radix).ok_or_else(|| {
            ArrivalError::syntax_with_code(
                "E-NUMERIC-CONSTANT",
                format!("invalid base-{radix} digit '{ch}' in number: {raw}"),
            )
        })?;
        acc = acc * base + (d as f64);
    }
    Ok(acc)
}

/// Parse an R7RS real number literal supporting `#b/#o/#d/#x/#e/#i`, rationals `a/b`,
/// decimals, exponents, and `+inf.0`/`-inf.0`/`+nan.0`/`-nan.0`.
pub fn parse_scheme_number(raw: &str) -> Result<SchemeNumber, ArrivalError> {
    parse_scheme_number_with_radix(raw, 10)
}

/// Parse an R7RS real number literal with a caller-supplied default radix (used by `string->number`).
pub fn parse_scheme_number_with_radix(
    raw: &str,
    default_radix: u32,
) -> Result<SchemeNumber, ArrivalError> {
    if !(2..=36).contains(&default_radix) {
        return Err(ArrivalError::syntax_with_code(
            "E-NUMERIC-CONSTANT",
            format!("invalid radix {default_radix}: expected integer in 2..=36"),
        ));
    }
    let s = raw;
    if s.is_empty() {
        return Err(ArrivalError::syntax("empty number literal"));
    }

    let mut rest = s;
    let mut radix: Option<u32> = None;
    let mut exactness: Option<bool> = None; // Some(true) = exact, Some(false) = inexact

    while let Some(after_hash) = rest.strip_prefix('#') {
        let mut chars = after_hash.chars();
        let Some(flag) = chars.next() else {
            return Err(ArrivalError::syntax(format!("incomplete numeric prefix: {raw}")));
        };
        rest = chars.as_str();
        match flag.to_ascii_lowercase() {
            'b' => {
                if radix.replace(2).is_some() {
                    return Err(ArrivalError::syntax(format!("duplicate radix prefix: {raw}")));
                }
            }
            'o' => {
                if radix.replace(8).is_some() {
                    return Err(ArrivalError::syntax(format!("duplicate radix prefix: {raw}")));
                }
            }
            'd' => {
                if radix.replace(10).is_some() {
                    return Err(ArrivalError::syntax(format!("duplicate radix prefix: {raw}")));
                }
            }
            'x' => {
                if radix.replace(16).is_some() {
                    return Err(ArrivalError::syntax(format!("duplicate radix prefix: {raw}")));
                }
            }
            'e' => {
                if exactness.replace(true).is_some() {
                    return Err(ArrivalError::syntax(format!("duplicate exactness prefix: {raw}")));
                }
            }
            'i' => {
                if exactness.replace(false).is_some() {
                    return Err(ArrivalError::syntax(format!("duplicate exactness prefix: {raw}")));
                }
            }
            _ => {
                return Err(ArrivalError::syntax_with_code(
                    "E-NUMERIC-CONSTANT",
                    format!("invalid numeric prefix in: {raw}"),
                ));
            }
        }
    }

    let radix = radix.unwrap_or(default_radix);
    let lower = rest.to_ascii_lowercase();

    // Non-finite special literals (radix-independent).
    if lower == "+inf.0" || lower == "-inf.0" || lower == "+nan.0" || lower == "-nan.0" {
        if exactness == Some(true) {
            return Err(ArrivalError::door_with_code(
                "E-INEXACT-TO-EXACT",
                format!("non-finite literal {raw} cannot be exact"),
            ));
        }
        let val = match lower.as_str() {
            "+inf.0" => AInexact::POS_INF,
            "-inf.0" => AInexact::NEG_INF,
            _ => AInexact::NAN,
        };
        return Ok(SchemeNumber::Inexact(val));
    }

    // Reject complex literals loudly (R7RS subset door).
    if lower.ends_with('i') || lower.contains('@') {
        let looks_like_imag = lower == "+i"
            || lower == "-i"
            || (lower.ends_with('i')
                && rest.len() > 1
                && (rest.contains('+') || rest.contains('-'))
                && is_plausible_complex_suffix(&lower[..lower.len() - 1]));
        if looks_like_imag || (lower.contains('@') && is_plausible_polar(&lower)) {
            return Err(complex_door());
        }
    }

    // Sign prefix.
    let (neg, unsigned) = if let Some(r) = rest.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = rest.strip_prefix('+') {
        (false, r)
    } else {
        (false, rest)
    };

    if unsigned.is_empty() {
        return Err(ArrivalError::syntax_with_code(
            "E-NUMERIC-CONSTANT",
            format!("invalid number literal: {raw}"),
        ));
    }

    // Reject trailing `i` (pure imaginary like `3i` or `4.0i`).
    if unsigned.ends_with(['i', 'I']) && radix != 16 {
        return Err(complex_door());
    }

    // Rational `a/b`.
    if let Some((num_s, den_s)) = unsigned.split_once('/') {
        if den_s.contains('/') {
            return Err(ArrivalError::syntax_with_code(
                "E-NUMERIC-CONSTANT",
                format!("invalid rational literal: {raw}"),
            ));
        }
        if exactness == Some(false) {
            let n = parse_radix_int_f64(num_s, radix, raw)?;
            let d = parse_radix_int_f64(den_s, radix, raw)?;
            let signed_n = if neg { -n } else { n };
            return Ok(SchemeNumber::Inexact(AInexact(signed_n / d)));
        }
        let n = parse_radix_int_i128(num_s, radix, raw)?;
        let d = parse_radix_int_i128(den_s, radix, raw)?;
        if d == 0 {
            return Err(ArrivalError::door_with_code(
                "E-DIV-BY-ZERO",
                format!("rational literal has zero denominator: {raw}"),
            ));
        }
        let signed_n = if neg { -n } else { n };
        let exact = AExact::mint(
            check_safe_i128(signed_n, "read-number")?,
            check_safe_i128(d, "read-number")?,
            "read-number",
        )?;
        return Ok(SchemeNumber::Exact(exact));
    }

    let has_decimal_or_exp = radix == 10
        && (unsigned.contains('.')
            || unsigned.contains(['e', 'E', 's', 'S', 'f', 'F', 'd', 'D', 'l', 'L']));

    if has_decimal_or_exp {
        if exactness == Some(true) {
            let exact = parse_decimal_to_exact(rest, "read-number")?;
            return Ok(SchemeNumber::Exact(exact));
        }
        // Normalize R7RS exponent markers (`s`/`f`/`d`/`l`) to `e` for Rust f64::parse.
        let normalized: String = rest
            .chars()
            .map(|c| match c {
                's' | 'S' | 'f' | 'F' | 'd' | 'D' | 'l' | 'L' => 'e',
                _ => c,
            })
            .collect();
        let val: f64 = normalized
            .parse()
            .map_err(|_| ArrivalError::syntax(format!("invalid floating-point literal: {raw}")))?;
        return Ok(SchemeNumber::Inexact(AInexact(val)));
    }

    // Integer in `radix`.
    if exactness == Some(false) {
        let mag = parse_radix_int_f64(unsigned, radix, raw)?;
        let signed = if neg { -mag } else { mag };
        return Ok(SchemeNumber::Inexact(AInexact(signed)));
    }

    let mag = parse_radix_int_i128(unsigned, radix, raw)?;
    let signed = if neg { -mag } else { mag };
    let n = check_safe_i128(signed, "read-number")?;
    Ok(SchemeNumber::Exact(AExact::from_int(n)?))
}

/// Returns true if a symbol-shaped token starts like an R7RS number literal
/// (digit, `.<digit>`, `+/-<digit>`, `+/-.<digit>`, `+inf.0`/`-inf.0`/`+nan.0`/`-nan.0`,
/// or `#b/#o/#d/#x/#e/#i`).
fn is_unsigned_real_like(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    if s == "inf.0" || s == "nan.0" {
        return true;
    }
    if let Some((a, b)) = s.split_once('/') {
        return !a.is_empty()
            && !b.is_empty()
            && a.bytes().all(|c| c.is_ascii_digit())
            && b.bytes().all(|c| c.is_ascii_digit());
    }
    let (mantissa, exp_opt) = match s.find('e') {
        Some(idx) => (&s[..idx], Some(&s[idx + 1..])),
        None => (s, None),
    };
    if let Some(exp) = exp_opt {
        let exp_digits = exp.strip_prefix(['+', '-']).unwrap_or(exp);
        if exp_digits.is_empty() || !exp_digits.bytes().all(|c| c.is_ascii_digit()) {
            return false;
        }
    }
    if let Some((ip, fp)) = mantissa.split_once('.') {
        (!ip.is_empty() || !fp.is_empty())
            && ip.bytes().all(|c| c.is_ascii_digit())
            && fp.bytes().all(|c| c.is_ascii_digit())
    } else {
        !mantissa.is_empty() && mantissa.bytes().all(|c| c.is_ascii_digit())
    }
}

fn is_plausible_complex_suffix(without_i: &str) -> bool {
    let Some(split) = without_i.rfind(['+', '-']) else {
        return false;
    };
    let imag = &without_i[split + 1..];
    imag.is_empty() || is_unsigned_real_like(imag)
}

fn is_plausible_polar(lower: &str) -> bool {
    let Some((mag, ang)) = lower.split_once('@') else {
        return false;
    };
    let mag_u = mag.strip_prefix(['+', '-']).unwrap_or(mag);
    let ang_u = ang.strip_prefix(['+', '-']).unwrap_or(ang);
    is_unsigned_real_like(mag_u) && is_unsigned_real_like(ang_u)
}

pub fn looks_like_number(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.is_empty() || raw == "1+" || raw == "1-" {
        return false;
    }
    if bytes[0] == b'#' && bytes.len() >= 2 {
        return matches!(
            bytes[1].to_ascii_lowercase(),
            b'b' | b'o' | b'd' | b'x' | b'e' | b'i'
        );
    }
    let lower = raw.to_ascii_lowercase();
    if bytes[0].is_ascii_digit() {
        return is_unsigned_real_like(&lower)
            || lower
                .strip_suffix('i')
                .is_some_and(|w| is_plausible_complex_suffix(w) || is_unsigned_real_like(w))
            || is_plausible_polar(&lower);
    }
    if (bytes[0] == b'+' || bytes[0] == b'-') && bytes.len() >= 2 {
        if lower == "+inf.0" || lower == "-inf.0" || lower == "+nan.0" || lower == "-nan.0" {
            return true;
        }
        if lower == "+i" || lower == "-i" {
            return true;
        }
        let unsigned = &lower[1..];
        if bytes[1].is_ascii_digit() || (bytes[1] == b'.' && bytes.len() >= 3 && bytes[2].is_ascii_digit()) {
            return is_unsigned_real_like(unsigned)
                || unsigned
                    .strip_suffix('i')
                    .is_some_and(|w| is_plausible_complex_suffix(w) || is_unsigned_real_like(w))
                || is_plausible_polar(&lower);
        }
    }
    if bytes[0] == b'.' && bytes.len() >= 2 && bytes[1].is_ascii_digit() {
        return is_unsigned_real_like(&lower);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_rational_arithmetic_and_normalization() {
        let third = AExact::new(1, 3).unwrap();
        let two_thirds = AExact::new(2, 3).unwrap();
        assert_eq!(third.add(two_thirds).unwrap(), AExact::ONE);
        assert_eq!(AExact::new(10, 2).unwrap(), AExact::from_int(5).unwrap());
        assert_eq!(AExact::new(-6, -9).unwrap(), AExact::new(2, 3).unwrap());
        assert_eq!(AExact::new(0, -5).unwrap(), AExact::ZERO);
        assert_eq!(AExact::new(3, -4).unwrap().num(), -3);
        assert_eq!(AExact::new(3, -4).unwrap().denom(), 4);
    }

    #[test]
    fn exact_overflow_doors_without_widening() {
        let max = AExact::from_int(MAX_SAFE_INT).unwrap();
        let one = AExact::ONE;
        let err = max.add(one).unwrap_err();
        assert_eq!(err.code(), "E-NUMERIC-OVERFLOW");

        let big = AExact::from_int(94_906_266).unwrap();
        assert_eq!(big.mul(big).unwrap_err().code(), "E-NUMERIC-OVERFLOW");

        assert_eq!(
            AExact::from_int(2).unwrap().expt_int(62).unwrap_err().code(),
            "E-NUMERIC-OVERFLOW"
        );
        assert_eq!(
            AInexact(1e300).to_exact().unwrap_err().code(),
            "E-NUMERIC-OVERFLOW"
        );
    }

    #[test]
    fn exact_rounding_and_modular_ops() {
        assert_eq!(AExact::new(5, 2).unwrap().round().unwrap().num(), 2);
        assert_eq!(AExact::new(7, 2).unwrap().round().unwrap().num(), 4);
        assert_eq!(AExact::new(-5, 2).unwrap().round().unwrap().num(), -2);
        assert_eq!(AExact::new(-7, 2).unwrap().round().unwrap().num(), -4);
        assert_eq!(AExact::new(4, 3).unwrap().round().unwrap().num(), 1);
        assert_eq!(AExact::new(5, 3).unwrap().round().unwrap().num(), 2);
        assert_eq!(AExact::new(-7, 3).unwrap().floor().unwrap().num(), -3);
        assert_eq!(AExact::new(7, 3).unwrap().ceiling().unwrap().num(), 3);
        assert_eq!(AExact::new(-7, 3).unwrap().truncate().unwrap().num(), -2);

        let a = AExact::from_int(-13).unwrap();
        let b = AExact::from_int(4).unwrap();
        assert_eq!(a.quotient(b).unwrap().num(), -3);
        assert_eq!(a.remainder(b).unwrap().num(), -1);
        assert_eq!(a.modulo(b).unwrap().num(), 3);
        assert_eq!(AExact::from_int(12).unwrap().gcd(AExact::from_int(18).unwrap()).unwrap().num(), 6);
        assert_eq!(AExact::from_int(12).unwrap().lcm(AExact::from_int(18).unwrap()).unwrap().num(), 36);
        assert_eq!(AExact::from_int(2).unwrap().expt_int(-1).unwrap(), AExact::new(1, 2).unwrap());
    }

    #[test]
    fn inexact_and_contagion_rules() {
        let e1 = SchemeNumber::Exact(AExact::ONE);
        let i1 = SchemeNumber::Inexact(AInexact(1.0));
        assert!(e1.numeric_eq(i1));
        assert!(!e1.eqv(i1));
        assert!(e1.add(i1).unwrap().is_inexact());

        let nan = AInexact::NAN;
        assert!(nan.eqv(AInexact::NAN));
        assert!(!nan.numeric_eq(AInexact::NAN));
        assert!(!AInexact(0.0).eqv(AInexact(-0.0)));
        assert!(AInexact(0.0).numeric_eq(AInexact(-0.0)));
        assert_eq!(AInexact(-1.0).sqrt().unwrap_err().code(), "E-COMPLEX-UNSUPPORTED");
        assert_eq!(AInexact(0.1).to_exact().unwrap(), AExact::new(1, 10).unwrap());
    }

    #[test]
    fn parse_scheme_number_all_forms() {
        assert_eq!(
            parse_scheme_number("#b101").unwrap().to_exact().unwrap(),
            AExact::from_int(5).unwrap()
        );
        assert_eq!(
            parse_scheme_number("#o17").unwrap().to_exact().unwrap(),
            AExact::from_int(15).unwrap()
        );
        assert_eq!(
            parse_scheme_number("#xff").unwrap().to_exact().unwrap(),
            AExact::from_int(255).unwrap()
        );
        assert_eq!(
            parse_scheme_number("#d42").unwrap().to_exact().unwrap(),
            AExact::from_int(42).unwrap()
        );
        assert_eq!(
            parse_scheme_number("#e1.5").unwrap().to_exact().unwrap(),
            AExact::new(3, 2).unwrap()
        );
        assert!(parse_scheme_number("#i3/4").unwrap().is_inexact());
        assert_eq!(parse_scheme_number("#i3/4").unwrap().to_inexact().0, 0.75);
        assert_eq!(
            parse_scheme_number("1/3").unwrap().to_exact().unwrap(),
            AExact::new(1, 3).unwrap()
        );
        assert!(parse_scheme_number("+inf.0").unwrap().to_inexact().0.is_infinite());
        assert!(parse_scheme_number("-inf.0").unwrap().to_inexact().0.is_sign_negative());
        assert!(parse_scheme_number("+nan.0").unwrap().is_nan());
        assert_eq!(
            parse_scheme_number("9007199254740993").unwrap_err().code(),
            "E-NUMERIC-OVERFLOW"
        );
        assert_eq!(
            parse_scheme_number("3+4i").unwrap_err().code(),
            "E-COMPLEX-UNSUPPORTED"
        );
        assert!(!looks_like_number("1+"));
        assert!(!looks_like_number("1-"));
        assert!(looks_like_number("1+2i"));
    }

    #[test]
    fn wave0_vm05_numeric_tower_regressions() {
        // Empty mantissa and huge exponent guards
        assert!(parse_scheme_number("#e.").is_err());
        assert!(parse_scheme_number("#ee5").is_err());
        assert_eq!(
            parse_scheme_number("#e1e2000000000").unwrap_err().code(),
            "E-NUMERIC-OVERFLOW"
        );
        // No silent trim and radix validation
        assert!(parse_scheme_number_with_radix(" 42 ", 10).is_err());
        assert!(parse_scheme_number_with_radix("10", 1).is_err());
        assert!(parse_scheme_number_with_radix("10", 37).is_err());

        // GCD reduction in i128 before MAX_SAFE_INT check
        let a = AExact::new(1, MAX_SAFE_INT).unwrap();
        let sum = a.add(a).unwrap();
        assert_eq!(sum, AExact::new(2, MAX_SAFE_INT).unwrap());
        let diff = sum.sub(a).unwrap();
        assert_eq!(diff, a);

        // IEEE-754 binary64 fallback for (exact (/ 1.0 3.0))
        assert_eq!(AInexact(1.0 / 3.0).to_exact().unwrap(), AExact::new(1, 3).unwrap());
        assert_eq!(AInexact(-0.0).to_string(), "-0.0");
        assert_eq!(AInexact(0.0).to_string(), "0.0");
    }
}
