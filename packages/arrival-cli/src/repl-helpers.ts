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
import { BASE_ROSTER, contractOf } from "@here.build/arrival/lsp-internals";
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
  {
    name: "lambda",
    kind: "form",
    detail: "(lambda (args...) body...)",
    params: [p("params", "list"), p("body", "expr", { rest: true })],
    returnType: "fn",
  },
  {
    name: "let",
    kind: "form",
    detail: "(let ((k v)...) body...)",
    params: [p("bindings", "list"), p("body", "expr", { rest: true })],
  },
  {
    name: "let*",
    kind: "form",
    detail: "(let* ((k v)...) body...)",
    params: [p("bindings", "list"), p("body", "expr", { rest: true })],
  },
  {
    name: "letrec",
    kind: "form",
    detail: "(letrec ((k v)...) body...)",
    params: [p("bindings", "list"), p("body", "expr", { rest: true })],
  },
  {
    name: "if",
    kind: "form",
    detail: "(if test then [else])",
    params: [p("test", "bool"), p("then", "expr"), p("else", "expr", { optional: true })],
  },
  {
    name: "cond",
    kind: "form",
    detail: "(cond (test expr)... (else expr))",
    params: [p("clause", "list", { rest: true })],
  },
  {
    name: "case",
    kind: "form",
    detail: "(case key ((datum...) expr)...)",
    params: [p("key", "any"), p("clause", "list", { rest: true })],
  },
  {
    name: "when",
    kind: "form",
    detail: "(when test body...)",
    params: [p("test", "bool"), p("body", "expr", { rest: true })],
  },
  {
    name: "unless",
    kind: "form",
    detail: "(unless test body...)",
    params: [p("test", "bool"), p("body", "expr", { rest: true })],
  },
  { name: "begin", kind: "form", detail: "(begin expr...)", params: [p("expr", "expr", { rest: true })] },
  {
    name: "and",
    kind: "form",
    detail: "(and expr...)",
    params: [p("expr", "bool", { rest: true })],
    returnType: "bool",
  },
  { name: "or", kind: "form", detail: "(or expr...)", params: [p("expr", "bool", { rest: true })], returnType: "bool" },
  { name: "quote", kind: "form", detail: "(quote datum)", params: [p("datum", "any")] },
  { name: "quasiquote", kind: "form", detail: "(quasiquote template)", params: [p("template", "any")] },
  {
    name: "try",
    kind: "form",
    detail: "(try body (catch e handler))",
    params: [p("body", "expr"), p("catch", "list")],
  },
  {
    name: "guard",
    kind: "form",
    detail: "(guard (var clause...) body...)",
    params: [p("spec", "list"), p("body", "expr", { rest: true })],
  },
  { name: "require", kind: "form", detail: '(require "path.scm")', params: [p("path", "str")] },
  { name: "->", kind: "form", detail: "(-> x form...)", params: [p("x", "any"), p("form", "expr", { rest: true })] },
  { name: "->>", kind: "form", detail: "(->> x form...)", params: [p("x", "any"), p("form", "expr", { rest: true })] },
  // Higher-order & collections
  { name: "map", kind: "fn", detail: "(map fn list)", params: [p("fn", "fn"), p("list", "list")], returnType: "list" },
  {
    name: "filter",
    kind: "fn",
    detail: "(filter pred list)",
    params: [p("pred", "fn"), p("list", "list")],
    returnType: "list",
  },
  {
    name: "reduce",
    kind: "fn",
    detail: "(reduce fn init list)",
    params: [p("fn", "fn"), p("init", "any"), p("list", "list")],
    returnType: "any",
  },
  { name: "for-each", kind: "fn", detail: "(for-each fn list)", params: [p("fn", "fn"), p("list", "list")] },
  {
    name: "apply",
    kind: "fn",
    detail: "(apply fn arg... list)",
    params: [p("fn", "fn"), p("args", "list", { rest: true })],
    returnType: "any",
  },
  {
    name: "list",
    kind: "fn",
    detail: "(list item...)",
    params: [p("item", "any", { rest: true })],
    returnType: "list",
  },
  {
    name: "cons",
    kind: "fn",
    detail: "(cons car cdr)",
    params: [p("car", "any"), p("cdr", "any")],
    returnType: "list",
  },
  { name: "car", kind: "fn", detail: "(car pair)", params: [p("pair", "list")], returnType: "any" },
  { name: "cdr", kind: "fn", detail: "(cdr pair)", params: [p("pair", "list")], returnType: "any" },
  {
    name: "append",
    kind: "fn",
    detail: "(append list...)",
    params: [p("list", "list", { rest: true })],
    returnType: "list",
  },
  { name: "length", kind: "fn", detail: "(length list)", params: [p("list", "list")], returnType: "int" },
  { name: "reverse", kind: "fn", detail: "(reverse list)", params: [p("list", "list")], returnType: "list" },
  { name: "take", kind: "fn", detail: "(take coll n)", params: [p("coll", "coll"), p("n", "int")], returnType: "list" },
  { name: "drop", kind: "fn", detail: "(drop coll n)", params: [p("coll", "coll"), p("n", "int")], returnType: "list" },
  { name: "zip", kind: "fn", detail: "(zip list...)", params: [p("list", "list", { rest: true })], returnType: "list" },
  // Dicts & data combinators
  {
    name: "dict",
    kind: "fn",
    detail: "(dict k v ...)",
    params: [p("k", "key"), p("v", "any", { rest: true })],
    returnType: "dict",
  },
  { name: "keys", kind: "fn", detail: "(keys dict)", params: [p("dict", "dict")], returnType: "list" },
  { name: "vals", kind: "fn", detail: "(vals dict)", params: [p("dict", "dict")], returnType: "list" },
  {
    name: "@",
    kind: "fn",
    detail: "(@ obj key [default])",
    params: [p("obj", "dict"), p("key", "key"), p("default", "any", { optional: true })],
    returnType: "any",
  },
  {
    name: "get-in",
    kind: "fn",
    detail: "(get-in dict path [default])",
    params: [p("dict", "dict"), p("path", "coll"), p("default", "any", { optional: true })],
    returnType: "any",
  },
  {
    name: "assoc",
    kind: "fn",
    detail: "(assoc dict k v ...)",
    params: [p("dict", "dict"), p("k", "key"), p("v", "any", { rest: true })],
    returnType: "dict",
  },
  {
    name: "assoc-in",
    kind: "fn",
    detail: "(assoc-in dict path v)",
    params: [p("dict", "dict"), p("path", "coll"), p("v", "any")],
    returnType: "dict",
  },
  {
    name: "dissoc",
    kind: "fn",
    detail: "(dissoc dict k ...)",
    params: [p("dict", "dict"), p("k", "key", { rest: true })],
    returnType: "dict",
  },
  {
    name: "merge",
    kind: "fn",
    detail: "(merge dict...)",
    params: [p("dict", "dict", { rest: true })],
    returnType: "dict",
  },
  {
    name: "deep-merge",
    kind: "fn",
    detail: "(deep-merge dict...)",
    params: [p("dict", "dict", { rest: true })],
    returnType: "dict",
  },
  {
    name: "join-by",
    kind: "fn",
    detail: "(join-by base extra key)",
    params: [p("base", "coll"), p("extra", "coll"), p("key", "key")],
    returnType: "coll",
  },
  {
    name: "vector-chunk",
    kind: "fn",
    detail: "(vector-chunk coll size)",
    params: [p("coll", "coll"), p("size", "int")],
    returnType: "vec",
  },
  {
    name: "vector-map",
    kind: "fn",
    detail: "(vector-map fn vec)",
    params: [p("fn", "fn"), p("vec", "vec")],
    returnType: "vec",
  },
  { name: "vector-length", kind: "fn", detail: "(vector-length vec)", params: [p("vec", "vec")], returnType: "int" },
  { name: "vector->list", kind: "fn", detail: "(vector->list vec)", params: [p("vec", "vec")], returnType: "list" },
  { name: "list->vector", kind: "fn", detail: "(list->vector list)", params: [p("list", "list")], returnType: "vec" },
  // Strings & predicates
  {
    name: "string-append",
    kind: "fn",
    detail: "(string-append str...)",
    params: [p("str", "str", { rest: true })],
    returnType: "str",
  },
  { name: "string-length", kind: "fn", detail: "(string-length str)", params: [p("str", "str")], returnType: "int" },
  {
    name: "string-split",
    kind: "fn",
    detail: "(string-split str sep)",
    params: [p("str", "str"), p("sep", "str")],
    returnType: "list",
  },
  {
    name: "string-join",
    kind: "fn",
    detail: "(string-join list sep)",
    params: [p("list", "list"), p("sep", "str")],
    returnType: "str",
  },
  {
    name: "substring",
    kind: "fn",
    detail: "(substring str start [end])",
    params: [p("str", "str"), p("start", "int"), p("end", "int", { optional: true })],
    returnType: "str",
  },
  {
    name: "number->string",
    kind: "fn",
    detail: "(number->string n [radix])",
    params: [p("n", "num"), p("radix", "int", { optional: true })],
    returnType: "str",
  },
  {
    name: "string->number",
    kind: "fn",
    detail: "(string->number str [radix])",
    params: [p("str", "str"), p("radix", "int", { optional: true })],
    returnType: "num",
  },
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
  if (trimmed.startsWith('"') || /^\(\s*(?:string-|substring|number->string)\b/.test(trimmed)) return "str";
  if (trimmed === "#t" || trimmed === "#f" || trimmed === "#true" || trimmed === "#false") return "bool";
  if (/^[+-]?\d+$/.test(trimmed)) return "int";
  if (/^[+-]?\d+\.\d+$/.test(trimmed)) return "num";
  if (/^\(\s*(?:[+\-*/]|add1|sub1|inc|dec|abs|min|max|expt|sqrt)\b/.test(trimmed)) return "num";
  if (trimmed.startsWith(":")) return "key";
  return "any";
}

/** Infer a runtime type tag from a boxed `SchemeValue` (or raw `AmbientValue`). */
export function inferTypeFromValue(val: unknown): ValueTypeTag {
  if (val !== null && typeof val === "object") {
    const ctorName = (val as { constructor?: { name?: string } }).constructor?.name;
    if (ctorName === "APair" || ctorName === "ANil") return "list";
    if (ctorName === "AVector") return "vec";
    if (ctorName === "ADict" || ctorName === "AHashTable") return "dict";
    if (ctorName === "AKeyword") return "key";
    if (
      ctorName === "ALambda" ||
      ctorName === "AProcedure" ||
      ctorName === "ANativeProcedure" ||
      ctorName === "ARosettaProcedure" ||
      ctorName === "AClosure" ||
      ctorName === "ACallable" ||
      typeof (val as { run?: unknown }).run === "function"
    ) {
      return "fn";
    }
  }
  let js: unknown;
  try {
    js = toJS(val as SchemeValue);
  } catch {
    js = val;
  }
  if (typeof js === "function") return "fn";
  if (typeof js === "string") return "str";
  if (typeof js === "boolean") return "bool";
  if (typeof js === "number") return Number.isInteger(js) ? "int" : "num";
  if (Array.isArray(js)) return "vec";
  if (js !== null && typeof js === "object") return "dict";
  return "any";
}

/** Extract `(define name rhs)` / `(define (name ...) ...)` / `(define/overridable name schema rhs)`
 *  using the real Scheme lexer so nested parens, trailing comments, and multi-form lines work. */
export function extractDefinedTypes(src: string): Array<{ readonly name: string; readonly type: ValueTypeTag }> {
  const out: Array<{ readonly name: string; readonly type: ValueTypeTag }> = [];
  const { tokens } = lexScheme(src, { flatStream: true, tolerant: true });
  const sigTokens = tokens.filter((t) => !TRIVIA_KINDS.has(t.kind));
  let depth = 0;
  for (let i = 0; i < sigTokens.length; i++) {
    const tok = sigTokens[i]!;
    if (OPEN_KINDS.has(tok.kind)) {
      if (depth === 0 && tok.kind === TokenKind.LParen) {
        const headTok = sigTokens[i + 1];
        if (
          headTok !== undefined &&
          headTok.kind === TokenKind.Symbol &&
          (headTok.raw === "define" || headTok.raw === "define/overridable")
        ) {
          const targetTok = sigTokens[i + 2];
          if (targetTok !== undefined) {
            if (targetTok.kind === TokenKind.LParen) {
              const fnName = sigTokens[i + 3];
              if (fnName !== undefined && fnName.kind === TokenKind.Symbol && !out.some((d) => d.name === fnName.raw)) {
                out.push({ name: fnName.raw, type: "fn" });
              }
            } else if (targetTok.kind === TokenKind.Symbol) {
              // Skip schema arg for `define/overridable` (3rd subform is default value).
              let valIdx = i + 3;
              if (headTok.raw === "define/overridable" && valIdx < sigTokens.length) {
                if (OPEN_KINDS.has(sigTokens[valIdx]!.kind)) {
                  let d = 1;
                  valIdx += 1;
                  while (valIdx < sigTokens.length && d > 0) {
                    if (OPEN_KINDS.has(sigTokens[valIdx]!.kind)) d += 1;
                    else if (CLOSE_KINDS.has(sigTokens[valIdx]!.kind)) d -= 1;
                    valIdx += 1;
                  }
                } else {
                  valIdx += 1;
                }
              }
              const valStartTok = sigTokens[valIdx];
              if (valStartTok !== undefined && !CLOSE_KINDS.has(valStartTok.kind)) {
                // Find the end of the value expression.
                let endIdx = valIdx;
                if (OPEN_KINDS.has(valStartTok.kind)) {
                  let d = 1;
                  endIdx += 1;
                  while (endIdx < sigTokens.length && d > 0) {
                    if (OPEN_KINDS.has(sigTokens[endIdx]!.kind)) d += 1;
                    else if (CLOSE_KINDS.has(sigTokens[endIdx]!.kind)) d -= 1;
                    if (d > 0) endIdx += 1;
                  }
                } else if (valStartTok.kind === TokenKind.Quote || valStartTok.kind === TokenKind.Quasiquote) {
                  endIdx = Math.min(sigTokens.length - 1, valIdx + 1);
                  if (OPEN_KINDS.has(sigTokens[endIdx]!.kind)) {
                    let d = 1;
                    endIdx += 1;
                    while (endIdx < sigTokens.length && d > 0) {
                      if (OPEN_KINDS.has(sigTokens[endIdx]!.kind)) d += 1;
                      else if (CLOSE_KINDS.has(sigTokens[endIdx]!.kind)) d -= 1;
                      if (d > 0) endIdx += 1;
                    }
                  }
                }
                const endTok = sigTokens[Math.min(endIdx, sigTokens.length - 1)]!;
                const rhsSrc = src.slice(valStartTok.span[0], endTok.span[1]);
                if (!out.some((d) => d.name === targetTok.raw)) {
                  out.push({ name: targetTok.raw, type: inferTypeFromSource(rhsSrc) });
                }
              }
            }
          }
        }
      }
      depth += 1;
    } else if (CLOSE_KINDS.has(tok.kind)) {
      depth = Math.max(0, depth - 1);
    }
  }
  return out;
}

/** Map a Zod / Arrival contract schema node to a compact REPL `ValueTypeTag`. */
function schemaToValueTypeTag(schema: unknown): ValueTypeTag {
  if (schema === null || typeof schema !== "object") return "any";
  const s = schema as {
    _zod?: { def?: { type?: string; innerType?: unknown; options?: unknown[] } };
    def?: { type?: string; innerType?: unknown; options?: unknown[] };
    type?: string;
    _arrivalKind?: string;
  };
  const arrivalKind = s._arrivalKind;
  if (arrivalKind === "list" || arrivalKind === "pair" || arrivalKind === "nil") return "list";
  if (arrivalKind === "vector") return "vec";
  if (arrivalKind === "dict" || arrivalKind === "record") return "dict";
  if (arrivalKind === "keyword") return "key";
  if (arrivalKind === "callable" || arrivalKind === "procedure") return "fn";

  const def = s._zod?.def ?? s.def;
  const kind = def?.type ?? s.type;
  switch (kind) {
    case "string":
      return "str";
    case "number":
    case "bigint":
      return "num";
    case "int":
      return "int";
    case "boolean":
      return "bool";
    case "array":
    case "tuple":
      return "list";
    case "object":
    case "record":
      return "dict";
    case "function":
      return "fn";
    case "optional":
    case "nullable":
    case "default":
    case "readonly":
      return schemaToValueTypeTag(def?.innerType);
    default:
      return "any";
  }
}

function completionItemFromContract(
  name: string,
  def: unknown,
  kind: CompletionKind,
  fallbackDetail: string,
): CompletionItem | null {
  const contract = contractOf(def as Parameters<typeof contractOf>[0]) as
    | {
        kind?: string;
        doc?: string;
        inputs?: readonly { name?: string; schema?: unknown; optional?: boolean }[];
        inputRest?: { name?: string; schema?: unknown };
        output?: unknown;
      }
    | undefined;
  if (contract?.kind === "door") return null;

  const params: ParamSpec[] = [];
  if (Array.isArray(contract?.inputs)) {
    for (let i = 0; i < contract.inputs.length; i++) {
      const inp = contract.inputs[i];
      const tag = schemaToValueTypeTag(inp?.schema);
      params.push(p(inp?.name ?? `arg${i}`, tag, inp?.optional ? { optional: true } : {}));
    }
  }
  if (contract?.inputRest !== undefined) {
    params.push(p(contract.inputRest.name ?? "rest", schemaToValueTypeTag(contract.inputRest.schema), { rest: true }));
  }
  const returnType = contract?.output !== undefined ? schemaToValueTypeTag(contract.output) : "any";
  const detail =
    typeof contract?.doc === "string" && contract.doc.trim() !== ""
      ? contract.doc.trim().split("\n")[0]!.slice(0, 72)
      : params.length > 0
        ? `(${name} ${params.map(formatParamPlaceholder).join(" ")})`
        : fallbackDetail;

  return {
    name,
    kind,
    detail,
    ...(params.length > 0 ? { params } : {}),
    returnType,
  };
}

/** Walk real `EnvCapability` instances (plus recursive `spec.deps`) via `contractOf`,
 *  skipping `DoorProcedure`s. Also supports lightweight mock capability objects in tests. */
function harvestCapabilityItems(
  caps: readonly EnvCapability[],
  kind: CompletionKind,
  byName: Map<string, CompletionItem>,
  visited: Set<unknown>,
): void {
  const walk = (cap: EnvCapability): void => {
    if (cap === null || typeof cap !== "object" || visited.has(cap)) return;
    visited.add(cap);
    const capAny = cap as unknown as {
      name?: string;
      spec?: {
        deps?: readonly EnvCapability[];
        symbols?: Record<string, unknown>;
      };
      symbolNames?: readonly string[] | (() => Iterable<string>);
      exports?: readonly string[] | (() => Iterable<string>);
    };
    const capLabel = capAny.name ?? "capability";
    if (Array.isArray(capAny.spec?.deps)) {
      for (const dep of capAny.spec.deps) walk(dep);
    }
    const symbols = capAny.spec?.symbols;
    if (symbols !== null && typeof symbols === "object") {
      for (const [symName, rawDecl] of Object.entries(symbols)) {
        if (byName.has(symName)) continue;
        let decl = rawDecl;
        if (
          decl !== null &&
          typeof decl === "object" &&
          (decl as { kind?: unknown }).kind === "alias" &&
          typeof (decl as { target?: unknown }).target === "string"
        ) {
          decl = symbols[(decl as { target: string }).target] ?? decl;
        }
        const item = completionItemFromContract(symName, decl, kind, capLabel);
        if (item !== null) byName.set(symName, item);
      }
      return;
    }
    // Backwards-compatible fallback for mock capability objects in unit tests.
    const raw = capAny.symbolNames ?? capAny.exports;
    const syms = typeof raw === "function" ? raw.call(cap) : raw;
    if (syms != null && typeof (syms as Iterable<unknown>)[Symbol.iterator] === "function") {
      for (const sym of syms) {
        if (typeof sym === "string" && !byName.has(sym)) {
          byName.set(sym, { name: sym, kind, detail: capLabel, returnType: "any" });
        }
      }
    }
  };
  for (const cap of caps) walk(cap);
}

/** Read own session bindings from a real `LexicalScope` (`scope.env.__env__`) or
 *  a mock scope (`names()` / `bindings`), inferring live value type tags. */
function readScopeBindings(
  scope: SessionScope,
  userDefines: ReadonlyMap<string, ValueTypeTag>,
): Map<string, ValueTypeTag> {
  const out = new Map<string, ValueTypeTag>(userDefines);
  const scopeAny = scope as unknown as {
    env?: { __env__?: Record<string, unknown> };
    bindings?: Map<string, unknown> | Record<string, unknown>;
    names?: () => Iterable<string>;
    lookup?: (name: string) => unknown;
  };
  const rawEnv = scopeAny?.env?.__env__;
  if (rawEnv !== null && typeof rawEnv === "object") {
    for (const [n, val] of Object.entries(rawEnv)) {
      const liveTag = inferTypeFromValue(val);
      const existing = out.get(n);
      if (existing === undefined || existing === "any") {
        out.set(n, liveTag);
      }
    }
  }
  // Refine any `"any"` userDefines via `scope.lookup(name)` (covers Wasm-backed
  // session scopes where bindings live behind `scopeLookupFallbacks`).
  if (typeof scopeAny?.lookup === "function") {
    for (const [n, tag] of out) {
      if (tag === "any") {
        const val = scopeAny.lookup(n);
        if (val !== undefined) out.set(n, inferTypeFromValue(val));
      }
    }
  }
  if (typeof scopeAny?.names === "function") {
    for (const n of scopeAny.names()) {
      if (!out.has(n)) out.set(n, "any");
    }
  } else if (scopeAny?.bindings instanceof Map) {
    for (const [n, val] of scopeAny.bindings.entries()) {
      if (!out.has(n)) out.set(n, val === undefined ? "any" : inferTypeFromValue(val));
    }
  }
  return out;
}

let cachedBaseRosterItems: CompletionItem[] | null = null;
function baseRosterCompletionItems(): readonly CompletionItem[] {
  if (cachedBaseRosterItems === null) {
    const byName = new Map<string, CompletionItem>();
    for (const item of CORE_COMPLETION_ITEMS) byName.set(item.name, item);
    harvestCapabilityItems(BASE_ROSTER, "fn", byName, new Set());
    cachedBaseRosterItems = [...byName.values()];
  }
  return cachedBaseRosterItems;
}

/** Collect rich completion items from commands, core forms, BASE_ROSTER, capabilities, and session scope. */
export function collectCompletionItems(
  capabilities: readonly EnvCapability[],
  scope: SessionScope,
  userDefines: ReadonlyMap<string, ValueTypeTag>,
): CompletionItem[] {
  const byName = new Map<string, CompletionItem>();
  for (const item of REPL_COMMAND_ITEMS) byName.set(item.name, item);
  for (const item of baseRosterCompletionItems()) byName.set(item.name, item);

  harvestCapabilityItems(capabilities, "cap", byName, new Set());

  const scopeNames = readScopeBindings(scope, userDefines);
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

/** True when `cursor` lies inside an unterminated string literal or comment. */
export function isCursorInStringOrComment(line: string, cursor: number): boolean {
  const before = line.slice(0, cursor);
  if (before.length === 0) return false;
  const { tokens } = lexScheme(before, { flatStream: true, tolerant: true });
  const last = tokens.at(-1);
  if (last === undefined) return false;
  if (last.kind === TokenKind.LineComment) {
    return !last.raw.includes("\n");
  }
  if (last.kind === TokenKind.BlockComment) {
    return !last.raw.endsWith("|#");
  }
  if (last.kind === TokenKind.String) {
    // An unclosed string has length 1 (just `"`) or doesn't end with an unescaped `"`.
    if (last.raw.length < 2 || !last.raw.endsWith('"')) return true;
    let bs = 0;
    for (let i = last.raw.length - 2; i >= 0 && last.raw[i] === "\\"; i--) bs += 1;
    return bs % 2 === 1;
  }
  return false;
}

/** Determine the innermost call `(callee arg0 arg1 ...)` enclosing `cursor`. */
export function callContextAtCursor(line: string, cursor: number): CallContext | null {
  const before = line.slice(0, cursor);
  if (!before.includes("(")) return null;
  if (isCursorInStringOrComment(line, cursor)) return null;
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
    if (
      tok.kind === TokenKind.Quote ||
      tok.kind === TokenKind.Quasiquote ||
      tok.kind === TokenKind.Unquote ||
      tok.kind === TokenKind.UnquoteSplicing
    ) {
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
  // If we're still typing the callee itself (`(ma|` or `(deep-merge (as|`), we're NOT
  // in an argument slot of `active` yet. If there is an enclosing call frame (`(deep-merge ...)`),
  // surface that outer slot so type-driven completion prefers functions returning the
  // outer slot's expected type (e.g. `assoc` over `asin` inside `(deep-merge (as|`).
  if (!atEmptySlot && active.argCount === 0 && span.prefix === active.callee) {
    const parent = stack.length >= 2 ? stack[stack.length - 2] : undefined;
    if (parent !== undefined && parent.isCall && parent.callee !== null && parent.callee !== "") {
      return { callee: parent.callee, argIndex: parent.argCount, atEmptySlot: false };
    }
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

export function activeParamHints(ctx: CallContext | null, items: readonly CompletionItem[]): ActiveParamHints | null {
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

export interface RankedCompletion {
  readonly item: CompletionItem;
  /** `"value"` = insert symbol directly; `"call"` = insert as `(name ` (callable returning the expected type). */
  readonly insertMode: "value" | "call";
}

function classifyForExpectedType(
  item: CompletionItem,
  expectedType: ValueTypeTag,
): "value" | "call" | "unknown" | null {
  if (item.kind === "cmd") return null;
  if (expectedType === "fn") {
    // First-class procedures and `def`s of type `fn` pass directly as values;
    // forms/fns whose returnType is `fn` (e.g. `lambda`) must be called to produce a fn.
    if (item.kind === "def") {
      if (item.returnType === "any" || item.returnType === undefined) return "unknown";
      return typeSatisfies(item.returnType, "fn") ? "value" : null;
    }
    if (item.kind === "fn" || item.kind === "cap") return "value";
    if (item.kind === "form" && typeSatisfies(item.returnType, "fn")) return "call";
    return null;
  }
  if (item.kind === "def") {
    if (item.returnType === "any" || item.returnType === undefined) return "unknown";
    return typeSatisfies(item.returnType, expectedType) ? "value" : null;
  }
  if (
    (item.kind === "fn" || item.kind === "cap" || item.kind === "form") &&
    typeSatisfies(item.returnType, expectedType)
  ) {
    return "call";
  }
  return null;
}

/**
 * Rank matching completion items with optional expected-type awareness.
 * Separates direct values (`insertMode: "value"`) from functions returning the expected
 * type (`insertMode: "call"`), always placing direct values first.
 * Conservative on unknown (`"any"`) session bindings: never drops or penalizes them
 * behind proven mismatches.
 */
export function rankCompletions(
  prefix: string,
  items: readonly CompletionItem[],
  expectedType?: ValueTypeTag,
): RankedCompletion[] {
  const concreteType = expectedType !== undefined && expectedType !== "any" && expectedType !== "expr";

  if (prefix === "") {
    if (!concreteType) return [];
    const values: Array<{ item: CompletionItem; score: number }> = [];
    const calls: Array<{ item: CompletionItem; score: number }> = [];
    for (const item of items) {
      const mode = classifyForExpectedType(item, expectedType);
      if (mode === "value") {
        const tier = item.kind === "def" ? 0 : item.kind === "cap" ? 1 : 2;
        values.push({ item, score: tier * 100 + item.name.length });
      } else if (mode === "unknown") {
        // Conservative middle tier: unknown-typed session bindings stay visible
        // after proven-fit values, never hidden.
        values.push({ item, score: 300 + item.name.length });
      } else if (mode === "call") {
        const tier = item.kind === "cap" ? 0 : 1;
        calls.push({ item, score: tier * 100 + item.name.length });
      }
    }
    values.sort((a, b) => a.score - b.score || a.item.name.localeCompare(b.item.name));
    calls.sort((a, b) => a.score - b.score || a.item.name.localeCompare(b.item.name));
    return [
      ...values.map((v) => ({ item: v.item, insertMode: "value" as const })),
      ...calls.map((c) => ({ item: c.item, insertMode: "call" as const })),
    ];
  }

  const isCmd = prefix.startsWith(",");
  const q = prefix.toLowerCase();

  const scored: Array<{ entry: RankedCompletion; score: number }> = [];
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

    let insertMode: "value" | "call" = "value";
    if (concreteType) {
      const mode = classifyForExpectedType(item, expectedType);
      if (mode === "value") {
        // Direct value match: highest priority.
      } else if (mode === "unknown") {
        // Neutral middle tier: never penalized behind proven mismatches.
        matchScore += 1500;
      } else if (mode === "call") {
        insertMode = "call";
        matchScore += 3000;
      } else {
        matchScore += 8000;
      }
    }

    scored.push({ entry: { item, insertMode }, score: matchScore });
  }
  scored.sort((a, b) => a.score - b.score || a.entry.item.name.localeCompare(b.entry.item.name));
  return scored.map((s) => s.entry);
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

/**
 * Apply a chosen completion into `line` at `span`.
 * When `insertMode === "call"`, wraps in `(` + trailing space unless an opening `(` is
 * already immediately before `span.start`, placing the cursor at the first argument slot.
 */
export function applyCompletion(
  line: string,
  span: PrefixSpan,
  chosen: string,
  insertMode: "value" | "call" = "value",
): { nextLine: string; nextCursor: number } {
  const alreadyOpen = span.start > 0 && line[span.start - 1] === "(";
  const text = insertMode === "call" ? (alreadyOpen ? `${chosen} ` : `(${chosen} `) : chosen;
  const nextLine = line.slice(0, span.start) + text + line.slice(span.end);
  return { nextLine, nextCursor: span.start + text.length };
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
  const hit = ranked.find(
    (c) => c.insertMode === "value" && c.item.name.startsWith(prefix) && c.item.name.length > prefix.length,
  );
  return hit === undefined ? "" : hit.item.name.slice(prefix.length);
}

/** Format `,env` output listing user-defined bindings and their inferred types. */
export function formatEnvReport(scope: SessionScope, userDefines: ReadonlyMap<string, ValueTypeTag>): string {
  const entries = readScopeBindings(scope, userDefines);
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
      if (trimmed.startsWith('"')) {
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
