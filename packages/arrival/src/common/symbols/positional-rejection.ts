// positional-rejection — positional sibling of kwargs-rejection.ts's humanizer.
//
// Rosetta's decode gate would otherwise propagate raw ZodError: zod v4's message is
// pretty-printed JSON of .issues — no verb, no argument. Models misread that dump as
// invented constraints. kwargs-rejection solves the named-param shape; this file solves
// positional/variadic (1-indexed arg labels). Local helpers (not imported from kwargs-rejection)
// — each file owns its rejection-string contract.

import { ZodError } from "zod";
import * as z from "../scheme-zod/index.js";
import { AValue } from "../../values/primitives/AValue.js";
import { ADict } from "../../values/primitives/ADict.js";
import { AVector } from "../../values/primitives/AVector.js";
import { APair } from "../../values/primitives/APair.js";
import { AJSObject } from "../../membrane/AJSObject.js";
import { AJSArray } from "../../membrane/AJSArray.js";
import { is_callable_value } from "../../values/value-guards.js";

const PREVIEW_MAX = 60;

function isThenable(v: unknown): boolean {
  return typeof v === "object" && v !== null && typeof (v as { then?: unknown }).then === "function";
}

/** Truncation rule shared with kwargs-rejection / manifold bind (independent copies). */
function previewOf(v: unknown): string {
  if (isThenable(v)) {
    return "#<Promise> (unresolved Promise — await nested Promises inside symbol.rosetta before returning to Scheme)";
  }
  const rendered = JSON.stringify(v) ?? String(v);
  return rendered.length > PREVIEW_MAX ? `${rendered.slice(0, PREVIEW_MAX)}...` : rendered;
}

/** Scheme-visible type word: AValue.kind, else typeof (+ Promise/array/null). */
function kindOf(v: unknown): string {
  if (v instanceof AValue) return v.kind;
  if (isThenable(v)) return "Promise";
  if (Array.isArray(v)) return "array";
  if (v === null) return "null";
  return typeof v;
}

/** Descend a nested validation issue path so leaf errors report the actual offending leaf (e.g. a Promise inside AJSObject). */
function valueAtPath(
  root: unknown,
  segments: readonly PropertyKey[],
): { readonly found: boolean; readonly value: unknown } {
  let cur: unknown = root;
  for (const rawSeg of segments) {
    if (cur === null || typeof cur !== "object" || typeof rawSeg === "symbol") {
      return { found: false, value: undefined };
    }
    const seg = rawSeg;
    const idx = typeof seg === "number" ? seg : /^\d+$/.test(seg) ? Number(seg) : undefined;
    if (cur instanceof ADict) {
      const key = String(seg);
      if (!cur.has(key)) return { found: false, value: undefined };
      cur = cur.get(key);
    } else if (cur instanceof AJSObject) {
      const rec = cur.source as Record<string, unknown>;
      const key = String(seg);
      if (!Object.hasOwn(rec, key)) return { found: false, value: undefined };
      cur = rec[key];
    } else if (cur instanceof AVector) {
      if (idx === undefined || idx < 0 || idx >= cur.__vector__.length) return { found: false, value: undefined };
      cur = cur.__vector__[idx];
    } else if (cur instanceof AJSArray) {
      if (idx === undefined || idx < 0 || idx >= cur.source.length) return { found: false, value: undefined };
      cur = cur.source[idx];
    } else if (cur instanceof APair) {
      if (idx === undefined || idx < 0) return { found: false, value: undefined };
      let node: unknown = cur;
      let rem = idx;
      while (rem > 0 && node instanceof APair) {
        node = node.cdr;
        rem--;
      }
      if (!(node instanceof APair)) return { found: false, value: undefined };
      cur = node.car;
    } else if (Array.isArray(cur)) {
      if (idx === undefined || idx < 0 || idx >= cur.length) return { found: false, value: undefined };
      cur = cur[idx];
    } else {
      const rec = cur as Record<string, unknown>;
      const key = String(seg);
      if (!Object.hasOwn(rec, key)) return { found: false, value: undefined };
      cur = rec[key];
    }
  }
  return { found: true, value: cur };
}

/** JS face for preview — AValue via toJS (callable via print; toJS is reverse-membrane). */
function faceOf(v: unknown): unknown {
  if (v instanceof AValue) {
    if (is_callable_value(v)) return v["arrival/print"]();
    try {
      return v["arrival/toJS"]();
    } catch {
      return String(v);
    }
  }
  return v;
}

/** Declared schema for positional slot argIndex (fixed item or variadic rest). */
function schemaAt(inSchema: unknown, argIndex: number): unknown {
  const def = z.defOf(inSchema);
  if (def?.type !== "tuple") return undefined;
  const items = def.items ?? [];
  return argIndex < items.length ? items[argIndex] : def.rest;
}

function declaredTypeAt(inSchema: unknown, argIndex: number): string {
  const fieldSchema = schemaAt(inSchema, argIndex);
  if (fieldSchema === undefined) return "the declared type";
  return z.lookupName(fieldSchema) ?? z.defOf(fieldSchema)?.type ?? "the declared type";
}

/** One rendered line: `  arg N — <detail>` (1-indexed). Nested path → `arg N.<rest>`. */
function positionalIssueLine(issue: ZodError["issues"][number], args: readonly unknown[], inSchema: unknown): string {
  const argIndex = typeof issue.path[0] === "number" ? issue.path[0] : undefined;
  const label = argIndex === undefined ? "args" : `arg ${argIndex + 1}`;
  const restPath = issue.path.slice(1).map(String).join(".");
  const full = restPath ? `${label}.${restPath}` : label;
  const sentVal = argIndex === undefined ? undefined : args[argIndex];
  const nested = issue.path.length > 1 ? valueAtPath(sentVal, issue.path.slice(1)) : { found: false, value: sentVal };
  const targetVal = nested.found ? nested.value : sentVal;

  if (argIndex !== undefined && issue.path.length === 1 && sentVal === undefined) {
    return `  ${full} — missing (required)`;
  }
  if (issue.code === "invalid_type") {
    return `  ${full} — expected ${issue.expected}, got ${kindOf(targetVal)}: ${previewOf(faceOf(targetVal))}`;
  }
  // invalid_union / custom: name declared type from slot schema. custom is load-bearing —
  // z.lambda / z.listAlike are z.custom; without it every miss is bare "Invalid input".
  if (issue.code === "invalid_union" || issue.code === "custom") {
    if (issue.path.length > 1 && nested.found) {
      const declared = isThenable(targetVal) ? "a resolved Scheme value" : "a valid value";
      return `  ${full} — expected ${declared}, got ${kindOf(targetVal)}: ${previewOf(faceOf(targetVal))}`;
    }
    const declared = argIndex === undefined ? "the declared type" : declaredTypeAt(inSchema, argIndex);
    return `  ${full} — expected ${declared}, got ${kindOf(sentVal)}: ${previewOf(faceOf(sentVal))}`;
  }
  return `  ${full} — ${issue.message}`;
}

/** Format positional/variadic decode rejection into the same head grammar as formatKwargsRejection. */
export function formatPositionalRejection(
  qualifiedName: string,
  error: ZodError,
  args: readonly unknown[],
  inSchema: unknown,
): string {
  const lines = error.issues.map((issue) => positionalIssueLine(issue, args, inSchema));
  const head = qualifiedName === "" ? "arguments rejected" : `${qualifiedName}: arguments rejected`;
  return `${head} — ${lines.length} problem(s):\n${lines.join("\n")}`;
}
