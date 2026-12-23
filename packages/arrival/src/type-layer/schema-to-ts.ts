// schema-to-ts — the HARVEST: a scheme-zod schema (and an AEntity's normalized
// input/output) → a TypeScript type-STRING. `signatureOf` feeds the lens's ambient
// prelude (prelude.ts, one arrow per grant tool); `printType`/`sTagToTsType` are the
// standalone schema and schema-DSL-tag printers.
//
// Three layers:
//
//   1. printType(schema) — one zod schema → its TS type-string. Wraps zod-to-ts
//      (`zodToTs` + `printNode`) with io:"output" (a CODEC prints its DECODED JS side:
//      z.string → "string", z.exact → "number" — exact is a safe-integer ratio of
//      `number`s, never bigint) plus the instanceof override. Output is one line.
//
//   2. instanceof OVERRIDE — scheme-identity primitives (z.pair / z.schemeString /
//      z.lambda / …) are "custom" to zod and UNREPRESENTABLE by default.
//      `scheme-zod.ts`'s `lookupName(schema)` resolves by identity to a canonical NAME;
//      IMAGE_BY_NAME maps that name to the TS image. This file keeps no class-name or
//      schema-identity recognition tables — a new scheme-zod primitive needs ONE entry in
//      scheme-zod.ts's NAMES map, plus (if not the robust `unknown` default) one
//      IMAGE_BY_NAME entry here.
//
//   3. signatureOf(def) — args-vector → function-signature composer. Contract normalizes
//      to ONE schema per side (z.tuple for positional, array-ish for variadic /
//      multiple-values — symbol.ts normalizeVector):
//        input  z.tuple([A,B]) → "(a: A, b: B)"; z.array(T) → "(...args: T[])"
//        output z.tuple([R]) → "R"; z.tuple([A,B]) → "[A, B]"; z.array(T) → "T[]"
//        rosetta is implicitly ASYNC (bake awaits) → Promise<…>; native is sync.

import * as z from "../common/scheme-zod/index.js";
import { tagToJsonSchema } from "../common/schema-tag.js";
import type { AEntity } from "../common/symbols/_bake.js";

// Keyed by the canonical NAME `lookupName()` returns — NOT class-name-string, NOT
// schema-object-identity. scheme-zod.ts owns identity; this file only knows how to PRINT
// a given name.
const IMAGE_BY_NAME: ReadonlyMap<string, string> = new Map<string, string>([
  // no "pair" — `z.pair` is named "cons"; prints via named-generic pre-check as Tuple<…>
  ["string", "string"],
  ["foldName", "string"],
  ["exact", "number"],
  ["inexact", "number"],
  ["number", "number"],
  ["bigint", "number"],
  ["looseNumber", "number"],
  ["looseAnyNumber", "number"],
  ["symbol", "string"],
  ["bytevector", "Uint8Array"],
  ["nil", "null"],
  ["boolean", "boolean"],
  ["char", "string"],
  ["schemeValue", "SchemeValue"],
  ["dynamic", "unknown"],
  ["lambda", "(...args: unknown[]) => unknown"],
  ["undefinedResult", "void"], // R7RS "unspecified" → void
]);

const VALID_IDENT = /^[A-Za-z_$][A-Za-z0-9_$]*$/;

function formatPropKey(key: string): string {
  return VALID_IDENT.test(key) ? key : JSON.stringify(key);
}

function wrapForArray(t: string): string {
  return t.includes(" | ") || t.includes(" & ") || t.includes(" => ") ? `(${t})` : t;
}

function descriptionOf(schema: unknown): string | undefined {
  if (!schema || typeof schema !== "object") return undefined;
  const s = schema as { description?: unknown; meta?: () => { description?: unknown } | undefined };
  if (typeof s.description === "string" && s.description.length > 0) return s.description;
  const m = typeof s.meta === "function" ? s.meta() : undefined;
  return typeof m?.description === "string" && m.description.length > 0 ? m.description : undefined;
}

interface RawZodDef {
  readonly type?: string;
  readonly innerType?: z.ZodTypeAny;
  readonly in?: z.ZodTypeAny;
  readonly out?: z.ZodTypeAny;
  readonly element?: z.ZodTypeAny;
  readonly items?: readonly z.ZodTypeAny[];
  readonly rest?: z.ZodTypeAny | null;
  readonly options?: readonly z.ZodTypeAny[];
  readonly left?: z.ZodTypeAny;
  readonly right?: z.ZodTypeAny;
  readonly shape?: Record<string, z.ZodTypeAny>;
  readonly catchall?: z.ZodTypeAny;
  readonly keyType?: z.ZodTypeAny;
  readonly valueType?: z.ZodTypeAny;
  readonly values?: readonly unknown[];
  readonly entries?: Record<string, unknown>;
  readonly getter?: () => z.ZodTypeAny;
}

