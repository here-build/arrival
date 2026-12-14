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
import { ArrivalError, GuardEscapeSignal, isUncatchable, R7RSError, rawRaisedValues } from "../../errors.js";
import type { CallCtx } from "../../run/CallCtx.js";
import { applyCallback, type ACallable } from "../../values/primitives/ACallable.js";
import { AString } from "../../values/primitives/AString.js";
import { ASymbol } from "../../values/primitives/ASymbol.js";
import { theVoid } from "../../values/primitives/AVoid.js";
import type { SchemeValue } from "../../values/types.js";
import { to_array } from "../pack-helpers.js";

interface GuardHandlerEntry {
  readonly kind: "guard";
  readonly testProc: ACallable;
  readonly token: symbol;
  readonly missSentinel: ASymbol;
  readonly ctx: CallCtx;
}

type HandlerEntry = { readonly kind: "proc"; readonly fn: ACallable } | GuardHandlerEntry;

// Records which guard entries already evaluated their clauses against a given thrown object
// (via dispatchException falling through or throwing from testProc), without mutating shared
// outer HandlerEntry objects across concurrent fibers.
const guardTestedThrows = new WeakMap<GuardHandlerEntry, WeakSet<object>>();

function markGuardTested(entries: readonly GuardHandlerEntry[], err: unknown): void {
  if (typeof err !== "object" || err === null) return;
  for (const g of entries) {
    let set = guardTestedThrows.get(g);
    if (set === undefined) {
      set = new WeakSet();
      guardTestedThrows.set(g, set);
    }
    set.add(err);
  }
}

function wasGuardTested(entry: GuardHandlerEntry, err: unknown): boolean {
  const set = guardTestedThrows.get(entry);
  if (set === undefined || typeof err !== "object" || err === null) return false;
  if (set.has(err)) return true;
  if (err instanceof ArrivalError) {
    if (err.cause !== undefined && set.has(err.cause)) return true;
    const raw = rawRaisedValues.get(err);
    if (typeof raw === "object" && raw !== null && set.has(raw)) return true;
  }
  return false;
}

function toSchemeErrorValue(error: unknown): SchemeValue {
  if (error instanceof ArrivalError) {
    const raw = rawRaisedValues.get(error);
    if (raw !== undefined) return raw;
  }
  const base = error instanceof ArrivalError && error.cause instanceof Error ? error.cause : error;
  const r7rs = base instanceof R7RSError ? base : new R7RSError(base instanceof Error ? base.message : String(base));
  const errObj = r7rs as { stack?: unknown; cause?: unknown; fileName?: unknown };
  delete errObj.stack;
  delete errObj.cause;
  delete errObj.fileName;
  return r7rs;
}

