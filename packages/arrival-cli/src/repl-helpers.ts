/**
 * Pure REPL ergonomics helpers:
 * - Call-site parser (`callContextAtCursor`) over the real Arrival lexer.
 * - Typed parameter signatures (`ParamSpec`) + inline empty-argument type placeholders.
 * - Type-driven Tab completion (prefix + kebab-acronym + expected-type ranking).
 * - Persistent line history (`~/.arrival_history`, overridable via `ARRIVAL_HISTORY_FILE`).
 * - Inspection formatters for `,env`, `,caps`, and `,prov`.
 */
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { deepProvenance, toJS, type EnvCapability, type SchemeValue, type SessionScope } from "@here.build/arrival";
import { lexScheme, TokenKind } from "@here.build/arrival-syntax";

export type CompletionKind = "cmd" | "form" | "fn" | "def" | "cap";

export type ValueTypeTag =
  | "fn"
  | "list"
  | "vec"
  | "coll"
  | "dict"
  | "str"
  | "num"
  | "int"
  | "bool"
  | "key"
  | "any"
  | "expr";

export interface ParamSpec {
  readonly name: string;
  readonly type: ValueTypeTag;
  readonly optional?: boolean;
  readonly rest?: boolean;
}

export interface CompletionItem {
  readonly name: string;
  readonly kind: CompletionKind;
  readonly detail: string;
  readonly params?: readonly ParamSpec[];
  readonly returnType?: ValueTypeTag;
}

const p = (name: string, type: ValueTypeTag, extra: { optional?: boolean; rest?: boolean } = {}): ParamSpec => ({
  name,
  type,
  ...extra,
});

export const REPL_COMMAND_ITEMS: readonly CompletionItem[] = [
  { name: ",lens", kind: "cmd", detail: "flip sugarcoat ↔ canonical scheme" },
  { name: ",copy", kind: "cmd", detail: "copy last result (OSC 52)" },
  { name: ",env", kind: "cmd", detail: "list session define bindings" },
  { name: ",caps", kind: "cmd", detail: "list armed capabilities" },
  { name: ",prov", kind: "cmd", detail: "inspect provenance of last result" },
  { name: ",clear", kind: "cmd", detail: "clear screen and scrollback" },
  { name: ",reset", kind: "cmd", detail: "start a fresh lexical scope" },
  { name: ",help", kind: "cmd", detail: "show keybindings and commands" },
];

export const REPL_COMMANDS = REPL_COMMAND_ITEMS.map((c) => c.name);