function rawDefOf(schema: unknown): RawZodDef | undefined {
  return (schema as { _zod?: { def?: RawZodDef } } | undefined)?._zod?.def;
}

function formatLiteral(v: unknown): string {
  if (typeof v === "string") return JSON.stringify(v);
  if (typeof v === "bigint") return `${v}n`;
  if (v === null) return "null";
  if (v === undefined) return "undefined";
  return String(v);
}

function renderZodType(schema: z.ZodTypeAny, seen: WeakSet<object>): string {
  // Named-generic pre-check — MUST fire before pipe/codec unwrapping.
  const element = z.lookupCollectionElement(schema);
  if (element !== undefined) {
    const name = z.lookupName(schema);
    if (name === "list" && !Array.isArray(element)) {
      return `List<${renderZodType(element as z.ZodTypeAny, seen)}>`;
    }
    if (name === "cons" && Array.isArray(element)) {
      const [carE, cdrE] = element as readonly [z.ZodTypeAny, z.ZodTypeAny];
      return `Tuple<${renderZodType(carE, seen)}, ${renderZodType(cdrE, seen)}>`;
    }
  }

  // Registered vocabulary name → its image.
  const name = z.lookupName(schema);
  if (name !== undefined) {
    const image = IMAGE_BY_NAME.get(name);
    if (image !== undefined) return image;
  }

  const def = rawDefOf(schema);
  if (!def?.type) return "unknown";

  switch (def.type) {
    case "pipe":
      return def.out ? renderZodType(def.out, seen) : "unknown";
    case "string":
    case "string_format":
      return "string";
    case "number":
    case "int":
    case "nan":
      return "number";
    case "bigint":
      return "bigint";
    case "boolean":
      return "boolean";
    case "symbol":
      return "symbol";
    case "undefined":
      return "undefined";
    case "void":
      return "void";
    case "null":
      return "null";
    case "any":
      return "any";
    case "unknown":
    case "custom":
    case "transform":
      return "unknown";
    case "never":
      return "never";
    case "date":
      return "Date";
    case "literal":
      return (def.values ?? []).map(formatLiteral).join(" | ") || "never";
    case "enum": {
      const vals = def.entries ? Object.values(def.entries) : [];
      return vals.map(formatLiteral).join(" | ") || "never";
    }
    case "optional": {
      if (!def.innerType) return "undefined";
      const inner = renderZodType(def.innerType, seen);
      return `${inner.includes(" | ") ? `(${inner})` : inner} | undefined`;
    }
    case "nullable": {
      if (!def.innerType) return "null";
      const inner = renderZodType(def.innerType, seen);
      return `${inner.includes(" | ") ? `(${inner})` : inner} | null`;
    }
    case "default":
    case "prefault":
    case "catch":
    case "nonoptional":
    case "readonly":
    case "branded":
      return def.innerType ? renderZodType(def.innerType, seen) : "unknown";
    case "promise":
      return def.innerType ? `Promise<${renderZodType(def.innerType, seen)}>` : "Promise<unknown>";
    case "array":
      return def.element ? `${wrapForArray(renderZodType(def.element, seen))}[]` : "unknown[]";
    case "tuple": {
      const parts = (def.items ?? []).map((item) => renderZodType(item, seen));
      if (def.rest != null) {
        parts.push(`...${wrapForArray(renderZodType(def.rest, seen))}[]`);
      }
      return `[${parts.join(", ")}]`;
    }
    case "union":
    case "discriminatedUnion":
      return (def.options ?? []).map((opt) => renderZodType(opt, seen)).join(" | ") || "never";
    case "intersection": {
      const l = def.left ? renderZodType(def.left, seen) : "unknown";
      const r = def.right ? renderZodType(def.right, seen) : "unknown";
      const wl = l.includes(" | ") ? `(${l})` : l;
      const wr = r.includes(" | ") ? `(${r})` : r;
      return `${wl} & ${wr}`;
    }
    case "record": {
      const k = def.keyType ? renderZodType(def.keyType, seen) : "string";
      const v = def.valueType ? renderZodType(def.valueType, seen) : "unknown";
      return `Record<${k}, ${v}>`;
    }
    case "map": {
      const k = def.keyType ? renderZodType(def.keyType, seen) : "unknown";
      const v = def.valueType ? renderZodType(def.valueType, seen) : "unknown";
      return `Map<${k}, ${v}>`;
    }
    case "set": {
      const v = def.valueType ? renderZodType(def.valueType, seen) : "unknown";
      return `Set<${v}>`;
    }
    case "object": {
      const shape = def.shape ?? {};
      const members: string[] = [];
      for (const [k, field] of Object.entries(shape)) {
        const fDef = rawDefOf(field);
        const isOpt = fDef?.type === "optional";
        const desc = descriptionOf(field) ?? (isOpt ? descriptionOf(fDef?.innerType) : undefined);
        const doc = desc !== undefined ? `/** ${desc.replaceAll("*/", "*\\/")} */ ` : "";
        const fieldType = renderZodType(field, seen);
        members.push(`${doc}${formatPropKey(k)}${isOpt ? "?" : ""}: ${fieldType}`);
      }
      if (def.catchall !== undefined) {
        members.push(`[x: string]: ${renderZodType(def.catchall, seen)}`);
      }
      return members.length === 0 ? "{}" : `{ ${members.join("; ")} }`;
    }
    case "lazy": {
      if (seen.has(schema)) return "unknown";
      seen.add(schema);
      try {
        return def.getter ? renderZodType(def.getter(), seen) : "unknown";
      } finally {
        seen.delete(schema);
      }
    }
    default:
      return "unknown";
  }
}

