//! Pure Scheme / cyclic equality half ported from:
//! - `packages/arrival/src/values/primitives/__tests__/tagless-final-equals.test.ts`
//!
//! Skips `AJSObject`, bare JS boolean representation-blindness, and `LIST_OPS.memv`/`assv`
//! (which belong to the JS membrane and `arrival-stdlib`).

mod common;

use arrival_core::{AExact, AInexact, ValueArena, ValueFlags, ValueId};
use common::alloc_exact_list;

fn distinct_sym(arena: &mut ValueArena, name: &str) -> ValueId {
    let base = arena.alloc_symbol(name);
    let p = arena.prov.mint(1);
    arena.with_provenance(base, p)
}

// ---------------------------------------------------------------------------
// G1 — Totality: every pure Scheme value kind is reflexive under eq/eqv/equal.
// ---------------------------------------------------------------------------

#[test]
fn g1_totality_all_pure_value_kinds_reflexive() {
    let mut arena = ValueArena::new();
    let one = arena.alloc_exact(AExact::ONE);
    let nil = arena.nil();
    let reps: Vec<(&str, ValueId)> = vec![
        ("Nil", nil),
        ("Pair", arena.cons(one, nil)),
        ("String", arena.alloc_string("x")),
        ("Exact", one),
        ("Inexact", arena.alloc_inexact(AInexact(1.5))),
        ("Bool", arena.bool_val(true)),
        ("Char", arena.alloc_char('a')),
        ("Symbol", arena.alloc_symbol("sym")),
        ("Vector", arena.alloc_vector(&[one], ValueFlags::NONE)),
        ("Bytevector", arena.alloc_bytevector(&[1, 2, 3])),
    ];
    for (name, v) in reps {
        assert!(arena.eq(v, v), "{name} eq? not reflexive");
        assert!(arena.eqv(v, v), "{name} eqv? not reflexive");
        assert!(arena.equal(v, v), "{name} equal? not reflexive");
    }
}

// ---------------------------------------------------------------------------
// G2 — Pair structural & cyclic equality.
// ---------------------------------------------------------------------------

#[test]
fn g2_pair_equal_unequal_nonpair_and_nested() {
    let mut arena = ValueArena::new();
    let a = alloc_exact_list(&mut arena, &[1, 2, 3]);
    let b = alloc_exact_list(&mut arena, &[1, 2, 3]);
    assert!(arena.equal(a, b));

    let u1 = alloc_exact_list(&mut arena, &[1, 2]);
    let u2 = alloc_exact_list(&mut arena, &[1, 9]);
    assert!(!arena.equal(u1, u2));

    let one = arena.alloc_exact(AExact::ONE);
    let s1 = alloc_exact_list(&mut arena, &[1]);
    assert!(!arena.equal(s1, one));
    assert!(!arena.equal(s1, arena.nil()));

    let inner1 = alloc_exact_list(&mut arena, &[1, 2]);
    let inner2 = alloc_exact_list(&mut arena, &[1, 2]);
    let inner3 = alloc_exact_list(&mut arena, &[1, 7]);
    let k1 = arena.alloc_string("k");
    let k2 = arena.alloc_string("k");
    let n1 = arena.alloc_list(&[inner1, k1]);
    let n2 = arena.alloc_list(&[inner2, k2]);
    let n3 = arena.alloc_list(&[inner3, k1]);
    assert!(arena.equal(n1, n2));
    assert!(!arena.equal(n1, n3));
}

#[test]
fn g2_pair_self_and_mutually_cyclic_terminate() {
    let mut arena = ValueArena::new();
    let one = arena.alloc_exact(AExact::ONE);
    let two = arena.alloc_exact(AExact::from_int(2).unwrap());

    // Self-cyclic: a.cdr = a, b.cdr = b.
    let ph_a = arena.alloc_placeholder();
    let cell_a = arena.cons(one, ph_a);
    arena.tie_knot(ph_a, cell_a);
    let ph_b = arena.alloc_placeholder();
    let cell_b = arena.cons(one, ph_b);
    arena.tie_knot(ph_b, cell_b);
    assert!(arena.equal(ph_a, ph_b));
    assert!(arena.equal(ph_a, ph_a));

    // Mutually cyclic: a <-> b vs c <-> d.
    let a = arena.alloc_placeholder();
    let b = arena.alloc_placeholder();
    let ac = arena.cons(one, b);
    let bc = arena.cons(two, a);
    arena.tie_knot(a, ac);
    arena.tie_knot(b, bc);

    let c = arena.alloc_placeholder();
    let d = arena.alloc_placeholder();
    let cc = arena.cons(one, d);
    let dc = arena.cons(two, c);
    arena.tie_knot(c, cc);
    arena.tie_knot(d, dc);
    assert!(arena.equal(a, c));
}

// ---------------------------------------------------------------------------
// G3 — Vector structural & cyclic equality.
// ---------------------------------------------------------------------------