const CORE_COMPLETION_ITEMS: readonly CompletionItem[] = [
  // Special forms & macros
  { name: "define", kind: "form", detail: "(define name expr)", params: [p("name", "expr"), p("val", "expr")] },
  { name: "lambda", kind: "form", detail: "(lambda (args...) body...)", params: [p("params", "list"), p("body", "expr", { rest: true })], returnType: "fn" },
  { name: "let", kind: "form", detail: "(let ((k v)...) body...)", params: [p("bindings", "list"), p("body", "expr", { rest: true })] },
  { name: "let*", kind: "form", detail: "(let* ((k v)...) body...)", params: [p("bindings", "list"), p("body", "expr", { rest: true })] },
  { name: "letrec", kind: "form", detail: "(letrec ((k v)...) body...)", params: [p("bindings", "list"), p("body", "expr", { rest: true })] },
  { name: "if", kind: "form", detail: "(if test then [else])", params: [p("test", "bool"), p("then", "expr"), p("else", "expr", { optional: true })] },
  { name: "cond", kind: "form", detail: "(cond (test expr)... (else expr))", params: [p("clause", "list", { rest: true })] },
  { name: "case", kind: "form", detail: "(case key ((datum...) expr)...)", params: [p("key", "any"), p("clause", "list", { rest: true })] },
  { name: "when", kind: "form", detail: "(when test body...)", params: [p("test", "bool"), p("body", "expr", { rest: true })] },
  { name: "unless", kind: "form", detail: "(unless test body...)", params: [p("test", "bool"), p("body", "expr", { rest: true })] },
  { name: "begin", kind: "form", detail: "(begin expr...)", params: [p("expr", "expr", { rest: true })] },
  { name: "and", kind: "form", detail: "(and expr...)", params: [p("expr", "bool", { rest: true })], returnType: "bool" },
  { name: "or", kind: "form", detail: "(or expr...)", params: [p("expr", "bool", { rest: true })], returnType: "bool" },
  { name: "quote", kind: "form", detail: "(quote datum)", params: [p("datum", "any")] },
  { name: "quasiquote", kind: "form", detail: "(quasiquote template)", params: [p("template", "any")] },
  { name: "try", kind: "form", detail: "(try body (catch e handler))", params: [p("body", "expr"), p("catch", "list")] },
  { name: "guard", kind: "form", detail: "(guard (var clause...) body...)", params: [p("spec", "list"), p("body", "expr", { rest: true })] },
  { name: "require", kind: "form", detail: "(require \"path.scm\")", params: [p("path", "str")] },
  { name: "->", kind: "form", detail: "(-> x form...)", params: [p("x", "any"), p("form", "expr", { rest: true })] },
  { name: "->>", kind: "form", detail: "(->> x form...)", params: [p("x", "any"), p("form", "expr", { rest: true })] },
  // Higher-order & collections
  { name: "map", kind: "fn", detail: "(map fn list)", params: [p("fn", "fn"), p("list", "list")], returnType: "list" },
  { name: "filter", kind: "fn", detail: "(filter pred list)", params: [p("pred", "fn"), p("list", "list")], returnType: "list" },
  { name: "fold", kind: "fn", detail: "(fold fn init list)", params: [p("fn", "fn"), p("init", "any"), p("list", "list")], returnType: "any" },
  { name: "for-each", kind: "fn", detail: "(for-each fn list)", params: [p("fn", "fn"), p("list", "list")] },
  { name: "apply", kind: "fn", detail: "(apply fn arg... list)", params: [p("fn", "fn"), p("args", "list", { rest: true })], returnType: "any" },
  { name: "list", kind: "fn", detail: "(list item...)", params: [p("item", "any", { rest: true })], returnType: "list" },
  { name: "cons", kind: "fn", detail: "(cons car cdr)", params: [p("car", "any"), p("cdr", "any")], returnType: "list" },
  { name: "car", kind: "fn", detail: "(car pair)", params: [p("pair", "list")], returnType: "any" },
  { name: "cdr", kind: "fn", detail: "(cdr pair)", params: [p("pair", "list")], returnType: "any" },
  { name: "append", kind: "fn", detail: "(append list...)", params: [p("list", "list", { rest: true })], returnType: "list" },
  { name: "length", kind: "fn", detail: "(length list)", params: [p("list", "list")], returnType: "int" },
  { name: "reverse", kind: "fn", detail: "(reverse list)", params: [p("list", "list")], returnType: "list" },
  { name: "take", kind: "fn", detail: "(take coll n)", params: [p("coll", "coll"), p("n", "int")], returnType: "list" },
  { name: "drop", kind: "fn", detail: "(drop coll n)", params: [p("coll", "coll"), p("n", "int")], returnType: "list" },
  { name: "zip", kind: "fn", detail: "(zip list...)", params: [p("list", "list", { rest: true })], returnType: "list" },
  // Dicts & data combinators
  { name: "dict", kind: "fn", detail: "(dict k v ...)", params: [p("k", "key"), p("v", "any", { rest: true })], returnType: "dict" },
  { name: "keys", kind: "fn", detail: "(keys dict)", params: [p("dict", "dict")], returnType: "list" },
  { name: "vals", kind: "fn", detail: "(vals dict)", params: [p("dict", "dict")], returnType: "list" },
  { name: "get", kind: "fn", detail: "(get dict key [default])", params: [p("dict", "dict"), p("key", "key"), p("default", "any", { optional: true })], returnType: "any" },
  { name: "get-in", kind: "fn", detail: "(get-in dict path [default])", params: [p("dict", "dict"), p("path", "coll"), p("default", "any", { optional: true })], returnType: "any" },
  { name: "assoc", kind: "fn", detail: "(assoc dict k v ...)", params: [p("dict", "dict"), p("k", "key"), p("v", "any", { rest: true })], returnType: "dict" },
  { name: "assoc-in", kind: "fn", detail: "(assoc-in dict path v)", params: [p("dict", "dict"), p("path", "coll"), p("v", "any")], returnType: "dict" },
  { name: "dissoc", kind: "fn", detail: "(dissoc dict k ...)", params: [p("dict", "dict"), p("k", "key", { rest: true })], returnType: "dict" },
  { name: "merge", kind: "fn", detail: "(merge dict...)", params: [p("dict", "dict", { rest: true })], returnType: "dict" },
  { name: "deep-merge", kind: "fn", detail: "(deep-merge dict...)", params: [p("dict", "dict", { rest: true })], returnType: "dict" },
  { name: "join-by", kind: "fn", detail: "(join-by base extra key)", params: [p("base", "coll"), p("extra", "coll"), p("key", "key")], returnType: "coll" },
  { name: "vector-chunk", kind: "fn", detail: "(vector-chunk coll size)", params: [p("coll", "coll"), p("size", "int")], returnType: "vec" },
  { name: "vector-map", kind: "fn", detail: "(vector-map fn vec)", params: [p("fn", "fn"), p("vec", "vec")], returnType: "vec" },
  { name: "vector-length", kind: "fn", detail: "(vector-length vec)", params: [p("vec", "vec")], returnType: "int" },
  { name: "vector->list", kind: "fn", detail: "(vector->list vec)", params: [p("vec", "vec")], returnType: "list" },
  { name: "list->vector", kind: "fn", detail: "(list->vector list)", params: [p("list", "list")], returnType: "vec" },
  // Strings & predicates
  { name: "string-append", kind: "fn", detail: "(string-append str...)", params: [p("str", "str", { rest: true })], returnType: "str" },
  { name: "string-length", kind: "fn", detail: "(string-length str)", params: [p("str", "str")], returnType: "int" },
  { name: "string-split", kind: "fn", detail: "(string-split str sep)", params: [p("str", "str"), p("sep", "str")], returnType: "list" },
  { name: "string-join", kind: "fn", detail: "(string-join list sep)", params: [p("list", "list"), p("sep", "str")], returnType: "str" },
  { name: "substring", kind: "fn", detail: "(substring str start [end])", params: [p("str", "str"), p("start", "int"), p("end", "int", { optional: true })], returnType: "str" },
  { name: "number->string", kind: "fn", detail: "(number->string n [radix])", params: [p("n", "num"), p("radix", "int", { optional: true })], returnType: "str" },
  { name: "string->number", kind: "fn", detail: "(string->number str [radix])", params: [p("str", "str"), p("radix", "int", { optional: true })], returnType: "num" },
  { name: "not", kind: "fn", detail: "(not x)", params: [p("x", "any")], returnType: "bool" },
  { name: "equal?", kind: "fn", detail: "(equal? a b)", params: [p("a", "any"), p("b", "any")], returnType: "bool" },
  { name: "null?", kind: "fn", detail: "(null? x)", params: [p("x", "any")], returnType: "bool" },
  { name: "pair?", kind: "fn", detail: "(pair? x)", params: [p("x", "any")], returnType: "bool" },
  { name: "dict?", kind: "fn", detail: "(dict? x)", params: [p("x", "any")], returnType: "bool" },
  { name: "string?", kind: "fn", detail: "(string? x)", params: [p("x", "any")], returnType: "bool" },
  { name: "number?", kind: "fn", detail: "(number? x)", params: [p("x", "any")], returnType: "bool" },
  { name: "vector?", kind: "fn", detail: "(vector? x)", params: [p("x", "any")], returnType: "bool" },
  { name: "procedure?", kind: "fn", detail: "(procedure? x)", params: [p("x", "any")], returnType: "bool" },
];

