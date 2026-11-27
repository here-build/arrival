/**
 * Static analysis of a Handlebars template: walks the AST and emits a
 * required-shape tree that the call-site dispatcher uses to validate input
 * and to decide whether the template has a single "named" input slot.
 *
 *   {{name}}           → root has field `name`
 *   {{user.name}}      → root has field `user` whose field `name` exists
 *   {{#each items}}    → root has field `items` (array); inside the block,
 *     {{this}}           paths apply to the element type
 *     {{name}}
 *   {{/each}}
 *   {{#if cond}}…{{/if}} → `cond` exists; body still in outer scope
 *   {{#with x.y}}…       → body is in scope of `x.y`
 *
 * Partials, sub-expressions (helpers with args), and `@` data variables are
 * ignored for the purpose of structure inference.
 */
import Handlebars from "handlebars";

/** Structural slice of a Handlebars runtime so `.d.ts` consumers don't require `@types`/module `handlebars` when optional peer is absent. */
export interface HandlebarsRuntime {
  parse(input: string): unknown;
  compile(input: string, options?: { noEscape?: boolean }): (context: unknown) => string;
}

/** Isolated Handlebars environment shared across analyze + compile — prevents user code
 *  or host mutations on the global `Handlebars` singleton from leaking into Arrival templates. */
export const hbs: HandlebarsRuntime = Handlebars.create();

export type Shape =
  | { kind: "any"; optional?: boolean }
  | { kind: "array"; element: Shape; optional?: boolean }
  | { kind: "object"; fields: Map<string, Shape>; optional?: boolean };

export interface TemplateInfo {
  /** Required input structure inferred from the template. */
  shape: Shape;
  /** When the template's root has exactly one field — its name. Used by the
   *  call-site dispatcher to wrap a single primitive arg as `{name: arg}`. */
  singleVarName: string | null;
  /** Top-level field names mentioned at the root scope (in order of first use). */
  rootFields: string[];
}

const KNOWN_BLOCK_HELPERS = new Set(["if", "unless", "each", "with"]);

interface HbsNode {
  type: string;
  [k: string]: unknown;
}

/** Mutable slot reference into a parent Shape (field Map entry, array element, or root)
 *  so nested blocks (`#each`, `#with`) upgrade `"any"` → `"object"`/`"array"` IN PLACE. */
interface ScopeRef {
  get(): Shape;
  set(next: Shape): void;
}

function asNode(n: unknown): HbsNode {
  return n as HbsNode;
}

function objShape(optional = false): Extract<Shape, { kind: "object" }> {
  return { kind: "object", fields: new Map(), optional };
}
function anyShape(optional = false): Extract<Shape, { kind: "any" }> {
  return { kind: "any", optional };
}

function fieldRef(fields: Map<string, Shape>, key: string, defaultOptional: boolean): ScopeRef {
  return {
    get: () => fields.get(key) ?? anyShape(defaultOptional),
    set: (next) => {
      fields.set(key, next);
    },
  };
}

function arrayElementRef(arr: Extract<Shape, { kind: "array" }>): ScopeRef {
  return {
    get: () => arr.element,
    set: (next) => {
      arr.element = next;
    },
  };
}

function ensureObject(ref: ScopeRef, optional = false): Map<string, Shape> {
  const cur = ref.get();
  if (cur.kind === "object") {
    if (cur.optional && !optional) cur.optional = false;
    return cur.fields;
  }
  if (cur.kind === "array") {
    return ensureObject(arrayElementRef(cur), optional);
  }
  const made = objShape(optional);
  ref.set(made);
  return made.fields;
}

/**
 * Add a required path to a shape slot. Required wins over optional on existing nodes.
 */
function addPath(ref: ScopeRef, path: string[], optional = false): void {
  if (path.length === 0) return;
  let curRef = ref;
  for (let i = 0; i < path.length; i++) {
    const key = path[i]!;
    const last = i === path.length - 1;
    const fields = ensureObject(curRef, optional);
    const existing = fields.get(key);
    if (last) {
      if (!existing) fields.set(key, anyShape(optional));
      else if (existing.optional && !optional) existing.optional = false;
      return;
    }
    if (existing) {
      if (existing.optional && !optional) existing.optional = false;
      curRef = existing.kind === "array" ? arrayElementRef(existing) : fieldRef(fields, key, optional);
    } else {
      const next = objShape(optional);
      fields.set(key, next);
      curRef = fieldRef(fields, key, optional);
    }
  }
}

