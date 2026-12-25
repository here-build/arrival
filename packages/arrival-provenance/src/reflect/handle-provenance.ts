// handle-provenance.ts — the why/where/how/dag trichotomy+ (and the forward `blast`) over a ResultHandle.
//
// They project ONE `buildSlice(trace, outputNode)` / `traceToFlowGraph(trace)` — the
// Buneman/Green–Tannen provenance classification. They are ASYNC because the trace is the TELEOLOGICAL
// view, built lazily by a replay-bound re-run on first ask (`handle.teleological()`). If that re-run
// is too large to trace, `teleological()` throws a "provenance unavailable" door — the handle's VALUE
// is unaffected, so discovery keeps operating on the data.

import { deepProvenance, parseSync } from "@here.build/arrival";
import {
  FrozenMints,
  ReplayScopeError,
  buildSliceFromForms,
  defaultWireframeBuildOptions,
  replayGraphEgress,
  replayProgramWithPlayback,
  scopeId,
  snapshotTrace,
  symSourceName,
  writeForm,
  type EvalTrace,
  type SigmaMintEntry,
  type WireframeProgram,
} from "@here.build/arrival/provenance";
import { encodeSchemeString, formatBarSymbol, formatCharLiteral, formatSchemeNumber } from "@here.build/arrival-syntax";
import { buildSlice, flowForwardCone, traceToFlowGraph, wireframeToFlowGraph, type FlowGraph } from "../analysis.js";
import { effectivePointSite } from "../analysis/forms.js";
import { groundingVerdict, sourceStringLiterals, type VerdictLeaf } from "../verdict.js";
import {
  ABool,
  ACharacter,
  ADict,
  AExact,
  AInexact,
  AJSArray,
  AJSObject,
  ANil,
  AString,
  ASymbol,
  AValue,
  AVector,
  AVoid,
  APair,
} from "@here.build/arrival/reflect-internals";

import {
  abortReasonOf,
  isAbortFailure,
  isWireframeTeleologicalView,
  type AttestedField,
  type AttestedLeaf,
  type AttestedLeafVerdict,
  type FieldPath,
  type ResultHandle,
  type WireframeTeleologicalView,
} from "./result-handle.js";

/** Distinguish `:keyword` / `#:keyword` (`AKeywordSymbol`) from bar-escaped plain symbols `|:foo|`. */
export function keywordNameOf(v: unknown): string | undefined {
  if (
    v instanceof ASymbol &&
    typeof v.__name__ === "string" &&
    v.__name__.startsWith(":") &&
    typeof (v as unknown as Record<string, unknown>)["arrival/tagless-final/apply"] === "function"
  ) {
    return v.__name__;
  }
  return undefined;
}

function isValidFieldIndex(n: unknown): n is number {
  return typeof n === "number" && Number.isSafeInteger(n) && n >= 0;
}

function normalizeFieldIndex(n: number): number {
  return n === 0 ? 0 : n;
}

function decodeSchemeSegment(verb: string, seg: unknown): string | number {
  if (typeof seg === "string") return seg;
  if (isValidFieldIndex(seg)) return normalizeFieldIndex(seg);
  if (seg instanceof AString) return seg.valueOf();
  if (seg instanceof AExact) {
    if (seg.isInteger && isValidFieldIndex(seg.num)) return normalizeFieldIndex(seg.num);
    throw new TypeError(`(${verb} …) field index must be a non-negative safe integer, got ${seg.toString()}.`);
  }
  if (seg instanceof AInexact) {
    if (isValidFieldIndex(seg.real)) return normalizeFieldIndex(seg.real);
    throw new TypeError(
      `(${verb} …) field index must be a non-negative safe integer, got ${formatSchemeNumber(seg.real)}.`,
    );
  }
  if (seg instanceof ASymbol) {
    if (typeof seg.__name__ !== "string") {
      throw new TypeError(`(${verb} …) gensym symbols cannot address a field path.`);
    }
    const kw = keywordNameOf(seg);
    return kw === undefined ? seg.__name__ : kw.slice(1);
  }
  throw new TypeError(
    `(${verb} …) field path segment must be a string, symbol/keyword, or non-negative integer, got ${String(seg)}.`,
  );
}

