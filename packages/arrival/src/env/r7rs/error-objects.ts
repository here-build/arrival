/**
 * `scheme/exceptions` — the R7RS §6.11 ERROR-OBJECT PREDICATES as a native pack.
 *
 * What §6.11 splits into, and why across two packs:
 *   - THIS pack: the pure predicates over already-thrown values —
 *     `error-object?` / `error-object-message` / `error-object-irritants` /
 *     `read-error?` / `file-error?`. Plain natives over the `errors.ts` classes;
 *     no evaluator machinery, no prelude.
 *   - `scheme/r7rs/exceptions` (./exceptions.ts): the exception FORMS
 *     (raise/raise-continuable/with-exception-handler/error/guard) and their
 *     machinery (%raise/%current-handlers/…) — those need the scheme-layer
 *     prelude, so they ride the scheme pack phase, not this one.
 */

import { EnvCapability } from "../../common/capability.js";
import { rustStdlibImpl } from "../pack-helpers.js";

/** DELIBERATELY dumb roster: one literal `symbol.native` declaration per verb, no
 *  filter/Set indirection — this object IS the complete roster, read top-to-bottom.
 *  Every input is representation-blind (`z.schemeValue`); the boolean/string returns
 *  get the concrete codec so the contract documents them honestly. */
export default EnvCapability.define("scheme/exceptions", {
  symbols: (symbol, z) => ({
    "error-object?": symbol.native`error-object?: #t iff obj is an R7RS error object`(
      { input: [z.schemeValue], output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("error-object?"),
    ),
    "error-object-message": symbol.native`error-object-message: the error object's message string`(
      { input: [z.schemeValue], output: [z.pipe(z.string)], effectful: false },
      rustStdlibImpl("error-object-message"),
    ),
    "error-object-irritants": symbol.native`error-object-irritants: the error object's irritants as a list`(
      { input: [z.schemeValue], output: [z.pipe(z.schemeValue)], effectful: false },
      rustStdlibImpl("error-object-irritants"),
    ),
    "read-error?": symbol.native`read-error?: #t iff obj is a read error`(
      { input: [z.schemeValue], output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("read-error?"),
    ),
    "file-error?": symbol.native`file-error?: #t iff obj is a file error`(
      { input: [z.schemeValue], output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("file-error?"),
    ),
  }),
});