/** Mark a path (or current slot when `path` is empty, e.g. `{{#each this}}`) as an array,
 *  and return a mutable ScopeRef pointing directly to the array's element shape slot. */
function addArrayPath(ref: ScopeRef, path: string[], optional = false): ScopeRef {
  if (path.length === 0) {
    const cur = ref.get();
    if (cur.kind === "array") {
      if (cur.optional && !optional) cur.optional = false;
      return arrayElementRef(cur);
    }
    const arr: Extract<Shape, { kind: "array" }> = { kind: "array", element: anyShape(), optional };
    ref.set(arr);
    return arrayElementRef(arr);
  }
  let curRef = ref;
  for (let i = 0; i < path.length - 1; i++) {
    const fields = ensureObject(curRef, optional);
    const key = path[i]!;
    const existing = fields.get(key);
    if (!existing || existing.kind === "any") {
      fields.set(key, objShape(optional));
    } else if (existing.optional && !optional) {
      existing.optional = false;
    }
    const next = fields.get(key)!;
    curRef = next.kind === "array" ? arrayElementRef(next) : fieldRef(fields, key, optional);
  }
  const fields = ensureObject(curRef, optional);
  const last = path.at(-1)!;
  const existing = fields.get(last);
  if (existing?.kind === "array") {
    if (existing.optional && !optional) existing.optional = false;
    return arrayElementRef(existing);
  }
  const arr: Extract<Shape, { kind: "array" }> = { kind: "array", element: anyShape(), optional };
  fields.set(last, arr);
  return arrayElementRef(arr);
}

/** Resolve a mutable ScopeRef for `{{#with ...}}` so nested statements upgrade the
 *  target slot inside its owning container Map or array element. */
function descendPath(ref: ScopeRef, path: string[], optional = false): ScopeRef {
  let curRef = ref;
  for (const seg of path) {
    const fields = ensureObject(curRef, optional);
    const existing = fields.get(seg);
    if (!existing) {
      fields.set(seg, anyShape(optional));
    } else if (existing.optional && !optional) {
      existing.optional = false;
    }
    curRef = fieldRef(fields, seg, optional);
  }
  return curRef;
}

/**
 * Recursive walker. `scope` is the mutable ScopeRef that `{{path}}` references attach to.
 * `optional` is true when inside `{{#if}}` / `{{#unless}}` bodies.
 */
function walkProgram(program: unknown, scope: ScopeRef, root: ScopeRef, rootFields: string[], optional = false): void {
  if (!program) return;
  const body = (program as { body?: unknown[] }).body ?? [];
  for (const stmt of body) walkStatement(stmt, scope, root, rootFields, optional);
}

function pathParts(node: unknown): { parts: string[]; data: boolean; isSelf: boolean } {
  const n = asNode(node);
  if (n.type !== "PathExpression") return { parts: [], data: false, isSelf: false };
  const parts = (n.parts as string[] | undefined) ?? [];
  const data = Boolean(n.data);
  const original = n.original;
  const isSelf = !data && parts.length === 0 && (original === "this" || original === ".");
  return { parts, data, isSelf };
}

function trackRootField(scope: ScopeRef, root: ScopeRef, rootFields: string[], parts: string[]): void {
  if (scope === root && parts.length > 0 && !rootFields.includes(parts[0]!)) {
    rootFields.push(parts[0]!);
  }
}

function walkStatement(stmt: unknown, scope: ScopeRef, root: ScopeRef, rootFields: string[], optional = false): void {
  const n = asNode(stmt);
  switch (n.type) {
    case "MustacheStatement": {
      const { parts, data } = pathParts(n.path);
      if (data || parts.length === 0) return; // @index/@key or {{this}}
      addPath(scope, parts, optional);
      trackRootField(scope, root, rootFields, parts);
      return;
    }
    case "BlockStatement": {
      const helperName = (asNode(n.path).original as string | undefined) ?? "";
      const blockArg = Array.isArray(n.params) ? n.params[0] : null;
      const { parts, isSelf } = pathParts(blockArg);

      if (KNOWN_BLOCK_HELPERS.has(helperName) && (parts.length > 0 || isSelf)) {
        trackRootField(scope, root, rootFields, parts);
        if (helperName === "each") {
          const elementScope = addArrayPath(scope, parts, optional);
          walkProgram(n.program, elementScope, root, rootFields, optional);
          if (n.inverse) walkProgram(n.inverse, scope, root, rootFields, optional);
          return;
        }
        if (helperName === "with") {
          addPath(scope, parts, optional);
          const withScope = parts.length === 0 ? scope : descendPath(scope, parts, optional);
          walkProgram(n.program, withScope, root, rootFields, optional);
          if (n.inverse) walkProgram(n.inverse, scope, root, rootFields, optional);
          return;
        }
        // #if / #unless: the gated path is optional, and so is every path
        // mentioned inside the body — at render time, the body only fires
        // when the gate is truthy, so its references are conditional.
        addPath(scope, parts, true);
        walkProgram(n.program, scope, root, rootFields, true);
        if (n.inverse) walkProgram(n.inverse, scope, root, rootFields, true);
        return;
      }
      // Unknown helper — best effort: treat params as required paths in scope.
      for (const p of (n.params as unknown[]) ?? []) {
        const { parts: pp, data } = pathParts(p);
        if (!data && pp.length > 0) {
          addPath(scope, pp, optional);
          trackRootField(scope, root, rootFields, pp);
        }
      }
      walkProgram(n.program, scope, root, rootFields, optional);
      if (n.inverse) walkProgram(n.inverse, scope, root, rootFields, optional);
      return;
    }
    default:
      return;
  }
}

