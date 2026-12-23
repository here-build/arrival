/**
 * Pure REPL ergonomics helpers:
 * - Smart Tab completion (prefix + kebab-word/substring ranking, signatures, interactive menu).
 * - Persistent line history (`~/.arrival_history`, overridable via `ARRIVAL_HISTORY_FILE`).
 * - Inspection formatters for `,env`, `,caps`, and `,prov`.
 */
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { deepProvenance, type EnvCapability, type SchemeValue, type SessionScope } from "@here.build/arrival";

export type CompletionKind = "cmd" | "form" | "fn" | "def" | "cap";

export interface CompletionItem {
  readonly name: string;
  readonly kind: CompletionKind;
  readonly detail: string;
}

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
  { name: "define", kind: "form", detail: "(define name expr)" },
  { name: "lambda", kind: "form", detail: "(lambda (args...) body...)" },
  { name: "let", kind: "form", detail: "(let ((k v)...) body...)" },
  { name: "let*", kind: "form", detail: "(let* ((k v)...) body...)" },
  { name: "letrec", kind: "form", detail: "(letrec ((k v)...) body...)" },
  { name: "if", kind: "form", detail: "(if test then [else])" },
  { name: "cond", kind: "form", detail: "(cond (test expr)... (else expr))" },
  { name: "case", kind: "form", detail: "(case key ((datum...) expr)...)" },
  { name: "when", kind: "form", detail: "(when test body...)" },
  { name: "unless", kind: "form", detail: "(unless test body...)" },
  { name: "begin", kind: "form", detail: "(begin expr...)" },
  { name: "and", kind: "form", detail: "(and expr...)" },
  { name: "or", kind: "form", detail: "(or expr...)" },
  { name: "quote", kind: "form", detail: "(quote datum)" },
  { name: "quasiquote", kind: "form", detail: "(quasiquote template)" },
  { name: "try", kind: "form", detail: "(try body (catch e handler))" },
  { name: "guard", kind: "form", detail: "(guard (var clause...) body...)" },
  { name: "require", kind: "form", detail: "(require \"path.scm\")" },
  { name: "->", kind: "form", detail: "(-> x form...)" },
  { name: "->>", kind: "form", detail: "(->> x form...)" },
  // Higher-order & collections
  { name: "map", kind: "fn", detail: "(map fn list)" },
  { name: "filter", kind: "fn", detail: "(filter pred list)" },
  { name: "fold", kind: "fn", detail: "(fold fn init list)" },
  { name: "for-each", kind: "fn", detail: "(for-each fn list)" },
  { name: "apply", kind: "fn", detail: "(apply fn arg... list)" },
  { name: "list", kind: "fn", detail: "(list item...)" },
  { name: "cons", kind: "fn", detail: "(cons car cdr)" },
  { name: "car", kind: "fn", detail: "(car pair)" },
  { name: "cdr", kind: "fn", detail: "(cdr pair)" },
  { name: "append", kind: "fn", detail: "(append list...)" },
  { name: "length", kind: "fn", detail: "(length list)" },
  { name: "reverse", kind: "fn", detail: "(reverse list)" },
  { name: "take", kind: "fn", detail: "(take coll n)" },
  { name: "drop", kind: "fn", detail: "(drop coll n)" },
  { name: "zip", kind: "fn", detail: "(zip list...)" },
  // Dicts & data combinators
  { name: "dict", kind: "fn", detail: "(dict k v ...)" },
  { name: "keys", kind: "fn", detail: "(keys dict)" },
  { name: "vals", kind: "fn", detail: "(vals dict)" },
  { name: "get", kind: "fn", detail: "(get dict key [default])" },
  { name: "get-in", kind: "fn", detail: "(get-in dict path [default])" },
  { name: "assoc", kind: "fn", detail: "(assoc dict k v ...)" },
  { name: "assoc-in", kind: "fn", detail: "(assoc-in dict path v)" },
  { name: "dissoc", kind: "fn", detail: "(dissoc dict k ...)" },
  { name: "merge", kind: "fn", detail: "(merge dict...)" },
  { name: "deep-merge", kind: "fn", detail: "(deep-merge dict...)" },
  { name: "join-by", kind: "fn", detail: "(join-by base extra key)" },
  { name: "vector-chunk", kind: "fn", detail: "(vector-chunk coll size)" },
  { name: "vector-map", kind: "fn", detail: "(vector-map fn vec)" },
  { name: "vector-length", kind: "fn", detail: "(vector-length vec)" },
  { name: "vector->list", kind: "fn", detail: "(vector->list vec)" },
  { name: "list->vector", kind: "fn", detail: "(list->vector list)" },
  // Strings & predicates
  { name: "string-append", kind: "fn", detail: "(string-append str...)" },
  { name: "string-length", kind: "fn", detail: "(string-length str)" },
  { name: "string-split", kind: "fn", detail: "(string-split str sep)" },
  { name: "string-join", kind: "fn", detail: "(string-join list sep)" },
  { name: "substring", kind: "fn", detail: "(substring str start [end])" },
  { name: "number->string", kind: "fn", detail: "(number->string n [radix])" },
  { name: "string->number", kind: "fn", detail: "(string->number str [radix])" },
  { name: "not", kind: "fn", detail: "(not x)" },
  { name: "equal?", kind: "fn", detail: "(equal? a b)" },
  { name: "null?", kind: "fn", detail: "(null? x)" },
  { name: "pair?", kind: "fn", detail: "(pair? x)" },
  { name: "dict?", kind: "fn", detail: "(dict? x)" },
  { name: "string?", kind: "fn", detail: "(string? x)" },
  { name: "number?", kind: "fn", detail: "(number? x)" },
  { name: "vector?", kind: "fn", detail: "(vector? x)" },
  { name: "procedure?", kind: "fn", detail: "(procedure? x)" },
];