#[test]
fn g3_vector_acyclic_self_and_mutually_cyclic_terminate() {
    let mut arena = ValueArena::new();
    let one = arena.alloc_exact(AExact::ONE);
    let two = arena.alloc_exact(AExact::from_int(2).unwrap());
    let three = arena.alloc_exact(AExact::from_int(3).unwrap());

    let va = arena.alloc_vector(&[one, two], ValueFlags::NONE);
    let vb = arena.alloc_vector(&[one, two], ValueFlags::NONE);
    let vc = arena.alloc_vector(&[one, three], ValueFlags::NONE);
    assert!(arena.equal(va, vb));
    assert!(!arena.equal(va, vc));

    // Self-cyclic vectors.
    let sa = arena.alloc_placeholder();
    let sa_v = arena.alloc_vector(&[one, sa], ValueFlags::NONE);
    arena.tie_knot(sa, sa_v);
    let sb = arena.alloc_placeholder();
    let sb_v = arena.alloc_vector(&[one, sb], ValueFlags::NONE);
    arena.tie_knot(sb, sb_v);
    assert!(arena.equal(sa, sb));

    // Mutually cyclic vectors: a <-> b vs c <-> d.
    let a = arena.alloc_placeholder();
    let b = arena.alloc_placeholder();
    let av = arena.alloc_vector(&[one, b], ValueFlags::NONE);
    let bv = arena.alloc_vector(&[two, a], ValueFlags::NONE);
    arena.tie_knot(a, av);
    arena.tie_knot(b, bv);

    let c = arena.alloc_placeholder();
    let d = arena.alloc_placeholder();
    let cv = arena.alloc_vector(&[one, d], ValueFlags::NONE);
    let dv = arena.alloc_vector(&[two, c], ValueFlags::NONE);
    arena.tie_knot(c, cv);
    arena.tie_knot(d, dv);
    assert!(arena.equal(a, c));
}

// ---------------------------------------------------------------------------
// G4 — Deep nested equal? regression.
// ---------------------------------------------------------------------------

#[test]
fn g4_deep_nested_structures() {
    let mut arena = ValueArena::new();
    let l1_a = alloc_exact_list(&mut arena, &[1]);
    let l1_b = alloc_exact_list(&mut arena, &[1]);
    let k_a = arena.alloc_string("k");
    let k_b = arena.alloc_string("k");
    let vt_a = arena.alloc_vector(&[arena.bool_val(true)], ValueFlags::NONE);
    let vt_b = arena.alloc_vector(&[arena.bool_val(true)], ValueFlags::NONE);
    let vf = arena.alloc_vector(&[arena.bool_val(false)], ValueFlags::NONE);

    let a = arena.alloc_list(&[l1_a, k_a, vt_a]);
    let b = arena.alloc_list(&[l1_b, k_b, vt_b]);
    let c = arena.alloc_list(&[l1_a, k_a, vf]);
    assert!(arena.equal(a, b));
    assert!(!arena.equal(a, c));
}

// ---------------------------------------------------------------------------
// G5 & G6 — eq?/eqv? identity vs structural equal?, scalars, provenance clones.
// ---------------------------------------------------------------------------

#[test]
fn g5_eq_and_eqv_stay_pointer_grade_on_pairs() {
    let mut arena = ValueArena::new();
    let a = alloc_exact_list(&mut arena, &[1, 2]);
    let b = alloc_exact_list(&mut arena, &[1, 2]);
    assert!(!arena.eq(a, b));
    assert!(!arena.eqv(a, b));
    assert!(arena.equal(a, b));
}

#[test]
fn g6_eqv_scalars_and_distinct_provenance_symbols_and_nil() {
    let mut arena = ValueArena::new();
    let e1 = arena.alloc_exact(AExact::ONE);
    let e1_b = arena.alloc_exact(AExact::ONE);
    let e2 = arena.alloc_exact(AExact::from_int(2).unwrap());
    let i1 = arena.alloc_inexact(AInexact(1.0));
    let i15 = arena.alloc_inexact(AInexact(1.5));
    let i15_b = arena.alloc_inexact(AInexact(1.5));
    let ca = arena.alloc_char('a');
    let ca_b = arena.alloc_char('a');
    let cb = arena.alloc_char('b');
    let bt = arena.alloc_bool_fresh(true);
    let bf = arena.alloc_bool_fresh(false);
    let sym_a = distinct_sym(&mut arena, "a");
    let sym_a_b = distinct_sym(&mut arena, "a");
    let nil = arena.nil();
    let p1 = arena.prov.mint(1);
    let nil_clone = arena.with_provenance(nil, p1);

    assert!(arena.eqv(e1, e1_b));
    assert!(!arena.eqv(e1, e2));
    assert!(!arena.eqv(e1, i1));
    assert!(arena.eqv(i15, i15_b));
    assert!(arena.eqv(ca, ca_b));
    assert!(!arena.eqv(ca, cb));
    assert!(arena.eqv(bt, arena.bool_val(true)));
    assert!(!arena.eqv(bt, bf));
    assert_ne!(sym_a, sym_a_b);
    assert!(arena.eq(sym_a, sym_a_b));
    assert!(arena.eqv(sym_a, sym_a_b));
    assert!(arena.eq(nil, nil_clone));
    assert!(arena.eqv(nil, nil_clone));
    assert!(arena.equal(nil, nil_clone));
}