export function analyzeTemplate(source: string): TemplateInfo {
  const ast = hbs.parse(source);
  let root: Shape = objShape();
  const rootRef: ScopeRef = {
    get: () => root,
    set: (next) => {
      root = next;
    },
  };
  const rootFields: string[] = [];
  walkProgram(ast, rootRef, rootRef, rootFields);
  return {
    shape: rootRef.get(),
    rootFields,
    singleVarName: rootFields.length === 1 ? rootFields[0]! : null,
  };
}

// ── runtime validator ──────────────────────────────────────────────────

/**
 * Verify `value` satisfies the required `shape`. Errors return a human-
 * readable path (e.g. `user.name`, `items[2].name`).
 */
export function validateShape(shape: Shape, value: unknown, path = ""): { ok: true } | { ok: false; message: string } {
  // Optional + absent → no constraint. Optional + present still must match
  // the inner shape (e.g. if the field is supplied, an array stays an array).
  if (value === undefined && shape.optional) return { ok: true };
  if (shape.kind === "any") {
    if (value === undefined) return err(path || "(root)", "is missing");
    return { ok: true };
  }
  if (shape.kind === "array") {
    if (!Array.isArray(value)) return err(path || "(root)", `expected array, got ${typeName(value)}`);
    for (let i = 0; i < value.length; i++) {
      const r = validateShape(shape.element, value[i], `${path || "(root)"}[${i}]`);
      if (!r.ok) return r;
    }
    return { ok: true };
  }
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return err(path || "(root)", `expected object, got ${typeName(value)}`);
  }
  for (const [key, sub] of shape.fields) {
    const child = (value as Record<string, unknown>)[key];
    const r = validateShape(sub, child, path ? `${path}.${key}` : key);
    if (!r.ok) return r;
  }
  return { ok: true };
}

/**
 * Failsafe coercion, applied before validation/render: a field whose template
 * shape is `array` but whose value is nil-like (per `isNilLike`) becomes `[]`.
 *
 * The gap it closes is cross-language: a NON-empty scheme list crosses the rosetta
 * membrane as a JS array, but an EMPTY one crosses as `nil` (in scheme, the empty
 * list and nil are the same entity), so `toJS` can't know to make it `[]`.
 * Without this, `{{#each xs}}` over a legitimately-empty collection fails the
 * array check instead of rendering nothing. Recurses into object fields and array
 * elements; a non-nil wrong-typed value is left untouched for `validateShape` to
 * report (so real mistakes still surface).
 */
export function coerceShape(shape: Shape, value: unknown, isNilLike: (v: unknown) => boolean): unknown {
  if (shape.kind === "array") {
    if (isNilLike(value)) return [];
    if (Array.isArray(value)) return value.map((el) => coerceShape(shape.element, el, isNilLike));
    return value;
  }
  if (shape.kind === "object") {
    if (value === null || typeof value !== "object" || Array.isArray(value)) return value;
    const out: Record<string, unknown> = { ...(value as Record<string, unknown>) };
    for (const [key, sub] of shape.fields) out[key] = coerceShape(sub, out[key], isNilLike);
    return out;
  }
  return value;
}

function typeName(v: unknown): string {
  if (v === null) return "null";
  if (Array.isArray(v)) return "array";
  return typeof v;
}

function err(path: string, msg: string): { ok: false; message: string } {
  return { ok: false, message: `${path} ${msg}` };
}
