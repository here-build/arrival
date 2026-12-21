#![allow(dead_code)]

use arrival_core::{ArrivalError, ReadOptions, ValueArena, ValueId, read_datum, read_program_with_options};
use arrival_syntax::{Dialect, LexOptions, lex_scheme};

/// Deterministic xorshift64 PRNG for dependency-free property-based law tests.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub const fn new(seed: u64) -> Self {
        Self(if seed == 0 { 0x9E37_79B9_7F4A_7C15 } else { seed })
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    pub fn next_usize(&mut self, bound: usize) -> usize {
        if bound == 0 {
            return 0;
        }
        (self.next_u64() as usize) % bound
    }

    pub fn next_i64_range(&mut self, min: i64, max: i64) -> i64 {
        assert!(min <= max);
        let span = (max as i128 - min as i128 + 1) as u64;
        min + ((self.next_u64() % span) as i64)
    }

    pub fn next_bool(&mut self) -> bool {
        (self.next_u64() & 1) == 1
    }

    pub fn choose<'a, T>(&mut self, slice: &'a [T]) -> &'a T {
        &slice[self.next_usize(slice.len())]
    }
}

/// Property-based Setoid law checker matching `algebra-laws.ts`.
pub fn assert_setoid_laws<T, G, C, Eq>(
    name: &str,
    samples: usize,
    mut make: G,
    equal_clone: Option<C>,
    mut eq: Eq,
) where
    T: std::fmt::Debug,
    G: FnMut(&mut Rng) -> T,
    C: Fn(&T) -> T,
    Eq: FnMut(&T, &T) -> bool,
{
    let mut rng = Rng::new(0xA1B2_C3D4_E5F6_0718);
    for i in 0..samples {
        let a = make(&mut rng);
        let b = make(&mut rng);
        let c = make(&mut rng);
        assert!(eq(&a, &a), "{name} Setoid reflexivity failed at #{i}: {a:?}");
        if let Some(clone_fn) = &equal_clone {
            let ac = clone_fn(&a);
            assert!(
                eq(&a, &ac) && eq(&ac, &a),
                "{name} Setoid equalClone failed at #{i}: {a:?} vs {ac:?}"
            );
        }
        assert_eq!(
            eq(&a, &b),
            eq(&b, &a),
            "{name} Setoid symmetry failed at #{i}: {a:?} vs {b:?}"
        );
        if eq(&a, &b) && eq(&b, &c) {
            assert!(
                eq(&a, &c),
                "{name} Setoid transitivity failed at #{i}: {a:?}, {b:?}, {c:?}"
            );
        }
    }
}

/// Property-based Ord law checker matching `algebra-laws.ts`.
pub fn assert_ord_laws<T, G, Eq, Lte>(name: &str, samples: usize, mut make: G, eq: Eq, lte: Lte)
where
    T: std::fmt::Debug,
    G: FnMut(&mut Rng) -> T,
    Eq: Fn(&T, &T) -> bool,
    Lte: Fn(&T, &T) -> bool,
{
    let mut rng = Rng::new(0x1357_9BDF_2468_ACE0);
    for i in 0..samples {
        let a = make(&mut rng);
        let b = make(&mut rng);
        let c = make(&mut rng);
        assert!(lte(&a, &a), "{name} Ord reflexivity failed at #{i}: {a:?}");
        assert!(
            lte(&a, &b) || lte(&b, &a),
            "{name} Ord totality failed at #{i}: {a:?} vs {b:?}"
        );
        if lte(&a, &b) && lte(&b, &a) {
            assert!(
                eq(&a, &b),
                "{name} Ord antisymmetry failed at #{i}: {a:?} vs {b:?}"
            );
        }
        if lte(&a, &b) && lte(&b, &c) {
            assert!(
                lte(&a, &c),
                "{name} Ord transitivity failed at #{i}: {a:?}, {b:?}, {c:?}"
            );
        }
    }
}

