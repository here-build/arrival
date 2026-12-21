//! Pure collection & scalar algebra tests ported from:
//! - `scheme-bool-algebra.test.ts`
//! - `scheme-symbol-algebra.test.ts`
//! - `types-algebra.test.ts`
//! - `scheme-bytevector-algebra.test.ts`
//! - `scheme-string-algebra.test.ts`
//! - `scheme-string-structure-algebra.test.ts`
//! - `scheme-vector-algebra.test.ts`
//! - `pair-structure-algebra.test.ts`
//! - `pair-cycle.test.ts`
//! - `pair-equal-long.test.ts`

mod common;

use arrival_core::{AExact, ValueArena, ValueFlags, ValueId};
use common::{
    Rng, alloc_exact_list, assert_monoid_laws, assert_ord_laws, assert_semigroup_laws,
    assert_setoid_laws,
};

// ---------------------------------------------------------------------------
// scheme-bool-algebra.test.ts
// ---------------------------------------------------------------------------

#[test]
fn scheme_bool_setoid_laws() {
    let mut arena = ValueArena::new();
    let t = arena.alloc_bool_fresh(true);
    let f = arena.alloc_bool_fresh(false);
    assert_setoid_laws(
        "SchemeBool",
        64,
        |rng| if rng.next_bool() { true } else { false },
        Some(|b: &bool| *b),
        |a, b| {
            let va = arena.bool_val(*a);
            let vb = arena.bool_val(*b);
            arena.equal(va, vb)
        },
    );
    assert!(arena.eq(t, arena.bool_val(true)));
    assert!(arena.eq(f, arena.bool_val(false)));
    assert!(!arena.eq(t, f));
    assert!(arena.eqv(t, arena.bool_val(true)));
    assert!(!arena.eqv(t, f));
}

// ---------------------------------------------------------------------------
// scheme-symbol-algebra.test.ts
// ---------------------------------------------------------------------------

const SYMBOL_DOMAIN: &[&str] = &[
    "a", "b", "c", "foo", "bar", "+", "list?", "", "λ", "café", "x",
];

fn gen_symbol_name(rng: &mut Rng) -> String {
    if rng.next_usize(3) == 0 {
        let len = rng.next_usize(5);
        (0..len)
            .map(|_| {
                let pool = ['a', 'b', 'c', 'λ', '-', '?', '0'];
                *rng.choose(&pool)
            })
            .collect()
    } else {
        (*rng.choose(SYMBOL_DOMAIN)).to_string()
    }
}

#[test]
fn scheme_symbol_setoid_and_ord_laws() {
    let mut arena = ValueArena::new();
    assert_setoid_laws(
        "SchemeSymbol",
        150,
        gen_symbol_name,
        Some(|name: &String| name.clone()),
        |a, b| {
            let sa = arena.intern_symbol(a);
            let sb = arena.intern_symbol(b);
            sa == sb
        },
    );
    assert_ord_laws(
        "SchemeSymbol",
        150,
        gen_symbol_name,
        |a, b| a == b,
        |a, b| a <= b,
    );
}

// ---------------------------------------------------------------------------
// types-algebra.test.ts (Char Setoid/Ord + Nil Setoid)
// ---------------------------------------------------------------------------

const CHAR_DOMAIN: &[char] = &['a', 'b', 'X', 'Y', 'Z', '0', '1', '2', '!', '@', '\u{1F600}'];

#[test]
fn scheme_char_setoid_ord_and_value_semantics() {
    assert_setoid_laws(
        "SchemeCharacter",
        150,
        |rng| *rng.choose(CHAR_DOMAIN),
        Some(|c: &char| *c),
        |a, b| a == b,
    );
    assert_ord_laws(
        "SchemeCharacter",
        150,
        |rng| *rng.choose(CHAR_DOMAIN),
        |a, b| a == b,
        |a, b| a <= b,
    );

    let mut arena = ValueArena::new();
    let ca = arena.alloc_char('a');
    let ca2 = arena.alloc_char('a');
    let cb = arena.alloc_char('b');
    let n42 = arena.alloc_exact(AExact::from_int(42).unwrap());
    assert!(arena.eqv(ca, ca2));
    assert!(!arena.eqv(ca, cb));
    assert!(arena.equal(ca, ca2));
    assert!(!arena.equal(ca, cb));
    assert!(!arena.equal(ca, n42));
    assert!(!arena.equal(ca, arena.nil()));
    assert!('a' <= 'b');
    assert!(!('b' <= 'a'));
}

