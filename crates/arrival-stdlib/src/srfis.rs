//! SRFI capability packs: SRFI-1, SRFI-2, SRFI-26, SRFI-28, SRFI-95, SRFI-151,
//! SRFI-189, and SRFI-235.

use crate::helpers::{
    alloc_list_with_spine_prov, alloc_number, as_exact_index, as_number,
    assert_allocatable, format_datum_display, format_datum_write, list_spine_prov,
    optional_slice_bounds, owned_door, require_char, require_string,
};
use arrival_core::{AExact, ArrivalError, SchemeNumber, ValueArena, ValueFlags, ValueId, ValuePayload};
use arrival_eval::{CapabilityNode, EvalContext, NativeOutcome, RustCapability, StampedValue};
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
    ((%srfi26-cut-build (slot ...) (arg ...) <...> more ...)
     (__srfi26-syntax-error$ "cut: <...> must be in the final slot"))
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
    ((cut expr1 expr ...)
     (%srfi26-cut-build () () expr1 expr ...))))

(define-syntax %srfi26-cute-build
  (syntax-rules (<> <...>)
    ((%srfi26-cute-build (slot ...) (arg ...))
     (lambda (slot ...) (arg ...)))
    ((%srfi26-cute-build (slot ...) (arg ...) <...>)
     (lambda (slot ... . %srfi26-rest) (apply arg ... %srfi26-rest)))
    ((%srfi26-cute-build (slot ...) (arg ...) <...> more ...)
     (__srfi26-syntax-error$ "cute: <...> must be in the final slot"))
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
    ((cute expr1 expr ...)
     (%srfi26-cute-build () () expr1 expr ...))))
"#;

const SRFI_1_PRELUDE: &str = r#"
(define (%srfi1-norm-seq x)
  (if (vector? x) (vector->list x) x))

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
         (let loop ((acc knil) (xs (%srfi1-norm-seq (car lists))))
           (if (null? xs)
               acc
               (loop (kons (car xs) acc) (cdr xs)))))
        (else
         (let loop ((acc knil) (ls (map %srfi1-norm-seq lists)))
           (if (%srfi1-any-null? ls)
               acc
               (loop (apply kons (append (%srfi1-cars ls) (list acc)))
                     (%srfi1-cdrs ls)))))))

(define (fold-right kons knil . lists)
  (cond ((null? lists) (error "fold-right: expected at least one list"))
        ((null? (cdr lists))
         (let rec ((xs (%srfi1-norm-seq (car lists))))
           (if (null? xs)
               knil
               (kons (car xs) (rec (cdr xs))))))
        (else
         (let rec ((ls (map %srfi1-norm-seq lists)))
           (if (%srfi1-any-null? ls)
               knil
               (apply kons (append (%srfi1-cars ls) (list (rec (%srfi1-cdrs ls))))))))))