/// Property-based Semigroup law checker matching `algebra-laws.ts`.
pub fn assert_semigroup_laws<T, G, Concat, Eq>(
    name: &str,
    samples: usize,
    mut make: G,
    concat: Concat,
    eq: Eq,
) where
    T: std::fmt::Debug,
    G: FnMut(&mut Rng) -> T,
    Concat: Fn(&T, &T) -> T,
    Eq: Fn(&T, &T) -> bool,
{
    let mut rng = Rng::new(0xCAFE_BABE_DEAD_BEEF);
    for i in 0..samples {
        let a = make(&mut rng);
        let b = make(&mut rng);
        let c = make(&mut rng);
        let lhs = concat(&concat(&a, &b), &c);
        let rhs = concat(&a, &concat(&b, &c));
        assert!(
            eq(&lhs, &rhs),
            "{name} Semigroup associativity failed at #{i}: ({a:?} <> {b:?}) <> {c:?} => {lhs:?} != {rhs:?}"
        );
    }
}

/// Property-based Monoid law checker matching `algebra-laws.ts`.
pub fn assert_monoid_laws<T, G, Empty, Concat, Eq>(
    name: &str,
    samples: usize,
    mut make: G,
    empty: Empty,
    concat: Concat,
    eq: Eq,
) where
    T: std::fmt::Debug,
    G: FnMut(&mut Rng) -> T,
    Empty: Fn() -> T,
    Concat: Fn(&T, &T) -> T,
    Eq: Fn(&T, &T) -> bool,
{
    let mut rng = Rng::new(0xFEED_FACE_1234_5678);
    for i in 0..samples {
        let a = make(&mut rng);
        let e = empty();
        let left = concat(&e, &a);
        let right = concat(&a, &e);
        assert!(
            eq(&left, &a),
            "{name} Monoid left identity failed at #{i}: {left:?} != {a:?}"
        );
        assert!(
            eq(&right, &a),
            "{name} Monoid right identity failed at #{i}: {right:?} != {a:?}"
        );
    }
}

pub fn read_all(src: &str) -> Result<(ValueArena, Vec<ValueId>), ArrivalError> {
    let mut arena = ValueArena::new();
    let forms = read_program_with_options(src, &mut arena, &ReadOptions::default())?;
    Ok((arena, forms))
}

pub fn read_all_strict(src: &str) -> Result<(ValueArena, Vec<ValueId>), ArrivalError> {
    let mut arena = ValueArena::new();
    let forms = read_program_with_options(
        src,
        &mut arena,
        &ReadOptions {
            dialect: Some(Dialect::Scheme),
            strict: true,
            ..ReadOptions::default()
        },
    )?;
    Ok((arena, forms))
}

pub fn read_one(src: &str) -> Result<(ValueArena, ValueId), ArrivalError> {
    let mut arena = ValueArena::new();
    let id = read_datum(src, &mut arena)?;
    Ok((arena, id))
}

pub fn read_ast(src: &str) -> Result<String, ArrivalError> {
    let (arena, forms) = read_all(src)?;
    let last = forms
        .last()
        .copied()
        .ok_or_else(|| ArrivalError::syntax("expected at least one datum"))?;
    Ok(arena.format_datum(last))
}

pub fn read_err(src: &str) -> ArrivalError {
    read_all(src).expect_err(&format!("expected read error for: {src}"))
}

pub fn read_err_strict(src: &str) -> ArrivalError {
    read_all_strict(src).expect_err(&format!("expected strict read error for: {src}"))
}

pub fn lex_raws(input: &str) -> Vec<String> {
    lex_scheme(
        input,
        &LexOptions {
            attach_trivia: false,
            tolerant: true,
            ..LexOptions::default()
        },
    )
    .tokens
    .into_iter()
    .map(|t| t.raw)
    .collect()
}

pub fn alloc_exact_list(arena: &mut ValueArena, nums: &[i64]) -> ValueId {
    let ids: Vec<ValueId> = nums
        .iter()
        .map(|&n| arena.alloc_exact(arrival_core::AExact::from_int(n).unwrap()))
        .collect();
    arena.alloc_list(&ids)
}