#[test]
fn nil_setoid_every_nil_is_equal() {
    let mut arena = ValueArena::new();
    let nil0 = arena.nil();
    let p1 = arena.prov.mint(1);
    let p2 = arena.prov.mint(2);
    let p12 = arena.prov.union(p1, p2);
    let p7 = arena.prov.mint(7);
    let nil_clone_1 = arena.with_provenance(nil0, p12);
    let nil_clone_2 = arena.with_provenance(nil0, p7);
    let nils = [nil0, nil_clone_1, nil_clone_2];

    assert_setoid_laws(
        "Nil",
        64,
        |rng| *rng.choose(&nils),
        Some(|id: &ValueId| *id),
        |a, b| arena.equal(*a, *b),
    );
    assert!(arena.eq(nil0, nil_clone_1));
    assert!(arena.eq(nil_clone_1, nil_clone_2));
    assert!(arena.eqv(nil0, nil_clone_2));
    let char_a = arena.alloc_char('a');
    assert!(!arena.equal(nil0, char_a));
}

// ---------------------------------------------------------------------------
// scheme-bytevector-algebra.test.ts
// ---------------------------------------------------------------------------

const BV_EDGE_CASES: &[&[u8]] = &[&[], &[0], &[1], &[1, 2], &[1, 2, 3], &[2], &[255]];

fn gen_bytes(rng: &mut Rng) -> Vec<u8> {
    if rng.next_usize(3) == 0 {
        (*rng.choose(BV_EDGE_CASES)).to_vec()
    } else {
        let len = rng.next_usize(5);
        (0..len).map(|_| rng.next_usize(256) as u8).collect()
    }
}

#[test]
fn scheme_bytevector_setoid_ord_semigroup_and_boundaries() {
    let mut arena = ValueArena::new();
    assert_setoid_laws(
        "SchemeBytevector",
        150,
        gen_bytes,
        Some(|b: &Vec<u8>| b.clone()),
        |a, b| {
            let va = arena.alloc_bytevector(a);
            let vb = arena.alloc_bytevector(b);
            arena.equal(va, vb)
        },
    );
    assert_ord_laws(
        "SchemeBytevector",
        150,
        gen_bytes,
        |a, b| a == b,
        |a, b| a <= b,
    );
    assert_semigroup_laws(
        "SchemeBytevector",
        120,
        gen_bytes,
        |a, b| {
            let mut out = a.clone();
            out.extend_from_slice(b);
            out
        },
        |a, b| a == b,
    );

    let a = arena.alloc_bytevector(&[1, 2, 3]);
    let b = arena.alloc_bytevector(&[1, 2, 3]);
    assert!(arena.equal(a, b));
    assert!(!arena.eq(a, b));

    let num = arena.alloc_exact(AExact::from_int(42).unwrap());
    let bv1 = arena.alloc_bytevector(&[1]);
    assert!(!arena.equal(bv1, num));

    // Lexicographic unsigned ordering.
    assert!([1u8, 2][..] <= [1u8, 2, 0][..]);
    assert!(!([1u8, 2, 0][..] <= [1u8, 2][..]));
    assert!([1u8, 200][..] <= [1u8, 255][..]);
    assert!(!([1u8, 255][..] <= [1u8, 200][..]));

    // Concat appends bytes and is length-additive.
    let bv12 = arena.alloc_bytevector(&[1, 2]);
    let bv3 = arena.alloc_bytevector(&[3]);
    let mut c = arena.as_bytevector(bv12).unwrap().to_vec();
    c.extend_from_slice(arena.as_bytevector(bv3).unwrap());
    assert_eq!(c, vec![1, 2, 3]);
    assert_eq!(c.len(), 3);
}

// ---------------------------------------------------------------------------
// scheme-string-algebra.test.ts & scheme-string-structure-algebra.test.ts
// ---------------------------------------------------------------------------

const STR_EDGE_CASES: &[&str] = &["", "a", "b", "ab", "🦄", "🦄a", "naïve", "Z"];

