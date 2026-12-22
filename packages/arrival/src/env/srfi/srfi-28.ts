// SRFI-28 — basic format strings (the string-destination subset). Scheme-bootstrap capability.
//
// SINGLE SOURCE: this module is the sole definition site. It is registered in
// `srfi/index.ts` (`allSrfi`) and reaches the base env via `base-packs.ts`.
//
// WHY: LLM agents in our sandboxed tool-calling REPL reach for `(format ...)` from
// training data (Common-Lisp / SRFI-28 idioms). Left unbound, a model that wants to
// build a message string crashes on `Unbound variable 'format'`. We complete the
// platform's grain by binding the PURE, string-returning subset honestly.
//
// SCOPE NARROWING (honest deltas from SRFI-28 / SRFI-48):
//   • SRFI-28 proper is `(format fmt-string arg ...)` → string. We bind exactly that.
//   • SRFI-48/CL put a DESTINATION first: `(format dest fmt-string arg ...)`. We admit
//     the `#f` destination ONLY — `(format #f "..." ...)` returns the same string. Any
//     OTHER destination (`#t` = current-output-port, or a port) is an IO effect, and
//     arrival ships no IO surface (see r7rs/host.ts) — it is a teaching door, not a
//     silent no-op.
//   • Directives: `~a` (display), `~s` (write), `~d` (decimal number), `~%` (newline),
//     `~~` (literal tilde), plus one bounded SRFI-48 subset — `~F` / `~w,dF` fixed-point
//     (optional width, optional `,decimals`; covers the CL-style `~,2f` models reach for
//     right after `~d`). SRFI-48's numeric-COLUMN directives (`~w` alone), `~r` (radix/
//     roman-numeral), and `~t`/`~_` whitespace directives are NOT bound — they are
//     presentation-layout, not value-rendering, and belong to a port-backed pretty-
//     printer we don't ship.
//   • Directive letters are case-insensitive (SRFI-48 admits `~A`/`~S`/`~D`/`~F`).
//
// PROVENANCE: `format` is a COLLAPSING op (it folds the fmt string + every arg into one
// fresh string), so — exactly like `string-append` / `string-join` — the result is
// `taintString(text, collapseProvenance(fmt, ...args))`, the DEEP union of every input's
// lineage (an arg may be a nested structure). See provenance-collapse.ts and the
// string-append comment in r7rs/strings.ts.
//
// RENDERING: values render through the printer's sole renderer `printValue` (display-
// style — strings bare), so `~a` reuses it directly. `~s` (write-style) is `~a` PLUS a
// re-readable double-quoted, backslash-escaped form for a top-level string (the one place
// the arrival printer, being display-only, differs from R7RS `write`). Non-string args
// render identically under `~a` and `~s`.

import { EnvCapability } from "../../common/capability.js";
import { rustStdlibImpl } from "../pack-helpers.js";

export default EnvCapability.define("scheme/srfi-28", {
  symbols: (symbol, z) => ({
    format:
      symbol.native`format: fills a format string using ~ directives and returns the resulting string (SRFI-28/48); supports (format fmt arg ...) and (format #f fmt ...)`(
        // Contract: a FIXED head + an `inputRest` variadic tail (the rosetta idiom —
        // `_bake.ts`'s `normalizeInputVector`/`DecodedArgsWithRest`; same shape
        // family as `r7rs/strings.ts`'s `string-append`). The head's honest type is
        // `string | boolean` — SRFI-28 proper's fmt-string arg UNIONED with the
        // SRFI-48/CL `#f`-destination sentinel: a plain `z.string` would be a LIE
        // (`(format #f ...)` legitimately hands a boolean here), and this file has
        // no `as unknown`/`as any` license to paper over that. `#t` (or any other
        // boolean/non-string value that isn't the `#f` sentinel) is still a runtime
        // teaching door below (DEST_REASON) — z.union can't express "boolean, but
        // only false", and `symbol.native` never runtime-validates its contract
        // anyway (`_bake.ts`: "zod for TYPES purely" — no z.decode fires here), so
        // the union costs nothing beyond the .d.ts/static-arity precision it buys:
        // it statically pins format at ≥1 argument. `inputRest` is `z.schemeValue` — the
        // representation-BLIND scheme-value identity — since a directive-fill arg
        // can be ANY scheme value (rendered via `displayOf`/`writeOf`).
        {
          input: [z.union([z.string, z.boolean])],
          inputRest: z.schemeValue,
          output: [z.pipe(z.string)],
          effectful: false,
        },
        rustStdlibImpl("format"),
      ),
  }),
});
