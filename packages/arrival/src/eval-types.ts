/**
 * Leaf type definitions shared by `errors.ts`, `run/RunContext.ts`, `provenance/trace.ts`,
 * `eval/Macro.ts`, and public/host-internal barrels — keeps those modules free of any
 * compile-time edge to the retired TS evaluator or macro expander.
 */
import type { SourceLocation } from "./errors.js";
import type { AmbientValue } from "./env/AmbientRuntime.js";
import type { Invocation } from "./eval/dynamic-call-site.js";
import type { ParsedProgram } from "./eval/exec-phases.js";
import type { ClosureCallWindow } from "./eval/provenance-hooks.js";
import type { Resolver } from "./eval/Resolver.js";
import type { RunContext } from "./run/RunContext.js";
import type { ASymbol } from "./values/primitives/ASymbol.js";
import type { AListAlike, SchemeValue } from "./values/types.js";

export interface StackFrame {
  code: SchemeValue;
  env_name?: string;
  procedure?: string;
  location?: SourceLocation;
}

/**
 * Tap callback surface for tracing evaluation. Fires `enter` before evaluating
 * a parsed Pair (one carrying a __location__ marker), and `exit` when that
 * Pair's evaluation completes — sync or async, value or error.
 */
export interface EvalTap {
  /**
   * `tailPosition` is the evaluator's ground-truth: this Pair is in tail
   * position (R7RS §3.5). Read this flag — don't infer TCO from flattened
   * parent structure. Optional for taps that don't care.
   */
  enter(node: AListAlike, parent: Invocation | null, tailPosition?: boolean): Invocation;
  /**
   * Returning a value-shaped result substitutes the outgoing value. Provenance
   * is computed at exit time (depends on children's provenance +
   * symbolContributions, neither of which exists at enter). Without substitution
   * the evaluator continues with the un-stamped result and lineage breaks at
   * the next env binding. Tap-as-transformer lets a primitive-shaped binding
   * inherit its producer's provenance.
   */
  exit(
    invocation: Invocation,
    result: { value: SchemeValue } | { error: unknown },
  ): { value: SchemeValue } | { error: unknown } | void;
  /**
   * Fired when a SchemeSymbol is resolved, attributed to the currently-entered
   * Pair invocation (or null at top level). Symbol eval is the one path that
   * doesn't fire enter/exit — without this the resolved value never reaches the tap.
   */
  onSymbolResolved?(invocation: Invocation | null, symbol: ASymbol, value: SchemeValue): void;
}

/** Coordinates top-level single-assignment `define` visibility and shadow-splitting within one turn. */
export interface TurnDefineTracker {
  readonly defined: Set<string | symbol>;
  hasPriorForm: boolean;
  currentResolver: Resolver;
  didBind: boolean;
}

export interface EvalContext {
  resolver?: Resolver;
  tap?: EvalTap;
  nodeFilter?: (node: AListAlike) => boolean;
  currentInvocation?: Invocation;
  signal?: AbortSignal;
  tail?: boolean;
  runCtx: RunContext;
  closureCall?: ClosureCallWindow;
  macroDepth?: number;
  turnDefines?: TurnDefineTracker;
  allowRedefine?: boolean;
  exceptionHandlers?: readonly unknown[];
  formSiteId?: string;
  readonly branchSignal?: () => AbortSignal;
}

export interface ExpandedProgram extends ParsedProgram {
  readonly expanded: true;
  readonly hygieneBindings: ReadonlyMap<symbol, AmbientValue>;
}

export interface ExpandProgramOptions {
  readonly sitePrefix?: string;
}

/** Expand-time lexical variable metadata carried across macro expansion boundaries. */
export interface ExpandLexicalBinding {
  readonly name: string | symbol;
  readonly targetSym: ASymbol;
  readonly frameId: number;
  readonly isTopLevel: boolean;
}