/** Decode a Scheme/polyglot field-path argument (`'()`, `(list "a" 0)`, `#("a" 0)`, `["a" 0]`, `:k`, `'k`, `"k"`, `0`). */
export function decodeSchemeFieldPath(verb: string, arg: unknown, allowBareSymbol = true): FieldPath {
  if (arg instanceof ANil) return [];
  if (arg instanceof APair) {
    const out: (string | number)[] = [];
    const seen = new Set<unknown>();
    let cur: unknown = arg;
    while (cur instanceof APair) {
      if (seen.has(cur)) {
        throw new TypeError(`(${verb} …) field path cannot contain a cyclic list.`);
      }
      seen.add(cur);
      out.push(decodeSchemeSegment(verb, cur.car));
      cur = cur.cdr;
    }
    if (!(cur instanceof ANil)) {
      throw new TypeError(`(${verb} …) field path must be a proper list, not an improper pair.`);
    }
    return out;
  }
  if (arg instanceof AVector) {
    return arg.__vector__.map((el) => decodeSchemeSegment(verb, el));
  }
  if (
    typeof arg === "object" &&
    arg !== null &&
    (arg as { kind?: unknown }).kind === "vector" &&
    Array.isArray((arg as { source?: unknown }).source)
  ) {
    return (arg as { source: unknown[] }).source.map((el) => decodeSchemeSegment(verb, el));
  }
  if (arg instanceof ASymbol && keywordNameOf(arg) === undefined && !allowBareSymbol) {
    throw new TypeError(
      `:at — expected a quoted string, keyword, non-negative integer, or list/vector of segments, got bare symbol ${arg.toString()}.`,
    );
  }
  if (arg instanceof AString || arg instanceof AExact || arg instanceof AInexact || arg instanceof ASymbol) {
    return [decodeSchemeSegment(verb, arg)];
  }
  throw new TypeError(
    `(${verb} …) expected a field path (string, keyword, non-negative integer, or list/vector of those), got ${String(arg)}.`,
  );
}

/** Decode trailing `(verb h ...rest)` arguments into an optional `FieldPath` (`:at <path>` or positional `<path>`). */
export function decodeSchemeFieldPathArgs(verb: string, rest: readonly unknown[]): FieldPath | undefined {
  if (rest.length === 0) return undefined;
  if (rest.length === 1) {
    const first = rest[0];
    if (keywordNameOf(first) === ":at") {
      throw new TypeError(`(${verb} h :at <path>) expects a field path argument after :at.`);
    }
    return decodeSchemeFieldPath(verb, first, true);
  }
  if (rest.length === 2) {
    const [kw, target] = rest;
    if (keywordNameOf(kw) !== ":at") {
      throw new TypeError(
        `(${verb} h ...) accepts either (${verb} h), (${verb} h <path>), or (${verb} h :at <path>); got unexpected second argument ${String(kw)}.`,
      );
    }
    return decodeSchemeFieldPath(verb, target, true);
  }
  throw new TypeError(`(${verb} h ...) accepts at most 2 extra arguments (:at <path>), got ${rest.length}.`);
}

/** Strict `:at <path>` optional trailing-arg parser for `why` and `where` (rejects bare positional extras). */
export function decodeOptionalAtPath(verb: string, rest: readonly unknown[]): FieldPath | undefined {
  if (rest.length === 0) return undefined;
  if (rest.length === 2 && keywordNameOf(rest[0]) === ":at") {
    return decodeSchemeFieldPath(verb, rest[1], true);
  }
  throw new TypeError(`(${verb} h ...) accepts either (${verb} h) or (${verb} h :at <path>).`);
}

/**
 * Parse the wire-safe `:at` argument carried on `REFLECT_VERBS[…].fn` — accepts either JSON
 * (`"score"`, `0`, `["scores", 0]`, `[]`) or Scheme syntax (`:score`, `#:score`, `()`,
 * `("scores" 0)`, `(:scores 0)`, `(scores 0)`, `#("scores" 0)`, `["scores" 0]`).
 */
export function parseFieldPathArg(raw: string | undefined): FieldPath | undefined {
  if (raw === undefined) return undefined;

  let parsedJson = false;
  let jsonVal: unknown;
  try {
    jsonVal = JSON.parse(raw);
    parsedJson = true;
  } catch {
    parsedJson = false;
  }

  if (parsedJson) {
    if (typeof jsonVal === "string") return [jsonVal];
    if (isValidFieldIndex(jsonVal)) return [normalizeFieldIndex(jsonVal)];
    if (Array.isArray(jsonVal) && jsonVal.every((seg) => typeof seg === "string" || isValidFieldIndex(seg))) {
      return jsonVal.map((seg) => (typeof seg === "number" ? normalizeFieldIndex(seg) : seg));
    }
    throw new TypeError(
      `:at — expected a field path (a string, non-negative safe integer, or list of those), got ${JSON.stringify(jsonVal)}.`,
    );
  }

  let forms: readonly unknown[];
  try {
    forms = parseSync(raw);
  } catch {
    throw new TypeError(
      `:at — could not parse ${JSON.stringify(raw)} as a field path (expected a string, non-negative integer, or list of those).`,
    );
  }
  if (forms.length !== 1) {
    throw new TypeError(
      `:at — expected a single field path form, got ${forms.length} forms in ${JSON.stringify(raw)}.`,
    );
  }
  return decodeSchemeFieldPath(":at", forms[0], false);
}

/** Render a `FieldPath` as the scheme list `:at` echoes on the wire — `("scores" 0)`; `()` for root. */
export function renderFieldPath(path: FieldPath): string {
  return `(${path.map((seg) => (typeof seg === "number" ? String(seg) : encodeSchemeString(seg))).join(" ")})`;
}