async function dispatchException(
  obj: SchemeValue,
  continuable: boolean,
  ctx: CallCtx,
  testedGuards: readonly GuardHandlerEntry[] = [],
): Promise<SchemeValue> {
  const stack = (ctx.exceptionHandlers as readonly HandlerEntry[] | undefined) ?? [];
  if (stack.length === 0) {
    markGuardTested(testedGuards, obj);
    throw obj;
  }
  const top = stack[stack.length - 1]!;
  const rest = stack.slice(0, -1);
  const restCtx: CallCtx = { ...ctx, exceptionHandlers: rest };

  if (top.kind === "guard") {
    // R7RS §4.2.7: evaluate guard clauses under the guard's enclosing handler stack.
    const nextTested = [...testedGuards, top];
    let outcome: SchemeValue;
    try {
      outcome = await applyCallback(top.testProc, [obj, top.missSentinel], {
        ...top.ctx,
        exceptionHandlers: rest,
      });
    } catch (clauseError) {
      markGuardTested(nextTested, clauseError);
      throw clauseError;
    }
    if (outcome !== top.missSentinel) {
      throw new GuardEscapeSignal(top.token, outcome);
    }
    // All clauses returned #f without an else — forward in the original dynamic
    // extent and continuability to outer handlers.
    return await dispatchException(obj, continuable, restCtx, nextTested);
  }

  if (continuable) {
    try {
      return await applyCallback(top.fn, [obj], restCtx);
    } catch (handlerError) {
      markGuardTested(testedGuards, handlerError);
      throw handlerError;
    }
  }

  try {
    await applyCallback(top.fn, [obj], restCtx);
  } catch (handlerError) {
    markGuardTested(testedGuards, handlerError);
    throw handlerError;
  }
  // Handler returned for a non-continuable exception → secondary raise with `rest` active (R7RS §6.11).
  const secondary = new R7RSError("exception handler returned for non-continuable exception");
  return dispatchException(secondary, false, restCtx, testedGuards);
}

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
      function (message, ...irritants) {
        const msg = message instanceof AString ? message.valueOf() : String(message);
        return new R7RSError(msg, ...irritants);
      },
    ),

    "%invoke-noncontinuable":
      symbol.native`%invoke-noncontinuable: invoke the current exception handler non-continuably (machinery)`(
        { input: [z.union([z.schemeValue, z.error])], output: [], effectful: false },
        async function (obj) {
          await dispatchException(obj, false, this);
          return theVoid;
        },
      ),

    "%invoke-continuable":
      symbol.native`%invoke-continuable: invoke the current exception handler continuably and return its result (machinery)`(
        {
          input: [z.union([z.schemeValue, z.error])],
          output: [z.pipe(z.union([z.schemeValue, z.error]))],
          effectful: false,
        },
        async function (obj) {
          return dispatchException(obj, true, this);
        },
      ),

    "%with-handler":
      symbol.native`%with-handler: run thunk with handler pushed onto the exception-handler stack (machinery)`(
        {
          input: [z.lambda({}), z.lambda({})],
          output: [z.pipe(z.union([z.schemeValue, z.error]))],
          effectful: false,
        },
        async function (handler, thunk) {
          const prev = (this.exceptionHandlers as readonly HandlerEntry[] | undefined) ?? [];
          const nextCtx: CallCtx = { ...this, exceptionHandlers: [...prev, { kind: "proc", fn: handler }] };
          return await applyCallback(thunk, [], nextCtx);
        },
      ),

    "%guard-eval":
      symbol.native`%guard-eval: run body thunk under a guard handler that preserves raise-continuable on clause miss (machinery)`(
        {
          input: [z.lambda({}), z.lambda({})],
          output: [z.pipe(z.union([z.schemeValue, z.error]))],
          effectful: false,
        },
        async function (thunk, testProc) {
          const prev = (this.exceptionHandlers as readonly HandlerEntry[] | undefined) ?? [];
          const entry: GuardHandlerEntry = {
            kind: "guard",
            testProc,
            token: Symbol("guard"),
            missSentinel: new ASymbol(Symbol("guard-miss")),
            ctx: this,
          };
          const nextCtx: CallCtx = { ...this, exceptionHandlers: [...prev, entry] };
          try {
            return await applyCallback(thunk, [], nextCtx);
          } catch (error) {
            if (error instanceof GuardEscapeSignal && error.token === entry.token) {
              return error.value;
            }
            if (error instanceof GuardEscapeSignal || wasGuardTested(entry, error)) {
              throw error;
            }
            if (error instanceof Error && isUncatchable(error, this.runCtx.bound.signal)) {
              throw error;
            }
            // Direct host/native JS throw from body (never went through raise): run clauses once under `prev` (`this`).
            const schemeErr = toSchemeErrorValue(error);
            const outcome = await applyCallback(testProc, [schemeErr, entry.missSentinel], this);
            if (outcome !== entry.missSentinel) {
              return outcome;
            }
            throw error;
          }
        },
      ),

    "%error-object-from-irritants":
      symbol.native`%error-object-from-irritants: build an R7RS error object from a message and a scheme list of irritants (machinery)`(
        { input: [z.string, z.schemeValue], output: [z.pipe(z.error)], effectful: false },
        function (message, irritantsList) {
          const msg = message instanceof AString ? message.valueOf() : String(message);
          const irritants = to_array("error")(irritantsList);
          return new R7RSError(msg, ...irritants);
        },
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
