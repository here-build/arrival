//! Polyglot dialect capabilities (Clojure, Racket, Common Lisp, Sugarcoat) plus
//! opt-in `arrival/schema` (`s/*`) and `arrival/overridable` (`define/overridable`).

use crate::helpers::{
    add_exact_delta, alloc_list_with_spine_prov, alloc_number, as_exact_index, as_number,
    assert_allocatable, dict_assoc_entries, dict_key_matches, format_datum_display,
    list_spine_prov, owned_door, require_dict, require_proper_list, require_string,
};
use arrival_core::{
    AExact, AInexact, ArrivalError, OriginId, SchemeNumber, ValueArena, ValueFlags, ValueId,
    ValuePayload,
};
use arrival_eval::{CapabilityNode, NativeOutcome, RustCapability, StampedValue};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Hygienic `syntax-rules` prelude for Clojure threading macros (`->`, `->>`, `some->`, `some->>`).
pub const CLOJURE_MACRO_PRELUDE: &str = r#"
(define-syntax ->
  (syntax-rules ()
    ((-> x) x)
    ((-> x (fn args ...) rest ...)
     (-> (fn x args ...) rest ...))
    ((-> x fn rest ...)
     (-> (fn x) rest ...))))

(define-syntax ->>
  (syntax-rules ()
    ((->> x) x)
    ((->> x (fn args ...) rest ...)
     (->> (fn args ... x) rest ...))
    ((->> x fn rest ...)
     (->> (fn x) rest ...))))