/** Build the backward slice AND ensure an inline/trailing non-`define` `outputNode` is appended. */
function fullSliceProgram(
  trace: EvalTrace,
  outputNode: unknown,
): { slice: ReturnType<typeof buildSlice>; program: string } {
  const slice = buildSlice(trace, outputNode);
  if (outputNode != null && !slice.formNodes.includes(outputNode)) {
    const tail = writeForm(outputNode);
    const program = slice.program.length > 0 ? `${slice.program}\n${tail}` : tail;
    return { slice, program };
  }
  return { slice, program: slice.program };
}

function fullSliceFromForms(
  forms: readonly unknown[],
  outputNode: unknown,
  mints?: readonly SigmaMintEntry[],
): { slice: ReturnType<typeof buildSlice>; program: string } {
  const slice = buildSliceFromForms({ forms, outputNode, mints });
  if (outputNode != null && !slice.formNodes.includes(outputNode)) {
    const tail = writeForm(outputNode);
    const program = slice.program.length > 0 ? `${slice.program}\n${tail}` : tail;
    return { slice, program };
  }
  return { slice, program: slice.program };
}

function renderFlowGraphSexpr(g: FlowGraph): string {
  const s = encodeSchemeString;
  const node = (n: (typeof g.nodes)[number]): string =>
    `    (node ${s(n.id)} :label ${s(n.label)} :box ${n.boxType}${n.count > 1 ? ` :count ${n.count}` : ""}${
      n.layer == null ? "" : ` :layer ${n.layer}`
    }${n.parentId ? ` :parent ${s(n.parentId)}` : ""})`;
  const edge = (e: (typeof g.edges)[number]): string =>
    `    (-> ${s(e.from)} ${s(e.to)}${e.kind === "loopback" ? " :loopback #t" : ""}${
      e.fields?.length ? ` :fields (${e.fields.map(s).join(" ")})` : ""
    })`;
  return `(dag\n  (nodes\n${g.nodes.map(node).join("\n")})\n  (edges\n${g.edges.map(edge).join("\n")}))`;
}

async function navigateBoxedField(boxed: unknown, path: FieldPath): Promise<unknown> {
  let cur: unknown = boxed;
  for (const seg of path) {
    if (cur == null) return undefined;
    if (typeof seg === "string") {
      if (cur instanceof ADict) {
        cur = cur.get(seg);
        continue;
      }
      if (cur instanceof AJSObject) {
        if (!cur.has(seg)) return undefined;
        cur = await cur.get(seg);
        continue;
      }
      if (typeof cur === "object" && !Array.isArray(cur) && !(cur instanceof AValue)) {
        cur = (cur as Record<string, unknown>)[seg];
        continue;
      }
      return undefined;
    }
    if (cur instanceof AVector || cur instanceof AJSArray) {
      cur = cur.__vector__[seg];
      continue;
    }
    if (Array.isArray(cur)) {
      cur = cur[seg];
      continue;
    }
    if (cur instanceof APair) {
      let node: unknown = cur;
      let idx = seg;
      while (idx > 0 && node instanceof APair) {
        node = node.cdr;
        idx -= 1;
      }
      cur = idx === 0 && node instanceof APair ? node.car : undefined;
      continue;
    }
    return undefined;
  }
  return cur;
}

function legacyBoxedRoot(
  h: ResultHandle,
  view: { readonly trace: { readonly invocationLog: readonly { readonly value?: unknown }[] } },
): unknown {
  const raw = leafSourceValue(h);
  if (raw instanceof AValue) return raw;
  const fromLog = view.trace.invocationLog.at(-1)?.value;
  return fromLog ?? raw;
}

function sitesForStampIds(ids: readonly number[], siteById: ReadonlyMap<number, string>): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  for (const id of ids) {
    const site = siteById.get(id);
    if (site !== undefined && !seen.has(site)) {
      seen.add(site);
      out.push(site);
    }
  }
  return out;
}

function alignSiteWithProgram(site: string, op: string | undefined, program?: WireframeProgram): string {
  const at = site.indexOf("@");
  const head = at === -1 ? site : site.slice(0, at);
  const loc = at === -1 ? "" : site.slice(at + 1);
  if (program !== undefined) {
    const allNodes = [
      ...program.main.nodes,
      ...[...program.templates.values()].flatMap((t) => t.graph.nodes),
    ];
    if (allNodes.some((n) => n.kind === "source" && n.op === op && n.span === site)) return site;
    if (op !== undefined) {
      const sameOp = allNodes.filter((n) => n.kind === "source" && n.op === op);
      if (sameOp.length === 1) return sameOp[0]!.span;
      const suffixMatch = sameOp.find((n) => n.span.endsWith(`:${loc}`) || n.span === `${op}@${loc}`);
      if (suffixMatch !== undefined) return suffixMatch.span;
    }
  }
  if (op !== undefined && at !== -1 && head !== op) {
    return `${op}@${loc}`;
  }
  return site;
}