fn gen_string(rng: &mut Rng) -> String {
    if rng.next_usize(2) == 0 {
        (*rng.choose(STR_EDGE_CASES)).to_string()
    } else {
        let pool = ['a', 'b', 'c', 'Z', '🦄', 'é'];
        let len = rng.next_usize(5);
        (0..len).map(|_| *rng.choose(&pool)).collect()
    }
}

#[test]
fn scheme_string_setoid_ord_and_boundaries() {
    let mut arena = ValueArena::new();
    assert_setoid_laws(
        "SchemeString",
        150,
        gen_string,
        Some(|s: &String| s.clone()),
        |a, b| {
            let va = arena.alloc_string(a.as_str());
            let vb = arena.alloc_string(b.as_str());
            arena.equal(va, vb)
        },
    );
    assert_ord_laws(
        "SchemeString",
        150,
        gen_string,
        |a, b| a == b,
        |a, b| a <= b,
    );

    let u1 = arena.alloc_string("🦄");
    let u2 = arena.alloc_string("🦄");
    assert!(arena.equal(u1, u2));
    assert!(!arena.eq(u1, u2));
    let sa = arena.alloc_string("a");
    let n42 = arena.alloc_exact(AExact::from_int(42).unwrap());
    assert!(!arena.equal(sa, n42));
    assert!("ab" <= "b");
    assert!(!("b" <= "ab"));
}

#[test]
fn scheme_string_semigroup_monoid_functor_and_behavior() {
    assert_semigroup_laws(
        "SchemeString",
        120,
        gen_string,
        |a, b| format!("{a}{b}"),
        |a, b| a == b,
    );
    assert_monoid_laws(
        "SchemeString",
        120,
        gen_string,
        String::new,
        |a, b| format!("{a}{b}"),
        |a, b| a == b,
    );

    // Functor identity & composition over Unicode scalar values.
    let f = |c: char| c.to_ascii_uppercase();
    let g = |c: char| {
        if c.is_ascii_lowercase() {
            c.to_ascii_uppercase()
        } else {
            c.to_ascii_lowercase()
        }
    };
    let mut rng = Rng::new(0x5555_AAAA);
    for _ in 0..100 {
        let s = gen_string(&mut rng);
        let mapped_id: String = s.chars().collect();
        assert_eq!(mapped_id, s);
        let lhs: String = s.chars().map(|c| f(g(c))).collect();
        let rhs: String = s.chars().map(g).map(f).collect();
        assert_eq!(lhs, rhs);
    }

    assert_eq!(format!("{}{}", "foo", "bar"), "foobar");
    assert_eq!("abc".chars().map(|c| c.to_ascii_uppercase()).collect::<String>(), "ABC");
    let seen: Vec<char> = "a🦄b".chars().collect();
    assert_eq!(seen, vec!['a', '🦄', 'b']);

    // Purity: operands untouched.
    let a = String::from("x");
    let b = String::from("y");
    let _c = format!("{a}{b}");
    assert_eq!(a, "x");
    assert_eq!(b, "y");
}

// ---------------------------------------------------------------------------
// scheme-vector-algebra.test.ts
// ---------------------------------------------------------------------------

const VEC_EDGE_CASES: &[&[i64]] = &[&[], &[0], &[1], &[1, 2], &[1, 2, 3], &[2, 1]];

fn gen_int_vec(rng: &mut Rng) -> Vec<i64> {
    if rng.next_usize(3) == 0 {
        (*rng.choose(VEC_EDGE_CASES)).to_vec()
    } else {
        let len = rng.next_usize(5);
        (0..len).map(|_| rng.next_i64_range(0, 4)).collect()
    }
}

fn alloc_int_vec(arena: &mut ValueArena, xs: &[i64]) -> ValueId {
    let ids: Vec<ValueId> = xs
        .iter()
        .map(|&n| arena.alloc_exact(AExact::from_int(n).unwrap()))
        .collect();
    arena.alloc_vector(&ids, ValueFlags::NONE)
}