(define-syntax some->
  (syntax-rules ()
    ((some-> x) x)
    ((some-> x (fn args ...) rest ...)
     (let ((v x))
       (if (or (null? v) (eq? v #f))
           v
           (some-> (fn v args ...) rest ...))))
    ((some-> x fn rest ...)
     (let ((v x))
       (if (or (null? v) (eq? v #f))
           v
           (some-> (fn v) rest ...))))))

(define-syntax some->>
  (syntax-rules ()
    ((some->> x) x)
    ((some->> x (fn args ...) rest ...)
     (let ((v x))
       (if (or (null? v) (eq? v #f))
           v
           (some->> (fn args ... v) rest ...))))
    ((some->> x fn rest ...)
     (let ((v x))
       (if (or (null? v) (eq? v #f))
           v
           (some->> (fn v) rest ...))))))
"#;

/// Hygienic `syntax-rules` prelude for Racket threading macros (`~>`, `~>>`).
pub const RACKET_MACRO_PRELUDE: &str = r#"
(define-syntax ~>
  (syntax-rules ()
    ((~> x rest ...) (-> x rest ...))))

(define-syntax ~>>
  (syntax-rules ()
    ((~>> x rest ...) (->> x rest ...))))
"#;

/// Hygienic `syntax-rules` prelude for `define/overridable` (opt-in `arrival/overridable`).
pub const OVERRIDABLE_MACRO_PRELUDE: &str = r#"
(define-syntax define/overridable
  (syntax-rules ()
    ((define/overridable name type default)
     (define name (overridable/resolve 'name type default)))))
"#;

const POLYGLOT_CORE_PRELUDE: &str = r#"
(define nil '())
(define null '())
(define true #t)
(define false #f)
(define NaN +nan.0)

(define (compose . fns)
  (if (null? fns)
      (lambda (x) x)
      (let loop ((fs (reverse fns)) (acc #f))
        (if (null? fs)
            acc
            (let ((f (car fs)))
              (loop (cdr fs)
                    (if acc
                        (lambda args (f (apply acc args)))
                        f)))))))

(define (pipe . fns)
  (apply compose (reverse fns)))

(define flow pipe)

(define (join sep xs)
  (string-join xs sep))
"#;

const CLOJURE_PRELUDE: &str = r#"
(define comp compose)

(define (partial fn . bound)
  (lambda more (apply fn (append bound more))))

(define (juxt . fns)
  (lambda args
    (map (lambda (f) (apply f args)) fns)))

(define (group-by f coll)
  (let ((items (if (vector? coll) (vector->list coll) coll)))
    (let loop ((xs items) (acc (dict)))
      (if (null? xs)
          acc
          (let* ((item (car xs))
                 (k (f item))
                 (existing (dict-ref acc k '())))
            (loop (cdr xs)
                  (dict-assoc acc k (append existing (list item)))))))))

(define (get-in m ks . default)
  (when (> (length default) 1)
    (error "get-in: expected 2 to 3 arguments"))
  (let ((not-found (if (null? default) '() (car default)))
        (keys (cond ((vector? ks) (vector->list ks))
                    ((or (null? ks) (pair? ks)) ks)
                    (else (error "get-in: expected list or vector for path")))))
    (let loop ((cur m) (rest keys))
      (if (null? rest)
          cur
          (let ((k (car rest)))
            (if (@? cur k)
                (loop (@ cur k) (cdr rest))
                not-found))))))

(define (assoc-in m ks v)
  (cond ((null? ks) v)
        ((null? (cdr ks))
         (dict-assoc (if (null? m) (dict) m) (car ks) v))
        (else
         (let* ((k (car ks))
                (base (if (null? m) (dict) m))
                (child (dict-ref base k (dict))))
           (dict-assoc base k (assoc-in (if (null? child) (dict) child) (cdr ks) v))))))

(define (update-in m ks f . args)
  (let ((old (get-in m ks)))
    (assoc-in m ks (apply f (cons old args)))))

(define (into to from)
  (let ((items (if (vector? from) (vector->list from) from)))
    (if (null? items)
        to
        (apply conj (cons to items)))))

(define (mapv f coll)
  (let ((res (map f (if (vector? coll) (vector->list coll) coll))))
    (if (vector? res) res (list->vector res))))

(define (filterv pred coll)
  (let ((res (filter pred (if (vector? coll) (vector->list coll) coll))))
    (if (vector? res) res (list->vector res))))

(define (assoc x y . rest)
  (cond ((null? rest) (%clj-assoc x y))
        ((and (null? (cdr rest))
              (or (null? y) (pair? y))
              (procedure? (car rest))
              (not (dict? x)))
         (let ((cmp (car rest)))
           (let loop ((cur y))
             (cond ((null? cur) #f)
                   ((cmp x (caar cur)) (car cur))
                   (else (loop (cdr cur)))))))
        (else (apply %clj-assoc (cons x (cons y rest))))))

(define (string-map f . strs)
  (if (null? strs)
      (error "string-map: expected at least one string")
      (%string-map-attach-prov
       (list->string
        (apply map
               (cons (lambda chars
                       (let ((res (apply f chars)))
                         (if (char? res)
                             res
                             (error "string-map: procedure must return a character" res))))
                     (map string->list strs))))
       strs)))

(define (string-for-each f . strs)
  (if (null? strs)
      (error "string-for-each: expected at least one string")
      (let loop ((lists (map string->list strs)))
        (if (any null? lists)
            (void)
            (begin
              (apply f (map car lists))
              (loop (map cdr lists)))))))

(define (vector-map f . vecs)
  (if (null? vecs)
      (error "vector-map: expected at least one vector")
      (list->vector (apply map (cons f (map vector->list vecs))))))

(define (vector-for-each f . vecs)
  (if (null? vecs)
      (error "vector-for-each: expected at least one vector")
      (let loop ((lists (map vector->list vecs)))
        (if (any null? lists)
            (void)
            (begin
              (apply f (map car lists))
              (loop (map cdr lists)))))))

(define (@values obj)
  (let ((ks (@keys obj)))
    (list->vector (map (lambda (k) (@ obj k)) (vector->list ks)))))

(define (@entries obj)
  (let ((ks (@keys obj)))
    (list->vector (map (lambda (k) (cons k (@ obj k))) (vector->list ks)))))
"#;

const LISP_PRELUDE: &str = r#"
(define (mapcar f . lists)
  (apply map (cons f lists)))

(define (remove-if pred xs)
  (filter (lambda (x) (not (pred x))) xs))

(define (remove-if-not pred xs)
  (filter pred xs))
"#;

const SUGARCOAT_PRELUDE: &str = r#"
(define (** base exp) (expt base exp))
(define (% a b) (remainder a b))
(define (== a . rest)
  (let loop ((prev a) (more rest))
    (cond ((null? more) #t)
          ((equal? prev (car more)) (loop (car more) (cdr more)))
          (else #f))))
(define (!= a b) (not (equal? a b)))
"#;

const SCHEMA_PRELUDE: &str = r#"
(define (s/object . fields) (cons "object" fields))
(define (s/array element) (list "array" element))
(define (s/enum . vals) (cons "enum" vals))
(define (s/optional tag)
  (if (pair? tag)
      (cons (string-append (car tag) "/optional") (cdr tag))
      (string-append tag "/optional")))
(define (s/field name type . desc)
  (if (null? desc)
      (list name type)
      (list name type (car desc))))
(define (s/string) "string")
(define (s/number) "number")
(define (s/integer) "integer")
(define (s/boolean) "boolean")
(define (s/field/string name . rest) (apply s/field (cons name (cons "string" rest))))
(define (s/field/number name . rest) (apply s/field (cons name (cons "number" rest))))
(define (s/field/integer name . rest) (apply s/field (cons name (cons "integer" rest))))
(define (s/field/boolean name . rest) (apply s/field (cons name (cons "boolean" rest))))
(define (s/field/_composite name . rest)
  (cond ((= (length rest) 1) (s/field name (car rest)))
        ((= (length rest) 2) (s/field name (cadr rest) (car rest)))
        (else (error "s/field/composite: expected (name config) or (name desc config)"))))
(define (s/field/object . args) (apply s/field/_composite args))
(define (s/field/array . args) (apply s/field/_composite args))
(define (s/field/enum . args) (apply s/field/_composite args))
"#;

pub(crate) const POLYGLOT_PRELUDE_SYMBOLS: &[&str] = &[
    // polyglot core
    "nil",
    "null",
    "true",
    "false",
    "NaN",
    "@values",
    "@entries",
    "compose",
    "pipe",
    "flow",
    "join",
    // clojure
    "comp",
    "partial",
    "juxt",
    "group-by",
    "get-in",
    "assoc-in",
    "update-in",
    "into",
    "mapv",
    "filterv",
    "string-map",
    "string-for-each",
    "vector-map",
    "vector-for-each",
    // lisp
    "mapcar",
    "remove-if",
    "remove-if-not",
    // sugarcoat
    "**",
    "%",
    "==",
    "!=",
];

pub(crate) const POLYGLOT_PRELUDE_KEYWORDS: &[&str] = &[
    "->", "->>", "some->", "some->>", "~>", "~>>",
];

fn flatten_into(
    arena: &ValueArena,
    id: ValueId,
    out: &mut Vec<ValueId>,
    seen: &mut HashSet<OriginId>,
) {
    let origin = arena.origin(id);
    match arena.slot(id).payload {
        ValuePayload::Nil => {}
        ValuePayload::Pair { .. } => {
            if !seen.insert(origin) {
                return;
            }
            let (items, tail) = arena.split_list(id);
            for item in items {
                flatten_into(arena, item, out, seen);
            }
            if !matches!(arena.slot(tail).payload, ValuePayload::Nil) {
                if !seen.contains(&arena.origin(tail)) {
                    out.push(tail);
                }
            }
            seen.remove(&origin);
        }
        ValuePayload::Vector { .. } => {
            if !seen.insert(origin) {
                return;
            }
            if let Some(elems) = arena.as_vector(id) {
                for &elem in elems {
                    flatten_into(arena, elem, out, seen);
                }
            }
            seen.remove(&origin);
        }
        _ => out.push(id),
    }
}

fn collection_to_vec(
    arena: &ValueArena,
    id: ValueId,
    op: &str,
) -> Result<Vec<ValueId>, ArrivalError> {
    match arena.slot(id).payload {
        ValuePayload::Nil => Ok(Vec::new()),
        ValuePayload::Pair { .. } => require_proper_list(arena, id, op),
        ValuePayload::Vector { .. } => Ok(arena.as_vector(id).map(|s| s.to_vec()).unwrap_or_default()),
        other => Err(ArrivalError::type_error(
            "list or vector",
            other.kind().as_str(),
            format!("{op}: expected list or vector, got {}", other.kind().as_str()),
        )),
    }
}

/// `scheme/polyglot` — shared cross-dialect core (`compose`, `pipe`, `flow`, `str`, `join`).
pub fn polyglot_core_capability(deps: Vec<CapabilityNode>) -> RustCapability {
    RustCapability::define("scheme/polyglot")
        .deps(deps)
        .native_pure(
            "str",
            0,
            None,
            Arc::new(|ctx, args| {
                let mut out = String::new();
                for &arg in args {
                    if matches!(ctx.arena.slot(arg).payload, ValuePayload::Nil) {
                        continue;
                    }
                    out.push_str(&format_datum_display(ctx.arena, arg));
                }
                let res = ctx.arena.alloc_string(out);
                Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
            }),
        )
        .prelude(POLYGLOT_CORE_PRELUDE)
        .build()
}

/// `scheme/polyglot-clojure` — Clojure threading macros and collection idioms.
pub fn polyglot_clojure_capability(deps: Vec<CapabilityNode>) -> RustCapability {
    let mut b = RustCapability::define("scheme/polyglot-clojure")
        .deps(deps)
        .keyword("->")
        .keyword("->>")
        .keyword("some->")
        .keyword("some->>");

    b = b.native_pure(
        "inc",
        1,
        Some(1),
        Arc::new(|ctx, args| add_exact_delta(ctx, args, 1, "inc")),
    );
    b = b.native_pure(
        "dec",
        1,
        Some(1),
        Arc::new(|ctx, args| add_exact_delta(ctx, args, -1, "dec")),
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
        "nil?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Nil);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    b = b.native_pure(
        "some?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = !matches!(
                ctx.arena.slot(args[0]).payload,
                ValuePayload::Nil | ValuePayload::Bool(false)
            );
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    b = b.native_pure(
        "%string-map-attach-prov",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let result = args[0];
            let strs = require_proper_list(ctx.arena, args[1], "string-map")?;
            Ok(NativeOutcome::Value(ctx.merge_prov(&strs, result)))
        }),
    );

    b = b.native_pure(
        "%clj-assoc",
        2,
        None,
        Arc::new(|ctx, args| {
            // R7RS 2-argument alist lookup: `(assoc key alist)`.
            if args.len() == 2 {
                let needle = args[0];
                let mut cur = args[1];
                while let Some((car, cdr)) = ctx.arena.as_pair(cur) {
                    let Some((k, _)) = ctx.arena.as_pair(car) else {
                        return Err(ArrivalError::type_error(
                            "pair entry",
                            ctx.arena.kind(car).as_str(),
                            "assoc: expected alist pair",
                        ));
                    };
                    if ctx.arena.equal(k, needle) {
                        return Ok(NativeOutcome::Value(ctx.merge_prov(args, car)));
                    }
                    cur = cdr;
                }
                if !matches!(ctx.arena.slot(cur).payload, ValuePayload::Nil) {
                    return Err(ArrivalError::type_error(
                        "proper alist",
                        ctx.arena.kind(cur).as_str(),
                        "assoc: expected proper alist",
                    ));
                }
                return Ok(NativeOutcome::Value(
                    ctx.merge_prov(args, ctx.arena.bool_val(false)),
                ));
            }
            // Clojure immutable dict update: `(assoc dict k1 v1 k2 v2 ...)`.
            if (args.len() - 1) % 2 != 0 {
                return Err(ArrivalError::type_error(
                    "dict followed by key/value pairs",
                    format!("{} arguments", args.len()),
                    "assoc: expected an even number of key/value arguments",
                ));
            }
            let existing = if matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Nil) {
                Vec::new()
            } else {
                require_dict(ctx.arena, args[0], "assoc")?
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

    b = b.native_pure(
        "dissoc",
        1,
        None,
        Arc::new(|ctx, args| {
            let existing = require_dict(ctx.arena, args[0], "dissoc")?;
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
        "merge",
        0,
        None,
        Arc::new(|ctx, args| {
            let mut acc = Vec::new();
            for &arg in args {
                if matches!(ctx.arena.slot(arg).payload, ValuePayload::Nil) {
                    continue;
                }
                let entries = require_dict(ctx.arena, arg, "merge")?;
                acc = dict_assoc_entries(ctx.arena, acc, &entries);
            }
            let res = ctx.arena.alloc_dict(&acc, ValueFlags::NONE);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "keys",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            if matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Nil) {
                return Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.nil())));
            }
            let entries = require_dict(ctx.arena, args[0], "keys")?;
            let ks: Vec<ValueId> = entries.into_iter().map(|(k, _)| k).collect();
            let res = ctx.arena.alloc_list(&ks);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "vals",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            if matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Nil) {
                return Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.nil())));
            }
            let entries = require_dict(ctx.arena, args[0], "vals")?;
            let vs: Vec<ValueId> = entries.into_iter().map(|(_, v)| v).collect();
            let res = ctx.arena.alloc_list(&vs);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "range",
        1,
        Some(3),
        Arc::new(|ctx, args| {
            let (start, end, step) = match args.len() {
                1 => (
                    SchemeNumber::Exact(AExact::ZERO),
                    as_number(ctx.arena, args[0], "range")?,
                    SchemeNumber::Exact(AExact::ONE),
                ),
                2 => (
                    as_number(ctx.arena, args[0], "range")?,
                    as_number(ctx.arena, args[1], "range")?,
                    SchemeNumber::Exact(AExact::ONE),
                ),
                _ => (
                    as_number(ctx.arena, args[0], "range")?,
                    as_number(ctx.arena, args[1], "range")?,
                    as_number(ctx.arena, args[2], "range")?,
                ),
            };
            if step.is_zero() {
                return Err(ArrivalError::type_error(
                    "non-zero step",
                    "0",
                    "range: step must not be zero",
                ));
            }
            let positive = match step {
                SchemeNumber::Exact(e) => e.is_positive(),
                SchemeNumber::Inexact(i) => i.is_positive(),
            };
            let mut out = Vec::new();
            let mut cur = start;
            loop {
                let cont = match cur.numeric_cmp(end) {
                    Some(std::cmp::Ordering::Less) => positive,
                    Some(std::cmp::Ordering::Greater) => !positive,
                    _ => false,
                };
                if !cont {
                    break;
                }
                assert_allocatable(out.len().saturating_add(1), "range")?;
                out.push(alloc_number(ctx.arena, cur));
                cur = cur.add(step)?;
            }
            let res = ctx.arena.alloc_list(&out);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "flatten",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let mut out = Vec::new();
            let mut seen = HashSet::new();
            flatten_into(ctx.arena, args[0], &mut out, &mut seen);
            let res = ctx.arena.alloc_list(&out);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "frequencies",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let items = collection_to_vec(ctx.arena, args[0], "frequencies")?;
            let mut counts: Vec<(ValueId, i64)> = Vec::new();
            for item in items {
                if let Some((_, c)) = counts
                    .iter_mut()
                    .find(|(k, _)| ctx.arena.equal(*k, item))
                {
                    *c += 1;
                } else {
                    counts.push((item, 1));
                }
            }
            let entries: Vec<(ValueId, ValueId)> = counts
                .into_iter()
                .map(|(k, c)| Ok((k, ctx.alloc_exact_i64(c)?)))
                .collect::<Result<Vec<_>, ArrivalError>>()?;
            let res = ctx.arena.alloc_dict(&entries, ValueFlags::NONE);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "interleave",
        0,
        None,
        Arc::new(|ctx, args| {
            if args.is_empty() {
                return Ok(NativeOutcome::Value(StampedValue::unstamped(
                    ctx.arena.nil(),
                )));
            }
            let mut cols = Vec::with_capacity(args.len());
            for &arg in args {
                cols.push(collection_to_vec(ctx.arena, arg, "interleave")?);
            }
            let min_len = cols.iter().map(Vec::len).min().unwrap_or(0);
            let mut out = Vec::with_capacity(min_len * cols.len());
            for i in 0..min_len {
                for col in &cols {
                    out.push(col[i]);
                }
            }
            let res = ctx.arena.alloc_list(&out);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "zipmap",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let ks = collection_to_vec(ctx.arena, args[0], "zipmap")?;
            let vs = collection_to_vec(ctx.arena, args[1], "zipmap")?;
            let pairs: Vec<(ValueId, ValueId)> = ks.into_iter().zip(vs).collect();
            let entries = dict_assoc_entries(ctx.arena, Vec::new(), &pairs);
            let res = ctx.arena.alloc_dict(&entries, ValueFlags::NONE);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "nth",
        2,
        Some(3),
        Arc::new(|ctx, args| {
            let idx = as_exact_index(ctx.arena, args[0], "nth")?;
            let items = collection_to_vec(ctx.arena, args[1], "nth")?;
            if let Some(&val) = items.get(idx) {
                Ok(NativeOutcome::Value(ctx.merge_prov(&[args[1], val], val)))
            } else if args.len() == 3 {
                Ok(NativeOutcome::Value(ctx.merge_prov(args, args[2])))
            } else {
                Err(ArrivalError::type_error(
                    format!("index < {}", items.len()),
                    idx.to_string(),
                    format!("nth: index {idx} out of range for length {}", items.len()),
                ))
            }
        }),
    );

    b = b.native_pure(
        "rest",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            if matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Nil) {
                return Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.nil())));
            }
            let items = collection_to_vec(ctx.arena, args[0], "rest")?;
            let res = if items.len() <= 1 {
                ctx.arena.nil()
            } else {
                ctx.arena.alloc_list(&items[1..])
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "conj",
        2,
        None,
        Arc::new(|ctx, args| {
            let coll = args[0];
            let additions = &args[1..];
            let res = match ctx.arena.slot(coll).payload {
                ValuePayload::Vector { .. } => {
                    let mut elems = ctx.arena.as_vector(coll).map(|s| s.to_vec()).unwrap_or_default();
                    elems.extend_from_slice(additions);
                    ctx.arena.alloc_vector(&elems, ValueFlags::NONE)
                }
                ValuePayload::Nil | ValuePayload::Pair { .. } => {
                    let mut cur = coll;
                    for &item in additions {
                        cur = ctx.arena.cons(item, cur);
                    }
                    cur
                }
                ValuePayload::Dict { .. } => {
                    let mut entries = require_dict(ctx.arena, coll, "conj")?;
                    for &item in additions {
                        let pair_items = collection_to_vec(ctx.arena, item, "conj")?;
                        if pair_items.len() != 2 {
                            return Err(ArrivalError::type_error(
                                "2-element key/value entry",
                                format!("{} elements", pair_items.len()),
                                "conj: dict entry must have 2 elements",
                            ));
                        }
                        entries = dict_assoc_entries(
                            ctx.arena,
                            entries,
                            &[(pair_items[0], pair_items[1])],
                        );
                    }
                    ctx.arena.alloc_dict(&entries, ValueFlags::NONE)
                }
                other => {
                    return Err(ArrivalError::type_error(
                        "list, vector, or dict",
                        other.kind().as_str(),
                        "conj: unsupported collection type",
                    ));
                }
            };
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "deep-merge",
        0,
        None,
        Arc::new(|ctx, args| {
            if args.is_empty() {
                let empty = ctx.arena.alloc_dict(&[], ValueFlags::NONE);
                return Ok(NativeOutcome::Value(StampedValue::unstamped(empty)));
            }
            let mut acc = args[0];
            for &next in &args[1..] {
                let mut seen = HashSet::new();
                acc = deep_merge_values(ctx.arena, acc, next, &mut seen, ctx.prov_armed);
            }
            Ok(NativeOutcome::Value(StampedValue::unstamped(acc)))
        }),
    );

    b = b.native_pure(
        "join-by",
        3,
        Some(3),
        Arc::new(|ctx, args| {
            let base_is_vec = matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Vector { .. });
            let base_rows = collection_to_vec(ctx.arena, args[0], "join-by")?;
            let extra_rows = collection_to_vec(ctx.arena, args[1], "join-by")?;
            let match_key = args[2];
            let base_spine_prov = if ctx.prov_armed {
                list_spine_prov(ctx.arena, args[0])
            } else {
                arrival_core::EMPTY_PROVENANCE
            };

            let mut index: HashMap<String, (ValueId, ValueId)> =
                HashMap::with_capacity(extra_rows.len());
            for &other in &extra_rows {
                if let Some((key_text, key_val)) = extract_join_key(ctx.arena, other, match_key) {
                    index.insert(key_text, (other, key_val));
                }
            }

            let mut merged = Vec::with_capacity(base_rows.len());
            for &row in &base_rows {
                if let Some((key_text, row_key_val)) = extract_join_key(ctx.arena, row, match_key)
                    && let Some(&(other, other_key_val)) = index.get(&key_text)
                {
                    let mut seen = HashSet::new();
                    let combined =
                        deep_merge_values(ctx.arena, row, other, &mut seen, ctx.prov_armed);
                    let row_out = if ctx.prov_armed {
                        let match_prov = ctx.arena.prov.union_many([
                            ctx.arena.prov(row_key_val),
                            ctx.arena.prov(other_key_val),
                            ctx.arena.prov(match_key),
                            ctx.arena.prov(row),
                            ctx.arena.prov(other),
                        ]);
                        if match_prov != arrival_core::EMPTY_PROVENANCE {
                            // Semiring join provenance: stamp imported/matched fields AND
                            // the join key itself with `match_prov` alongside the row slot.
                            if let Some(entries) = ctx.arena.as_dict(combined).map(|s| s.to_vec()) {
                                let right_keys: Vec<ValueId> = ctx
                                    .arena
                                    .as_dict(other)
                                    .map(|s| s.iter().map(|&(k, _)| k).collect())
                                    .unwrap_or_default();
                                let mut stamped_entries = Vec::with_capacity(entries.len());
                                for (k, v) in entries {
                                    let from_right = right_keys
                                        .iter()
                                        .any(|&rk| dict_key_matches(ctx.arena, k, rk));
                                    let is_join_key = dict_key_matches(ctx.arena, k, match_key)
                                        || ctx.arena.equal(k, match_key);
                                    let v2 = if from_right || is_join_key {
                                        ctx.arena.merge_provenance(v, match_prov)
                                    } else {
                                        v
                                    };
                                    stamped_entries.push((k, v2));
                                }
                                let rebuilt = ctx.arena.alloc_dict(&stamped_entries, ValueFlags::NONE);
                                ctx.arena.merge_provenance(rebuilt, match_prov)
                            } else {
                                ctx.arena.merge_provenance(combined, match_prov)
                            }
                        } else {
                            combined
                        }
                    } else {
                        combined
                    };
                    merged.push(row_out);
                } else {
                    merged.push(row);
                }
            }

            let res = if base_is_vec {
                let v = ctx.arena.alloc_vector(&merged, ValueFlags::NONE);
                if ctx.prov_armed && base_spine_prov != arrival_core::EMPTY_PROVENANCE {
                    ctx.arena.merge_provenance(v, base_spine_prov)
                } else {
                    v
                }
            } else {
                alloc_list_with_spine_prov(ctx.arena, &merged, base_spine_prov, ctx.prov_armed)
            };
            Ok(NativeOutcome::Value(StampedValue::unstamped(res)))
        }),
    );

    b = b.native_pure(
        "vector-chunk",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let items = collection_to_vec(ctx.arena, args[0], "vector-chunk")?;
            let size = as_exact_index(ctx.arena, args[1], "vector-chunk")?;
            if size == 0 {
                return Err(ArrivalError::type_error(
                    "positive integer",
                    "0",
                    "vector-chunk: chunk size must be >= 1",
                ));
            }
            let chunk_prov = if ctx.prov_armed {
                let col_prov = list_spine_prov(ctx.arena, args[0]);
                let sz_prov = ctx.arena.prov(args[1]);
                ctx.arena.prov.union(col_prov, sz_prov)
            } else {
                arrival_core::EMPTY_PROVENANCE
            };
            let mut chunks = Vec::with_capacity(items.len().div_ceil(size));
            for slice in items.chunks(size) {
                let chunk = ctx.arena.alloc_vector(slice, ValueFlags::NONE);
                let stamped_chunk = if ctx.prov_armed && chunk_prov != arrival_core::EMPTY_PROVENANCE {
                    ctx.arena.merge_provenance(chunk, chunk_prov)
                } else {
                    chunk
                };
                chunks.push(stamped_chunk);
            }
            let res = ctx.arena.alloc_vector(&chunks, ValueFlags::NONE);
            let out = if ctx.prov_armed && chunk_prov != arrival_core::EMPTY_PROVENANCE {
                ctx.arena.merge_provenance(res, chunk_prov)
            } else {
                res
            };
            Ok(NativeOutcome::Value(StampedValue::unstamped(out)))
        }),
    );

    b = b.prelude(CLOJURE_MACRO_PRELUDE);
    b = b.prelude(CLOJURE_PRELUDE);
    b.build()
}

fn deep_merge_values(
    arena: &mut ValueArena,
    left: ValueId,
    right: ValueId,
    seen: &mut HashSet<(OriginId, OriginId)>,
    prov_armed: bool,
) -> ValueId {
    if matches!(arena.slot(right).payload, ValuePayload::Nil) {
        return left;
    }
    if matches!(arena.slot(left).payload, ValuePayload::Nil) {
        return right;
    }
    let (Some(l_entries), Some(r_entries)) = (
        arena.as_dict(left).map(|s| s.to_vec()),
        arena.as_dict(right).map(|s| s.to_vec()),
    ) else {
        return right;
    };

    let pair_key = (arena.origin(left), arena.origin(right));
    if !seen.insert(pair_key) {
        return right;
    }

    let l_prov = if prov_armed {
        arena.prov(left)
    } else {
        arrival_core::EMPTY_PROVENANCE
    };
    let r_prov = if prov_armed {
        arena.prov(right)
    } else {
        arrival_core::EMPTY_PROVENANCE
    };

    let mut out: Vec<(ValueId, ValueId)> = l_entries
        .into_iter()
        .map(|(lk, lv)| {
            let lv2 = if prov_armed && l_prov != arrival_core::EMPTY_PROVENANCE {
                arena.merge_provenance(lv, l_prov)
            } else {
                lv
            };
            (lk, lv2)
        })
        .collect();

    for (rk, rv) in r_entries {
        let rv2 = if prov_armed && r_prov != arrival_core::EMPTY_PROVENANCE {
            arena.merge_provenance(rv, r_prov)
        } else {
            rv
        };
        if let Some(pos) = out
            .iter()
            .position(|(lk, _)| dict_key_matches(arena, *lk, rk))
        {
            let merged_val = deep_merge_values(arena, out[pos].1, rv2, seen, prov_armed);
            out[pos] = (rk, merged_val);
        } else {
            out.push((rk, rv2));
        }
    }
    seen.remove(&pair_key);

    let merged = arena.alloc_dict(&out, ValueFlags::NONE);
    let container_prov = if prov_armed {
        arena.prov.union(l_prov, r_prov)
    } else {
        arrival_core::EMPTY_PROVENANCE
    };
    if container_prov != arrival_core::EMPTY_PROVENANCE {
        arena.merge_provenance(merged, container_prov)
    } else {
        merged
    }
}

fn extract_join_key(
    arena: &ValueArena,
    row: ValueId,
    key: ValueId,
) -> Option<(String, ValueId)> {
    let entries = arena.as_dict(row)?;
    let val = entries
        .iter()
        .find(|&&(k, _)| dict_key_matches(arena, k, key) || arena.equal(k, key))
        .map(|&(_, v)| v)?;

    let key_text = match arena.slot(val).payload {
        ValuePayload::String(_) => format!("s:{}", arena.as_string(val)?),
        ValuePayload::Keyword(sym) => format!("k:{}", arena.symbol_name(sym)),
        ValuePayload::Symbol(sym) => format!("y:{}", arena.symbol_name(sym)),
        ValuePayload::Bool(b) => format!("b:{b}"),
        ValuePayload::Char(c) => format!("c:{c}"),
        ValuePayload::Exact(_) | ValuePayload::Inexact(_) => {
            format!("n:{}", arena.format_datum(val))
        }
        _ => return None,
    };
    Some((key_text, val))
}

/// `scheme/polyglot-racket` — Racket threading macros and numeric/dict conveniences.
pub fn polyglot_racket_capability(deps: Vec<CapabilityNode>) -> RustCapability {
    RustCapability::define("scheme/polyglot-racket")
        .deps(deps)
        .keyword("~>")
        .keyword("~>>")
        .native_pure(
            "add1",
            1,
            Some(1),
            Arc::new(|ctx, args| add_exact_delta(ctx, args, 1, "add1")),
        )
        .native_pure(
            "sub1",
            1,
            Some(1),
            Arc::new(|ctx, args| add_exact_delta(ctx, args, -1, "sub1")),
        )
        .prelude(RACKET_MACRO_PRELUDE)
        .build()
}

/// `scheme/polyglot-lisp` — Common Lisp list & numeric aliases.
pub fn polyglot_lisp_capability(deps: Vec<CapabilityNode>) -> RustCapability {
    RustCapability::define("scheme/polyglot-lisp")
        .deps(deps)
        .native_pure(
            "1+",
            1,
            Some(1),
            Arc::new(|ctx, args| add_exact_delta(ctx, args, 1, "1+")),
        )
        .native_pure(
            "1-",
            1,
            Some(1),
            Arc::new(|ctx, args| add_exact_delta(ctx, args, -1, "1-")),
        )
        .prelude(LISP_PRELUDE)
        .build()
}

/// `scheme/sugarcoat` — JS/Python-shaped sugar aliases (`**`, `%`, `==`, `!=`) plus
/// doored bitwise operator spellings (`|`, `&`, `~`, `>>`, `<<`).
pub fn sugarcoat_capability(deps: Vec<CapabilityNode>) -> RustCapability {
    const BITWISE_DOOR: &str = "doored under the one-number representation (safe-integer exacts, no bigints): JS bitwise operators truncate to 32 bits — silent corruption above 2^31; here lieth the dragons. Use the SRFI-151 names (bitwise-and / bitwise-ior / bitwise-xor / bitwise-not / arithmetic-shift) when those land, not the JS spellings";

    let mut b = RustCapability::define("scheme/sugarcoat")
        .deps(deps)
        .prelude(SUGARCOAT_PRELUDE);
    for (name, label) in [
        ("|", "bitwise-or"),
        ("&", "bitwise-and"),
        ("~", "bitwise-not"),
        (">>", "right-shift"),
        ("<<", "left-shift"),
    ] {
        b = b.door(
            name,
            owned_door(
                "scheme/sugarcoat",
                &format!("{name}: {label} sugarcoat spelling — {BITWISE_DOOR}"),
            ),
        );
    }
    b.build()
}

/// `scheme/polyglot-stubs` — cross-dialect teaching doors (Common Lisp / Clojure / Racket / shared).
pub fn polyglot_stubs_capability() -> RustCapability {
    const HASH_LIBRARY_REASON: &str = "hash tables are not implemented — dicts are native and immutable here: build with {:key value ...} or (dict :key value ...), read with (:key d) or (@ d :key), enumerate keys with (@keys d); for iteration fold over (@keys d), and rebuild a fresh dict instead of mutating one in place";
    const IO_REASON: &str = "output is omitted from arrival by design — ambient IO has no construction-site to root a value's lineage at, the same reason random/date are omitted (see srfi-stubs.ts); return the value instead of printing it, it flows to the caller directly";

    let mut b = RustCapability::define("scheme/polyglot-stubs");
    for (name, reason) in [
        (
            "<>",
            "<> is not a standalone bound symbol — it has two real readings and neither is a bare value: (1) SRFI-26's cut/cute placeholder token, valid ONLY inside a (cut ...) / (cute ...) form, e.g. (cut f <>) — referenced bare it means nothing; (2) SQL's not-equal operator — if that's what you meant, use (not (equal? a b)) or (not (= a b))",
        ),
        (
            "type-of",
            "type-of is not implemented — this runtime has no single reflective type-of-object function (Common Lisp CLHS); use the granular type predicates instead: pair?, string?, number?, symbol?, boolean?, vector?, dict?, procedure?, null?",
        ),
        ("gethash", HASH_LIBRARY_REASON),
        ("getf", HASH_LIBRARY_REASON),
        (
            "setf",
            "setf is not implemented — this is a pure sandbox with no in-place mutation of bindings or structures; rebind with (define ...) or thread a new value through instead of mutating one in place",
        ),
        (
            "defun",
            "defun is not implemented — Common Lisp's function-definition form; use (define (name args ...) body ...) instead",
        ),
        (
            "loop",
            "loop is not implemented — Common Lisp's iteration macro has no single compositional equivalent here; use named let, map/filter/reduce, or the SRFI-1 iteration helpers (iota, unfold, fold-right) instead",
        ),
        (
            "nreverse",
            "nreverse is not implemented — it reverses a list destructively (in place); reverse (R7RS) is bound and returns a fresh reversed list instead",
        ),
        (
            "with-open-file",
            "no file ports in this sandbox — files arrive through tools, not streams; call the filesystem tool bound in this environment (e.g. (filesystem/read_file :path \"...\")) and use the returned value directly",
        ),
        ("print", IO_REASON),
        ("println", IO_REASON),
        (
            "defmacro",
            "unhygienic defmacro (Common Lisp / Clojure) is omitted from the Scheme sandbox — procedural and unhygienic transformers live on the host outside Scheme; inside Scheme use hygienic pattern macros (define-syntax name (syntax-rules () ((name x ...) template))) or (define-syntax-rule (name x ...) template)",
        ),
        ("make-hash", HASH_LIBRARY_REASON),
        ("make-hasheq", HASH_LIBRARY_REASON),
        ("hash-ref", HASH_LIBRARY_REASON),
        (
            "for/list",
            "for/list is not implemented — Racket's iteration-comprehension macro (binding clauses like ([x lst]) over a body) has no direct equivalent here; use (map (lambda (x) body) lst) instead",
        ),
        (
            "for/fold",
            "for/fold is not implemented — Racket's accumulating-iteration macro has no direct equivalent here; use (reduce (lambda (x acc) body) initial lst) instead (see env/polyglot-clojure.ts's frequencies/group-by for worked examples)",
        ),
        (
            "syntax-case",
            "Racket/R6RS phase-1 syntax-case transformers are omitted from the Scheme sandbox — use hygienic pattern rules (define-syntax name (syntax-rules () ((name x ...) template))) or (define-syntax-rule (name x ...) template)",
        ),
        (
            "syntax-parse",
            "Racket phase-1 syntax-parse transformers are omitted from the Scheme sandbox — use hygienic pattern rules (define-syntax name (syntax-rules () ((name x ...) template))) or (define-syntax-rule (name x ...) template)",
        ),
        (
            "datum->syntax",
            "Racket/R6RS syntax-object coercion is omitted from the Scheme sandbox (hygienic macros use syntax-rules pattern variables without a syntax-object phase)",
        ),
        (
            "syntax->datum",
            "Racket/R6RS syntax-object unboxing is omitted from the Scheme sandbox (syntax-rules matches S-expression patterns directly without a syntax-object phase)",
        ),
        (
            "define-for-syntax",
            "separate compile-time phase definitions are omitted from the Scheme sandbox — author procedural transformers on the host or use hygienic pattern rules via (define-syntax name (syntax-rules () ...))",
        ),
        (
            "begin-for-syntax",
            "separate compile-time phase blocks are omitted from the Scheme sandbox — author procedural transformers on the host or use hygienic pattern rules via (define-syntax name (syntax-rules () ...))",
        ),
    ] {
        b = b.door(
            name,
            owned_door("scheme/polyglot-stubs", &format!("{name}: {reason}")),
        );
    }
    b.build()
}

/// Opt-in `arrival/schema` capability providing `s/*` schema constructors.
pub fn schema_capability() -> RustCapability {
    RustCapability::define("arrival/schema")
        .prelude(SCHEMA_PRELUDE)
        .build()
}

fn strip_optional(tag: &str) -> (&str, bool) {
    if let Some(base) = tag.strip_suffix("/optional") {
        (base, true)
    } else {
        (tag, false)
    }
}

fn json_to_scheme(arena: &mut ValueArena, val: &serde_json::Value) -> Result<ValueId, ArrivalError> {
    match val {
        serde_json::Value::Null => Ok(arena.nil()),
        serde_json::Value::Bool(b) => Ok(arena.bool_val(*b)),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(arena.alloc_exact(AExact::from_int(i)?))
            } else if let Some(f) = n.as_f64() {
                Ok(arena.alloc_inexact(AInexact(f)))
            } else {
                Err(ArrivalError::type_error(
                    "JSON number",
                    n.to_string(),
                    "cannot represent JSON number",
                ))
            }
        }
        serde_json::Value::String(s) => Ok(arena.alloc_string(s.clone())),
        serde_json::Value::Array(items) => {
            let mut ids = Vec::with_capacity(items.len());
            for item in items {
                ids.push(json_to_scheme(arena, item)?);
            }
            Ok(arena.alloc_list(&ids))
        }
        serde_json::Value::Object(map) => {
            let mut entries = Vec::with_capacity(map.len());
            for (k, v) in map {
                let key_id = arena.alloc_keyword(k);
                let val_id = json_to_scheme(arena, v)?;
                entries.push((key_id, val_id));
            }
            Ok(arena.alloc_dict(&entries, ValueFlags::NONE))
        }
    }
}

fn format_got_value(arena: &ValueArena, val_id: ValueId) -> String {
    match arena.slot(val_id).payload {
        ValuePayload::String(_) => serde_json::to_string(arena.as_string(val_id).unwrap_or(""))
            .unwrap_or_else(|_| arena.format_datum(val_id)),
        _ => arena.format_datum(val_id),
    }
}

fn validate_against_schema_tag(
    arena: &ValueArena,
    tag_id: ValueId,
    val_id: ValueId,
    binding_name: &str,
    is_override: bool,
) -> Result<(), ArrivalError> {
    let source_suffix = if is_override {
        " (from an environment override)"
    } else {
        " (from the in-form default)"
    };
    if let Some(tag_str) = arena.as_string(tag_id) {
        let (base, is_opt) = strip_optional(tag_str);
        if is_opt && matches!(arena.slot(val_id).payload, ValuePayload::Nil) {
            return Ok(());
        }
        let ok = match base {
            "string" => matches!(arena.slot(val_id).payload, ValuePayload::String(_)),
            "number" => matches!(
                arena.slot(val_id).payload,
                ValuePayload::Exact(_) | ValuePayload::Inexact(_)
            ),
            "integer" => match arena.slot(val_id).payload {
                ValuePayload::Exact(e) => e.is_integer(),
                ValuePayload::Inexact(i) => i.is_integer(),
                _ => false,
            },
            "boolean" => matches!(arena.slot(val_id).payload, ValuePayload::Bool(_)),
            "dict" | "object" => matches!(
                arena.slot(val_id).payload,
                ValuePayload::Dict { .. } | ValuePayload::HostObject(_)
            ),
            "array" | "list" => matches!(
                arena.slot(val_id).payload,
                ValuePayload::Nil
                    | ValuePayload::Pair { .. }
                    | ValuePayload::Vector { .. }
                    | ValuePayload::HostArray(_)
            ),
            "any" => true,
            unknown => {
                return Err(ArrivalError::door_with_code(
                    "E-TYPE-TAG",
                    format!("define/overridable {binding_name}: unrecognized type tag '{unknown}'"),
                ));
            }
        };
        if !ok {
            return Err(ArrivalError::door_with_code(
                "E-TYPE-TAG",
                format!(
                    "define/overridable {binding_name}: expected {base}, got {}{source_suffix}",
                    format_got_value(arena, val_id)
                ),
            ));
        }
        return Ok(());
    }

    if arena.as_pair(tag_id).is_some() {
        let (items, tail) = arena.split_list(tag_id);
        if !matches!(arena.slot(tail).payload, ValuePayload::Nil) || items.is_empty() {
            return Err(ArrivalError::door_with_code(
                "E-TYPE-TAG",
                format!("define/overridable {binding_name}: malformed composite type tag"),
            ));
        }
        let head = require_string(arena, items[0], "overridable/resolve")?;
        let (base, is_opt) = strip_optional(head);
        if is_opt && matches!(arena.slot(val_id).payload, ValuePayload::Nil) {
            return Ok(());
        }
        match base {
            "enum" => {
                let matched = items[1..].iter().any(|&choice| arena.equal(choice, val_id));
                if !matched {
                    let choices = items[1..]
                        .iter()
                        .map(|&c| format_got_value(arena, c))
                        .collect::<Vec<_>>()
                        .join(",");
                    return Err(ArrivalError::door_with_code(
                        "E-TYPE-TAG",
                        format!(
                            "define/overridable {binding_name}: expected one of [{choices}], got {}{source_suffix}",
                            format_got_value(arena, val_id)
                        ),
                    ));
                }
                Ok(())
            }
            "array" => {
                let elem_tag = items.get(1).copied().ok_or_else(|| {
                    ArrivalError::door_with_code(
                        "E-TYPE-TAG",
                        format!("define/overridable {binding_name}: s/array requires an element tag"),
                    )
                })?;
                let elems = collection_to_vec(arena, val_id, "overridable/resolve").map_err(|_| {
                    ArrivalError::door_with_code(
                        "E-TYPE-TAG",
                        format!(
                            "define/overridable {binding_name}: expected array/list, got {}{source_suffix}",
                            format_got_value(arena, val_id)
                        ),
                    )
                })?;
                for elem in elems {
                    validate_against_schema_tag(arena, elem_tag, elem, binding_name, is_override)?;
                }
                Ok(())
            }
            "object" => {
                let entries = arena.as_dict(val_id).ok_or_else(|| {
                    ArrivalError::door_with_code(
                        "E-TYPE-TAG",
                        format!(
                            "define/overridable {binding_name}: expected object/dict, got {}{source_suffix}",
                            format_got_value(arena, val_id)
                        ),
                    )
                })?;
                for &field_spec in &items[1..] {
                    let fitems = require_proper_list(arena, field_spec, "overridable/resolve")?;
                    if fitems.len() < 2 {
                        return Err(ArrivalError::door_with_code(
                            "E-TYPE-TAG",
                            format!("define/overridable {binding_name}: malformed s/field entry"),
                        ));
                    }
                    let fname = require_string(arena, fitems[0], "overridable/resolve")?;
                    let ftag = fitems[1];
                    let fval = entries
                        .iter()
                        .rev()
                        .find(|(k, _)| dict_key_matches(arena, *k, fitems[0]))
                        .map(|(_, v)| *v);
                    match fval {
                        Some(v) => validate_against_schema_tag(arena, ftag, v, binding_name, is_override)?,
                        None => {
                            let is_field_opt = arena
                                .as_string(ftag)
                                .is_some_and(|s| s.ends_with("/optional"))
                                || arena
                                    .as_pair(ftag)
                                    .and_then(|(h, _)| arena.as_string(h))
                                    .is_some_and(|s| s.ends_with("/optional"));
                            if !is_field_opt {
                                return Err(ArrivalError::door_with_code(
                                    "E-TYPE-TAG",
                                    format!(
                                        "define/overridable {binding_name}: expected object with field '{fname}', got {}{source_suffix}",
                                        format_got_value(arena, val_id)
                                    ),
                                ));
                            }
                        }
                    }
                }
                Ok(())
            }
            unknown => Err(ArrivalError::door_with_code(
                "E-TYPE-TAG",
                format!("define/overridable {binding_name}: unrecognized type tag '{unknown}'"),
            )),
        }
    } else {
        Err(ArrivalError::door_with_code(
            "E-TYPE-TAG",
            format!(
                "define/overridable {binding_name}: unrecognized type tag {}",
                arena.format_datum(tag_id)
            ),
        ))
    }
}

/// Opt-in `arrival/overridable` capability with no host overrides configured.
pub fn overridable_capability() -> RustCapability {
    overridable_capability_with_params(HashMap::new())
}

/// Opt-in `arrival/overridable` capability parameterized with host override values.
pub fn overridable_capability_with_params(
    params: HashMap<String, serde_json::Value>,
) -> RustCapability {
    let schema = CapabilityNode::rust(schema_capability());
    let params = Arc::new(params);
    RustCapability::define("arrival/overridable")
        .dep(schema)
        .keyword("define/overridable")
        .native_pure(
            "overridable/resolve",
            3,
            Some(3),
            Arc::new(move |ctx, args| {
                let sym = ctx.arena.as_symbol(args[0]).ok_or_else(|| {
                    ArrivalError::type_error(
                        "symbol",
                        ctx.arena.kind(args[0]).as_str(),
                        "overridable/resolve: binding name must be a symbol",
                    )
                })?;
                let binding_name = ctx.arena.symbol_name(sym).to_owned();
                let type_tag = args[1];
                let (val, is_override) = if let Some(json_override) = params.get(&binding_name) {
                    (json_to_scheme(ctx.arena, json_override)?, true)
                } else {
                    (args[2], false)
                };
                validate_against_schema_tag(ctx.arena, type_tag, val, &binding_name, is_override)?;
                Ok(NativeOutcome::Value(ctx.merge_prov(args, val)))
            }),
        )
        .prelude(OVERRIDABLE_MACRO_PRELUDE)
        .build()
}