function siteMapFromMints(mints: readonly SigmaMintEntry[], program?: WireframeProgram): Map<number, string> {
  const siteByStamp = new Map<number, string>();
  for (const m of mints) {
    if (m.record.site === undefined) continue;
    const aligned = alignSiteWithProgram(m.record.site, m.record.op, program);
    for (const id of m.payload.stampIds) {
      if (!siteByStamp.has(id)) siteByStamp.set(id, aligned);
    }
  }
  return siteByStamp;
}

/** why-provenance / lineage: the provenance-point ids the value (or addressed `:at` field) depends on. */
export async function whyOf(h: ResultHandle, signal?: AbortSignal, path?: FieldPath): Promise<number[]> {
  if (signal?.aborted) throw abortReasonOf(signal) as Error;
  const view = await h.teleological(signal);
  if (path !== undefined && path.length > 0) {
    const root = isWireframeTeleologicalView(view)
      ? await ensureStampedBoxedResult(h, view, await view.sigma.readMintsByCoordinate(view.regionId, view.rootCoord))
      : legacyBoxedRoot(h, view);
    const target = await navigateBoxedField(root, path);
    return target === undefined ? [] : [...deepProvenance(target)];
  }
  if (isWireframeTeleologicalView(view)) {
    const mints = await view.sigma.readMintsByCoordinate(view.regionId, view.rootCoord);
    return buildSliceFromForms({ forms: view.forms, outputNode: view.outputNode, mints }).points;
  }
  return buildSlice(view.trace, view.outputNode).points;
}

/** where-provenance / location: `scopeId` (`head@line:col`) matching `dagOf`/`blastOf`. */
export async function whereOf(h: ResultHandle, signal?: AbortSignal, path?: FieldPath): Promise<string[]> {
  if (signal?.aborted) throw abortReasonOf(signal) as Error;
  const view = await h.teleological(signal);
  if (isWireframeTeleologicalView(view)) {
    const mints = await view.sigma.readMintsByCoordinate(view.regionId, view.rootCoord);
    const siteByStamp = siteMapFromMints(mints, view.program);
    if (path !== undefined && path.length > 0) {
      const boxed = await ensureStampedBoxedResult(h, view, mints);
      const target = await navigateBoxedField(boxed, path);
      return target === undefined ? [] : sitesForStampIds([...deepProvenance(target)], siteByStamp);
    }
    const slice = buildSliceFromForms({ forms: view.forms, outputNode: view.outputNode, mints });
    if (slice.points.length > 0) {
      const out = sitesForStampIds(slice.points, siteByStamp);
      if (out.length > 0) return out;
    }
    const combined = [...slice.scopeIds];
    if (view.outputNode != null && !slice.formNodes.includes(view.outputNode)) {
      combined.push(scopeId(view.outputNode));
    }
    return [...new Set(combined)];
  }
  const { trace, outputNode } = view;
  const siteByInvId = new Map<number, string>();
  for (const inv of snapshotTrace(trace).invocations) {
    siteByInvId.set(inv.id, effectivePointSite(inv).scope);
  }
  if (path !== undefined && path.length > 0) {
    const target = await navigateBoxedField(legacyBoxedRoot(h, view), path);
    return target === undefined ? [] : sitesForStampIds([...deepProvenance(target)], siteByInvId);
  }
  const slice = buildSlice(trace, outputNode);
  if (slice.points.length > 0) {
    const out = sitesForStampIds(slice.points, siteByInvId);
    if (out.length > 0) return out;
  }
  const combined = [...slice.scopeIds];
  if (outputNode != null && !slice.formNodes.includes(outputNode)) {
    combined.push(scopeId(outputNode));
  }
  return [...new Set(combined)];
}

/** how-provenance / derivation: a runnable Scheme slice that re-derives the value. */
export async function howOf(h: ResultHandle, signal?: AbortSignal): Promise<string> {
  if (signal?.aborted) throw abortReasonOf(signal) as Error;
  const view = await h.teleological(signal);
  if (isWireframeTeleologicalView(view)) {
    return fullSliceFromForms(view.forms, view.outputNode).program;
  }
  return fullSliceProgram(view.trace, view.outputNode).program;
}

/** The console overview: the run's computation DAG as homoiconic S-EXPRESSION data. */
export async function dagOf(h: ResultHandle, signal?: AbortSignal): Promise<string> {
  if (signal?.aborted) throw abortReasonOf(signal) as Error;
  const view = await h.teleological(signal);
  if (isWireframeTeleologicalView(view)) {
    const mints = await view.sigma.readMintsByCoordinate(view.regionId, view.rootCoord);
    return renderFlowGraphSexpr(wireframeToFlowGraph(view.program, mints));
  }
  return renderFlowGraphSexpr(traceToFlowGraph(view.trace));
}

