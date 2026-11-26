// ─────────────────────────────────────────────────────────────────────────────
// SRFI-128 comparators — comparator objects + the relational ops over them.
//
// Scheme semantics:
//   (make-comparator type-test equality ordering [hash])  → a comparator object
//     (the 4th `hash` arg is accepted for source-compat but IGNORED — arrival has
//      no value-hash, so comparator-hashable? is always #f)
//   (make-default-comparator)                             → a total-order comparator
//   default-comparator                                    → comparator value (also loose-callable () -> comparator)
//   (comparator? x)                                       → #t iff x is a comparator
//   (comparator-ordered? c)                               → #t iff ordering predicate is not #f
//   (comparator-type-test-predicate c) / -equality- / -ordering-  → extract a pred
//   (comparator-test-type c obj) / (comparator-check-type c obj)  → run type test
//   (comparator-hashable? c)                              → always #f
//   (=? c a b …) / (<? c a b …) / (<=? …) / (>? …) / (>=? …)  → chain-relate via c
//
// Exposed to the inference env via SAFE_BUILTINS.
// ─────────────────────────────────────────────────────────────────────────────

// Construct a comparator. 4th `hash` arg accepted (ignored at runtime) → optional.
declare function make$dash$comparator(
  typeTest: (x: unknown) => boolean,
  equality: (a: unknown, b: unknown) => boolean,
  ordering: ((a: unknown, b: unknown) => boolean) | false,
  ...hash: [((x: unknown) => number)?]
): [
  "comparator",
  (x: unknown) => boolean,
  (a: unknown, b: unknown) => boolean,
  ((a: unknown, b: unknown) => boolean) | false,
];

declare function make$dash$default$dash$comparator(): [
  "comparator",
  (x: unknown) => boolean,
  (a: unknown, b: unknown) => boolean,
  (a: unknown, b: unknown) => boolean,
];

// SRFI-128 value binding, intersected with nullary loose-mode compatibility call.
declare const default$dash$comparator: [
  "comparator",
  (x: unknown) => boolean,
  (a: unknown, b: unknown) => boolean,
  (a: unknown, b: unknown) => boolean,
] &
  (() => [
    "comparator",
    (x: unknown) => boolean,
    (a: unknown, b: unknown) => boolean,
    (a: unknown, b: unknown) => boolean,
  ]);

// Tag & ordering predicates — comparator-ordered? checks comparator ordering slot.
declare function comparator$qmark$(x: unknown): boolean;
declare function comparator$dash$ordered$qmark$(
  c: [
    "comparator",
    (x: unknown) => boolean,
    (a: unknown, b: unknown) => boolean,
    ((a: unknown, b: unknown) => boolean) | false,
  ],
): boolean;

// Extractors — pull the bundled predicate back out of a comparator tuple.
declare function comparator$dash$type$dash$test$dash$predicate(
  c: [
    "comparator",
    (x: unknown) => boolean,
    (a: unknown, b: unknown) => boolean,
    ((a: unknown, b: unknown) => boolean) | false,
  ],
): (x: unknown) => boolean;
declare function comparator$dash$equality$dash$predicate(
  c: [
    "comparator",
    (x: unknown) => boolean,
    (a: unknown, b: unknown) => boolean,
    ((a: unknown, b: unknown) => boolean) | false,
  ],
): (a: unknown, b: unknown) => boolean;
declare function comparator$dash$ordering$dash$predicate(
  c: [
    "comparator",
    (x: unknown) => boolean,
    (a: unknown, b: unknown) => boolean,
    ((a: unknown, b: unknown) => boolean) | false,
  ],
): ((a: unknown, b: unknown) => boolean) | false;

declare function comparator$dash$test$dash$type(
  c: [
    "comparator",
    (x: unknown) => boolean,
    (a: unknown, b: unknown) => boolean,
    ((a: unknown, b: unknown) => boolean) | false,
  ],
  obj: unknown,
): boolean;
declare function comparator$dash$check$dash$type(
  c: [
    "comparator",
    (x: unknown) => boolean,
    (a: unknown, b: unknown) => boolean,
    ((a: unknown, b: unknown) => boolean) | false,
  ],
  obj: unknown,
): true;

// Always #f at runtime, but the signature is still a boolean-returning predicate.
declare function comparator$dash$hashable$qmark$(
  c: [
    "comparator",
    (x: unknown) => boolean,
    (a: unknown, b: unknown) => boolean,
    ((a: unknown, b: unknown) => boolean) | false,
  ],
): boolean;

// Relational chain ops — (cmp, a, b, …rest) → boolean. Comparator is the FIRST arg.
declare function $eq$$qmark$(
  c: [
    "comparator",
    (x: unknown) => boolean,
    (a: unknown, b: unknown) => boolean,
    ((a: unknown, b: unknown) => boolean) | false,
  ],
  a: unknown,
  b: unknown,
  ...rest: unknown[]
): boolean;
declare function $less$$qmark$(
  c: [
    "comparator",
    (x: unknown) => boolean,
    (a: unknown, b: unknown) => boolean,
    ((a: unknown, b: unknown) => boolean) | false,
  ],
  a: unknown,
  b: unknown,
  ...rest: unknown[]
): boolean;
declare function $less$$eq$$qmark$(
  c: [
    "comparator",
    (x: unknown) => boolean,
    (a: unknown, b: unknown) => boolean,
    ((a: unknown, b: unknown) => boolean) | false,
  ],
  a: unknown,
  b: unknown,
  ...rest: unknown[]
): boolean;
declare function $greater$$qmark$(
  c: [
    "comparator",
    (x: unknown) => boolean,
    (a: unknown, b: unknown) => boolean,
    ((a: unknown, b: unknown) => boolean) | false,
  ],
  a: unknown,
  b: unknown,
  ...rest: unknown[]
): boolean;
declare function $greater$$eq$$qmark$(
  c: [
    "comparator",
    (x: unknown) => boolean,
    (a: unknown, b: unknown) => boolean,
    ((a: unknown, b: unknown) => boolean) | false,
  ],
  a: unknown,
  b: unknown,
  ...rest: unknown[]
): boolean;
