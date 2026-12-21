//! SRFI capability packs: SRFI-1, SRFI-2, SRFI-26, SRFI-28, SRFI-95, SRFI-151,
//! SRFI-189, and SRFI-235.

use crate::helpers::{
    alloc_number, as_exact_index, as_number, format_datum_display, format_datum_write,
    require_string,
};
use arrival_core::{AExact, ArrivalError, SchemeNumber, ValueId, ValuePayload};
use arrival_eval::{CapabilityNode, EvalContext, NativeOutcome, RustCapability};
use arrival_semantic_model::{DoorCategory, DoorMeta};
use std::sync::Arc;

/// Hygienic `syntax-rules` prelude for SRFI-2 (`and-let*`).
pub const SRFI_2_MACRO_PRELUDE: &str = r#"
(define-syntax and-let*
  (syntax-rules ()
    ((and-let* ()) #t)
    ((and-let* () body1 body2 ...) (begin body1 body2 ...))
    ((and-let* ((name expr))) (let ((name expr)) name))
    ((and-let* ((expr))) expr)
    ((and-let* (var)) var)
    ((and-let* ((name expr) more ...) body ...)
     (let ((name expr))
       (if name (and-let* (more ...) body ...) #f)))
    ((and-let* ((expr) more ...) body ...)
     (if expr (and-let* (more ...) body ...) #f))
    ((and-let* (var more ...) body ...)
     (if var (and-let* (more ...) body ...) #f))))
"#;

/// Hygienic `syntax-rules` prelude for SRFI-26 (`cut` and `cute`).
pub const SRFI_26_MACRO_PRELUDE: &str = r#"
(define-syntax %srfi26-cut-build
  (syntax-rules (<> <...>)
    ((%srfi26-cut-build (slot ...) (arg ...))
     (lambda (slot ...) (arg ...)))
    ((%srfi26-cut-build (slot ...) (arg ...) <...>)
     (lambda (slot ... . %srfi26-rest) (apply arg ... %srfi26-rest)))
    ((%srfi26-cut-build () (arg ...) <> rest ...)
     (%srfi26-cut-build (%s0) (arg ... %s0) rest ...))
    ((%srfi26-cut-build (a) (arg ...) <> rest ...)
     (%srfi26-cut-build (a %s1) (arg ... %s1) rest ...))
    ((%srfi26-cut-build (a b) (arg ...) <> rest ...)
     (%srfi26-cut-build (a b %s2) (arg ... %s2) rest ...))
    ((%srfi26-cut-build (a b c) (arg ...) <> rest ...)
     (%srfi26-cut-build (a b c %s3) (arg ... %s3) rest ...))
    ((%srfi26-cut-build (a b c d) (arg ...) <> rest ...)
     (%srfi26-cut-build (a b c d %s4) (arg ... %s4) rest ...))
    ((%srfi26-cut-build (a b c d e) (arg ...) <> rest ...)
     (%srfi26-cut-build (a b c d e %s5) (arg ... %s5) rest ...))
    ((%srfi26-cut-build (a b c d e f) (arg ...) <> rest ...)
     (%srfi26-cut-build (a b c d e f %s6) (arg ... %s6) rest ...))
    ((%srfi26-cut-build (a b c d e f g) (arg ...) <> rest ...)
     (%srfi26-cut-build (a b c d e f g %s7) (arg ... %s7) rest ...))
    ((%srfi26-cut-build (a b c d e f g h) (arg ...) <> rest ...)
     (%srfi26-cut-build (a b c d e f g h %s8) (arg ... %s8) rest ...))
    ((%srfi26-cut-build (a b c d e f g h i) (arg ...) <> rest ...)
     (%srfi26-cut-build (a b c d e f g h i %s9) (arg ... %s9) rest ...))
    ((%srfi26-cut-build (slot ...) (arg ...) expr rest ...)
     (%srfi26-cut-build (slot ...) (arg ... expr) rest ...))))

(define-syntax cut
  (syntax-rules ()
    ((cut expr ...)
     (%srfi26-cut-build () () expr ...))))

(define-syntax %srfi26-cute-build
  (syntax-rules (<> <...>)
    ((%srfi26-cute-build (slot ...) (arg ...))
     (lambda (slot ...) (arg ...)))
    ((%srfi26-cute-build (slot ...) (arg ...) <...>)
     (lambda (slot ... . %srfi26-rest) (apply arg ... %srfi26-rest)))
    ((%srfi26-cute-build () (arg ...) <> rest ...)
     (%srfi26-cute-build (%s0) (arg ... %s0) rest ...))
    ((%srfi26-cute-build (a) (arg ...) <> rest ...)
     (%srfi26-cute-build (a %s1) (arg ... %s1) rest ...))
    ((%srfi26-cute-build (a b) (arg ...) <> rest ...)
     (%srfi26-cute-build (a b %s2) (arg ... %s2) rest ...))
    ((%srfi26-cute-build (a b c) (arg ...) <> rest ...)
     (%srfi26-cute-build (a b c %s3) (arg ... %s3) rest ...))
    ((%srfi26-cute-build (a b c d) (arg ...) <> rest ...)
     (%srfi26-cute-build (a b c d %s4) (arg ... %s4) rest ...))
    ((%srfi26-cute-build (a b c d e) (arg ...) <> rest ...)
     (%srfi26-cute-build (a b c d e %s5) (arg ... %s5) rest ...))
    ((%srfi26-cute-build (a b c d e f) (arg ...) <> rest ...)
     (%srfi26-cute-build (a b c d e f %s6) (arg ... %s6) rest ...))
    ((%srfi26-cute-build (a b c d e f g) (arg ...) <> rest ...)
     (%srfi26-cute-build (a b c d e f g %s7) (arg ... %s7) rest ...))
    ((%srfi26-cute-build (a b c d e f g h) (arg ...) <> rest ...)
     (%srfi26-cute-build (a b c d e f g h %s8) (arg ... %s8) rest ...))
    ((%srfi26-cute-build (a b c d e f g h i) (arg ...) <> rest ...)
     (%srfi26-cute-build (a b c d e f g h i %s9) (arg ... %s9) rest ...))
    ((%srfi26-cute-build (slot ...) (arg ...) expr rest ...)
     (let ((t expr))
       (%srfi26-cute-build (slot ...) (arg ... t) rest ...)))))

(define-syntax cute
  (syntax-rules ()
    ((cute expr ...)
     (%srfi26-cute-build () () expr ...))))
"#;

const SRFI_1_PRELUDE: &str = r#"
(define (%srfi1-any-null? lists)
  (cond ((null? lists) #t)
        ((null? (car lists)) #t)
        (else (let loop ((ls (cdr lists)))
                (cond ((null? ls) #f)
                      ((null? (car ls)) #t)
                      (else (loop (cdr ls))))))))

(define (%srfi1-cars lists)
  (if (null? lists) '() (cons (caar lists) (%srfi1-cars (cdr lists)))))

(define (%srfi1-cdrs lists)
  (if (null? lists) '() (cons (cdar lists) (%srfi1-cdrs (cdr lists)))))

(define (fold kons knil . lists)
  (cond ((null? lists) (error "fold: expected at least one list"))
        ((null? (cdr lists))
         (let loop ((acc knil) (xs (car lists)))
           (if (null? xs)
               acc
               (loop (kons (car xs) acc) (cdr xs)))))
        (else
         (let loop ((acc knil) (ls lists))
           (if (%srfi1-any-null? ls)
               acc
               (loop (apply kons (append (%srfi1-cars ls) (list acc)))
                     (%srfi1-cdrs ls)))))))

(define (fold-right kons knil . lists)
  (cond ((null? lists) (error "fold-right: expected at least one list"))
        ((null? (cdr lists))
         (let rec ((xs (car lists)))
           (if (null? xs)
               knil
               (kons (car xs) (rec (cdr xs))))))
        (else
         (let rec ((ls lists))
           (if (%srfi1-any-null? ls)
               knil
               (apply kons (append (%srfi1-cars ls) (list (rec (%srfi1-cdrs ls))))))))))

(define (unfold p f g seed . maybe-tail)
  (let ((tail-gen (if (null? maybe-tail) (lambda (x) '()) (car maybe-tail))))
    (let rec ((s seed))
      (if (p s)
          (tail-gen s)
          (cons (f s) (rec (g s)))))))

(define (map f . lists)
  (cond ((null? lists) (error "map: expected at least one list"))
        ((null? (cdr lists)) (%core-map f (car lists)))
        (else
         (let loop ((ls lists) (acc '()))
           (if (%srfi1-any-null? ls)
               (reverse acc)
               (loop (%srfi1-cdrs ls)
                     (cons (apply f (%srfi1-cars ls)) acc)))))))

(define (member x lst . maybe-cmp)
  (if (null? maybe-cmp)
      (%r7rs-member x lst)
      (let ((cmp (car maybe-cmp)))
        (let loop ((cur lst))
          (cond ((null? cur) #f)
                ((cmp x (car cur)) cur)
                (else (loop (cdr cur))))))))

(define (filter-map f . lists)
  (cond ((null? lists) (error "filter-map: expected at least one list"))
        ((null? (cdr lists))
         (let loop ((xs (car lists)) (acc '()))
           (if (null? xs)
               (reverse acc)
               (let ((v (f (car xs))))
                 (loop (cdr xs) (if v (cons v acc) acc))))))
        (else
         (let loop ((ls lists) (acc '()))
           (if (%srfi1-any-null? ls)
               (reverse acc)
               (let ((v (apply f (%srfi1-cars ls))))
                 (loop (%srfi1-cdrs ls) (if v (cons v acc) acc))))))))

(define (partition pred xs)
  (let loop ((rest xs) (yes '()) (no '()))
    (if (null? rest)
        (list (reverse yes) (reverse no))
        (let ((h (car rest)))
          (if (pred h)
              (loop (cdr rest) (cons h yes) no)
              (loop (cdr rest) yes (cons h no)))))))

(define (remove pred xs)
  (let loop ((rest xs) (acc '()))
    (if (null? rest)
        (reverse acc)
        (let ((h (car rest)))
          (loop (cdr rest) (if (pred h) acc (cons h acc)))))))

(define (find pred xs)
  (let loop ((rest xs))
    (cond ((null? rest) #f)
          ((pred (car rest)) (car rest))
          (else (loop (cdr rest))))))

(define (any pred . lists)
  (cond ((null? lists) #f)
        ((null? (cdr lists))
         (let loop ((xs (car lists)))
           (if (null? xs)
               #f
               (let ((v (pred (car xs))))
                 (if v v (loop (cdr xs)))))))
        (else
         (let loop ((ls lists))
           (if (%srfi1-any-null? ls)
               #f
               (let ((v (apply pred (%srfi1-cars ls))))
                 (if v v (loop (%srfi1-cdrs ls)))))))))

(define (every pred . lists)
  (cond ((null? lists) #t)
        ((null? (cdr lists))
         (let loop ((xs (car lists)) (last-val #t))
           (if (null? xs)
               last-val
               (let ((v (pred (car xs))))
                 (if v (loop (cdr xs) v) #f)))))
        (else
         (let loop ((ls lists) (last-val #t))
           (if (%srfi1-any-null? ls)
               last-val
               (let ((v (apply pred (%srfi1-cars ls))))
                 (if v (loop (%srfi1-cdrs ls) v) #f)))))))

(define (%srfi1-contains? eq-fn x xs)
  (let loop ((rest xs))
    (cond ((null? rest) #f)
          ((eq-fn x (car rest)) #t)
          (else (loop (cdr rest))))))

(define (delete-duplicates xs . maybe-eq)
  (let ((eq-fn (if (null? maybe-eq) equal? (car maybe-eq))))
    (let loop ((rest xs) (seen '()))
      (if (null? rest)
          (reverse seen)
          (let ((h (car rest)))
            (if (%srfi1-contains? eq-fn h seen)
                (loop (cdr rest) seen)
                (loop (cdr rest) (cons h seen))))))))

(define (append-map f . lists)
  (cond ((null? lists) (error "append-map: expected at least one list"))
        ((null? (cdr lists))
         (let loop ((xs (car lists)) (chunks '()))
           (if (null? xs)
               (apply append (reverse chunks))
               (loop (cdr xs) (cons (f (car xs)) chunks)))))
        (else
         (let loop ((ls lists) (chunks '()))
           (if (%srfi1-any-null? ls)
               (apply append (reverse chunks))
               (loop (%srfi1-cdrs ls) (cons (apply f (%srfi1-cars ls)) chunks)))))))

(define (count pred . lists)
  (cond ((null? lists) (error "count: expected at least one list"))
        ((null? (cdr lists))
         (let loop ((xs (car lists)) (n 0))
           (if (null? xs)
               n
               (loop (cdr xs) (if (pred (car xs)) (+ n 1) n)))))
        (else
         (let loop ((ls lists) (n 0))
           (if (%srfi1-any-null? ls)
               n
               (loop (%srfi1-cdrs ls) (if (apply pred (%srfi1-cars ls)) (+ n 1) n)))))))

(define (list-index pred . lists)
  (cond ((null? lists) (error "list-index: expected at least one list"))
        ((null? (cdr lists))
         (let loop ((xs (car lists)) (i 0))
           (cond ((null? xs) #f)
                 ((pred (car xs)) i)
                 (else (loop (cdr xs) (+ i 1))))))
        (else
         (let loop ((ls lists) (i 0))
           (cond ((%srfi1-any-null? ls) #f)
                 ((apply pred (%srfi1-cars ls)) i)
                 (else (loop (%srfi1-cdrs ls) (+ i 1))))))))
"#;

const SRFI_95_PRELUDE: &str = r#"
(define (%srfi95-default-less a b)
  (cond ((and (number? a) (number? b)) (< a b))
        ((and (string? a) (string? b)) (string<? a b))
        ((and (char? a) (char? b)) (char<? a b))
        (else (error "sort: default comparator supports numbers, strings, and chars"))))

(define (%srfi95-merge left right less? key-fn)
  (let loop ((a left) (b right) (acc '()))
    (cond ((null? a) (append (reverse acc) b))
          ((null? b) (append (reverse acc) a))
          ((less? (key-fn (car b)) (key-fn (car a)))
           (loop a (cdr b) (cons (car b) acc)))
          (else
           (loop (cdr a) b (cons (car a) acc))))))

(define (%srfi95-split xs n)
  (let loop ((rest xs) (i 0) (acc '()))
    (if (or (= i n) (null? rest))
        (list (reverse acc) rest)
        (loop (cdr rest) (+ i 1) (cons (car rest) acc)))))

(define (%srfi95-mergesort xs less? key-fn)
  (let ((len (length xs)))
    (if (<= len 1)
        xs
        (let* ((mid (quotient len 2))
               (parts (%srfi95-split xs mid)))
          (%srfi95-merge
           (%srfi95-mergesort (car parts) less? key-fn)
           (%srfi95-mergesort (cadr parts) less? key-fn)
           less?
           key-fn)))))

(define (sort seq . opts)
  (let ((less? (if (null? opts) %srfi95-default-less (car opts)))
        (key-fn (if (or (null? opts) (null? (cdr opts)))
                    (lambda (x) x)
                    (cadr opts))))
    (if (vector? seq)
        (list->vector (%srfi95-mergesort (vector->list seq) less? key-fn))
        (%srfi95-mergesort seq less? key-fn))))
"#;

const SRFI_189_PRELUDE: &str = r#"
(define (maybe-ref m . procs)
  (cond ((or (null? procs) (null? (cdr procs)))
         (cond ((just? m) (cadr m))
               ((not (nothing? m)) (error "maybe-ref: expected a Maybe" m))
               ((pair? procs) ((car procs)))
               (else (error "maybe-ref: Nothing"))))
        ((null? (cddr procs))
         (cond ((just? m) ((cadr procs) (cadr m)))
               ((nothing? m) ((car procs)))
               (else (error "maybe-ref: expected a Maybe" m))))
        (else (error "maybe-ref: expected 1 to 3 arguments"))))

(define (maybe-ref/default m default)
  (cond ((just? m) (cadr m))
        ((nothing? m) default)
        (else (error "maybe-ref/default: expected a Maybe" m))))

(define (maybe-bind m f)
  (cond ((just? m) (f (cadr m)))
        ((nothing? m) m)
        (else (error "maybe-bind: expected a Maybe" m))))

(define (maybe-map f m)
  (cond ((just? m) (just (f (cadr m))))
        ((nothing? m) m)
        (else (error "maybe-map: expected a Maybe" m))))

(define (maybe->list m)
  (cond ((just? m) (list (cadr m)))
        ((nothing? m) '())
        (else (error "maybe->list: expected a Maybe" m))))

(define (list->maybe lst)
  (if (null? lst) (nothing) (just (car lst))))

(define (maybe->either m no-just)
  (cond ((just? m) (right (cadr m)))
        ((nothing? m) (left no-just))
        (else (error "maybe->either: expected a Maybe" m))))

(define (either-ref e . procs)
  (cond ((or (null? procs) (null? (cdr procs)))
         (cond ((right? e) (cadr e))
               ((not (left? e)) (error "either-ref: expected an Either" e))
               ((pair? procs) ((car procs) (cadr e)))
               (else (error "either-ref: Left"))))
        ((null? (cddr procs))
         (cond ((right? e) ((cadr procs) (cadr e)))
               ((left? e) ((car procs) (cadr e)))
               (else (error "either-ref: expected an Either" e))))
        (else (error "either-ref: expected 1 to 3 arguments"))))

(define (either-ref/default e default)
  (cond ((right? e) (cadr e))
        ((left? e) default)
        (else (error "either-ref/default: expected an Either" e))))

(define (either-bind e f)
  (cond ((right? e) (f (cadr e)))
        ((left? e) e)
        (else (error "either-bind: expected an Either" e))))

(define (either-map f e)
  (cond ((right? e) (right (f (cadr e))))
        ((left? e) e)
        (else (error "either-map: expected an Either" e))))

(define (either->list e)
  (cond ((right? e) (list (cadr e)))
        ((left? e) '())
        (else (error "either->list: expected an Either" e))))

(define (either-swap e)
  (cond ((left? e) (right (cadr e)))
        ((right? e) (left (cadr e)))
        (else (error "either-swap: expected an Either" e))))
"#;

const SRFI_235_PRELUDE: &str = r#"
(define (identity x) x)

(define (constantly x)
  (lambda args x))

(define (complement fn)
  (lambda args (not (apply fn args))))

(define (flip fn)
  (lambda (a b . rest) (apply fn b a rest)))

(define (curry fn . args)
  (if (>= (length args) (procedure-min-arity fn))
      (apply fn args)
      (lambda more (apply curry fn (append args more)))))
"#;

/// Static symbol names defined by SRFI preludes (for `base_roster_manifest()`).
pub(crate) const SRFI_PRELUDE_SYMBOLS: &[&str] = &[
    // SRFI-1
    "fold",
    "fold-right",
    "unfold",
    "filter-map",
    "partition",
    "remove",
    "find",
    "any",
    "every",
    "delete-duplicates",
    "append-map",
    "count",
    "list-index",
    // SRFI-95
    "sort",
    // SRFI-189
    "maybe-ref",
    "maybe-ref/default",
    "maybe-bind",
    "maybe-map",
    "maybe->list",
    "list->maybe",
    "maybe->either",
    "either-ref",
    "either-ref/default",
    "either-bind",
    "either-map",
    "either->list",
    "either-swap",
    // SRFI-235
    "identity",
    "constantly",
    "complement",
    "flip",
    "curry",
];

pub(crate) const SRFI_PRELUDE_KEYWORDS: &[&str] = &["and-let*", "cut", "cute"];

fn apply_nth(
    ctx: &mut EvalContext<'_>,
    args: &[ValueId],
    index: usize,
    name: &str,
) -> Result<NativeOutcome, ArrivalError> {
    let mut cur = args[0];
    let mut sources = vec![args[0]];
    for _ in 0..index {
        let Some((_, cdr)) = ctx.arena.as_pair(cur) else {
            return Err(ArrivalError::type_error(
                format!("list of length > {index}"),
                ctx.arena.kind(cur).as_str(),
                format!("{name}: list too short"),
            ));
        };
        cur = cdr;
    }
    let Some((car, _)) = ctx.arena.as_pair(cur) else {
        return Err(ArrivalError::type_error(
            format!("list of length > {index}"),
            ctx.arena.kind(cur).as_str(),
            format!("{name}: list too short"),
        ));
    };
    sources.push(car);
    Ok(NativeOutcome::Value(ctx.merge_prov(&sources, car)))
}

/// `scheme/srfi-1` — SRFI-1 list library.
pub fn srfi_1_capability(deps: Vec<CapabilityNode>) -> RustCapability {
    let mut b = RustCapability::define("scheme/srfi-1").deps(deps);

    for (i, name) in [
        "first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth",
        "tenth",
    ]
    .iter()
    .enumerate()
    {
        b = b.native_pure(
            *name,
            1,
            Some(1),
            Arc::new(move |ctx, args| apply_nth(ctx, args, i, name)),
        );
    }

    b = b.native_pure(
        "take",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let n = as_exact_index(ctx.arena, args[1], "take")?;
            let mut cur = args[0];
            let mut out = Vec::with_capacity(n);
            for _ in 0..n {
                let Some((car, cdr)) = ctx.arena.as_pair(cur) else {
                    return Err(ArrivalError::type_error(
                        format!("list of length >= {n}"),
                        ctx.arena.kind(cur).as_str(),
                        format!("take: cannot take {n} elements"),
                    ));
                };
                out.push(car);
                cur = cdr;
            }
            let res = ctx.arena.alloc_list(&out);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "drop",
        2,
        Some(2),
        Arc::new(|ctx, args| {
            let n = as_exact_index(ctx.arena, args[1], "drop")?;
            let mut cur = args[0];
            for _ in 0..n {
                let Some((_, cdr)) = ctx.arena.as_pair(cur) else {
                    return Err(ArrivalError::type_error(
                        format!("list of length >= {n}"),
                        ctx.arena.kind(cur).as_str(),
                        format!("drop: cannot drop {n} elements"),
                    ));
                };
                cur = cdr;
            }
            Ok(NativeOutcome::Value(ctx.merge_prov(args, cur)))
        }),
    );

    b = b.native_pure(
        "last",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let mut cur = args[0];
            let Some((mut car, mut cdr)) = ctx.arena.as_pair(cur) else {
                return Err(ArrivalError::type_error(
                    "non-empty list",
                    ctx.arena.kind(cur).as_str(),
                    "last: expected non-empty list",
                ));
            };
            while let Some((next_car, next_cdr)) = ctx.arena.as_pair(cdr) {
                cur = cdr;
                car = next_car;
                cdr = next_cdr;
            }
            let _ = cur;
            Ok(NativeOutcome::Value(ctx.merge_prov(&[args[0], car], car)))
        }),
    );

    b = b.native_pure(
        "iota",
        1,
        Some(3),
        Arc::new(|ctx, args| {
            let count = as_exact_index(ctx.arena, args[0], "iota")?;
            let start = if args.len() >= 2 {
                as_number(ctx.arena, args[1], "iota")?
            } else {
                SchemeNumber::Exact(AExact::ZERO)
            };
            let step = if args.len() >= 3 {
                as_number(ctx.arena, args[2], "iota")?
            } else {
                SchemeNumber::Exact(AExact::ONE)
            };
            let mut out = Vec::with_capacity(count);
            let mut cur = start;
            for _ in 0..count {
                out.push(alloc_number(ctx.arena, cur));
                cur = cur.add(step)?;
            }
            let res = ctx.arena.alloc_list(&out);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "zip",
        1,
        None,
        Arc::new(|ctx, args| {
            let mut cursors: Vec<ValueId> = args.to_vec();
            let mut rows = Vec::new();
            loop {
                let mut row = Vec::with_capacity(cursors.len());
                let mut done = false;
                for cursor in &mut cursors {
                    if let Some((car, cdr)) = ctx.arena.as_pair(*cursor) {
                        row.push(car);
                        *cursor = cdr;
                    } else {
                        done = true;
                        break;
                    }
                }
                if done {
                    break;
                }
                rows.push(ctx.arena.alloc_list(&row));
            }
            let res = ctx.arena.alloc_list(&rows);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "unzip2",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let mut firsts = Vec::new();
            let mut seconds = Vec::new();
            let mut cur = args[0];
            while let Some((pair, rest)) = ctx.arena.as_pair(cur) {
                let Some((a, tail)) = ctx.arena.as_pair(pair) else {
                    return Err(ArrivalError::type_error(
                        "2-element list",
                        ctx.arena.kind(pair).as_str(),
                        "unzip2: expected list of 2-element lists",
                    ));
                };
                let Some((b_val, _)) = ctx.arena.as_pair(tail) else {
                    return Err(ArrivalError::type_error(
                        "2-element list",
                        ctx.arena.kind(tail).as_str(),
                        "unzip2: expected list of 2-element lists",
                    ));
                };
                firsts.push(a);
                seconds.push(b_val);
                cur = rest;
            }
            let l1 = ctx.arena.alloc_list(&firsts);
            let l2 = ctx.arena.alloc_list(&seconds);
            let res = ctx.arena.alloc_list(&[l1, l2]);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.prelude("(define %core-map map)\n(define %r7rs-member member)\n");
    b = b.prelude(SRFI_1_PRELUDE);
    b.build()
}

/// `scheme/srfi-2` — SRFI-2 (`and-let*` macro prelude).
pub fn srfi_2_capability(deps: Vec<CapabilityNode>) -> RustCapability {
    RustCapability::define("scheme/srfi-2")
        .deps(deps)
        .keyword("and-let*")
        .prelude(SRFI_2_MACRO_PRELUDE)
        .build()
}

/// `scheme/srfi-26` — SRFI-26 (`cut` and `cute` macro preludes).
pub fn srfi_26_capability(deps: Vec<CapabilityNode>) -> RustCapability {
    RustCapability::define("scheme/srfi-26")
        .deps(deps)
        .keyword("cut")
        .keyword("cute")
        .prelude(SRFI_26_MACRO_PRELUDE)
        .build()
}

/// Parse an optional SRFI-48 fixed-point directive starting right after `~`.
/// Returns `Some((consumed_chars, width, decimals))` if matched.
fn parse_fixed_point_directive(chars: &[char], pos: usize) -> Option<(usize, Option<usize>, Option<usize>)> {
    let mut i = pos;
    let width_start = i;
    while i < chars.len() && chars[i].is_ascii_digit() {
        i += 1;
    }
    let width = if i > width_start {
        let s: String = chars[width_start..i].iter().collect();
        s.parse::<usize>().ok()
    } else {
        None
    };

    let decimals = if i < chars.len() && chars[i] == ',' {
        i += 1;
        let dec_start = i;
        while i < chars.len() && chars[i].is_ascii_digit() {
            i += 1;
        }
        if i > dec_start {
            let s: String = chars[dec_start..i].iter().collect();
            s.parse::<usize>().ok()
        } else {
            None
        }
    } else {
        None
    };

    if i < chars.len() && (chars[i] == 'f' || chars[i] == 'F') {
        Some((i - pos + 1, width, decimals))
    } else {
        None
    }
}

/// `scheme/srfi-28` — SRFI-28/48 basic string formatting (`format`).
pub fn srfi_28_capability() -> RustCapability {
    RustCapability::define("scheme/srfi-28")
        .native_pure(
            "format",
            1,
            None,
            Arc::new(|ctx, args| {
                let (fmt_id, fmt_args, prov_inputs): (ValueId, &[ValueId], &[ValueId]) =
                    if ctx.arena.as_string(args[0]).is_some() {
                        (args[0], &args[1..], args)
                    } else if ctx.arena.as_bool(args[0]) == Some(false) {
                        if args.len() < 2 || ctx.arena.as_string(args[1]).is_none() {
                            return Err(ArrivalError::type_error(
                                "format string after #f",
                                if args.len() < 2 {
                                    "missing".to_owned()
                                } else {
                                    ctx.arena.kind(args[1]).as_str().to_owned()
                                },
                                "format: (format #f fmt arg ...) needs a format string as its second argument",
                            ));
                        }
                        (args[1], &args[2..], &args[1..])
                    } else {
                        return Err(ArrivalError::door_with_code(
                            "E-FORMAT-DEST",
                            "format is string-only: pass a format string or #f as destination",
                        ));
                    };

                let fmt = require_string(ctx.arena, fmt_id, "format")?.to_owned();
                let chars: Vec<char> = fmt.chars().collect();
                let mut out = String::new();
                let mut i = 0usize;
                let mut arg_idx = 0usize;

                let mut next_arg = |dir: &str| -> Result<ValueId, ArrivalError> {
                    let Some(&val) = fmt_args.get(arg_idx) else {
                        return Err(ArrivalError::type_error(
                            format!("argument for {dir}"),
                            "missing".to_owned(),
                            format!("format: too few arguments for \"{fmt}\" (directive {dir})"),
                        ));
                    };
                    arg_idx += 1;
                    Ok(val)
                };

                while i < chars.len() {
                    if chars[i] != '~' {
                        out.push(chars[i]);
                        i += 1;
                        continue;
                    }
                    if i + 1 >= chars.len() {
                        return Err(ArrivalError::type_error(
                            "format directive after ~",
                            "end of string".to_owned(),
                            format!("format: dangling ~ at end of \"{fmt}\""),
                        ));
                    }
                    if let Some((consumed, width, decimals)) = parse_fixed_point_directive(&chars, i + 1) {
                        let val = next_arg("~f")?;
                        let num = as_number(ctx.arena, val, "format")?.to_inexact().value();
                        let mut rendered = match decimals {
                            Some(d) => format!("{num:.prec$}", prec = d.min(100)),
                            None => format!("{num}"),
                        };
                        if let Some(w) = width
                            && rendered.len() < w
                        {
                            let pad = w - rendered.len();
                            rendered = format!("{}{rendered}", " ".repeat(pad));
                        }
                        out.push_str(&rendered);
                        i += 1 + consumed;
                        continue;
                    }

                    let d = chars[i + 1];
                    i += 2;
                    match d {
                        'a' | 'A' => {
                            let val = next_arg("~a")?;
                            out.push_str(&format_datum_display(ctx.arena, val));
                        }
                        's' | 'S' => {
                            let val = next_arg("~s")?;
                            out.push_str(&format_datum_write(ctx.arena, val));
                        }
                        'd' | 'D' => {
                            let val = next_arg("~d")?;
                            let n = as_number(ctx.arena, val, "format")?;
                            out.push_str(&n.to_string());
                        }
                        '%' => out.push('\n'),
                        '~' => out.push('~'),
                        other => {
                            return Err(ArrivalError::type_error(
                                "~a, ~s, ~d, ~f, ~%, or ~~",
                                format!("~{other}"),
                                format!("format: unknown directive ~{other} in \"{fmt}\""),
                            ));
                        }
                    }
                }

                if arg_idx < fmt_args.len() {
                    return Err(ArrivalError::type_error(
                        format!("{arg_idx} argument(s)"),
                        format!("{} argument(s)", fmt_args.len()),
                        format!("format: too many arguments for \"{fmt}\""),
                    ));
                }

                let res = ctx.arena.alloc_string(out);
                Ok(NativeOutcome::Value(ctx.merge_prov(prov_inputs, res)))
            }),
        )
        .build()
}

/// `scheme/srfi-95` — SRFI-95 sorting (`sort`).
pub fn srfi_95_capability(deps: Vec<CapabilityNode>) -> RustCapability {
    RustCapability::define("scheme/srfi-95")
        .deps(deps)
        .prelude(SRFI_95_PRELUDE)
        .build()
}

/// `scheme/srfi-151` — SRFI-151 bitwise operations (doored to match TS one-number representation).
pub fn srfi_151_capability() -> RustCapability {
    const BITWISE_DOOR: &str = "doored under the one-number representation (safe-integer exacts, no bigints): JS bitwise operators truncate to 32 bits — silent corruption above 2^31; here lieth the dragons. See env/srfi/srfi-151.ts and env/r7rs/numeric.ts";

    let mut b = RustCapability::define("scheme/srfi-151");
    for name in [
        "bitwise-and",
        "bitwise-ior",
        "bitwise-xor",
        "bitwise-not",
        "arithmetic-shift",
        "bit-count",
    ] {
        b = b.door(
            name,
            DoorMeta {
                category: DoorCategory::NotImplemented,
                reason: BITWISE_DOOR.to_string(),
                owner: Some("scheme/srfi-151".to_string()),
                needs_config: None,
            },
        );
    }
    b.build()
}

fn tagged_match(arena: &arrival_core::ValueArena, val: ValueId, tag: &str, arity: usize) -> bool {
    let (items, tail) = arena.split_list(val);
    if !matches!(arena.slot(tail).payload, ValuePayload::Nil) || items.len() != arity {
        return false;
    }
    arena
        .as_symbol(items[0])
        .is_some_and(|s| arena.symbol_name(s) == tag)
}

/// `scheme/srfi-189` — SRFI-189 Maybe & Either tagged-list values.
pub fn srfi_189_capability(deps: Vec<CapabilityNode>) -> RustCapability {
    let mut b = RustCapability::define("scheme/srfi-189").deps(deps);

    b = b.native_pure(
        "just",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let tag = ctx.arena.alloc_symbol("just");
            let res = ctx.arena.alloc_list(&[tag, args[0]]);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );
    b = b.native_pure(
        "nothing",
        0,
        Some(0),
        Arc::new(|ctx, _| {
            let tag = ctx.arena.alloc_symbol("nothing");
            Ok(NativeOutcome::Value(ctx.arena.alloc_list(&[tag])))
        }),
    );
    b = b.native_pure(
        "left",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let tag = ctx.arena.alloc_symbol("left");
            let res = ctx.arena.alloc_list(&[tag, args[0]]);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );
    b = b.native_pure(
        "right",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let tag = ctx.arena.alloc_symbol("right");
            let res = ctx.arena.alloc_list(&[tag, args[0]]);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "just?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = tagged_match(ctx.arena, args[0], "just", 2);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "nothing?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = tagged_match(ctx.arena, args[0], "nothing", 1);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "maybe?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = tagged_match(ctx.arena, args[0], "just", 2)
                || tagged_match(ctx.arena, args[0], "nothing", 1);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "left?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = tagged_match(ctx.arena, args[0], "left", 2);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "right?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = tagged_match(ctx.arena, args[0], "right", 2);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );
    b = b.native_pure(
        "either?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = tagged_match(ctx.arena, args[0], "left", 2)
                || tagged_match(ctx.arena, args[0], "right", 2);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    b = b.prelude(SRFI_189_PRELUDE);
    b.build()
}

/// `scheme/srfi-235` — SRFI-235 combinators (`constantly`, `complement`, `compose`,
/// `flip`, `identity`, `always`, `never`, `curry`).
pub fn srfi_235_capability(deps: Vec<CapabilityNode>) -> RustCapability {
    let mut b = RustCapability::define("scheme/srfi-235").deps(deps);

    b = b.native_pure(
        "always",
        0,
        None,
        Arc::new(|ctx, args| {
            Ok(NativeOutcome::Value(
                ctx.merge_prov(args, ctx.arena.bool_val(true)),
            ))
        }),
    );
    b = b.native_pure(
        "never",
        0,
        None,
        Arc::new(|ctx, args| {
            Ok(NativeOutcome::Value(
                ctx.merge_prov(args, ctx.arena.bool_val(false)),
            ))
        }),
    );
    b = b.native_pure(
        "procedure-min-arity",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let min = match ctx.arena.slot(args[0]).payload {
                ValuePayload::Lambda(_) => {
                    let lam = ctx.arena.as_lambda(args[0]).ok_or_else(|| {
                        ArrivalError::type_error("lambda", "corrupt", "procedure-min-arity")
                    })?;
                    i64::try_from(lam.params.len()).unwrap_or(0)
                }
                ValuePayload::NativeProc(_) => {
                    let np = ctx.arena.as_native_proc(args[0]).ok_or_else(|| {
                        ArrivalError::type_error("native-proc", "corrupt", "procedure-min-arity")
                    })?;
                    i64::from(np.min_arity)
                }
                ValuePayload::Keyword(_) => 1,
                ValuePayload::HostProc(_) => 0,
                other => {
                    return Err(ArrivalError::type_error(
                        "procedure",
                        other.kind().as_str(),
                        "procedure-min-arity: expected procedure",
                    ));
                }
            };
            let res = ctx.alloc_exact_i64(min)?;
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.prelude(SRFI_235_PRELUDE);
    b.build()
}
