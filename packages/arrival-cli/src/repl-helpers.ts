/**
 * Pure REPL ergonomics helpers:
 * - Tab completion over REPL meta-commands, Scheme special forms, armed capabilities, and
 *   session `define` bindings.
 * - Persistent line history (`~/.arrival_history`, overridable via `ARRIVAL_HISTORY_FILE`).
 * - Inspection formatters for `,env`, `,caps`, and `,prov`.
 */
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { deepProvenance, type EnvCapability, type SchemeValue, type SessionScope } from "@here.build/arrival";

export const REPL_COMMANDS = [
  ",lens",
  ",copy",
  ",env",
  ",caps",
  ",prov",
  ",clear",
  ",reset",
  ",help",
] as const;

const CORE_COMPLETION_SYMBOLS: readonly string[] = [
  "define",
  "lambda",
  "let",
  "let*",
  "letrec",
  "if",
  "cond",
  "case",
  "when",
  "unless",
  "begin",
  "and",
  "or",
  "not",
  "quote",
  "quasiquote",
  "map",
  "filter",
  "fold",
  "for-each",
  "apply",
  "list",
  "cons",
  "car",
  "cdr",
  "append",
  "length",
  "reverse",
  "dict",
  "keys",
  "vals",
  "deep-merge",
  "join-by",
  "vector-chunk",
  "require",
  "try",
  "guard",
];

/** Collect all unique completable names from commands, core forms, capabilities, and scope. */
export function collectCompletions(
  capabilities: readonly EnvCapability[],
  scope: SessionScope,
  userDefines: readonly string[],
): string[] {
  const names = new Set<string>([...REPL_COMMANDS, ...CORE_COMPLETION_SYMBOLS, ...userDefines]);
  // Read live bindings from the session scope when available.
  const scopeAny = scope as unknown as {
    bindings?: Map<string, unknown> | Record<string, unknown>;
    names?: () => Iterable<string>;
  };
  if (typeof scopeAny.names === "function") {
    for (const n of scopeAny.names()) names.add(n);
  } else if (scopeAny.bindings instanceof Map) {
    for (const n of scopeAny.bindings.keys()) names.add(n);
  } else if (scopeAny.bindings && typeof scopeAny.bindings === "object") {
    for (const n of Object.keys(scopeAny.bindings)) names.add(n);
  }
  for (const cap of capabilities) {
    const capAny = cap as unknown as {
      symbolNames?: readonly string[] | (() => Iterable<string>);
      exports?: readonly string[] | (() => Iterable<string>);
    };
    const raw = capAny.symbolNames ?? capAny.exports;
    const syms = typeof raw === "function" ? raw.call(cap) : raw;
    if (syms != null && typeof (syms as Iterable<unknown>)[Symbol.iterator] === "function") {
      for (const sym of syms) {
        if (typeof sym === "string") names.add(sym);
      }
    }
  }
  return [...names].sort();
}

const DELIM_RE = /[\s()[\]{}"'`,;]/;

export interface CompletionResult {
  readonly nextLine: string;
  readonly nextCursor: number;
  readonly matches: readonly string[];
}

function longestCommonPrefix(items: readonly string[]): string {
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

/** Complete the identifier prefix ending at `cursor`. */
export function completeAtCursor(
  line: string,
  cursor: number,
  candidates: readonly string[],
): CompletionResult | null {
  let start = cursor;
  while (start > 0 && !DELIM_RE.test(line[start - 1]!)) {
    start -= 1;
  }
  const prefix = line.slice(start, cursor);
  if (prefix === "") return null;

  const matches = candidates.filter((c) => c.startsWith(prefix));
  if (matches.length === 0) return null;

  const replacement = matches.length === 1 ? matches[0]! : longestCommonPrefix(matches);
  if (replacement.length <= prefix.length) {
    return { nextLine: line, nextCursor: cursor, matches };
  }
  const nextLine = line.slice(0, start) + replacement + line.slice(cursor);
  return {
    nextLine,
    nextCursor: start + replacement.length,
    matches,
  };
}

/** Best single inline ghost completion suffix for the current prefix, or `""`. */
export function ghostSuffix(line: string, cursor: number, candidates: readonly string[]): string {
  if (cursor !== line.length || line.length === 0) return "";
  let start = cursor;
  while (start > 0 && !DELIM_RE.test(line[start - 1]!)) start -= 1;
  const prefix = line.slice(start, cursor);
  if (prefix.length < 2) return "";
  const hit = candidates.find((c) => c.startsWith(prefix) && c.length > prefix.length);
  return hit === undefined ? "" : hit.slice(prefix.length);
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