/** Collect rich completion items from commands, core forms, capabilities, and session scope. */
export function collectCompletionItems(
  capabilities: readonly EnvCapability[],
  scope: SessionScope,
  userDefines: readonly string[],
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
          byName.set(sym, { name: sym, kind: "cap", detail: capLabel });
        }
      }
    }
  }

  const scopeNames = new Set<string>(userDefines);
  const scopeAny = scope as unknown as {
    bindings?: Map<string, unknown> | Record<string, unknown>;
    names?: () => Iterable<string>;
  };
  if (typeof scopeAny.names === "function") {
    for (const n of scopeAny.names()) scopeNames.add(n);
  } else if (scopeAny.bindings instanceof Map) {
    for (const n of scopeAny.bindings.keys()) scopeNames.add(n);
  } else if (scopeAny.bindings && typeof scopeAny.bindings === "object") {
    for (const n of Object.keys(scopeAny.bindings)) scopeNames.add(n);
  }
  for (const n of scopeNames) {
    // User defines win over built-in metadata so they show as `def`.
    byName.set(n, { name: n, kind: "def", detail: "session binding" });
  }

  return [...byName.values()].sort((a, b) => a.name.localeCompare(b.name));
}

/** Collect all unique completable names (convenience wrapper). */
export function collectCompletions(
  capabilities: readonly EnvCapability[],
  scope: SessionScope,
  userDefines: readonly string[],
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
  // Handle `,command` at start of line (comma is normally a Scheme unquote delimiter).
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

/** Rank matching completion items: exact prefix > kebab acronym > substring. */
export function rankCompletions(prefix: string, items: readonly CompletionItem[]): CompletionItem[] {
  if (prefix === "") return [];
  const isCmd = prefix.startsWith(",");
  const q = prefix.toLowerCase();

  const scored: Array<{ item: CompletionItem; score: number }> = [];
  for (const item of items) {
    if (isCmd && item.kind !== "cmd") continue;
    if (!isCmd && item.kind === "cmd") continue;
    const lower = item.name.toLowerCase();
    if (lower.startsWith(q)) {
      // Exact prefix: prefer user defines, then shorter names.
      const defBoost = item.kind === "def" ? 0 : 1;
      scored.push({ item, score: defBoost * 100 + lower.length });
    } else if (isAcronymMatch(lower, q)) {
      scored.push({ item, score: 1000 + lower.length });
    } else if (q.length >= 2 && lower.includes(q)) {
      scored.push({ item, score: 2000 + lower.indexOf(q) * 10 + lower.length });
    }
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

/** Apply a chosen completion item into `line` at `span`. */
export function applyCompletion(
  line: string,
  span: PrefixSpan,
  chosen: string,
): { nextLine: string; nextCursor: number } {
  const nextLine = line.slice(0, span.start) + chosen + line.slice(span.end);
  return { nextLine, nextCursor: span.start + chosen.length };
}

/** Best single inline ghost completion suffix for the current prefix, or `""`. */
export function ghostSuffix(line: string, cursor: number, items: readonly CompletionItem[]): string {
  if (cursor !== line.length || line.length === 0) return "";
  const { prefix } = tokenPrefixAtCursor(line, cursor);
  if (prefix.length < 2) return "";
  const isCmd = prefix.startsWith(",");
  const hit = items.find(
    (c) => (isCmd ? c.kind === "cmd" : c.kind !== "cmd") && c.name.startsWith(prefix) && c.name.length > prefix.length,
  );
  return hit === undefined ? "" : hit.name.slice(prefix.length);
}

/** Format `,env` output listing user-defined bindings in the current session. */
export function formatEnvReport(scope: SessionScope, userDefines: readonly string[]): string {
  const names = new Set<string>(userDefines);
  const scopeAny = scope as unknown as {
    bindings?: Map<string, unknown> | Record<string, unknown>;
    names?: () => Iterable<string>;
  };
  if (typeof scopeAny.names === "function") {
    for (const n of scopeAny.names()) names.add(n);
  } else if (scopeAny.bindings instanceof Map) {
    for (const n of scopeAny.bindings.keys()) names.add(n);
  }
  const sorted = [...names].sort();
  if (sorted.length === 0) return "env: no session bindings yet (use `(define name value)`)";
  return `env (${sorted.length} binding${sorted.length === 1 ? "" : "s"}):\n  ${sorted.join("  ")}`;
}

/** Format `,caps` output listing armed capabilities. */
export function formatCapsReport(capabilities: readonly EnvCapability[]): string {
  if (capabilities.length === 0) return "caps: base stdlib only (no extra capabilities armed)";
  const lines = capabilities.map((cap, i) => {
    const name = (cap as unknown as { name?: string }).name ?? `capability#${i + 1}`;
    return `  ${name}`;
  });
  return `caps (${capabilities.length} armed):\n${lines.join("\n")}`;
}

/** Format `,prov` output for the last settled turn's boxed values. */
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

/** Default path for persistent REPL history (`ARRIVAL_HISTORY_FILE` or `~/.arrival_history`). */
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

/** Load newline-encoded history entries (multi-line entries are JSON-escaped). */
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
          // fall through to plain line
        }
      }
      out.push(trimmed);
    }
    return out.slice(-MAX_HISTORY_LINES);
  } catch {
    return [];
  }
}

/** Append one entry to the persistent history file (best-effort; never throws). */
export function appendHistoryFile(filePath: string | null, entry: string): void {
  if (filePath === null || entry.trim() === "") return;
  try {
    const encoded = entry.includes("\n") ? JSON.stringify(entry) : entry;
    fs.appendFileSync(filePath, `${encoded}\n`, "utf8");
  } catch {
    // ignore read-only home / sandbox failures
  }
}

/** Extract top-level `(define name ...)` or `(define (name ...) ...)` names for `,env` & Tab. */
export function extractDefinedNames(src: string): string[] {
  const out: string[] = [];
  const re = /\(\s*define(?:-syntax)?\s+(?:\(\s*([^\s()[\]{}]+)|([^\s()[\]{}]+))/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(src)) !== null) {
    const name = m[1] ?? m[2];
    if (name !== undefined && name !== "") out.push(name);
  }
  return out;
}