/** forward-provenance / impact — the BLAST RADIUS: every dag node id that re-fires if `node` changes. */
export async function blastOf(h: ResultHandle, node: string, signal?: AbortSignal): Promise<string[]> {
  if (signal?.aborted) throw abortReasonOf(signal) as Error;
  const view = await h.teleological(signal);
  const g = isWireframeTeleologicalView(view)
    ? wireframeToFlowGraph(view.program, await view.sigma.readMintsByCoordinate(view.regionId, view.rootCoord))
    : traceToFlowGraph(view.trace);
  if (!g.nodes.some((n) => n.id === node)) {
    throw new TypeError(
      `(blast … ${encodeSchemeString(node)}) — no node with that scope-id in the dag. ` +
        `Call (dag h) to see the node ids (e.g. "infer@2:15").`,
    );
  }
  return [...flowForwardCone(g, node)];
}

// ── circuit / grounded? / attest — the grounding trichotomy (T6a) ─────────────────────────────

const UNAVAILABLE_REASON = "live-conjunction-unavailable";

const ADVISORY_CAVEAT = "trace-trusting, cannot distinguish content from selection — NOT an attestation";

const quote = (x: string): string => encodeSchemeString(x);

/** Format a leaf value as a single R7RS/Arrival S-expression datum (DAG/cycle/null-proto-safe). */
function renderSexprDatum(v: unknown, seen = new Set<object>()): string {
  if (v instanceof AString) return encodeSchemeString(v.valueOf());
  if (v instanceof ABool) return v.value ? "#t" : "#f";
  if (v instanceof AExact) return v.toString();
  if (v instanceof AInexact) return formatSchemeNumber(v.real);
  if (v instanceof ACharacter) return formatCharLiteral(v.valueOf());
  if (v instanceof ASymbol) {
    if (v.is_gensym()) return encodeSchemeString(v.toString());
    return keywordNameOf(v) ?? formatBarSymbol(symSourceName(v));
  }
  if (v instanceof ANil) return "()";
  if (v instanceof AVoid) return encodeSchemeString("#<void>");
  if (v instanceof AValue) {
    try {
      return writeForm(v);
    } catch {
      return encodeSchemeString(String(v));
    }
  }
  if (v === null) return "()";
  if (v === undefined) return "undefined";
  if (typeof v === "string") return encodeSchemeString(v);
  if (typeof v === "number") return formatSchemeNumber(v);
  if (typeof v === "boolean") return v ? "#t" : "#f";
  if (typeof v === "bigint") return encodeSchemeString(`${v}n`);
  if (typeof v === "symbol") return encodeSchemeString(String(v));
  if (typeof v === "function") return encodeSchemeString("#<function>");
  if (typeof v === "object") {
    if (typeof (v as { then?: unknown }).then === "function") return encodeSchemeString("#<promise>");
    if (v instanceof Uint8Array) return `#u8(${[...v].join(" ")})`;
    if (seen.has(v)) return encodeSchemeString("#<cycle>");
    seen.add(v);
    try {
      if (Array.isArray(v)) {
        const parts: string[] = [];
        for (const el of v) parts.push(renderSexprDatum(el, seen));
        return `#(${parts.join(" ")})`;
      }
      const proto: unknown = Object.getPrototypeOf(v);
      if (proto === Object.prototype || proto === null) {
        const entries = Object.keys(v).map((k) => {
          let valStr: string;
          try {
            valStr = renderSexprDatum((v as Record<string, unknown>)[k], seen);
          } catch {
            valStr = encodeSchemeString("#<error>");
          }
          return `(${encodeSchemeString(k)} . ${valStr})`;
        });
        return `(${entries.join(" ")})`;
      }
      const tagName =
        typeof (proto as { constructor?: { name?: unknown } }).constructor?.name === "string"
          ? (proto as { constructor: { name: string } }).constructor.name
          : "object";
      return encodeSchemeString(`#<${tagName}>`);
    } finally {
      seen.delete(v);
    }
  }
  return encodeSchemeString(String(v));
}

function leafSourceValue(h: ResultHandle): unknown {
  return h.capabilities && Object.hasOwn(h.capabilities, "boxedValue") ? h.capabilities.boxedValue : h.value;
}

function perLeafAdvisoryVerdict(leaf: VerdictLeaf, literals: ReadonlySet<string>): "signable" | "unsigned" {
  if (leaf.origin !== "grounded") return "unsigned";
  if (leaf.value instanceof AString && literals.has(leaf.value.__string__)) return "unsigned";
  if (typeof leaf.value === "string" && literals.has(leaf.value)) return "unsigned";
  return "signable";
}

function sameProvSet(a: ReadonlySet<unknown>, b: ReadonlySet<unknown>): boolean {
  if (a.size !== b.size) return false;
  for (const item of a) {
    if (!b.has(item)) return false;
  }
  return true;
}

function isProvSubset(sub: ReadonlySet<unknown>, sup: ReadonlySet<unknown>): boolean {
  if (sub.size > sup.size) return false;
  for (const item of sub) {
    if (!sup.has(item)) return false;
  }
  return true;
}

