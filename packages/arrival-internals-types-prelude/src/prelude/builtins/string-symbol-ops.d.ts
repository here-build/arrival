// ─────────────────────────────────────────────────────────────────────────────
// symbol↔string + string-indexing family:
//   `symbol->string`, `string->symbol`, `string-ref`, `substring`, `join`.
//
// Scheme semantics (R7RS + arrival extensions):
//   (symbol->string sym)        → the symbol's name as a string
//   (string->symbol s)          → the interned symbol named s
//   (string-ref s i)            → the character at index i (a 1-char string;
//                                  nil when out of range)
//   (substring s start [end])   → the substring [start, end) of s
//   (join sep list)             → the list's string elements joined by sep
//
// `string-ref` returns `string | null`: scheme yields `nil` on an out-of-range index,
// so the absence must be accounted for downstream.
// ─────────────────────────────────────────────────────────────────────────────

declare function symbol$dash$$greater$string(sym: unknown): string;
declare function string$dash$$greater$symbol(s: string): unknown;
declare function string$dash$ref(s: string, i: number): string | null;
declare function substring(s: string, start: number, end?: number): string;
declare function join(separator: string, list: List<unknown>): string;