#[test]
fn scheme_vector_setoid_semigroup_functor_and_boundaries() {
    let mut arena = ValueArena::new();
    assert_setoid_laws(
        "SchemeVector",
        150,
        gen_int_vec,
        Some(|v: &Vec<i64>| v.clone()),
        |a, b| {
            let va = alloc_int_vec(&mut arena, a);
            let vb = alloc_int_vec(&mut arena, b);
            arena.equal(va, vb)
        },
    );
    assert_semigroup_laws(
        "SchemeVector",
        120,
        gen_int_vec,
        |a, b| {
            let mut out = a.clone();
            out.extend_from_slice(b);
            out
        },
        |a, b| a == b,
    );

    // Functor identity & composition.
    let f = |x: i64| x + 1;
    let g = |x: i64| x * 2;
    let mut rng = Rng::new(0x1234_ABCD);
    for _ in 0..100 {
        let v = gen_int_vec(&mut rng);
        let mapped_id: Vec<i64> = v.iter().copied().collect();
        assert_eq!(mapped_id, v);
        let lhs: Vec<i64> = v.iter().map(|&x| f(g(x))).collect();
        let rhs: Vec<i64> = v.iter().map(|&x| g(x)).map(f).collect();
        assert_eq!(lhs, rhs);
    }

    // Structural equality over distinct heap payloads.
    let a = alloc_int_vec(&mut arena, &[1, 2, 3]);
    let b = alloc_int_vec(&mut arena, &[1, 2, 3]);
    assert!(arena.equal(a, b));
    assert!(!arena.eq(a, b));

    // Nested vector equality.
    let inner_a = alloc_int_vec(&mut arena, &[1, 2]);
    let inner_b = alloc_int_vec(&mut arena, &[1, 2]);
    let inner_c = alloc_int_vec(&mut arena, &[1, 9]);
    let three = arena.alloc_exact(AExact::from_int(3).unwrap());
    let na = arena.alloc_vector(&[inner_a, three], ValueFlags::NONE);
    let nb = arena.alloc_vector(&[inner_b, three], ValueFlags::NONE);
    let nc = arena.alloc_vector(&[inner_c, three], ValueFlags::NONE);
    assert!(arena.equal(na, nb));
    assert!(!arena.equal(na, nc));

    // Vector vs non-vector.
    let list_12 = alloc_exact_list(&mut arena, &[1, 2]);
    let vec_12 = alloc_int_vec(&mut arena, &[1, 2]);
    let n42 = arena.alloc_exact(AExact::from_int(42).unwrap());
    assert!(!arena.equal(vec_12, list_12));
    assert!(!arena.equal(vec_12, n42));

    // Map preserves element boxes and leaves source untouched.
    let src = alloc_int_vec(&mut arena, &[1, 2, 3]);
    let mapped_ids: Vec<ValueId> = arena
        .as_vector(src)
        .unwrap()
        .to_vec()
        .into_iter()
        .map(|id| {
            let n = arena.as_exact(id).unwrap().num();
            arena.alloc_exact(AExact::from_int(n * 10).unwrap())
        })
        .collect();
    let mapped = arena.alloc_vector(&mapped_ids, ValueFlags::NONE);
    assert_eq!(arena.format_datum(mapped), "#(10 20 30)");
    assert_eq!(arena.format_datum(src), "#(1 2 3)");
}

// ---------------------------------------------------------------------------
// pair-structure-algebra.test.ts
// ---------------------------------------------------------------------------

fn gen_list_vec(rng: &mut Rng) -> Vec<i64> {
    let len = rng.next_usize(5);
    (0..len).map(|_| rng.next_i64_range(-5, 5)).collect()
}

fn list_append(arena: &mut ValueArena, a: ValueId, b: ValueId) -> ValueId {
    let (items, _tail) = arena.split_list(a);
    arena.alloc_improper_list(&items, b)
}

#[test]
fn pair_semigroup_and_monoid_laws() {
    let mut arena = ValueArena::new();
    let nil = arena.nil();
    let mut rng = Rng::new(0x9988_7766);

    for _ in 0..120 {
        let a = alloc_exact_list(&mut arena, &gen_list_vec(&mut rng));
        let b = alloc_exact_list(&mut arena, &gen_list_vec(&mut rng));
        let c = alloc_exact_list(&mut arena, &gen_list_vec(&mut rng));

        let ab = list_append(&mut arena, a, b);
        let lhs = list_append(&mut arena, ab, c);
        let bc = list_append(&mut arena, b, c);
        let rhs = list_append(&mut arena, a, bc);
        assert!(arena.equal(lhs, rhs));

        // Monoid identities.
        let left_id = list_append(&mut arena, nil, a);
        let right_id = list_append(&mut arena, a, nil);
        assert!(arena.equal(left_id, a));
        assert!(arena.equal(right_id, a));
    }

    // Concat preserves element order and is pure.
    let a = alloc_exact_list(&mut arena, &[1, 2]);
    let b = alloc_exact_list(&mut arena, &[3, 4]);
    let r = list_append(&mut arena, a, b);
    assert_eq!(arena.format_datum(r), "(1 2 3 4)");
    assert_eq!(arena.format_datum(a), "(1 2)");
    assert_eq!(arena.format_datum(b), "(3 4)");
}