(define (unfold arg1 arg2 . rest)
  (if (null? rest)
      ;; 2-arg Arrival/Clojure form: (unfold step seed) where step returns (val . next) or #f
      (let rec ((s arg2))
        (let ((res (arg1 s)))
          (if res
              (cons (car res) (rec (cdr res)))
              '())))
      ;; 4/5-arg SRFI-1 form: (unfold p f g seed [tail-gen])
      (let ((p arg1)
            (f arg2)
            (g (car rest))
            (seed (cadr rest))
            (tail-gen (if (null? (cddr rest)) (lambda (x) '()) (caddr rest))))
        (let rec ((s seed))
          (if (p s)
              (tail-gen s)
              (cons (f s) (rec (g s))))))))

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
         (let loop ((xs (%srfi1-norm-seq (car lists))) (acc '()))
           (if (null? xs)
               (reverse acc)
               (let ((v (f (car xs))))
                 (loop (cdr xs) (if v (cons v acc) acc))))))
        (else
         (let loop ((ls (map %srfi1-norm-seq lists)) (acc '()))
           (if (%srfi1-any-null? ls)
               (reverse acc)
               (let ((v (apply f (%srfi1-cars ls))))
                 (loop (%srfi1-cdrs ls) (if v (cons v acc) acc))))))))

(define (partition pred xs)
  (let loop ((rest (%srfi1-norm-seq xs)) (yes '()) (no '()))
    (if (null? rest)
        (list (reverse yes) (reverse no))
        (let ((h (car rest)))
          (if (pred h)
              (loop (cdr rest) (cons h yes) no)
              (loop (cdr rest) yes (cons h no)))))))

(define (remove pred xs)
  (let loop ((rest (%srfi1-norm-seq xs)) (acc '()))
    (if (null? rest)
        (reverse acc)
        (let ((h (car rest)))
          (loop (cdr rest) (if (pred h) acc (cons h acc)))))))

(define (find pred xs)
  (let loop ((rest (%srfi1-norm-seq xs)))
    (cond ((null? rest) #f)
          ((pred (car rest)) (car rest))
          (else (loop (cdr rest))))))

(define (find-tail pred xs)
  (let loop ((rest (%srfi1-norm-seq xs)))
    (cond ((null? rest) #f)
          ((pred (car rest)) rest)
          (else (loop (cdr rest))))))

(define (%srfi1-to-list seq op)
  (cond ((list? seq) seq)
        ((pair? seq) seq)
        ((vector? seq) (vector->list seq))
        (else (error (string-append op ": value does not support " op) seq))))

(define (take-while pred xs)
  (cond ((vector? xs)
         (list->vector (take-while pred (vector->list xs))))
        ((or (null? xs) (pair? xs))
         (let loop ((rest xs) (acc '()))
           (if (and (pair? rest) (pred (car rest)))
               (loop (cdr rest) (cons (car rest) acc))
               (reverse acc))))
        (else (error "take-while: value does not support take-while" xs))))

(define (drop-while pred xs)
  (cond ((vector? xs)
         (list->vector (drop-while pred (vector->list xs))))
        ((or (null? xs) (pair? xs))
         (let loop ((rest xs))
           (if (and (pair? rest) (pred (car rest)))
               (loop (cdr rest))
               rest)))
        (else (error "drop-while: value does not support drop-while" xs))))

(define (span pred xs)
  (let loop ((rest xs) (acc '()))
    (if (and (pair? rest) (pred (car rest)))
        (loop (cdr rest) (cons (car rest) acc))
        (list (reverse acc) rest))))

(define (break pred xs)
  (span (lambda (x) (not (pred x))) xs))

(define (reduce f ridentity xs)
  (let ((init-items (cond ((null? xs) '())
                          ((pair? xs) xs)
                          ((vector? xs) (vector->list xs))
                          (else #f))))
    (if (not init-items)
        (fold f ridentity xs)
        (let loop ((items init-items) (acc ridentity))
          (if (null? items)
              acc
              (loop (cdr items) (f (car items) acc)))))))

(define (reduce-right f ridentity xs)
  (if (null? xs)
      ridentity
      (let rec ((rest xs))
        (if (null? (cdr rest))
            (car rest)
            (f (car rest) (rec (cdr rest)))))))

(define (concatenate lists)
  (apply append lists))

(define (list-tabulate n init-proc)
  (let loop ((i (- n 1)) (acc '()))
    (if (< i 0)
        acc
        (loop (- i 1) (cons (init-proc i) acc)))))

(define (delete x xs . maybe-eq)
  (let ((eq-fn (if (null? maybe-eq) equal? (car maybe-eq))))
    (remove (lambda (e) (eq-fn x e)) xs)))

(define (append-reverse rev-head tail)
  (let loop ((xs rev-head) (acc tail))
    (if (null? xs)
        acc
        (loop (cdr xs) (cons (car xs) acc)))))

(define (length+ xs)
  (cond ((null? xs) 0)
        ((pair? xs)
         (let loop ((slow xs) (fast xs) (n 0) (step #f))
           (cond ((not (pair? slow)) n)
                 ((and step (eq? slow fast)) #f)
                 (else
                  (let ((next-slow (cdr slow))
                        (next-fast (if (and (pair? fast) (pair? (cdr fast)))
                                       (cddr fast)
                                       'not-a-pair)))
                    (if (and (pair? next-fast) (eq? next-slow next-fast))
                        #f
                        (loop next-slow next-fast (+ n 1) #t)))))))
        (else (error "length+: expected list or pair" xs))))

(define (first? xs)
  (cond ((pair? xs) (car xs))
        ((and (vector? xs) (> (vector-length xs) 0)) (vector-ref xs 0))
        (else #f)))

(define (first-or xs default)
  (cond ((pair? xs) (car xs))
        ((and (vector? xs) (> (vector-length xs) 0)) (vector-ref xs 0))
        (else default)))

(define (any pred . lists)
  (cond ((null? lists) #f)
        ((null? (cdr lists))
         (let loop ((xs (if (vector? (car lists)) (vector->list (car lists)) (car lists))))
           (if (null? xs)
               #f
               (let ((v (pred (car xs))))
                 (if v v (loop (cdr xs)))))))
        (else
         (let ((norm (map (lambda (c) (if (vector? c) (vector->list c) c)) lists)))
           (let loop ((ls norm))
             (if (%srfi1-any-null? ls)
                 #f
                 (let ((v (apply pred (%srfi1-cars ls))))
                   (if v v (loop (%srfi1-cdrs ls))))))))))

(define (every pred . lists)
  (cond ((null? lists) #t)
        ((null? (cdr lists))
         (let loop ((xs (if (vector? (car lists)) (vector->list (car lists)) (car lists))) (last-val #t))
           (if (null? xs)
               last-val
               (let ((v (pred (car xs))))
                 (if v (loop (cdr xs) v) #f)))))
        (else
         (let ((norm (map (lambda (c) (if (vector? c) (vector->list c) c)) lists)))
           (let loop ((ls norm) (last-val #t))
             (if (%srfi1-any-null? ls)
                 last-val
                 (let ((v (apply pred (%srfi1-cars ls))))
                   (if v (loop (%srfi1-cdrs ls) v) #f))))))))

(define (some pred . lists)
  (if (apply any (cons pred lists)) #t #f))

(define any? some)

(define (every? pred . lists)
  (if (apply every (cons pred lists)) #t #f))

(define (%srfi1-contains-earlier? eq-fn x xs)
  (let loop ((rest xs))
    (cond ((null? rest) #f)
          ((eq-fn (car rest) x) #t)
          (else (loop (cdr rest))))))

(define (delete-duplicates xs . maybe-eq)
  (let ((items (cond ((vector? xs) (vector->list xs))
                     ((or (null? xs) (pair? xs)) xs)
                     (else (error "delete-duplicates: expected list or vector" xs))))
        (eq-fn (if (null? maybe-eq) equal? (car maybe-eq))))
    (let loop ((rest items) (seen '()))
      (if (null? rest)
          (reverse seen)
          (let ((h (car rest)))
            (if (%srfi1-contains-earlier? eq-fn h seen)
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
         (let loop ((xs (if (vector? (car lists)) (vector->list (car lists)) (car lists))) (n 0))
           (if (null? xs)
               n
               (loop (cdr xs) (if (pred (car xs)) (+ n 1) n)))))
        (else
         (let ((norm (map (lambda (c) (if (vector? c) (vector->list c) c)) lists)))
           (let loop ((ls norm) (n 0))
             (if (%srfi1-any-null? ls)
                 n
                 (loop (%srfi1-cdrs ls) (if (apply pred (%srfi1-cars ls)) (+ n 1) n))))))))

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
  (cond ((null? a) (not (null? b)))
        ((null? b) #f)
        ((and (number? a) (number? b)) (< a b))
        ((and (string? a) (string? b)) (string<? a b))
        ((and (char? a) (char? b)) (char<? a b))
        ((and (symbol? a) (symbol? b)) (string<? (symbol->string a) (symbol->string b)))
        (else (error "sort: default comparator supports numbers, strings, chars, symbols, and nil"))))

(define (%srfi95-rev-append rev-head tail)
  (let loop ((xs rev-head) (acc tail))
    (if (null? xs)
        acc
        (loop (cdr xs) (cons (car xs) acc)))))

(define (%srfi95-merge left right less? key-fn)
  (let loop ((a left) (b right) (acc '()))
    (cond ((null? a) (%srfi95-rev-append acc b))
          ((null? b) (%srfi95-rev-append acc a))
          ((%srfi95-record-verdict (less? (key-fn (car b)) (key-fn (car a))))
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
    (%srfi95-flush-schedule
     seq
     (if (vector? seq)
         (list->vector (%srfi95-mergesort (vector->list seq) less? key-fn))
         (%srfi95-mergesort seq less? key-fn)))))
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
  (if (not (procedure? fn))
      (error "complement: expected procedure" fn)
      (lambda args (not (apply fn args)))))

(define (flip fn)
  (lambda (a b . rest) (apply fn b a rest)))

(define (curry fn . args)
  (if (not (procedure? fn))
      (error "curry: expected procedure" fn)
      (if (>= (length args) (procedure-min-arity fn))
          (apply fn args)
          (lambda more (apply curry fn (append args more))))))
"#;

const SRFI_13_PRELUDE: &str = r#"
(define (%srfi13-pred op crit)
  (cond ((char? crit) (lambda (c) (char=? c crit)))
        ((procedure? crit) crit)
        (else (error (string-append op ": criterion must be a char or procedure") crit))))

(define (string-index s crit)
  (let ((pred (%srfi13-pred "string-index" crit))
        (chars (string->list s)))
    (let loop ((cs chars) (i 0))
      (cond ((null? cs) #f)
            ((pred (car cs)) i)
            (else (loop (cdr cs) (+ i 1)))))))

(define (string-count s crit)
  (let ((pred (%srfi13-pred "string-count" crit))
        (chars (string->list s)))
    (let loop ((cs chars) (n 0))
      (if (null? cs)
          n
          (loop (cdr cs) (if (pred (car cs)) (+ n 1) n))))))

(define (string-trim s . maybe-crit)
  (let ((pred (if (null? maybe-crit)
                  char-whitespace?
                  (%srfi13-pred "string-trim" (car maybe-crit)))))
    (let loop ((cs (string->list s)))
      (if (and (pair? cs) (pred (car cs)))
          (loop (cdr cs))
          (list->string cs)))))

(define string-trim-left string-trim)

(define (string-trim-right s . maybe-crit)
  (let ((pred (if (null? maybe-crit)
                  char-whitespace?
                  (%srfi13-pred "string-trim-right" (car maybe-crit)))))
    (let loop ((cs (reverse (string->list s))))
      (if (and (pair? cs) (pred (car cs)))
          (loop (cdr cs))
          (list->string (reverse cs))))))

(define (string-trim-both s . maybe-crit)
  (let ((pred (if (null? maybe-crit)
                  char-whitespace?
                  (%srfi13-pred "string-trim-both" (car maybe-crit)))))
    (string-trim-right (string-trim s pred) pred)))

(define (string-tokenize s . maybe-crit)
  (let ((pred (if (null? maybe-crit)
                  (lambda (c) (not (char-whitespace? c)))
                  (%srfi13-pred "string-tokenize" (car maybe-crit)))))
    (let loop ((cs (string->list s)) (cur '()) (tokens '()))
      (cond ((null? cs)
             (reverse (if (null? cur)
                          tokens
                          (cons (list->string (reverse cur)) tokens))))
            ((pred (car cs))
             (loop (cdr cs) (cons (car cs) cur) tokens))
            (else
             (loop (cdr cs)
                   '()
                   (if (null? cur)
                       tokens
                       (cons (list->string (reverse cur)) tokens))))))))
"#;

const SRFI_43_PRELUDE: &str = r#"
(define (vector-fold kons knil vec)
  (if (not (vector? vec))
      (error "vector-fold: expected vector" vec)
      (let ((len (vector-length vec)))
        (let loop ((i 0) (acc knil))
          (if (= i len)
              acc
              (loop (+ i 1) (kons acc (vector-ref vec i))))))))

(define (vector-fold-right kons knil vec)
  (if (not (vector? vec))
      (error "vector-fold-right: expected vector" vec)
      (let loop ((i (- (vector-length vec) 1)) (acc knil))
        (if (< i 0)
            acc
            (loop (- i 1) (kons acc (vector-ref vec i)))))))

(define (vector-count pred vec)
  (if (not (procedure? pred))
      (error "vector-count: expected procedure" pred)
      (let ((len (vector-length vec)))
        (let loop ((i 0) (n 0))
          (if (= i len)
              n
              (loop (+ i 1) (if (pred (vector-ref vec i)) (+ n 1) n)))))))

(define (vector-index pred vec)
  (let ((len (vector-length vec)))
    (let loop ((i 0))
      (cond ((= i len) #f)
            ((pred (vector-ref vec i)) i)
            (else (loop (+ i 1)))))))

(define (vector-empty? vec)
  (= (vector-length vec) 0))

(define (vector-any pred vec)
  (let ((len (vector-length vec)))
    (let loop ((i 0))
      (if (= i len)
          #f
          (let ((v (pred (vector-ref vec i))))
            (if v v (loop (+ i 1))))))))

(define (vector-every pred vec)
  (let ((len (vector-length vec)))
    (let loop ((i 0) (last #t))
      (if (= i len)
          last
          (let ((v (pred (vector-ref vec i))))
            (if v (loop (+ i 1) v) #f))))))

(define (vector-binary-search vec value cmp)
  (if (not (procedure? cmp))
      (error "vector-binary-search: expected comparator procedure" cmp)
      (let loop ((lo 0) (hi (- (vector-length vec) 1)))
        (if (> lo hi)
            #f
            (let* ((mid (quotient (+ lo hi) 2))
                   (diff (cmp (vector-ref vec mid) value)))
              (cond ((= diff 0) mid)
                    ((< diff 0) (loop (+ mid 1) hi))
                    (else (loop lo (- mid 1)))))))))
"#;

const SRFI_128_PRELUDE: &str = r#"
(define (make-comparator type-test equality ordering . hash)
  (cond ((not (procedure? type-test))
         (error "make-comparator: type-test must be a procedure" type-test))
        ((not (procedure? equality))
         (error "make-comparator: equality must be a procedure" equality))
        ((and ordering (not (procedure? ordering)))
         (error "make-comparator: ordering must be a procedure or #f" ordering))
        (else (list 'comparator type-test equality ordering))))

(define (comparator? x)
  (and (pair? x)
       (eq? (car x) 'comparator)
       (pair? (cdr x))
       (procedure? (cadr x))
       (pair? (cddr x))
       (procedure? (caddr x))
       (pair? (cdddr x))
       (or (not (cadddr x)) (procedure? (cadddr x)))
       (null? (cddddr x))))

(define (%require-comparator op c)
  (if (comparator? c)
      c
      (error (string-append op ": expected comparator") c)))

(define (comparator-ordered? c)
  (if (cadddr (%require-comparator "comparator-ordered?" c)) #t #f))

(define (comparator-type-test-predicate c)
  (cadr (%require-comparator "comparator-type-test-predicate" c)))

(define (comparator-equality-predicate c)
  (caddr (%require-comparator "comparator-equality-predicate" c)))

(define (comparator-ordering-predicate c)
  (cadddr (%require-comparator "comparator-ordering-predicate" c)))

(define (comparator-test-type c obj)
  (if ((comparator-type-test-predicate c) obj) #t #f))

(define (comparator-check-type c obj)
  (if ((comparator-type-test-predicate c) obj)
      #t
      (error "comparator-check-type: object failed comparator type test" obj)))

(define (comparator-hashable? c)
  (%require-comparator "comparator-hashable?" c)
  #f)

(define (%srfi128-require-ordering c)
  (let ((lt (comparator-ordering-predicate c)))
    (if lt lt (error "comparator has no ordering predicate" c))))

(define (%srfi128-chain rel a b rest)
  (if (rel a b)
      (if (null? rest) #t (%srfi128-chain rel b (car rest) (cdr rest)))
      #f))

(define (=? c a b . rest)
  (%srfi128-chain (comparator-equality-predicate c) a b rest))

(define (<? c a b . rest)
  (%srfi128-chain (%srfi128-require-ordering c) a b rest))

(define (>? c a b . rest)
  (let ((lt (%srfi128-require-ordering c)))
    (%srfi128-chain (lambda (x y) (lt y x)) a b rest)))

(define (<=? c a b . rest)
  (let ((lt (%srfi128-require-ordering c))
        (eq (comparator-equality-predicate c)))
    (%srfi128-chain (lambda (x y) (or (lt x y) (eq x y))) a b rest)))

(define (>=? c a b . rest)
  (let ((lt (%srfi128-require-ordering c))
        (eq (comparator-equality-predicate c)))
    (%srfi128-chain (lambda (x y) (or (lt y x) (eq x y))) a b rest)))

(define (%srfi128-type-rank x)
  (cond ((boolean? x) 0)
        ((number? x) 1)
        ((char? x) 2)
        ((string? x) 3)
        ((symbol? x) 4)
        ((null? x) 5)
        ((pair? x) 6)
        ((vector? x) 7)
        (else 8)))

(define (%srfi128-default-equal a b)
  (cond ((and (number? a) (number? b)) (= a b))
        ((and (pair? a) (pair? b))
         (and (%srfi128-default-equal (car a) (car b))
              (%srfi128-default-equal (cdr a) (cdr b))))
        ((and (vector? a) (vector? b))
         (let ((len (vector-length a)))
           (and (= len (vector-length b))
                (let loop ((i 0))
                  (or (= i len)
                      (and (%srfi128-default-equal (vector-ref a i) (vector-ref b i))
                           (loop (+ i 1))))))))
        (else (equal? a b))))

(define (%srfi128-default-less a b)
  (let ((ra (%srfi128-type-rank a))
        (rb (%srfi128-type-rank b)))
    (if (not (= ra rb))
        (< ra rb)
        (cond ((number? a) (< a b))
              ((char? a) (char<? a b))
              ((string? a) (string<? a b))
              ((symbol? a) (string<? (symbol->string a) (symbol->string b)))
              ((boolean? a) (and (not a) b))
              ((pair? a)
               (cond ((%srfi128-default-less (car a) (car b)) #t)
                     ((%srfi128-default-less (car b) (car a)) #f)
                     (else (%srfi128-default-less (cdr a) (cdr b)))))
              ((vector? a)
               (let ((la (vector-length a)) (lb (vector-length b)))
                 (if (not (= la lb))
                     (< la lb)
                     (let loop ((i 0))
                       (if (= i la)
                           #f
                           (let ((va (vector-ref a i)) (vb (vector-ref b i)))
                             (cond ((%srfi128-default-less va vb) #t)
                                   ((%srfi128-default-less vb va) #f)
                                   (else (loop (+ i 1))))))))))
              (else #f)))))

(define (make-default-comparator)
  (make-comparator (lambda (x) #t) %srfi128-default-equal %srfi128-default-less))

(define default-comparator
  (make-default-comparator))

(define %type-rank %srfi128-type-rank)
"#;

/// Static symbol names defined by SRFI preludes (for `base_roster_manifest()`).
pub(crate) const SRFI_PRELUDE_SYMBOLS: &[&str] = &[
    // SRFI-1
    "reduce",
    "fold",
    "fold-right",
    "unfold",
    "filter-map",
    "partition",
    "remove",
    "find",
    "find-tail",
    "take-while",
    "drop-while",
    "span",
    "break",
    "reduce-right",
    "concatenate",
    "list-tabulate",
    "delete",
    "append-reverse",
    "length+",
    "first?",
    "first-or",
    "any",
    "every",
    "some",
    "any?",
    "every?",
    "delete-duplicates",
    "append-map",
    "count",
    "list-index",
    // SRFI-13
    "string-index",
    "string-count",
    "string-trim",
    "string-trim-left",
    "string-trim-right",
    "string-trim-both",
    "string-tokenize",
    // SRFI-43
    "vector-fold",
    "vector-fold-right",
    "vector-count",
    "vector-index",
    "vector-empty?",
    "vector-any",
    "vector-every",
    "vector-binary-search",
    // SRFI-95
    "sort",
    // SRFI-128
    "%type-rank",
    "make-comparator",
    "comparator?",
    "comparator-ordered?",
    "comparator-type-test-predicate",
    "comparator-equality-predicate",
    "comparator-ordering-predicate",
    "comparator-test-type",
    "comparator-check-type",
    "comparator-hashable?",
    "=?",
    "<?",
    ">?",
    "<=?",
    ">=?",
    "make-default-comparator",
    "default-comparator",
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
    if let Some(elems) = ctx.arena.as_vector(args[0]) {
        if let Some(&elem) = elems.get(index) {
            return Ok(NativeOutcome::Value(ctx.merge_prov(&[args[0], elem], elem)));
        }
        return Err(ArrivalError::type_error(
            format!("vector of length > {index}"),
            elems.len().to_string(),
            format!("{name}: list too short"),
        ));
    }
    let mut cur = args[0];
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
    Ok(NativeOutcome::Value(ctx.merge_prov(&[args[0], car], car)))
}

/// `scheme/srfi-1` — SRFI-1 list library.
pub fn srfi_1_capability(deps: Vec<CapabilityNode>) -> RustCapability {
    let mut b = RustCapability::define("scheme/srfi-1").deps(deps);

    const PURITY: &str = "every value is frozen by design — linear-update / mutating list ops would falsify the provenance lineage the spine carries; use the pure twin (drop the !) or rebuild with cons / append / filter / reverse / …";
    const LSET: &str = "list-as-set algebra is outside the shipped SRFI-1 subset; compose member / delete / delete-duplicates / filter instead";
    const LSET_BANG: &str = "every value is frozen by design — linear-update / mutating list ops would falsify the provenance lineage the spine carries; use the pure twin (drop the !) or rebuild with cons / append / filter / reverse / …; pure lset* algebra is also outside the shipped subset";
    for (name, reason) in [
        // purity — linear-update / mutators
        ("take!", format!("take!: {PURITY}; use take")),
        ("drop-right!", format!("drop-right!: {PURITY}; use drop-right once live, or rebuild")),
        ("split-at!", format!("split-at!: {PURITY}; use pure split-at product once live, or (list (take xs n) (drop xs n))")),
        ("concatenate!", format!("concatenate!: {PURITY}; use concatenate")),
        ("reverse!", format!("reverse!: {PURITY}; use reverse")),
        ("append-reverse!", format!("append-reverse!: {PURITY}; use append-reverse")),
        ("append-map!", format!("append-map!: {PURITY}; use append-map")),
        ("map!", format!("map!: {PURITY}; use map")),
        ("filter!", format!("filter!: {PURITY}; use filter")),
        ("partition!", format!("partition!: {PURITY}; use partition → (list yes no)")),
        ("remove!", format!("remove!: {PURITY}; use remove")),
        ("take-while!", format!("take-while!: {PURITY}; use take-while")),
        ("span!", format!("span!: {PURITY}; use span")),
        ("break!", format!("break!: {PURITY}; use break")),
        ("delete!", format!("delete!: {PURITY}; use delete")),
        ("delete-duplicates!", format!("delete-duplicates!: {PURITY}; use delete-duplicates")),
        ("alist-delete!", format!("alist-delete!: {PURITY}; filter by key with remove / filter")),
        ("lset-union!", format!("lset-union!: {LSET_BANG}")),
        ("lset-intersection!", format!("lset-intersection!: {LSET_BANG}")),
        ("lset-difference!", format!("lset-difference!: {LSET_BANG}")),
        ("lset-xor!", format!("lset-xor!: {LSET_BANG}")),
        ("lset-diff+intersection!", format!("lset-diff+intersection!: {LSET_BANG}")),
        // not-in-subset — pure but unshipped (`fold` and `unzip2` remain live for stdlib_conformance.rs)
        ("xcons", "xcons: tiny HOF sugar (lambda (d a) (cons a d)) — write cons flipped or a lambda".to_string()),
        ("cons*", "cons*: rest-as-tail constructor not shipped; nest cons / list with last cdr".to_string()),
        ("circular-list", "circular-list: cycle construction is outside the immutable subset; circular *detection* is length+ → #f".to_string()),
        ("proper-list?", "proper-list?: not in shipped subset; use list? / pair-walk + null?".to_string()),
        ("circular-list?", "circular-list?: not shipped; length+ → #f is the cycle answer we expose".to_string()),
        ("dotted-list?", "dotted-list?: not shipped; dotted tails only where SRFI blesses (take/drop/length+)".to_string()),
        ("not-pair?", "not-pair?: sugar for (not (pair? x)) — write that or compose not + pair?".to_string()),
        ("null-list?", "null-list?: termination helper for proper/circular lists not shipped; use null? carefully".to_string()),
        ("list=", "list=: element-wise n-ary list equality with custom elt= not shipped; use equal? or a fold".to_string()),
        ("car+cdr", "car+cdr: multi-return deconstructor — multi-return is doored; use (list (car p) (cdr p))".to_string()),
        ("take-right", "take-right: pure but unshipped; rebuild with length + drop / reverse-take pattern".to_string()),
        ("drop-right", "drop-right: pure but unshipped; rebuild with length + take pattern".to_string()),
        ("split-at", "split-at: pure multi-product not shipped; use (list (take xs n) (drop xs n))".to_string()),
        ("unzip1", "unzip1: transpose inverse of zip not shipped; (map car lists) for the first column".to_string()),
        ("unzip3", "unzip3: n-way unzip multi-return not shipped; compose map over positions".to_string()),
        ("unzip4", "unzip4: n-way unzip multi-return not shipped; compose map over positions".to_string()),
        ("unzip5", "unzip5: n-way unzip multi-return not shipped; compose map over positions".to_string()),
        ("pair-fold", "pair-fold: fold over pairs (sublists) often paired with set-cdr!; not in agent grain".to_string()),
        ("pair-fold-right", "pair-fold-right: fold over pairs (sublists); not in agent grain — use fold-right on cars".to_string()),
        ("unfold-right", "unfold-right: iterative dual of SRFI unfold; not in grain (and our unfold is historical)".to_string()),
        ("map-in-order", "map-in-order: ordered map for effectful procs; pure map already walks L→R — use map".to_string()),
        ("pair-for-each", "pair-for-each: side-effect walk of pairs; use for-each on cars or recurse on cdr".to_string()),
        ("alist-cons", "alist-cons: trivial (cons (cons key val) alist) — write that".to_string()),
        ("alist-copy", "alist-copy: spine copy of alist pairs not shipped; map list-copy / pair rebuild".to_string()),
        ("alist-delete", "alist-delete: filter by key not shipped; use remove / filter with equal? on cars".to_string()),
        ("lset<=", format!("lset<=: {LSET}")),
        ("lset=", format!("lset=: {LSET}")),
        ("lset-adjoin", format!("lset-adjoin: {LSET}")),
        ("lset-union", format!("lset-union: {LSET}")),
        ("lset-intersection", format!("lset-intersection: {LSET}")),
        ("lset-difference", format!("lset-difference: {LSET}")),
        ("lset-xor", format!("lset-xor: {LSET}")),
        ("lset-diff+intersection", format!("lset-diff+intersection: {LSET}; multi-return product would be (list diff intersection) if ever shipped")),
    ] {
        b = b.door(name, owned_door("scheme/srfi-1", &reason));
    }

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
            check_take_drop_order(ctx.arena, "take", args[0], args[1])?;
            let n = as_exact_index(ctx.arena, args[1], "take")?;
            if let Some(elems) = ctx.arena.as_vector(args[0]) {
                let end = n.min(elems.len());
                let slice = elems[..end].to_vec();
                let res = ctx.arena.alloc_vector(&slice, ValueFlags::NONE);
                return Ok(NativeOutcome::Value(ctx.merge_prov(args, res)));
            }
            if !matches!(
                ctx.arena.slot(args[0]).payload,
                ValuePayload::Nil | ValuePayload::Pair { .. }
            ) {
                return Err(ArrivalError::type_error(
                    "list or vector",
                    ctx.arena.kind(args[0]).as_str(),
                    format!("take: value does not support take: {}", ctx.arena.kind(args[0]).as_str()),
                ));
            }
            let mut cur = args[0];
            let mut out = Vec::with_capacity(n.min(1024));
            for _ in 0..n {
                let Some((car, cdr)) = ctx.arena.as_pair(cur) else {
                    break;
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
            check_take_drop_order(ctx.arena, "drop", args[0], args[1])?;
            let n = as_exact_index(ctx.arena, args[1], "drop")?;
            if let Some(elems) = ctx.arena.as_vector(args[0]) {
                let start = n.min(elems.len());
                let slice = elems[start..].to_vec();
                let res = ctx.arena.alloc_vector(&slice, ValueFlags::NONE);
                return Ok(NativeOutcome::Value(ctx.merge_prov(args, res)));
            }
            if !matches!(
                ctx.arena.slot(args[0]).payload,
                ValuePayload::Nil | ValuePayload::Pair { .. }
            ) {
                return Err(ArrivalError::type_error(
                    "list or vector",
                    ctx.arena.kind(args[0]).as_str(),
                    format!("drop: value does not support drop: {}", ctx.arena.kind(args[0]).as_str()),
                ));
            }
            let mut cur = args[0];
            for _ in 0..n {
                let Some((_, cdr)) = ctx.arena.as_pair(cur) else {
                    break;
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
            let slot0 = ctx.arena.slot(args[0]);
            if matches!(slot0.payload, ValuePayload::Vector { .. })
                && (!ctx.strict || (slot0.flags & ValueFlags::BORROWED_JS_ARRAY) != 0)
            {
                if let Some(&val) = ctx.arena.as_vector(args[0]).and_then(|v| v.last()) {
                    return Ok(NativeOutcome::Value(ctx.merge_prov(&[args[0], val], val)));
                }
                return Err(ArrivalError::type_error(
                    "non-empty list",
                    "vector",
                    "last: expected non-empty list",
                ));
            }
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
        "last-pair",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let mut cur = args[0];
            let Some((_, mut cdr)) = ctx.arena.as_pair(cur) else {
                return Err(ArrivalError::type_error(
                    "non-empty list",
                    ctx.arena.kind(cur).as_str(),
                    "last-pair: expected non-empty list",
                ));
            };
            while let Some((_, next_cdr)) = ctx.arena.as_pair(cdr) {
                cur = cdr;
                cdr = next_cdr;
            }
            Ok(NativeOutcome::Value(ctx.merge_prov(&[args[0], cur], cur)))
        }),
    );

    b = b.native_pure(
        "iota",
        1,
        Some(3),
        Arc::new(|ctx, args| {
            let count = as_exact_index(ctx.arena, args[0], "iota")?;
            assert_allocatable(count, "iota")?;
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
            if count == 0 {
                let res = ctx.arena.nil();
                return Ok(NativeOutcome::Value(ctx.merge_prov(args, res)));
            }
            if let (SchemeNumber::Exact(s), SchemeNumber::Exact(st)) = (start, step)
                && s.is_integer()
                && st.is_integer()
                && let Ok(span) = i64::try_from(count - 1)
                && let Some(last) = st.num().checked_mul(span).and_then(|d| s.num().checked_add(d))
                && AExact::from_int(last).is_ok()
            {
                let mut list = ctx.arena.nil();
                let mut val = last;
                let step_i = st.num();
                for i in 0..count {
                    let elem = ctx.arena.alloc_exact(AExact::from_int(val)?);
                    list = ctx.arena.cons(elem, list);
                    if i + 1 < count {
                        val -= step_i;
                    }
                }
                return Ok(NativeOutcome::Value(ctx.merge_prov(args, list)));
            }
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
        0,
        None,
        Arc::new(|ctx, args| {
            if args.is_empty() {
                return Ok(NativeOutcome::Value(StampedValue::unstamped(
                    ctx.arena.nil(),
                )));
            }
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

/// `scheme/srfi-13` — SRFI-13 string library (immutable subset).
pub fn srfi_13_capability(deps: Vec<CapabilityNode>) -> RustCapability {
    let mut b = RustCapability::define("scheme/srfi-13").deps(deps);

    const PURITY: &str = "every value is frozen by design — mutating a string after construction would falsify the provenance lineage it carries; construct a new string instead";
    const SHARED: &str = "shared-text substrings are not part of this sandbox — strings are independent values; use string-copy / substring / string-append / string-concatenate pure twins";
    const START_END: &str = "optional start/end parse helpers are omitted — arrival's SRFI-13 ops take whole strings; slice first with substring / string-copy";
    const KMP: &str = "low-level KMP search machinery is not shipped; use string-contains / string-index";
    const CMP: &str = "SRFI-13 comparison names without ? are not bound — use R7RS string=? / string<? / string-ci=? family (scheme/strings + equality)";
    const SUBSET: &str = "not in the shipped SRFI-13 pure subset (no char-sets, no start/end, agent grain); compose from string->list / filter / list->string / substring / string-append or the live SRFI-13 verbs";
    // `string-replace` stays live for stdlib_conformance.rs.
    for (name, reason) in [
        // purity — SRFI-13-only mutators
        ("string-reverse!", format!("{PURITY}; use string-reverse")),
        ("string-titlecase!", format!("{PURITY}; use string-titlecase once live, or pure case maps")),
        ("string-upcase!", format!("{PURITY}; use string-upcase")),
        ("string-downcase!", format!("{PURITY}; use string-downcase")),
        ("string-map!", format!("{PURITY}; use string-map")),
        ("string-xcopy!", format!("{PURITY}; use xsubstring / substring + string-append")),
        // shared storage
        ("substring/shared", SHARED.to_string()),
        ("string-concatenate/shared", SHARED.to_string()),
        ("string-append/shared", SHARED.to_string()),
        ("string-concatenate-reverse/shared", SHARED.to_string()),
        // start/end parse internals
        ("string-parse-start+end", START_END.to_string()),
        ("string-parse-final-start+end", START_END.to_string()),
        ("let-string-start+end", START_END.to_string()),
        ("check-substring-spec", START_END.to_string()),
        ("substring-spec-ok?", START_END.to_string()),
        // KMP internals
        ("make-kmp-restart-vector", KMP.to_string()),
        ("kmp-step", KMP.to_string()),
        ("string-kmp-partial-search", KMP.to_string()),
        // SRFI comparison names
        ("string-compare", "multi-return / continuation-style compare is doored; use string=? / string<? / string-ci=?".to_string()),
        ("string-compare-ci", "multi-return / continuation-style ci-compare is doored; use string-ci=? / string-ci<?".to_string()),
        ("string<>", CMP.to_string()),
        ("string=", CMP.to_string()),
        ("string<", CMP.to_string()),
        ("string>", CMP.to_string()),
        ("string<=", CMP.to_string()),
        ("string>=", CMP.to_string()),
        ("string-ci<>", CMP.to_string()),
        ("string-ci=", CMP.to_string()),
        ("string-ci<", CMP.to_string()),
        ("string-ci>", CMP.to_string()),
        ("string-ci<=", CMP.to_string()),
        ("string-ci>=", CMP.to_string()),
        ("string-hash", "string hash keys not shipped; use an explicit key / dict path, not a hash of the text".to_string()),
        ("string-hash-ci", "string hash keys not shipped; use an explicit key / dict path".to_string()),
        // pure not-yet-in-subset
        ("string-every", SUBSET.to_string()),
        ("string-any", SUBSET.to_string()),
        ("string-tabulate", SUBSET.to_string()),
        ("reverse-list->string", format!("{SUBSET}; or (list->string (reverse chars))")),
        ("string-index-right", SUBSET.to_string()),
        ("string-skip", SUBSET.to_string()),
        ("string-skip-right", SUBSET.to_string()),
        ("string-contains-ci", format!("{SUBSET}; or lowercase both sides then string-contains")),
        ("string-prefix-length", SUBSET.to_string()),
        ("string-suffix-length", SUBSET.to_string()),
        ("string-prefix-length-ci", SUBSET.to_string()),
        ("string-suffix-length-ci", SUBSET.to_string()),
        ("string-prefix-ci?", format!("{SUBSET}; or string-prefix? after foldcase")),
        ("string-suffix-ci?", format!("{SUBSET}; or string-suffix? after foldcase")),
        ("string-titlecase", SUBSET.to_string()),
        ("string-concatenate", format!("{SUBSET}; or (apply string-append list-of-strings)")),
        ("string-concatenate-reverse", format!("{SUBSET}; or concatenate of reverse")),
        ("string-fold", SUBSET.to_string()),
        ("string-fold-right", SUBSET.to_string()),
        ("string-unfold", SUBSET.to_string()),
        ("string-unfold-right", SUBSET.to_string()),
        ("string-for-each-index", SUBSET.to_string()),
        ("xsubstring", SUBSET.to_string()),
        ("string-filter", "build compositionally: (list->string (filter pred (string->list s))) using filter (SRFI-1), string->list and list->string (R7RS)".to_string()),
        ("string-delete", "build compositionally: (list->string (remove pred (string->list s))) using remove (SRFI-1), string->list and list->string (R7RS)".to_string()),
    ] {
        b = b.door(name, owned_door("scheme/srfi-13", &format!("{name}: {reason}")));
    }

    b = b.native_pure(
        "string-contains?",
        2,
        Some(6),
        Arc::new(|ctx, args| {
            let haystack = require_string(ctx.arena, args[0], "string-contains?")?;
            let needle = require_string(ctx.arena, args[1], "string-contains?")?;
            let h_chars: Vec<char> = haystack.chars().collect();
            let n_chars: Vec<char> = needle.chars().collect();
            let (start1, end1) =
                optional_slice_bounds(ctx.arena, args, h_chars.len(), 2, "string-contains?")?;
            let (start2, end2) =
                optional_slice_bounds(ctx.arena, args, n_chars.len(), 4, "string-contains?")?;
            let h_slice = &h_chars[start1..end1];
            let n_slice = &n_chars[start2..end2];
            let found = if n_slice.is_empty() {
                true
            } else {
                h_slice.windows(n_slice.len()).any(|w| w == n_slice)
            };
            let res = ctx.arena.bool_val(found);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    b = b.native_pure(
        "string-null?",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let ok = require_string(ctx.arena, args[0], "string-null?")?.is_empty();
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    b = b.native_pure(
        "string-reverse",
        1,
        Some(1),
        Arc::new(|ctx, args| {
            let rev: String = require_string(ctx.arena, args[0], "string-reverse")?
                .chars()
                .rev()
                .collect();
            let res = ctx.arena.alloc_string(rev);
            Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
        }),
    );

    for (name, from_right, is_drop) in [
        ("string-take", false, false),
        ("string-drop", false, true),
        ("string-take-right", true, false),
        ("string-drop-right", true, true),
    ] {
        b = b.native_pure(
            name,
            2,
            Some(2),
            Arc::new(move |ctx, args| {
                let s = require_string(ctx.arena, args[0], name)?;
                let chars: Vec<char> = s.chars().collect();
                let n = as_exact_index(ctx.arena, args[1], name)?;
                if n > chars.len() {
                    return Err(ArrivalError::type_error(
                        format!("0 <= n <= {}", chars.len()),
                        n.to_string(),
                        format!("{name}: index {n} out of range for string of length {}", chars.len()),
                    ));
                }
                let slice: String = match (from_right, is_drop) {
                    (false, false) => chars[..n].iter().collect(),
                    (false, true) => chars[n..].iter().collect(),
                    (true, false) => chars[chars.len() - n..].iter().collect(),
                    (true, true) => chars[..chars.len() - n].iter().collect(),
                };
                let res = ctx.arena.alloc_string(slice);
                Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
            }),
        );
    }

    for (name, right) in [("string-pad", false), ("string-pad-right", true)] {
        b = b.native_pure(
            name,
            2,
            Some(3),
            Arc::new(move |ctx, args| {
                let s = require_string(ctx.arena, args[0], name)?;
                let len = as_exact_index(ctx.arena, args[1], name).map_err(|_| {
                    ArrivalError::type_error(
                        "non-negative integer",
                        ctx.arena.kind(args[1]).as_str(),
                        format!("{name}: length must be a non-negative integer"),
                    )
                })?;
                assert_allocatable(len, name)?;
                let fill = if args.len() == 3 {
                    require_char(ctx.arena, args[2], name)?
                } else {
                    ' '
                };
                let chars: Vec<char> = s.chars().collect();
                let out: String = if chars.len() == len {
                    s.to_owned()
                } else if chars.len() > len {
                    if right {
                        chars[..len].iter().collect()
                    } else {
                        chars[chars.len() - len..].iter().collect()
                    }
                } else {
                    let pad_len = len - chars.len();
                    let pad = std::iter::repeat_n(fill, pad_len);
                    if right {
                        chars.into_iter().chain(pad).collect()
                    } else {
                        pad.chain(chars).collect()
                    }
                };
                let res = ctx.arena.alloc_string(out);
                Ok(NativeOutcome::Value(ctx.merge_prov(args, res)))
            }),
        );
    }

    b = b.prelude(SRFI_13_PRELUDE);
    b.build()
}

/// `scheme/srfi-43` — SRFI-43 vector library (immutable subset).
pub fn srfi_43_capability(deps: Vec<CapabilityNode>) -> RustCapability {
    RustCapability::define("scheme/srfi-43")
        .deps(deps)
        .prelude(SRFI_43_PRELUDE)
        .build()
}

/// `scheme/srfi-128` — SRFI-128 comparators (no hash).
pub fn srfi_128_capability(deps: Vec<CapabilityNode>) -> RustCapability {
    RustCapability::define("scheme/srfi-128")
        .deps(deps)
        .prelude(SRFI_128_PRELUDE)
        .build()
}

/// `scheme/srfi-stubs` — teaching doors for unshipped SRFI families.
pub fn srfi_stubs_capability() -> RustCapability {
    const HASH_TABLE_REASON: &str = "is not available — hash tables are not implemented; dicts are native and immutable here: build with {:key value ...} or (dict :key value ...), read with (:key d) or (@ d :key), enumerate keys with (@keys d)";
    const RANDOM_REASON: &str = "is not available — randomness is ambient non-determinism with no construction-site lineage; pass any needed choice or seed in explicitly";
    const CHAR_SET_REASON: &str = "is not available — char-sets are not implemented; the string library here takes a char or a one-arg predicate instead, e.g. (string-index s char-numeric?)";
    const TIME_DATE_REASON: &str = "is not available — the date/time library is ambient and non-deterministic; pass timestamps in explicitly";
    const SET_REASON: &str = "is not available — sets are not implemented (SRFI-113); this sandbox has no set type, only lists and dicts; use (delete-duplicates xs) and (member x xs) for lists";
    const STRING_PORT_REASON: &str = "is not available — string ports are omitted from arrival by design (R7RS §6.13.2 / SRFI-6); operate on the string directly";

    let mut b = RustCapability::define("scheme/srfi-stubs");
    for (name, reason) in [
        ("make-hash-table", HASH_TABLE_REASON),
        ("hash-table?", HASH_TABLE_REASON),
        ("hash-table-ref", HASH_TABLE_REASON),
        ("hash-table-ref/default", HASH_TABLE_REASON),
        ("hash-table-set!", HASH_TABLE_REASON),
        ("hash-table-delete!", HASH_TABLE_REASON),
        ("hash-table-update!", HASH_TABLE_REASON),
        ("hash-table->alist", HASH_TABLE_REASON),
        ("alist->hash-table", HASH_TABLE_REASON),
        ("hash-table-keys", HASH_TABLE_REASON),
        ("hash-table-values", HASH_TABLE_REASON),
        ("hash-table-walk", HASH_TABLE_REASON),
        ("hash-table-fold", HASH_TABLE_REASON),
        ("hash-table-count", HASH_TABLE_REASON),
        ("hash-table-exists?", HASH_TABLE_REASON),
        ("hash-table-contains?", HASH_TABLE_REASON),
        ("random-integer", RANDOM_REASON),
        ("random-real", RANDOM_REASON),
        ("random-source-make-integers", RANDOM_REASON),
        ("char-set", CHAR_SET_REASON),
        ("char-set?", CHAR_SET_REASON),
        ("char-set-contains?", CHAR_SET_REASON),
        ("string->char-set", CHAR_SET_REASON),
        ("char-set:whitespace", CHAR_SET_REASON),
        ("char-set:alphabetic", CHAR_SET_REASON),
        ("char-set:numeric", CHAR_SET_REASON),
        ("current-date", TIME_DATE_REASON),
        ("current-time", TIME_DATE_REASON),
        ("date->string", TIME_DATE_REASON),
        ("string->date", TIME_DATE_REASON),
        ("time-utc->date", TIME_DATE_REASON),
        ("current-julian-day", TIME_DATE_REASON),
        ("list->set", SET_REASON),
        ("set-contains?", SET_REASON),
        ("call-with-input-string", STRING_PORT_REASON),
    ] {
        b = b.door(name, owned_door("scheme/srfi-stubs", &format!("{name}: {reason}")));
    }
    b.build()
}

/// Format a float with JS `Number.prototype.toFixed` semantics (half-away-from-zero).
fn format_fixed_half_up(num: f64, decimals: usize) -> String {
    let prec = decimals.min(100);
    if !num.is_finite() {
        return format!("{num}");
    }
    let scale = 10_f64.powi(prec as i32);
    let rounded = if scale.is_finite() {
        let v = num * scale;
        let r = if v >= 0.0 { (v + 0.5).floor() } else { (v - 0.5).ceil() };
        r / scale
    } else {
        num
    };
    let s = format!("{rounded:.prec$}");
    if s == "-0" { "0".to_owned() } else { s }
}

/// `scheme/srfi-28` — SRFI-28/48 basic string formatting (`format`).
pub fn srfi_28_capability() -> RustCapability {
    RustCapability::define("scheme/srfi-28")
        .native_pure(
            "format",
            0,
            None,
            Arc::new(|ctx, args| {
                if args.is_empty() {
                    return Err(ArrivalError::type_error(
                        "format string",
                        "missing",
                        "format: expected a format string",
                    ));
                }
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
                            "format is string-only (arrival has no IO surface): pass a format string or #f as destination",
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
                        if let Some(d) = decimals
                            && d > 100
                        {
                            return Err(ArrivalError::type_error(
                                "precision <= 100",
                                format!("{d}"),
                                format!("format: decimal precision {d} exceeds limit (100)"),
                            ));
                        }
                        if let Some(w) = width
                            && w > 10_000
                        {
                            return Err(ArrivalError::type_error(
                                "width <= 10000",
                                format!("{w}"),
                                format!("format: field width {w} exceeds limit (10000)"),
                            ));
                        }
                        let dir_text: String = std::iter::once('~')
                            .chain(chars[i + 1..i + 1 + consumed].iter().copied())
                            .collect();
                        let val = next_arg(&dir_text)?;
                        let num = as_number(ctx.arena, val, "format")
                            .map_err(|_| {
                                ArrivalError::type_error(
                                    "number",
                                    ctx.arena.kind(val).as_str(),
                                    format!("format: {dir_text} directive expects a number"),
                                )
                            })?
                            .to_inexact()
                            .value();
                        let mut rendered = match decimals {
                            Some(d) => format_fixed_half_up(num, d),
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
                            let n = as_number(ctx.arena, val, "format").map_err(|_| {
                                ArrivalError::type_error(
                                    "number",
                                    ctx.arena.kind(val).as_str(),
                                    "format: ~d directive expects a number",
                                )
                            })?;
                            out.push_str(&n.to_string());
                        }
                        '%' => out.push('\n'),
                        '~' => out.push('~'),
                        other => {
                            return Err(ArrivalError::type_error(
                                "~a, ~s, ~d, ~f (~F), ~%, or ~~",
                                format!("~{other}"),
                                format!(
                                    "format: unknown directive ~{other} in \"{fmt}\" (supported: ~a, ~s, ~d, ~F, ~%, ~~)"
                                ),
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
        .native_pure(
            "%srfi95-record-verdict",
            1,
            Some(1),
            Arc::new(|ctx, args| {
                if ctx.prov_armed || ctx.emit_meta {
                    let verdict = if ctx.is_truthy(args[0]) { -1 } else { 1 };
                    ctx.host_schedule.record_verdict(verdict);
                }
                Ok(NativeOutcome::Value(StampedValue::unstamped(args[0])))
            }),
        )
        .native_pure(
            "%srfi95-flush-schedule",
            1,
            Some(2),
            Arc::new(|ctx, args| {
                if ctx.prov_armed || ctx.emit_meta {
                    ctx.host_schedule.flush();
                }
                let (orig_seq, sorted_seq) = if args.len() == 2 {
                    (Some(args[0]), args[1])
                } else {
                    (None, args[0])
                };
                if !ctx.prov_armed {
                    return Ok(NativeOutcome::Value(StampedValue::unstamped(sorted_seq)));
                }
                let Some(orig) = orig_seq else {
                    return Ok(NativeOutcome::Value(StampedValue::unstamped(sorted_seq)));
                };
                // Decision D2: keep `lengthFact(xs)` on the spine and move comparator
                // provenance (`cmp_prov` accumulated during merge) onto the elements.
                let orig_length_prov = list_spine_prov(ctx.arena, orig);
                let cmp_prov = list_spine_prov(ctx.arena, sorted_seq);
                let rebuilt = if matches!(ctx.arena.slot(sorted_seq).payload, ValuePayload::Vector { .. }) {
                    let mut elems = ctx.arena.as_vector(sorted_seq).unwrap_or(&[]).to_vec();
                    if cmp_prov != arrival_core::EMPTY_PROVENANCE {
                        for e in &mut elems {
                            *e = ctx.arena.merge_provenance(*e, cmp_prov);
                        }
                    }
                    let v = ctx.arena.alloc_vector(&elems, ValueFlags::NONE);
                    if orig_length_prov != arrival_core::EMPTY_PROVENANCE {
                        ctx.arena.merge_provenance(v, orig_length_prov)
                    } else {
                        v
                    }
                } else {
                    let (mut elems, tail) = ctx.arena.split_list(sorted_seq);
                    if matches!(ctx.arena.slot(tail).payload, ValuePayload::Nil) {
                        if cmp_prov != arrival_core::EMPTY_PROVENANCE {
                            for e in &mut elems {
                                *e = ctx.arena.merge_provenance(*e, cmp_prov);
                            }
                        }
                        alloc_list_with_spine_prov(ctx.arena, &elems, orig_length_prov, true)
                    } else {
                        sorted_seq
                    }
                };
                Ok(NativeOutcome::Value(StampedValue::unstamped(rebuilt)))
            }),
        )
        .prelude(SRFI_95_PRELUDE)
        .build()
}

/// `scheme/srfi-151` — SRFI-151 bitwise operations (`bit-count` door; the core five live
/// in `scheme/numeric` and the five JS/sugar aliases live in `scheme/sugarcoat`).
pub fn srfi_151_capability() -> RustCapability {
    RustCapability::define("scheme/srfi-151")
        .door(
            "bit-count",
            owned_door(
                "scheme/srfi-151",
                "bit-count: doored under the one-number representation (safe-integer exacts, no bigints) — JS bitwise truncates to 32 bits, silent corruption above 2^31; here lieth the dragons",
            ),
        )
        .build()
}

fn tagged_match(arena: &arrival_core::ValueArena, val: ValueId, tag: &str, arity: usize) -> bool {
    let Some((head, rest)) = arena.as_pair(val) else {
        return false;
    };
    if !arena
        .as_symbol(head)
        .is_some_and(|s| arena.symbol_name(s) == tag)
    {
        return false;
    }
    let mut cur = rest;
    for _ in 1..arity {
        let Some((_, next)) = arena.as_pair(cur) else {
            return false;
        };
        cur = next;
    }
    matches!(arena.slot(cur).payload, ValuePayload::Nil)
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
            Ok(NativeOutcome::Value(StampedValue::unstamped(
                ctx.arena.alloc_list(&[tag]),
            )))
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

fn check_take_drop_order(
    arena: &ValueArena,
    op: &str,
    xs: ValueId,
    n: ValueId,
) -> Result<(), ArrivalError> {
    let xs_is_num = matches!(
        arena.slot(xs).payload,
        ValuePayload::Exact(_) | ValuePayload::Inexact(_)
    );
    let n_is_seq = matches!(
        arena.slot(n).payload,
        ValuePayload::Pair { .. } | ValuePayload::Nil | ValuePayload::Vector { .. }
    );
    if xs_is_num && n_is_seq {
        let count_str = arena.format_datum(xs);
        let code = if op == "take" {
            "E-TAKE-ARG-ORDER"
        } else {
            "E-DROP-ARG-ORDER"
        };
        return Err(ArrivalError::Door {
            door_code: code.to_string(),
            message: format!(
                "`{op}' expects the collection FIRST and count SECOND (SRFI-1 order, opposite of Clojure) — write ({op} xs {count_str}), not ({op} {count_str} xs)."
            ),
            span: None,
            hint: Some(format!("({op} xs {count_str})")),
        });
    }
    Ok(())
}
