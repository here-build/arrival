// arrival's r7rs/exceptions pack — R7RS-small §6.11 exception handling:
// raise, raise-continuable, with-exception-handler, error, and the guard derived syntax.
//
// Opposite face of the purity doors (control for dynamics, type packs for mutators):
// those name omissions; this pack supplies the exception forms kept. Owns the
// handler-stack machinery (%with-handler / %invoke-* / %guard-eval / make-error-object);
// error-objects.ts is the R7RS predicate surface only. Sole definition site.
//
// HANDLER-STACK LAW: the dynamic exception-handler
// extent is a FIBER-LOCAL immutable array (`CallCtx.exceptionHandlers` /
// `EvalContext.exceptionHandlers`), synced across JS HOF boundaries via
// `enterCallSite` / `wrapLambdaArgs` — NEVER a mutable `WeakMap<RunContext, ...>` mutated
// across `await`. Concurrent `map` fibers on one `RunContext` never contaminate each other.
import { EnvCapability } from "../../common/capability.js";
import { rustStdlibImpl } from "../pack-helpers.js";

// raise/error carry arbitrary data (§6.11), including R7RSError. z.schemeValue is
// instanceof AValue — R7RSError is a raw host Error (z.error exists because it is
// not AValue), so schemeValue alone rejects condition objects. define contracts
// enforce at the call boundary: every raised/returned slot must admit R7RSError
// explicitly (guard / with-exception-handler round-trip error objects).
export default EnvCapability.define("scheme/r7rs/exceptions", {
  symbols: (symbol, z) => ({
    "make-error-object": symbol.native`make-error-object: build an R7RS error object from a message and irritants`(
      {
        input: [z.string],
        inputRest: z.schemeValue,
        output: [z.pipe(z.error)],
        effectful: false,
      },
      rustStdlibImpl("make-error-object"),
    ),

    "%invoke-noncontinuable":
      symbol.native`%invoke-noncontinuable: invoke the current exception handler non-continuably (machinery)`(
        { input: [z.union([z.schemeValue, z.error])], output: [], effectful: false },
        rustStdlibImpl("%invoke-noncontinuable"),
      ),

    "%invoke-continuable":
      symbol.native`%invoke-continuable: invoke the current exception handler continuably and return its result (machinery)`(
        {
          input: [z.union([z.schemeValue, z.error])],
          output: [z.pipe(z.union([z.schemeValue, z.error]))],
          effectful: false,
        },
        rustStdlibImpl("%invoke-continuable"),
      ),

    "%with-handler":
      symbol.native`%with-handler: run thunk with handler pushed onto the exception-handler stack (machinery)`(
        {
          input: [z.lambda({}), z.lambda({})],
          output: [z.pipe(z.union([z.schemeValue, z.error]))],
          effectful: false,
        },
        rustStdlibImpl("%with-handler"),
      ),

    "%guard-eval":
      symbol.native`%guard-eval: run body thunk under a guard handler that preserves raise-continuable on clause miss (machinery)`(
        {
          input: [z.lambda({}), z.lambda({})],
          output: [z.pipe(z.union([z.schemeValue, z.error]))],
          effectful: false,
        },
        rustStdlibImpl("%guard-eval"),
      ),

    "%error-object-from-irritants":
      symbol.native`%error-object-from-irritants: build an R7RS error object from a message and a scheme list of irritants (machinery)`(
        { input: [z.string, z.schemeValue], output: [z.pipe(z.error)], effectful: false },
        rustStdlibImpl("%error-object-from-irritants"),
      ),

    raise:
      symbol.define`raise: invoke the current exception handler with obj (R7RS §6.11) — pops the handler first so a raise inside it can't loop on the same entry`(
        { input: [z.union([z.schemeValue, z.error])], output: [], effectful: false },
        `(lambda (obj)
           (%invoke-noncontinuable obj))`,
      ),

    "raise-continuable":
      symbol.define`raise-continuable: like raise, but the handler's return value flows back to raise-continuable's own call site (R7RS §6.11)`(
        {
          input: [z.union([z.schemeValue, z.error])],
          output: [z.pipe(z.union([z.schemeValue, z.error]))],
          effectful: false,
        },
        `(lambda (obj)
           (%invoke-continuable obj))`,
      ),

    "with-exception-handler":
      symbol.define`with-exception-handler: install handler for the dynamic extent of thunk, removed on the way out (R7RS §6.11)`(
        {
          input: [z.lambda({}), z.lambda({})],
          output: [z.pipe(z.union([z.schemeValue, z.error]))],
          effectful: false,
        },
        `(lambda (handler thunk)
           (%with-handler handler thunk))`,
      ),

    error: symbol.define`error: raise a new error object built from message and irritants (R7RS §6.11)`(
      {
        input: [z.string],
        inputRest: z.union([z.schemeValue, z.error]),
        output: [],
        effectful: false,
      },
      `(lambda (message . irritants)
         (raise (%error-object-from-irritants message irritants)))`,
    ),

    guard:
      symbol.defineSyntax`guard: (guard (var clause…) body…) — evaluate body, dispatching a raised condition through clause with var bound to it (R7RS §6.11 derived syntax)`(
        // `var` is a FORMALS-position binder (bound across every clause), matching
        // `let-values`/`let*-values`'s own "binder" classification — NOT
        // "expression" (an expression-space walk would wrongly report `var`
        // unbound in every clause referencing it).
        `(lambda (clause-and-body . rest)
           (let* ((var (car clause-and-body))
                  (clauses (cdr clause-and-body))
                  (body rest))
             \`(%guard-eval
                (lambda () ,@body)
                (lambda (,var __guard_miss)
                  (cond
                    ,@clauses
                    (else __guard_miss))))))`,
        {
          macroAttribute: "binder",
          hygienic: ["%guard-eval", "lambda", "cond", "else", "__guard_miss"],
        },
      ),
  }),
});