/** Infer a compact type tag from a runtime Scheme value or from a `(define ...)` expression. */
export function inferTypeFromSource(src: string): ValueTypeTag {
  const trimmed = src.trim();
  if (/^\(\s*(?:lambda|λ|case-lambda)\b/.test(trimmed)) return "fn";
  if (trimmed.startsWith("{") || /^\(\s*(?:dict|merge|deep-merge|assoc|assoc-in|dissoc)\b/.test(trimmed)) {
    return "dict";
  }
  if (trimmed.startsWith("[") || trimmed.startsWith("#(") || /^\(\s*(?:vector|list->vector|vector-)/.test(trimmed)) {
    return "vec";
  }
  if (trimmed.startsWith("'(") || /^\(\s*(?:list|cons|map|filter|append|reverse|keys|vals)\b/.test(trimmed)) {
    return "list";
  }
  if (trimmed.startsWith("\"") || /^\(\s*(?:string-|substring|number->string)\b/.test(trimmed)) return "str";
  if (trimmed === "#t" || trimmed === "#f" || trimmed === "#true" || trimmed === "#false") return "bool";
  if (/^[+-]?\d+$/.test(trimmed)) return "int";
  if (/^[+-]?\d+\.\d+$/.test(trimmed)) return "num";
  if (trimmed.startsWith(":")) return "key";
  return "any";
}

/** Infer a runtime type tag from a boxed `SchemeValue`. */
export function inferTypeFromValue(val: SchemeValue): ValueTypeTag {
  const js = toJS(val);
  if (typeof js === "function") return "fn";
  if (typeof js === "string") return "str";
  if (typeof js === "boolean") return "bool";
  if (typeof js === "number") return Number.isInteger(js) ? "int" : "num";
  if (Array.isArray(js)) return "vec";
  if (js !== null && typeof js === "object") return "dict";
  return "any";
}

/** Extract `(define name rhs)` / `(define (name ...) ...)` with inferred type tags. */
export function extractDefinedTypes(src: string): Array<{ readonly name: string; readonly type: ValueTypeTag }> {
  const out: Array<{ readonly name: string; readonly type: ValueTypeTag }> = [];
  const fnRe = /\(\s*define\s+\(\s*([^\s()[\]{}]+)/g;
  let m: RegExpExecArray | null;
  while ((m = fnRe.exec(src)) !== null) {
    if (m[1]) out.push({ name: m[1], type: "fn" });
  }
  const valRe = /\(\s*define\s+([^\s()[\]{}]+)\s+([\s\S]+?)\)\s*$/gm;
  while ((m = valRe.exec(src)) !== null) {
    if (m[1] && !out.some((d) => d.name === m![1])) {
      out.push({ name: m[1], type: inferTypeFromSource(m[2] ?? "") });
    }
  }
  return out;
}

/** Collect rich completion items from commands, core forms, capabilities, and session scope. */
export function collectCompletionItems(
  capabilities: readonly EnvCapability[],
  scope: SessionScope,
  userDefines: ReadonlyMap<string, ValueTypeTag>,
): CompletionItem[] {
  const byName = new Map<string, CompletionItem>();
  for (const item of REPL_COMMAND_ITEMS) byName.set(item.name, item);
  for (const item of CORE_COMPLETION_ITEMS) byName.set(item.name, item);

  for (const cap of capabilities) {
    const capAny = cap as unknown as {
      name?: string;
      symbolNames?: readonly string[] | (() => Iterable<string>);
      exports?: readonly string[] | (() => Iterable<string>);
    };
    const capLabel = capAny.name ?? "capability";
    const raw = capAny.symbolNames ?? capAny.exports;
    const syms = typeof raw === "function" ? raw.call(cap) : raw;
    if (syms != null && typeof (syms as Iterable<unknown>)[Symbol.iterator] === "function") {
      for (const sym of syms) {
        if (typeof sym === "string" && !byName.has(sym)) {
          byName.set(sym, { name: sym, kind: "cap", detail: capLabel, returnType: "any" });
        }
      }
    }
  }

  const scopeNames = new Map<string, ValueTypeTag>(userDefines);
  const scopeAny = scope as unknown as {
    bindings?: Map<string, unknown> | Record<string, unknown>;
    names?: () => Iterable<string>;
  };
  if (typeof scopeAny.names === "function") {
    for (const n of scopeAny.names()) {
      if (!scopeNames.has(n)) scopeNames.set(n, "any");
    }
  } else if (scopeAny.bindings instanceof Map) {
    for (const n of scopeAny.bindings.keys()) {
      if (!scopeNames.has(n)) scopeNames.set(n, "any");
    }
  }
  for (const [n, tag] of scopeNames) {
    byName.set(n, {
      name: n,
      kind: "def",
      detail: tag === "any" ? "session binding" : `${tag} (session)`,
      returnType: tag,
    });
  }

  return [...byName.values()].sort((a, b) => a.name.localeCompare(b.name));
}

export function collectCompletions(
  capabilities: readonly EnvCapability[],
  scope: SessionScope,
  userDefines: ReadonlyMap<string, ValueTypeTag>,
): string[] {
  return collectCompletionItems(capabilities, scope, userDefines).map((c) => c.name);
}

const DELIM_RE = /[\s()[\]{}"'`,;]/;

export interface PrefixSpan {
  readonly start: number;
  readonly end: number;
  readonly prefix: string;
}

/** Extract the identifier or `,command` prefix ending at `cursor`. */
export function tokenPrefixAtCursor(line: string, cursor: number): PrefixSpan {
  const trimmedStart = line.slice(0, cursor).trimStart();
  if (trimmedStart.startsWith(",") && !/\s/.test(trimmedStart)) {
    const start = cursor - trimmedStart.length;
    return { start, end: cursor, prefix: trimmedStart };
  }
  let start = cursor;
  while (start > 0 && !DELIM_RE.test(line[start - 1]!)) {
    start -= 1;
  }
  return { start, end: cursor, prefix: line.slice(start, cursor) };
}

/** Active call-site context at `cursor` (innermost unclosed `(`). */
export interface CallContext {
  readonly callee: string;
  /** 0-based index of the argument currently at `cursor` (0 = first argument after callee). */
  readonly argIndex: number;
  /** True when cursor sits at an empty argument slot (not mid-token). */
  readonly atEmptySlot: boolean;
}

const OPEN_KINDS = new Set<TokenKind>([
  TokenKind.LParen,
  TokenKind.LBracket,
  TokenKind.LBrace,
  TokenKind.VectorOpen,
  TokenKind.BytevectorOpen,
]);
const CLOSE_KINDS = new Set<TokenKind>([TokenKind.RParen, TokenKind.RBracket, TokenKind.RBrace]);
const TRIVIA_KINDS = new Set<TokenKind>([
  TokenKind.Whitespace,
  TokenKind.LineComment,
  TokenKind.BlockComment,
  TokenKind.DatumComment,
]);

/** Determine the innermost call `(callee arg0 arg1 ...)` enclosing `cursor`. */
export function callContextAtCursor(line: string, cursor: number): CallContext | null {
  const before = line.slice(0, cursor);
  if (!before.includes("(")) return null;
  const { tokens } = lexScheme(before, { flatStream: true, tolerant: true });

  interface Frame {
    readonly isCall: boolean;
    callee: string | null;
    argCount: number;
  }
  const stack: Frame[] = [];

  for (const tok of tokens) {
    if (TRIVIA_KINDS.has(tok.kind)) continue;
    if (OPEN_KINDS.has(tok.kind)) {
      stack.push({ isCall: tok.kind === TokenKind.LParen, callee: null, argCount: 0 });
      continue;
    }
    if (CLOSE_KINDS.has(tok.kind)) {
      stack.pop();
      const parent = stack.at(-1);
      if (parent?.isCall && parent.callee !== null) {
        parent.argCount += 1;
      }
      continue;
    }
    if (tok.kind === TokenKind.Quote || tok.kind === TokenKind.Quasiquote || tok.kind === TokenKind.Unquote || tok.kind === TokenKind.UnquoteSplicing) {
      continue;
    }
    const top = stack.at(-1);
    if (top === undefined || !top.isCall) continue;
    if (top.callee === null) {
      if (tok.kind === TokenKind.Symbol || tok.kind === TokenKind.Keyword) {
        top.callee = tok.raw;
      } else {
        // Non-callable head (e.g. `((foo) ...)` or `(1 2)`).
        top.callee = "";
      }
    } else {
      top.argCount += 1;
    }
  }

  const active = stack.at(-1);
  if (active === undefined || !active.isCall || active.callee === null || active.callee === "") {
    return null;
  }

  const span = tokenPrefixAtCursor(line, cursor);
  const atEmptySlot = span.prefix === "";
  // If we're still typing the callee itself (`(ma|`), we're NOT in an argument slot yet.
  if (!atEmptySlot && active.argCount === 0 && span.prefix === active.callee) {
    return null;
  }
  // If we're mid-typing an argument, it was already counted in `active.argCount` — subtract 1.
  const argIndex = atEmptySlot ? active.argCount : Math.max(0, active.argCount - 1);
  return { callee: active.callee, argIndex, atEmptySlot };
}

/** Check whether a candidate's value/return type satisfies an expected parameter type. */
export function typeSatisfies(actual: ValueTypeTag | undefined, expected: ValueTypeTag): boolean {
  if (expected === "any" || expected === "expr") return true;
  if (actual === undefined || actual === "any") return false;
  if (actual === expected) return true;
  if (expected === "num" && actual === "int") return true;
  if (expected === "coll" && (actual === "list" || actual === "vec")) return true;
  if (expected === "key" && actual === "str") return true;
  return false;
}

/** Expected parameter spec at `ctx.argIndex` for `ctx.callee`, plus all remaining unfilled params. */
export interface ActiveParamHints {
  readonly expected: ParamSpec | null;
  readonly remaining: readonly ParamSpec[];
}

export function activeParamHints(
  ctx: CallContext | null,
  items: readonly CompletionItem[],
): ActiveParamHints | null {
  if (ctx === null) return null;
  const calleeItem = items.find((it) => it.name === ctx.callee);
  const params = calleeItem?.params;
  if (params === undefined || params.length === 0) return null;

  const last = params.at(-1)!;
  let expected: ParamSpec | null;
  let remaining: ParamSpec[];
  if (ctx.argIndex < params.length) {
    expected = params[ctx.argIndex]!;
    remaining = params.slice(ctx.argIndex);
  } else if (last.rest) {
    expected = last;
    remaining = [last];
  } else {
    return null;
  }
  return { expected, remaining };
}

/** Format one parameter placeholder like `fn:fn`, `[end:int]`, `dict:dict...`. */
export function formatParamPlaceholder(param: ParamSpec): string {
  const core = param.name === param.type ? param.name : `${param.name}:${param.type}`;
  const suffixed = param.rest ? `${core}...` : core;
  return param.optional ? `[${suffixed}]` : suffixed;
}

/** Kebab/slash acronym match: `dm` matches `deep-merge`, `vc` matches `vector-chunk`. */
function isAcronymMatch(name: string, query: string): boolean {
  if (query.length < 2) return false;
  const parts = name.split(/[-/]/).filter(Boolean);
  if (parts.length < query.length) return false;
  for (let i = 0; i < query.length; i++) {
    if (parts[i]?.[0] !== query[i]) return false;
  }
  return true;
}

/**
 * Rank matching completion items with optional expected-type awareness.
 * When `prefix === ""` and `expectedType` is concrete (e.g. `fn`, `dict`, `coll`),
 * returns type-matching candidates directly so pressing `Tab` at an empty argument slot
 * offers smart, type-driven suggestions!
 */
export function rankCompletions(
  prefix: string,
  items: readonly CompletionItem[],
  expectedType?: ValueTypeTag,
): CompletionItem[] {
  const concreteType = expectedType !== undefined && expectedType !== "any" && expectedType !== "expr";

  if (prefix === "") {
    if (!concreteType) return [];
    const typed: Array<{ item: CompletionItem; score: number }> = [];
    for (const item of items) {
      if (item.kind === "cmd" || item.kind === "form") continue;
      // For `fn` slots, every `fn` / `cap` / `def(fn)` is a direct value; for data slots (`dict`, `coll`, `int`, ...),
      // user `def` bindings of matching type come first, then constructors returning that type.
      const valueType: ValueTypeTag | undefined =
        item.kind === "fn" || item.kind === "cap"
          ? expectedType === "fn"
            ? "fn"
            : item.returnType
          : item.returnType;
      if (!typeSatisfies(valueType, expectedType)) continue;
      const tier = item.kind === "def" ? 0 : item.kind === "cap" ? 1 : 2;
      typed.push({ item, score: tier * 100 + item.name.length });
    }
    typed.sort((a, b) => a.score - b.score || a.item.name.localeCompare(b.item.name));
    return typed.map((t) => t.item);
  }

  const isCmd = prefix.startsWith(",");
  const q = prefix.toLowerCase();

  const scored: Array<{ item: CompletionItem; score: number }> = [];
  for (const item of items) {
    if (isCmd && item.kind !== "cmd") continue;
    if (!isCmd && item.kind === "cmd") continue;
    const lower = item.name.toLowerCase();

    let matchScore: number | null = null;
    if (lower.startsWith(q)) {
      const defBoost = item.kind === "def" ? 0 : 1;
      matchScore = defBoost * 100 + lower.length;
    } else if (isAcronymMatch(lower, q)) {
      matchScore = 1000 + lower.length;
    } else if (q.length >= 2 && lower.includes(q)) {
      matchScore = 2000 + lower.indexOf(q) * 10 + lower.length;
    }
    if (matchScore === null) continue;

    // Type-driven boost: matching the expected argument type promotes the item to the top!
    if (concreteType) {
      const valueType: ValueTypeTag | undefined =
        item.kind === "fn" || item.kind === "cap"
          ? expectedType === "fn"
            ? "fn"
            : item.returnType
          : item.returnType;
      if (!typeSatisfies(valueType, expectedType)) {
        matchScore += 5000;
      }
    }

    scored.push({ item, score: matchScore });
  }
  scored.sort((a, b) => a.score - b.score || a.item.name.localeCompare(b.item.name));
  return scored.map((s) => s.item);
}

export function longestCommonPrefix(items: readonly string[]): string {
  if (items.length === 0) return "";
  let prefix = items[0]!;
  for (let i = 1; i < items.length; i++) {
    const s = items[i]!;
    let j = 0;
    while (j < prefix.length && j < s.length && prefix[j] === s[j]) j += 1;
    prefix = prefix.slice(0, j);
    if (prefix === "") break;
  }
  return prefix;
}

export function applyCompletion(
  line: string,
  span: PrefixSpan,
  chosen: string,
): { nextLine: string; nextCursor: number } {
  const nextLine = line.slice(0, span.start) + chosen + line.slice(span.end);
  return { nextLine, nextCursor: span.start + chosen.length };
}

/** Best single inline ghost completion suffix for the current prefix, or `""`. */
export function ghostSuffix(
  line: string,
  cursor: number,
  items: readonly CompletionItem[],
  expectedType?: ValueTypeTag,
): string {
  if (cursor !== line.length || line.length === 0) return "";
  const { prefix } = tokenPrefixAtCursor(line, cursor);
  if (prefix.length < 2) return "";
  const ranked = rankCompletions(prefix, items, expectedType);
  const hit = ranked.find((c) => c.name.startsWith(prefix) && c.name.length > prefix.length);
  return hit === undefined ? "" : hit.name.slice(prefix.length);
}

/** Format `,env` output listing user-defined bindings and their inferred types. */
export function formatEnvReport(
  scope: SessionScope,
  userDefines: ReadonlyMap<string, ValueTypeTag>,
): string {
  const entries = new Map<string, ValueTypeTag>(userDefines);
  const scopeAny = scope as unknown as {
    bindings?: Map<string, unknown> | Record<string, unknown>;
    names?: () => Iterable<string>;
  };
  if (typeof scopeAny.names === "function") {
    for (const n of scopeAny.names()) {
      if (!entries.has(n)) entries.set(n, "any");
    }
  } else if (scopeAny.bindings instanceof Map) {
    for (const n of scopeAny.bindings.keys()) {
      if (!entries.has(n)) entries.set(n, "any");
    }
  }
  const sorted = [...entries.entries()].sort(([a], [b]) => a.localeCompare(b));
  if (sorted.length === 0) return "env: no session bindings yet (use `(define name value)`)";
  const formatted = sorted.map(([n, t]) => (t === "any" ? n : `${n}:${t}`));
  return `env (${sorted.length} binding${sorted.length === 1 ? "" : "s"}):\n  ${formatted.join("  ")}`;
}

export function formatCapsReport(capabilities: readonly EnvCapability[]): string {
  if (capabilities.length === 0) return "caps: base stdlib only (no extra capabilities armed)";
  const lines = capabilities.map((cap, i) => {
    const name = (cap as unknown as { name?: string }).name ?? `capability#${i + 1}`;
    return `  ${name}`;
  });
  return `caps (${capabilities.length} armed):\n${lines.join("\n")}`;
}

export function formatProvReport(values: readonly SchemeValue[] | null): string {
  if (values === null || values.length === 0) {
    return "prov: no settled value yet";
  }
  const lines: string[] = [];
  for (const [i, v] of values.entries()) {
    const prov = deepProvenance(v);
    const label = values.length === 1 ? "result" : `value[${i}]`;
    if (prov.size === 0) {
      lines.push(`  ${label}: (no provenance stamps — pure local value)`);
    } else {
      const items = [...prov].map((entry) =>
        typeof entry === "object" && entry !== null ? JSON.stringify(entry) : String(entry),
      );
      lines.push(`  ${label}: [${items.join(", ")}]`);
    }
  }
  return `provenance:\n${lines.join("\n")}`;
}

export function defaultHistoryPath(): string | null {
  const envPath = process.env.ARRIVAL_HISTORY_FILE;
  if (envPath === "" || envPath === "0" || envPath === "off") return null;
  if (envPath !== undefined) return envPath;
  try {
    return path.join(os.homedir(), ".arrival_history");
  } catch {
    return null;
  }
}

const MAX_HISTORY_LINES = 500;

export function loadHistoryFile(filePath: string | null): string[] {
  if (filePath === null) return [];
  try {
    const raw = fs.readFileSync(filePath, "utf8");
    const out: string[] = [];
    for (const line of raw.split("\n")) {
      const trimmed = line.trim();
      if (trimmed === "") continue;
      if (trimmed.startsWith("\"")) {
        try {
          const parsed: unknown = JSON.parse(trimmed);
          if (typeof parsed === "string") {
            out.push(parsed);
            continue;
          }
        } catch {
          // fall through
        }
      }
      out.push(trimmed);
    }
    return out.slice(-MAX_HISTORY_LINES);
  } catch {
    return [];
  }
}

export function appendHistoryFile(filePath: string | null, entry: string): void {
  if (filePath === null || entry.trim() === "") return;
  try {
    const encoded = entry.includes("\n") ? JSON.stringify(entry) : entry;
    fs.appendFileSync(filePath, `${encoded}\n`, "utf8");
  } catch {
    // ignore read-only home / sandbox failures
  }
}