function hasCoarseDictProvenance(value: unknown): boolean {
  if (!(value instanceof ADict) || value.provenance.size === 0) return false;
  const byKey = (value as unknown as { readonly byKey?: ReadonlyMap<unknown, unknown> }).byKey;
  if (byKey === undefined || byKey.size === 0) return false;
  let uniformLeafProv: ReadonlySet<unknown> | undefined;
  for (const rawVal of byKey.values()) {
    if (!(rawVal instanceof AValue) || rawVal.provenance.size === 0) continue;
    if (!isProvSubset(rawVal.provenance, value.provenance)) return false;
    if (uniformLeafProv === undefined) {
      uniformLeafProv = rawVal.provenance;
    } else if (!sameProvSet(rawVal.provenance, uniformLeafProv)) {
      return false;
    }
  }
  return true;
}

async function ensureStampedBoxedResult(
  h: ResultHandle,
  view: WireframeTeleologicalView,
  mints: readonly SigmaMintEntry[],
): Promise<unknown> {
  const raw = leafSourceValue(h);
  const coarse = hasCoarseDictProvenance(raw);
  if (!coarse && view.eagerStamps === true && raw instanceof AValue) return raw;
  if (!coarse && raw instanceof AValue && deepProvenance(raw).size > 0) return raw;
  if (mints.length === 0 && raw instanceof AValue) return raw;
  if (view.forms.length === 0 && view.source.trim().length === 0) return raw;
  if (view.boxedResult !== undefined) return view.boxedResult;

  const frozen = new FrozenMints();
  for (const { record, payload, track } of mints) {
    if (record.op === undefined) continue;
    frozen.push(record.op, payload, track, record.site, record.siteId);
  }
  frozen.declareProgram(view.program);

  try {
    const replayed = await replayGraphEgress({
      program: view.program,
      frozen,
      ...(view.basePacks === undefined ? {} : { basePacks: view.basePacks }),
      ...(view.config === undefined ? {} : { config: view.config }),
    });
    view.boxedResult = replayed.boxed;
    return replayed.boxed;
  } catch (error) {
    if (!(error instanceof ReplayScopeError)) throw error;
    const playback = await view.sigma.toPlayback(view.regionId, view.rootCoord);
    const mintOps = mints.map((m) => m.record.op).filter((op): op is string => op !== undefined);
    const wfOpts = await defaultWireframeBuildOptions({
      mintOps,
      ...(view.basePacks === undefined ? {} : { basePacks: view.basePacks }),
      ...(view.config === undefined ? {} : { config: view.config }),
    });
    const replayed = await replayProgramWithPlayback({
      source: view.source,
      playback,
      wireframe: wfOpts,
      ...(view.rootCoord === undefined ? {} : { root: view.rootCoord }),
      ...(view.basePacks === undefined ? {} : { basePacks: view.basePacks }),
      ...(view.config === undefined ? {} : { config: view.config }),
    });
    view.boxedResult = replayed.boxed;
    return replayed.boxed;
  }
}

async function verdictFromWireframeView(h: ResultHandle, view: WireframeTeleologicalView) {
  const mints = await view.sigma.readMintsByCoordinate(view.regionId, view.rootCoord);
  const { program } = fullSliceFromForms(view.forms, view.outputNode, mints);
  const stampedResult = await ensureStampedBoxedResult(h, view, mints);
  return groundingVerdict({ result: stampedResult, mints, forms: view.forms, source: program });
}

async function leafRows(
  h: ResultHandle,
  signal: AbortSignal | undefined,
  renderLeaf: (path: number, display: string, advisory: string) => string,
): Promise<{ leaves: string; unavailable?: string }> {
  if (signal?.aborted) throw abortReasonOf(signal) as Error;
  try {
    const view = await h.teleological(signal);
    const whole = isWireframeTeleologicalView(view)
      ? await verdictFromWireframeView(h, view)
      : (() => {
          const { program } = fullSliceProgram(view.trace, view.outputNode);
          const traceSource =
            view.trace.source === undefined
              ? program
              : program.length > 0
                ? `${program}\n${view.trace.source}`
                : view.trace.source;
          return groundingVerdict({ result: leafSourceValue(h), trace: view.trace, source: traceSource });
        })();
    if (whole.leaves.length === 0) return { leaves: "nil" };
    const { program } = isWireframeTeleologicalView(view)
      ? fullSliceFromForms(view.forms, view.outputNode)
      : fullSliceProgram(view.trace, view.outputNode);
    const literalSource =
      !isWireframeTeleologicalView(view) && view.trace.source !== undefined
        ? program.length > 0
          ? `${program}\n${view.trace.source}`
          : view.trace.source
        : program;
    const literals = sourceStringLiterals(literalSource);
    const rows = whole.leaves.map((leaf, path) => {
      const leafVerdict = perLeafAdvisoryVerdict(leaf, literals);
      const display = renderSexprDatum(leaf.value);
      const advisory = `(advisory :from "trace-based-grounding" :verdict ${leafVerdict} :caveat ${quote(ADVISORY_CAVEAT)})`;
      return renderLeaf(path, display, advisory);
    });
    return { leaves: `(${rows.join(" ")})` };
  } catch (error) {
    if (signal?.aborted || isAbortFailure(signal, error)) throw error;
    return { leaves: "nil", unavailable: error instanceof Error ? error.message : String(error) };
  }
}

