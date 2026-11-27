/**
 * Compile + run Handlebars templates (JS plane). Shared by the capability verbs
 * and the pure `/handlebars/runtime` export mercury emits against.
 */
import { ANil } from "@here.build/arrival";
import { LRUCache } from "lru-cache";
import invariant from "tiny-invariant";

import { analyzeTemplate, coerceShape, hbs, type TemplateInfo, validateShape } from "./template-analyze.js";

export type TemplateRenderFn = (context: unknown) => string;

/** Opaque handle wrapping a compiled Handlebars template and its analyzed shape.
 *  Stamped as an interop boundary so Scheme cannot inspect `:info` or `:render`. */
export class CompiledTemplate {
  constructor(
    readonly render: TemplateRenderFn,
    readonly info: TemplateInfo,
  ) {}
}

Object.defineProperty(CompiledTemplate, Symbol.for("scheme:interop-boundary"), { value: true });

/**
 * Pure bounded memo: `source` → compiled template. `compileTemplate` is also reached
 * from the pure `/handlebars/runtime` export with no RunContext in sight.
 */
const TEMPLATE_CACHE_LIMIT = 256;
const TEMPLATE_CACHE = new LRUCache<string, CompiledTemplate>({ max: TEMPLATE_CACHE_LIMIT });

export function asCompiledTemplate(v: unknown): CompiledTemplate {
  invariant(v instanceof CompiledTemplate, "expected a compiled template handle (from handlebars/parse)");
  return v;
}

export function compileTemplate(source: string): CompiledTemplate {
  const cached = TEMPLATE_CACHE.get(source);
  if (cached !== undefined) return cached;
  const compiled = new CompiledTemplate(hbs.compile(source, { noEscape: true }), analyzeTemplate(source));
  TEMPLATE_CACHE.set(source, compiled);
  return compiled;
}

const isPrimitiveLike = (v: unknown): boolean =>
  v === null ||
  v === undefined ||
  Array.isArray(v) ||
  typeof v === "string" ||
  typeof v === "number" ||
  typeof v === "boolean";

const isDictLike = (v: unknown): v is Record<string, unknown> =>
  v !== null && typeof v === "object" && !Array.isArray(v);

function typeName(v: unknown): string {
  if (v === null) return "null";
  if (Array.isArray(v)) return "array";
  return typeof v;
}

/**
 * Build the input dict from call-site args:
 *   1. (template dict) — single dict arg
 *   2. (template primitive) — single primitive + single-var template
 *   3. (template k1 v1 k2 v2 …) — alternating key/value
 */
export function resolveTemplateInput(args: unknown[], info: TemplateInfo): Record<string, unknown> {
  invariant(args.length > 0, "template: expected at least one argument");
  if (args.length === 1) {
    const a = args[0];
    if (isDictLike(a)) return a;
    if (isPrimitiveLike(a)) {
      invariant(
        !!info.singleVarName,
        () =>
          `template: single primitive arg passed to a template with ${info.rootFields.length} fields ` +
          `(${info.rootFields.join(", ")}); either pass a dict, or use alternating keyword/value args`,
      );
      return { [info.singleVarName]: a };
    }
    throw new Error(`template: unsupported single-arg type ${typeName(a)}`);
  }
  invariant(
    args.length % 2 === 0,
    () => `template: expected even number of args (alternating key/value), got ${args.length}`,
  );
  const fieldSet = new Set(info.rootFields);
  const out: Record<string, unknown> = {};
  for (let i = 0; i < args.length; i += 2) {
    const k = args[i];
    if (typeof k !== "string") {
      throw new TypeError(`template: key at position ${i} is not a string (got ${typeName(k)})`);
    }
    invariant(
      info.rootFields.length === 0 || fieldSet.has(k),
      () => `template: unknown field "${k}"; template root fields are: ${info.rootFields.join(", ")}`,
    );
    out[k] = args[i + 1];
  }
  return out;
}

/** Nil-like for the array→`[]` failsafe (scheme empty list / null / undefined). */
const isNilLike = (v: unknown): boolean => v == null || v instanceof ANil;

export function runCompiledTemplate(tm: CompiledTemplate, args: unknown[]): string {
  const data = coerceShape(tm.info.shape, resolveTemplateInput(args, tm.info), isNilLike);
  const ok = validateShape(tm.info.shape, data);
  if (!ok.ok) throw new Error(`template input mismatch: ${ok.message}`);
  return tm.render(data);
}

export function renderTemplateCall(source: string, args: unknown[]): string {
  return runCompiledTemplate(compileTemplate(source), args);
}