#[test]
fn pair_functor_foldable_filterable_and_nil_clone_termination() {
    let mut arena = ValueArena::new();
    let nil = arena.nil();
    let list_1234 = alloc_exact_list(&mut arena, &[1, 2, 3, 4]);
    let (items, tail) = arena.split_list(list_1234);
    assert_eq!(tail, nil);
    assert_eq!(items.len(), 4);

    // Functor composition & identity.
    let f = |x: i64| x + 1;
    let g = |x: i64| x * 2;
    let mut rng = Rng::new(0xABCD_1234);
    for _ in 0..80 {
        let len = rng.next_usize(4) + 1;
        let xs: Vec<i64> = (0..len).map(|_| rng.next_i64_range(-5, 5)).collect();
        let p = alloc_exact_list(&mut arena, &xs);
        let (p_items, _) = arena.split_list(p);
        let p_id = arena.alloc_list(&p_items);
        assert!(arena.equal(p_id, p));

        let lhs: Vec<i64> = p_items
            .iter()
            .map(|&id| f(g(arena.as_exact(id).unwrap().num())))
            .collect();
        let rhs: Vec<i64> = p_items
            .iter()
            .map(|&id| g(arena.as_exact(id).unwrap().num()))
            .map(f)
            .collect();
        assert_eq!(lhs, rhs);
    }

    // Foldable: sum & collect in order.
    let sum: i64 = items
        .iter()
        .map(|&id| arena.as_exact(id).unwrap().num())
        .sum();
    assert_eq!(sum, 10);
    let collected: Vec<i64> = items
        .iter()
        .map(|&id| arena.as_exact(id).unwrap().num())
        .collect();
    assert_eq!(collected, vec![1, 2, 3, 4]);

    // Filterable: keeps evens, all-false yields nil.
    let list_1_6 = alloc_exact_list(&mut arena, &[1, 2, 3, 4, 5, 6]);
    let (items_1_6, _) = arena.split_list(list_1_6);
    let evens: Vec<ValueId> = items_1_6
        .into_iter()
        .filter(|&id| arena.as_exact(id).unwrap().num() % 2 == 0)
        .collect();
    let evens_list = arena.alloc_list(&evens);
    assert_eq!(arena.format_datum(evens_list), "(2 4 6)");
    let odd_only = alloc_exact_list(&mut arena, &[1, 3, 5]);
    let (odd_items, _) = arena.split_list(odd_only);
    let none: Vec<ValueId> = odd_items
        .into_iter()
        .filter(|&id| arena.as_exact(id).unwrap().num() % 2 == 0)
        .collect();
    assert_eq!(arena.alloc_list(&none), nil);

    // Applicative of(42) -> (42 . ())
    let v42 = arena.alloc_exact(AExact::from_int(42).unwrap());
    let single = arena.cons(v42, nil);
    assert_eq!(arena.as_pair(single), Some((v42, nil)));

    // Provenance-bearing nil clone terminates split_list cleanly with zero phantom elements.
    let p42 = arena.prov.mint(42);
    let nil_clone = arena.with_provenance(nil, p42);
    let one = arena.alloc_exact(AExact::ONE);
    let pair_with_clone = arena.cons(one, nil_clone);
    let (elems, end_tail) = arena.split_list(pair_with_clone);
    assert_eq!(elems, vec![one]);
    assert!(arena.eq(end_tail, nil));
    assert_eq!(arena.prov(end_tail), p42);
}

// ---------------------------------------------------------------------------
// pair-cycle.test.ts
// ---------------------------------------------------------------------------