/**
 * Print one scheme-zod schema as a single-line TypeScript type-string.
 *
 * Codecs print their DECODED (output) side (`io: "output"`): z.string → "string",
 * z.exact → "number" (safe-integer ratio of `number`s — never a real bigint).
 * instanceof primitives print via `IMAGE_BY_NAME` (`z.pair` → `Tuple<SchemeValue, SchemeValue>`).
 * Compounds compose (`z.object` → `{ k: T; … }`, `z.array` → `T[]`, `z.tuple` → `[A, B]`, `z.union` → `A | B`).
 */
export function printType(schema: z.ZodTypeAny): string {
  return renderZodType(schema, new WeakSet());
}

/**
 * Zod prints `additionalProperties: false` objects with a trailing
 * `[x: string]: never` index. That is faithful to closed JSON Schema, but in the
 * type lens it is hover noise: structural `{ a: string }` already rejects unknown
 * keys on read, and the never-index creates ugly unions with open dict literals
 * (`{ summary; key-points: string[] } | { summary; key-points: never[]; [x: string]: never }`).
 * Strip it for lens-facing schema→TS (prompt faces, etc.).
 */
function stripClosedNeverIndex(tsType: string): string {
  return tsType
    .replaceAll(/;\s*\[x: string\]:\s*never/g, "")
    .replaceAll(/\{\s*\[x: string\]:\s*never;\s*/g, "{ ")
    .replaceAll(/\[x: string\]:\s*never;\s*/g, "");
}

/**
 * Print an s/* schema-DSL TAG (`tagToJsonSchema`'s own input shape — e.g.
 * `["object", ["summary", "string", "a one-line summary"]]`) as a TS type string —
 * the STATIC projection `env/schema/schema.ts`'s header promises alongside the runtime one
 * (`tagToJsonSchema` → `z.fromJSONSchema`, the validator). Routes through the SAME
 * JSON Schema lowering and the SAME zod reconstruction the runtime validator uses, so
 * this can never disagree with what a tag actually validates as. Never throws — a
 * malformed or unrepresentable tag degrades to "unknown" (the harvest's total-coverage
 * posture, matching `signatureOf`'s own catch-all).
 */
export function sTagToTsType(tag: unknown): string {
  try {
    return stripClosedNeverIndex(
      printType(z.fromJSONSchema(tagToJsonSchema(tag) as Parameters<typeof z.fromJSONSchema>[0])),
    );
  } catch {
    return "unknown";
  }
}

// signatureOf — vector → function-signature composer.
// Reads AEntity's NORMALIZED in/out (one schema per side, symbol.ts normalizeVector):
// z.tuple for positional, array-ish for variadic / multiple-values.

interface TupleDef {
  type: "tuple";
  items: readonly z.ZodTypeAny[];
  rest?: z.ZodTypeAny | null;
}
interface ArrayDef {
  type: "array";
  element: z.ZodTypeAny;
}

function zodDef(schema: z.ZodTypeAny): { type?: string } & Partial<TupleDef> & Partial<ArrayDef> {
  return (schema as { _zod?: { def?: unknown } })._zod?.def as never;
}

/** Spreadsheet-style positional parameter names: a, b, … z, a1, b1, … */
function paramName(i: number): string {
  const letter = String.fromCharCode(97 + (i % 26));
  const wrap = Math.floor(i / 26);
  return wrap === 0 ? letter : letter + String(wrap);
}

/** The PARAMETER LIST from a normalized input schema. A z.tuple → "(a: A, b: B)"
 *  (its items, named positionally; empty → "()"); an array-ish schema → a variadic
 *  rest param "(...args: T[])". */
function paramList(input: z.ZodTypeAny): string {
  const def = zodDef(input);
  if (def.type === "tuple") {
    const items = def.items ?? [];
    const params = items.map((item, i) => `${paramName(i)}: ${printType(item)}`);
    // A variadic tail (z.tuple([...], rest)) → a trailing rest param. A ZERO-item tuple+rest
    // (e.g. `{input: [], inputRest: z.dynamic}`) has no fixed prefix at all — structurally the
    // same "purely variadic" shape as the array-ish branch below, so it gets the same "args"
    // name; only a genuine fixed-head-plus-tail earns the "rest" name.
    if (def.rest != null) params.push(`...${items.length === 0 ? "args" : "rest"}: ${printType(def.rest)}[]`);
    return `(${params.join(", ")})`;
  }
  if (def.type === "array" && def.element != null) {
    return `(...args: ${printType(def.element)}[])`;
  }
  // Any other single schema as the whole input vector: one positional arg.
  return `(a: ${printType(input)})`;
}

/** The RETURN TYPE from a normalized output schema. A 1-tuple → bare "R" (single
 *  value); an n-tuple → "[A, B]" (multiple-values); an array-ish schema → "T[]"
 *  (variadic values). */
function returnType(output: z.ZodTypeAny): string {
  const def = zodDef(output);
  if (def.type === "tuple") {
    const items = def.items ?? [];
    if (def.rest == null && items.length === 0) {
      return "void";
    }
    if (def.rest == null && items.length === 1) {
      // 1-tuple output = the impl returns a SINGLE value (symbol.ts isSingleOutput).
      return printType(items[0]!);
    }
    // n-tuple (or variadic tuple) = the multiple-values vector.
    return printType(output);
  }
  return printType(output);
}

/**
 * Compose the full ".d.ts member" arrow signature for a baked AEntity.
 *
 *   native  → "(a: A, b: B) => R"            (sync; impl works on scheme values)
 *   rosetta → "(a: A, b: B) => Promise<R>"   (bake awaits → implicitly async)
 *   door    → "never"                         (an omitted verb; not callable)
 *
 * A 1-tuple output collapses to a bare return; an n-tuple becomes a
 * multiple-values "[A, B]"; a variadic input becomes "(...args: T[])".
 */
export function signatureOf(def: AEntity): string {
  // door = omitted verb (not callable); keyword = special-form syntax; macro / define-syntax
  // = a non-evaluating transformer (syntax, not a value-level callable — a `symbol.defineSyntax`
  // body's "free variables" name the EXPANSION env, a categorically different story from a
  // value-level callable's argument list). None carries an in/out codec surface, so all print
  // as `never` until the type-lens grows a dedicated syntax representation.
  if (def.kind === "door" || def.kind === "keyword" || def.kind === "macro" || def.kind === "define-syntax") {
    return "never";
  }
  // A `symbol.value` raw DATA binding carries no contract at all — nothing to derive a
  // signature from (the value is host-supplied, its shape undeclared). Loose by design.
  if (def.kind === "value") return "unknown";
  // Author-asserted `type` override (Contract.type on native/rosetta/sequence/define, or
  // TaglessGuardSymbolDef.type on type-predicate guards). Present ⇒ final for the harvest;
  // absent ⇒ derive from in/out. `"type" in def` so pure-tagless (no field) falls through.
  if ("type" in def && def.type !== undefined) return def.type;
  try {
    // A `symbol.define` CONSTANT (`callable: false`) is a plain VALUE, not a call
    // boundary — harvests as its bare return type (`declare const x: T;`), never an
    // arrow (`in`/`out` still normalize to the 0-ary-procedure convention, so
    // `paramList(def.in)` would print a spurious `()` param list for it).
    if (def.kind === "define" && !def.callable) return returnType(def.out);
    const params = paramList(def.in);
    const ret = returnType(def.out);
    // Only "rosetta" is a genuine JS-membrane crossing (async by construction); every
    // other kind — including "define", a scheme-face contour like "native"/"sequence"/
    // "tagless" (its JS impl happens to await internally, but that's an implementation
    // detail of the validating wrapper, not a membrane crossing) — harvests SYNC.
    const wrapped = def.kind === "rosetta" ? `Promise<${ret}>` : ret;
    return `${params} => ${wrapped}`;
  } catch {
    // TOTAL HARVEST: an unrepresentable schema must NEVER collapse typed mode — degrade this
    // ONE symbol to a loose arrow (it just isn't narrowed; its slots stay Σ-only), never throw.
    return "(...args: unknown[]) => unknown";
  }
}