async function tryAttested(h: ResultHandle, signal?: AbortSignal): Promise<readonly AttestedLeaf[] | undefined> {
  if (signal?.aborted) throw abortReasonOf(signal) as Error;
  try {
    return await h.attested(signal);
  } catch (error) {
    if (signal?.aborted || isAbortFailure(signal, error)) throw error;
    return undefined;
  }
}

function renderAttestedVerdict(v: AttestedLeafVerdict): string {
  if (v.kind === "content-attested") return "content-attested";
  if (v.kind === "selection-attested")
    return `selection-attested :vocabulary (${[...v.vocabulary].map(quote).join(" ")})`;
  return `not-attestable :reason ${quote(v.reason)}`;
}

function renderAttestedLeaves(leaves: readonly AttestedLeaf[]): string {
  const rows = leaves.map(
    (leaf) =>
      `(leaf :path ${leaf.path} :at ${renderFieldPath(leaf.at)} :display ${leaf.display} :verdict ${renderAttestedVerdict(leaf.verdict)})`,
  );
  return `(${rows.join(" ")})`;
}

/** Static attribution circuit — delegates to host-injected `circuitProvider` when present. */
export async function circuitOf(h: ResultHandle, signal?: AbortSignal, path?: FieldPath): Promise<string> {
  if (signal?.aborted) throw abortReasonOf(signal) as Error;
  const provider = h.capabilities?.circuitProvider;
  if (provider) return provider(path);
  throw new TypeError(
    "(circuit h) — the static attribution circuit is produced by @here.build/arrival-mercury's " +
      "extract + circuitToSexpr. This analysis plane does not import the compiler; a host that " +
      "already depends on both injects circuitProvider at handle construction. This handle carries " +
      "no host-injected circuitProvider capability, so there is no live circuit to render. " +
      "(dag h) shows the runtime computation DAG and (why h) the evidence lineage.",
  );
}

/** Coarseness metadata shared by `groundedOf` and `attestOf` on `:at` queries. */
function renderFieldCoarseness(field: AttestedField): string {
  let out = "";
  if (field.frontier !== undefined) out += ` :frontier ${renderFieldPath(field.frontier)}`;
  if (field.crossedFans !== undefined && field.crossedFans.length > 0)
    out += ` :crossed-fans (${field.crossedFans.join(" ")})`;
  return out;
}

function renderFieldMeta(field: AttestedField): string {
  const cone = field.cone === undefined ? "" : ` :cone ${field.cone}`;
  return `${cone}${renderFieldCoarseness(field)}`;
}

async function fieldOrFailClosed(h: ResultHandle, path: FieldPath, signal?: AbortSignal): Promise<AttestedField> {
  if (signal?.aborted) throw abortReasonOf(signal) as Error;
  try {
    return await h.attestedField(path, signal);
  } catch (error) {
    if (signal?.aborted || isAbortFailure(signal, error)) {
      throw error;
    }
    return {
      at: path,
      verdict: {
        kind: "not-attestable",
        reason: `${UNAVAILABLE_REASON}: ${error instanceof Error ? error.message : String(error)}`,
      },
    };
  }
}

/** Grounding verdict over a handle — live static∧probe conjunction when present, fail-closed advisory otherwise. */
export async function groundedOf(h: ResultHandle, signal?: AbortSignal, path?: FieldPath): Promise<string> {
  if (signal?.aborted) throw abortReasonOf(signal) as Error;
  if (path !== undefined) {
    const field = await fieldOrFailClosed(h, path, signal);
    return `(grounding :at ${renderFieldPath(field.at)} :verdict ${renderAttestedVerdict(field.verdict)}${renderFieldCoarseness(field)})`;
  }
  const positive = await tryAttested(h, signal);
  if (positive !== undefined) return `(grounding :leaves ${renderAttestedLeaves(positive)})`;
  const { leaves, unavailable } = await leafRows(
    h,
    signal,
    (ord, display, advisory) =>
      `(leaf :path ${ord} :display ${display} :verdict not-attestable :reason ${quote(UNAVAILABLE_REASON)} :advisory ${advisory})`,
  );
  const reason =
    unavailable === undefined ? UNAVAILABLE_REASON : `${UNAVAILABLE_REASON}; trace unavailable: ${unavailable}`;
  return `(grounding :reason ${quote(reason)} :leaves ${leaves})`;
}