#[test]
fn pair_iteration_proper_nil_car_improper_and_cycles() {
    let mut arena = ValueArena::new();
    let nil = arena.nil();

    // Proper list order and count.
    let l1 = alloc_exact_list(&mut arena, &[10, 30]);
    let (items1, tail1) = arena.split_list(l1);
    assert_eq!(tail1, nil);
    assert_eq!(
        items1.iter().map(|&id| arena.as_exact(id).unwrap().num()).collect::<Vec<_>>(),
        vec![10, 30]
    );

    let l2 = alloc_exact_list(&mut arena, &[7]);
    let (items2, tail2) = arena.split_list(l2);
    assert_eq!(tail2, nil);
    assert_eq!(items2.len(), 1);

    // (() 1) — nil first element is a legitimate element.
    let one = arena.alloc_exact(AExact::ONE);
    let inner_one = arena.cons(one, nil);
    let nil_car = arena.cons(nil, inner_one);
    let (nc_items, nc_tail) = arena.split_list(nil_car);
    assert_eq!(nc_tail, nil);
    assert_eq!(nc_items.len(), 2);
    assert_eq!(nc_items[0], nil);
    assert_eq!(nc_items[1], one);

    // Improper pair (1 . 2).
    let two = arena.alloc_exact(AExact::from_int(2).unwrap());
    let dotted = arena.cons(one, two);
    let (d_items, d_tail) = arena.split_list(dotted);
    assert_eq!(d_items, vec![one]);
    assert_eq!(d_tail, two);

    // Self-cycle (1 . #0#) terminates in split_list and renders with #<cycle>.
    let ph = arena.alloc_placeholder();
    let cell = arena.cons(one, ph);
    arena.tie_knot(ph, cell);
    let (cyc_items, cyc_tail) = arena.split_list(ph);
    assert_eq!(cyc_items, vec![one]);
    assert!(arena.eq(cyc_tail, ph));
    assert_eq!(arena.format_datum(ph), "(1 . #<cycle>)");

    // Mutual cycle a <-> b terminates in split_list and format_datum.
    let ph_a = arena.alloc_placeholder();
    let ph_b = arena.alloc_placeholder();
    let a_cell = arena.cons(one, ph_b);
    let b_cell = arena.cons(two, ph_a);
    arena.tie_knot(ph_a, a_cell);
    arena.tie_knot(ph_b, b_cell);
    let (m_items, m_tail) = arena.split_list(ph_a);
    assert_eq!(m_items, vec![one, two]);
    assert!(arena.eq(m_tail, ph_a));
    assert_eq!(arena.format_datum(ph_a), "(1 2 . #<cycle>)");
}

// ---------------------------------------------------------------------------
// pair-equal-long.test.ts
// ---------------------------------------------------------------------------

#[test]
fn pair_equal_long_lists_and_cyclic_different_periods() {
    let mut arena = ValueArena::new();

    const N: i64 = 100_000;
    let xs: Vec<i64> = (0..N).collect();
    let a = alloc_exact_list(&mut arena, &xs);
    let b = alloc_exact_list(&mut arena, &xs);
    assert!(arena.equal(a, b));

    let mut xs_diff = xs.clone();
    xs_diff[(N - 1) as usize] = -1;
    let c = alloc_exact_list(&mut arena, &xs_diff);
    assert!(!arena.equal(a, c));

    let s1: Vec<i64> = (0..50_000).collect();
    let s2: Vec<i64> = (0..50_001).collect();
    let ls1 = alloc_exact_list(&mut arena, &s1);
    let ls2 = alloc_exact_list(&mut arena, &s2);
    assert!(!arena.equal(ls1, ls2));

    // Co-inductive cyclic lists with different periods: #0=(1 2 . #0#) vs #1=(1 2 1 2 . #1#).
    let one = arena.alloc_exact(AExact::ONE);
    let two = arena.alloc_exact(AExact::from_int(2).unwrap());
    let three = arena.alloc_exact(AExact::from_int(3).unwrap());

    let ph_a = arena.alloc_placeholder();
    let a_list = arena.alloc_improper_list(&[one, two], ph_a);
    arena.tie_knot(ph_a, a_list);

    let ph_b = arena.alloc_placeholder();
    let b_list = arena.alloc_improper_list(&[one, two, one, two], ph_b);
    arena.tie_knot(ph_b, b_list);

    let ph_c = arena.alloc_placeholder();
    let c_list = arena.alloc_improper_list(&[one, three], ph_c);
    arena.tie_knot(ph_c, c_list);

    assert!(arena.equal(ph_a, ph_b));
    assert!(!arena.equal(ph_a, ph_c));
}