/** Full attestation artifact over a handle — live verdicts + field cone/meta or fail-closed advisory. */
export async function attestOf(h: ResultHandle, signal?: AbortSignal, path?: FieldPath): Promise<string> {
  if (signal?.aborted) throw abortReasonOf(signal) as Error;
  if (path !== undefined) {
    const field = await fieldOrFailClosed(h, path, signal);
    return `(attestation :at ${renderFieldPath(field.at)} :verdict ${renderAttestedVerdict(field.verdict)}${renderFieldMeta(field)})`;
  }
  const positive = await tryAttested(h, signal);
  if (positive !== undefined) return `(attestation :leaves ${renderAttestedLeaves(positive)})`;
  const { leaves, unavailable } = await leafRows(
    h,
    signal,
    (ord, display, advisory) =>
      `(leaf :path ${ord} :display ${display} :verdict not-attestable :static pending :probe pending :advisory ${advisory})`,
  );
  const reason =
    unavailable === undefined ? UNAVAILABLE_REASON : `${UNAVAILABLE_REASON}; trace unavailable: ${unavailable}`;
  return `(attestation :reason ${quote(reason)} :leaves ${leaves})`;
}

/** Metadata + impl fns for the reflect verbs (consumed by host `dispatchReflect`). */
export interface ReflectVerb {
  readonly name: string;
  readonly type: string;
  readonly description: string;
  readonly args: readonly string[];
  readonly fn: (h: ResultHandle, signal: AbortSignal | undefined, ...rest: string[]) => unknown;
}

export const REFLECT_VERBS: readonly ReflectVerb[] = [
  {
    name: "why",
    type: "(h: ResultHandle, at?: field-path): list",
    args: [],
    description:
      "Lineage: the evidence/infer reads the value (or optional :at field path) depended on (why-provenance).",
    fn: (h, s, at) => whyOf(h, s, parseFieldPathArg(at)),
  },
  {
    name: "where",
    type: "(h: ResultHandle, at?: field-path): list",
    args: [],
    description:
      "Source locations (head@line:col) of the derivation, whole value or optional :at field path (where-provenance).",
    fn: (h, s, at) => whereOf(h, s, parseFieldPathArg(at)),
  },
  {
    name: "how",
    type: "(h: ResultHandle): string",
    args: [],
    description: "A runnable Scheme slice that re-derives the value (how-provenance).",
    fn: (h, s) => howOf(h, s),
  },
  {
    name: "dag",
    type: "(h: ResultHandle): string",
    args: [],
    description:
      "Console overview: the run's computation DAG as homoiconic sexpr (nodes + dataflow edges). Timed-out or unfinished runs have no trace and throw provenance unavailable.",
    fn: (h, s) => dagOf(h, s),
  },
  {
    name: "blast",
    type: "(h: ResultHandle, node: string): list",
    args: ["node"],
    description:
      "Impact / blast radius: the dag node ids that re-fire if `node` changes — the causal FORWARD complement of (why h). `node` is a head@line:col id from (dag h).",
    fn: (h, s, node) => {
      if (typeof node !== "string" || node.length === 0) {
        throw new TypeError("(blast h node) expects a dag node scope-id string — call (dag h) to see valid ids.");
      }
      return blastOf(h, node, s);
    },
  },
  {
    name: "circuit",
    type: "(h: ResultHandle, at?: field-path): sexpr",
    args: [],
    description:
      "Static attribution circuit — live when the handle carries a host-injected circuitProvider capability (this analysis plane does not import the compiler); otherwise throws, routing to (dag h)/(why h). Optional :at (a list of plain segments — strings for keys, numbers for positions; a bare string/number is the 1-segment path) narrows the render to one field's cone, with :frontier/:crossed-fans meta.",
    fn: (h, s, at) => circuitOf(h, s, parseFieldPathArg(at)),
  },
  {
    name: "grounded?",
    type: "(h: ResultHandle, at?: field-path): sexpr",
    args: [],
    description:
      "Grounding verdict over a handle's value, PER LEAF — the live static∧probe conjunction: content-attested / selection-attested / not-attestable per leaf; falls back to a fail-closed, trace-based ADVISORY (never a positive verdict) when the conjunction can't run for this handle. Optional :at (segments list; bare string/number = 1-segment path) answers for exactly ONE field instead of every leaf.",
    fn: (h, s, at) => groundedOf(h, s, parseFieldPathArg(at)),
  },
  {
    name: "attest",
    type: "(h: ResultHandle, at?: field-path): sexpr",
    args: [],
    description:
      "The full attestation artifact over a handle, PER LEAF — same live verdicts as (grounded? h), plus a selection-attested leaf's vocabulary and a not-attestable leaf's reason. Evidence read off a native dict narrows and attests; the alist idiom (list (cons k v) …) is a primitives-materialization that conservatively seals not-attestable. Optional :at (segments list; bare string/number = 1-segment path) seals exactly ONE field: verdict + its resolved cone (+ :frontier/:crossed-fans meta).",
    fn: (h, s, at) => attestOf(h, s, parseFieldPathArg(at)),
  },
  {
    name: "result-value",
    type: "(h: ResultHandle): unknown",
    args: [],
    description: "The value a run produced.",
    fn: (h) => h.value,
  },
];
