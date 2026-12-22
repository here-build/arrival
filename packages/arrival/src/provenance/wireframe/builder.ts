/**
 * Whole-program prospective wireframe — `classify` generalized over top-level
 * defines + main expression.
 *
 * CUT-AND-CLOSE. Designated subterms (membrane ports, port-coupled muxes, fan
 * instantiation, binders, port-reaching define calls) become NODES; maximal pure
 * residue becomes ONE wire via `unevalWire` (params = ingress). Wire purity is by
 * construction — ports break segments; a wire body has no source/sink/port-mux.
 *
 * SELECTOR-CONE (owned here; classifier supplies roles only). Mux is port-coupled
 * iff `reachesPort(classify(selector, reachClassifier, subst))`:
 *   - `subst` = builder let-walk (couples through bindings)
 *   - field arm descends focused child only (`(:flag (src))` couples; plain slot does not)
 *   - port-reaching defines lower to `opaque` (transitive coupling)
 * Pure-selector mux collapses into its wire ONLY when its arms are cut-free (γ resolves a
 * wire's node params eagerly — an arm with a port / template-ref would be demanded even when
 * untaken: unrecorded or non-terminating); both arms' FV still ingress (precision trade —
 * do not "fix" by re-recording). `cond`/`case` and short-circuit `and`/`or` follow the same
 * rule (`case` lowers to cond-style `selector{k}` tests; `and`/`or` to selector = first operand,
 * arm = the rest).
 *
 * VALUE DEFINES (`(define plan (src-a 1))`): not templates — walked in main as a growing
 * `let*` frame, pruned per wire to the entries it reaches. SURFACE: bracket bindings/clauses
 * and `[…]`/`{…}` literals are evaluated forms (`../surface.js`); bare role names are cut per
 * OCCURRENCE (operand cell / container element), never per interned symbol.
 *
 * I5: fan is one region host in G; callback wireframe is private `template`
 * (replayed on demand). Field-demand at region boundary → replay, not records.
 *
 * LOOPS (`loops.ts`): binder{cycles} get private GraphBuilder interiors. named-let
 * self-call / do steps / while loop are BACKEDGE `recur` (next-iteration params; binder ingress
 * = initials only). Unrecognized recursive shape → empty interior.
 *
 * STRUCT-FACT: `factTagOf` tags whole-body `(length|vector-length|string-length p)`
 * as one term `length` on `Wire.fact` — not a second edge species. Count-demand
 * routes through fact wires only (`reachableNodesForDemand` in loops.ts).
 *
 * CLOSURE NODES (P17). Every callable VALUE that reaches wire space and is not a prelude/base
 * name is a `closure` node: a lambda literal (private `template` interior, I5), a material
 * define used as a value (`ref: define`), or a bare port-role name used as a value
 * (`ref: port`). Free lexical variables of an interior (closure / fan / loop) are CAPTURES:
 * one `capture:<name>` wire each in the ENCLOSING graph, emitted DEFERRED in `finish()` so a
 * letrec sibling is already a cut (soundness: a capture wire never inlines a lambda's source).
 * A cut-free (pure) lambda stays wire material, like a pure-selector mux. Alias chasing is a
 * graph edge: `(let ((g src-a)) (g 1))` — `g`'s wire consumes the `closure{ref:port}` node.
 * Calls stay wire material (γ applies the value); `(helper …)` → template-ref and `(loop …)`
 * → recur are the only syntactic call cuts.
 */
import { is_promise } from "../../values/value-guards.js";
import type { SchemeValue } from "../../values/types.js";
import { AExact } from "../../values/primitives/AExact.js";
import { ADict, foldKeyName, staticDictKey } from "../../values/primitives/ADict.js";
import { APair } from "../../values/primitives/APair.js";
import { AString } from "../../values/primitives/AString.js";
import { AKeywordSymbol, ASymbol } from "../../values/primitives/ASymbol.js";
import { AVector } from "../../values/primitives/AVector.js";
import { schemeFalse, schemeTrue } from "../../values/primitives/ABool.js";
import { ANil, nil } from "../../values/primitives/ANil.js";
import { EMPTY_PROVENANCE } from "../../values/primitives/AValue.js";
import { classify, type Classifier, type LineageNode, type Subst, validateCallbackEffects } from "../lineage.js";
import type { SymbolProvenanceMeta } from "../../common/symbols/_bake.js";
import { classifyProgramPrelude, buildPreludeSource, reachesPort } from "../prelude.js";
import { defineNameOf, referencedSymbols } from "../slice.js";
import { scopeId, siteIdOf } from "../scope-id.js";
import { foldFramesFreeVars, unevalWire } from "../uneval.js";
import { freeVars } from "./free-vars.js";
import { bindingEntries, clauseElements, literalElements, symSourceName, walkQuasi } from "../surface.js";
import { hashGraph } from "./hash.js";
import { parseDoBindings, parseDoClause } from "./loops.js";
import type {
  DefineTemplate,
  Wire,
  WireConsumer,
  WireFact,
  WireFrame,
  WireFrameEntry,
  WireframeGraph,
  WireframeNode,
  WireframeProgram,
  WirePathStep,
} from "./types.js";

/** Structural-fact surface ops → one term `length` (not per-spelling tags). */
const FACT_VERBS: ReadonlySet<string> = new Set(["length", "vector-length", "string-length"]);

const SYNTHETIC_SOURCE_META: SymbolProvenanceMeta = Object.freeze({
  effectful: true,
  outputOrigin: "all-source",
  sink: false,
  callables: Object.freeze([]),
  parallelizing: false,
  outOfTime: false,
});

function isPurePipeMeta(meta: SymbolProvenanceMeta | undefined): boolean {
  if (meta === undefined) return true;
  return (
    !meta.effectful &&
    !meta.sink &&
    (meta.outputOrigin === "all-pipe" || meta.outputOrigin === "void") &&
    !meta.parallelizing &&
    !meta.outOfTime
  );
}

export interface WireframeBuildOptions {
  /** Declaration-driven provenance metadata read (`.provenanceMeta`). */
  readonly classifier: Classifier;
  /** Resolvable in hermetic base env? Production: sealed base chain; tests: a set. */
  readonly isBaseName: (name: string) => boolean;
  /** Optional lookup for non-pure capability `symbol.define` template ASTs so they
   *  lower to `DefineTemplate` + `template-ref` instead of `opaque`. */
  readonly defineFormOf?: (op: string) => SchemeValue | undefined;
}

interface BuildCtx {
  readonly classifier: Classifier;
  /** Port-reaching defines → synthetic source meta for transitive selector coupling. */
  readonly reachClassifier: Classifier;
  readonly preludeNames: ReadonlySet<string>;
  readonly materialNames: ReadonlySet<string>;
  /** AST forms of top-level material FUNCTION defines (for fan callback closure tracking). */
  readonly materialDefs: ReadonlyMap<string, APair<SchemeValue, SchemeValue>>;
  /** Value-define substitutions for top-level material function interiors. */
  readonly valueDefineSubst: Subst;
  /** Formals of each material FUNCTION define (a `closure{ref:define}` node's `params` / `rest`). */
  readonly defineParams: ReadonlyMap<string, readonly string[]>;
  readonly defineRests: ReadonlyMap<string, string>;
  /** Captures of top-level value defines referenced by each material FUNCTION define (2-pass transitive). */
  readonly defineCaptures: ReadonlyMap<string, readonly string[]>;
  readonly isBaseName: (name: string) => boolean;
  /** Collected across every builder: lambda body list (pair identity) → closure site (emission). */
  readonly closureSites: Map<object, { templateHash: string; rootOrdinal: number }>;
}

/** Lexical walk context: subst (let transparency) + frames for unevalWire rewrap. */
interface WalkEnv {
  readonly subst: Subst;
  readonly frames: readonly WireFrame[];
  /** Innermost loop's recur name; a call is BACKEDGE. Fresh env (no recur) inside fan templates. */
  readonly recur?: { readonly name: string };
  /** True inside a `guard`/`try` protected body wire (sequenced forms must stay inside). */
  readonly inGuardBody?: boolean;
}

function opName(x: unknown): string {
  if (x instanceof ASymbol) return symSourceName(x);
  const v = (x as { valueOf?: () => unknown })?.valueOf?.();
  return typeof v === "string" || typeof v === "symbol" ? String(v) : String(x);
}

function operands(app: APair<SchemeValue, SchemeValue>): unknown[] {
  const out: unknown[] = [];
  let n: unknown = app.cdr;
  while (n instanceof APair) {
    out.push(n.car);
    n = n.cdr;
  }
  return out;
}

/** Lambda formals including dotted rest and `[x y]` bracket formals. */
function lambdaParams(formals: unknown): string[] {
  const out: string[] = [];
  if (formals instanceof AVector && formals.evalElements) {
    for (const el of formals.__vector__) if (el instanceof ASymbol) out.push(opName(el));
    return out;
  }
  let n: unknown = formals;
  while (n instanceof APair) {
    if (n.car instanceof ASymbol) out.push(opName(n.car));
    n = n.cdr;
  }
  if (n instanceof ASymbol) out.push(opName(n));
  return out;
}

/** One element position of a form: cell (for pair chains) OR container element index (`[...]` / `{...}`). */
interface Site {
  readonly value: unknown;
  readonly cell?: APair<SchemeValue, SchemeValue>;
  readonly element?: { readonly container: unknown; readonly index: number };
  readonly parent: unknown;
}

/** A synthetic site with a unique cons cell (never shared across occurrences). */
const holder = (value: unknown, parent: unknown): Site => ({
  value,
  cell: new APair(value as SchemeValue, nil),
  parent,
});

/** Lambda formals split into positional params and the dotted/bare rest formal. */
function lambdaFormals(formals: unknown): { params: string[]; rest?: string } {
  const params: string[] = [];
  if (formals instanceof AVector && formals.evalElements) {
    for (const el of formals.__vector__) if (el instanceof ASymbol) params.push(opName(el));
    return { params };
  }
  let n: unknown = formals;
  while (n instanceof APair) {
    if (n.car instanceof ASymbol) params.push(opName(n.car));
    n = n.cdr;
  }
  return n instanceof ASymbol ? { params, rest: opName(n) } : { params };
}

/** Free lexical variables of a private interior graph: slot params that are not its own formals,
 *  first-encounter order. Nested interiors already resolved their captures to wires IN `graph`. */
function captureNames(graph: WireframeGraph, formals: readonly string[]): string[] {
  const bound = new Set(formals);
  const out = new Set<string>();
  for (const w of graph.wires) {
    for (const ref of w.paramRefs) if (ref.kind === "slot" && !bound.has(ref.name)) out.add(ref.name);
  }
  return [...out];
}

/** Sites of a pair chain starting at `list` (e.g. an application's `cdr`), under `parent`. */
function sitesOf(parent: unknown, list: unknown): Site[] {
  const out: Site[] = [];
  let cur: unknown = list;
  while (cur instanceof APair) {
    out.push({ value: cur.car, cell: cur, parent });
    cur = cur.cdr;
  }
  return out;
}

const LEAF = (slot: string): LineageNode => ({ kind: "leaf", slot });

function hasInteriorPort(graph: WireframeGraph): boolean {
  return graph.nodes.some((n) => n.kind !== "port" && n.kind !== "recur" && n.kind !== "mux" && n.kind !== "field");
}

interface LetEntry {
  readonly name: string;
  readonly rhs: unknown;
  readonly site: Site;
}

const frameEntry = (e: LetEntry): WireFrameEntry => ({
  name: e.name,
  rhs: e.rhs,
  ...(e.site.cell === undefined ? {} : { cell: e.site.cell }),
});

/** Synthetic proper list from parts (selector/arm expressions the surface never spelled). */
function listOf(...items: unknown[]): unknown {
  let out: unknown = nil;
  for (let i = items.length - 1; i >= 0; i--) out = new APair(items[i] as SchemeValue, out as SchemeValue);
  return out;
}
const sym = (name: string): ASymbol => new ASymbol(name);

function nonNegExactIndex(datum: unknown): number | undefined {
  if (datum instanceof AExact && datum.denom === 1 && Number.isSafeInteger(datum.num) && datum.num >= 0) {
    return datum.num;
  }
  return undefined;
}

function dictKeyOfDatum(datum: unknown, allowQuotedSym: boolean): string | undefined {
  if (datum instanceof ASymbol || datum instanceof AString) {
    const sk = staticDictKey(datum);
    if (sk !== null) return sk;
  }
  if (
    allowQuotedSym &&
    datum instanceof APair &&
    datum.car instanceof ASymbol &&
    !(datum.car instanceof AKeywordSymbol) &&
    opName(datum.car) === "quote" &&
    datum.cdr instanceof APair &&
    datum.cdr.cdr instanceof ANil &&
    datum.cdr.car instanceof ASymbol
  ) {
    return foldKeyName(datum.cdr.car);
  }
  return undefined;
}

/** Build a proper list ending with `lastSite` (reusing `lastSite.cell` when it already ends in `nil`). */
function appendChainWithTail(prefix: readonly unknown[], lastSite: Site): SchemeValue {
  let tail: SchemeValue =
    lastSite.cell instanceof APair && lastSite.cell.cdr instanceof ANil
      ? lastSite.cell
      : new APair(lastSite.value as SchemeValue, nil);
  for (let i = prefix.length - 1; i >= 0; i--) {
    tail = new APair(prefix[i] as SchemeValue, tail);
  }
  return tail;
}

/** One `case` clause: datum list (or `else`/`:else`), optional `=> proc`, body forms. */
interface CaseClause {
  readonly datums: unknown;
  readonly isElse: boolean;
  readonly arrow: boolean;
  readonly body: readonly unknown[];
  readonly bodySites: readonly Site[];
}

/** One `cond` clause as test + body forms (bracket clauses read like paren ones). */
interface CondClause {
  readonly test: unknown;
  readonly testSite: Site;
  readonly isElse: boolean;
  /** `(test => proc)`: `body` is `[proc]` and the arm is `(proc test)`. */
  readonly arrow: boolean;
  readonly body: readonly unknown[];
  readonly bodySites: readonly Site[];
}

function chainOf(n: unknown): unknown[] {
  const out: unknown[] = [];
  let cur: unknown = n;
  while (cur instanceof APair) {
    out.push(cur.car);
    cur = cur.cdr;
  }
  return out;
}

interface InternalDefInfo {
  readonly name: string;
  readonly rhs: unknown;
  readonly site: Site;
  readonly defForm?: APair<SchemeValue, SchemeValue>;
  readonly rewrittenForm?: APair<SchemeValue, SchemeValue>;
}

/** One graph under construction. Region interiors own a separate GraphBuilder (I5). */
class GraphBuilder {
  private readonly nodes: WireframeNode[] = [];
  private readonly wires: Wire[] = [];
  /** Surface pair subterms → node id (NEVER populated with interned `ASymbol`). */
  private readonly cuts = new Map<unknown, number>();
  /** Bare-name cuts per OCCURRENCE: operand cons cell → node id (W-7). */
  private readonly occurrenceCuts = new Map<unknown, number>();
  /** Bare-name cuts inside `[...]` / `{...}` literal containers: `(container, idx) → node id`. */
  private readonly elementCuts = new Map<unknown, Map<number, number>>();
  /** AST rewrites for stripped non-tail forms and internal function defines rewritten to lambdas. */
  private readonly rewrites = new Map<unknown, unknown>();
  /** Cache internal define lowerings per AST node so re-visiting never mints duplicate lambdas. */
  private readonly internalDefCache = new WeakMap<object, InternalDefInfo>();
  /** Cache let entries per binding form so bracket synthetic sites are minted once. */
  private readonly letEntriesCache = new WeakMap<object, LetEntry[]>();
  /** Guard/try body wrappers whose non-tail forms must NOT be stripped. */
  private readonly keepBeginAll = new WeakSet<object>();
  /** Cut → node INPUT slot it denotes (`do` result clause: loop var K = recur `argK`). */
  private readonly cutSlots = new Map<unknown, string>();
  /** Synthetic selector forms (`(case KEY …)` per-clause tests) that must NOT re-mux. */
  private readonly noMux = new WeakSet<object>();
  /** Lambda forms whose interior built cut-free: they stay wire material (like a pure mux). */
  private readonly pureLambdas = new WeakSet<object>();
  /** Bracket clauses have no cons cells: one stable synthetic site list per clause object. */
  private readonly synthClauseSites = new WeakMap<object, Site[]>();
  /** Synthetic calls (`cond`/`case`/`guard => proc`) that have no surface Pair of their own. */
  private readonly synthSpans = new WeakMap<object, string>();
  /** Closure/fan/binder captures awaiting their `capture:<name>` wires — flushed in `finish()`. */
  private readonly pendingCaptures: { node: number; names: readonly string[]; env: WalkEnv; span: string }[] = [];
  /** Binding RHS WalkEnv per `let`/`let*` WireFrameEntry, enabling `field` projection alias peeling. */
  private readonly entryEnv = new WeakMap<WireFrameEntry, WalkEnv>();
  private egress: number | null = null;
  /** Main-only: the growing top-level frame of material VALUE defines (W-P2). */
  rootFrame?: WireFrame;

  constructor(
    private readonly bctx: BuildCtx,
    private readonly outerBound: ReadonlySet<string> = new Set(),
  ) {}

  finish(): WireframeGraph {
    for (const p of this.pendingCaptures.splice(0)) {
      for (const name of p.names) {
        const symbol = sym(name);
        this.emitWire(
          symbol,
          { node: p.node, slot: `capture:${name}` },
          p.env,
          holder(symbol, symbol),
          `${p.span}#capture:${name}`,
        );
      }
    }
    return { nodes: this.nodes, wires: this.wires, egress: this.egress };
  }

  private addNode(node: WireframeNode): number {
    this.nodes.push(node);
    return this.nodes.length - 1;
  }

  private isValueCut(id: number): boolean {
    return this.nodes[id]?.kind !== "recur";
  }

  private letEntriesFor(parent: unknown, bindings: unknown): LetEntry[] {
    if (parent !== null && typeof parent === "object") {
      const cached = this.letEntriesCache.get(parent);
      if (cached !== undefined) return cached;
    }
    const entries = bindingEntries(bindings)
      .filter((b) => b.rest.length > 0)
      .map((b): LetEntry => {
        const rawCell = b.cells?.[0];
        const site: Site =
          rawCell instanceof APair ? { value: b.rest[0], cell: rawCell, parent } : holder(b.rest[0], parent);
        return { name: b.name, rhs: b.rest[0], site };
      });
    if (parent !== null && typeof parent === "object") {
      this.letEntriesCache.set(parent, entries);
    }
    return entries;
  }

  /** Designated nodes land; pure residue emits no wire (value-dropped form). */
  walkDropped(site: Site, env: WalkEnv): void {
    this.walkForCuts(site.value, env, site);
  }

  /** Value expression → out-port + egress wire. Peels tail-position let/begin first so terminal
   *  sinks leave egress null and dropped non-tail forms never leak into egress wires. */
  emitEgress(site: Site, env: WalkEnv, span?: string): void {
    const peeled = env.inGuardBody ? { site, env } : this.peelValue(site, env);
    const expr = peeled.site.value;
    this.walkForCuts(expr, peeled.env, peeled.site);
    const cutId = this.cuts.get(expr);
    if (cutId !== undefined && this.nodes[cutId]?.kind === "sink") return;
    const out = this.addNode({ kind: "port", direction: "out", span: span ?? scopeId(expr) });
    this.egress = out;
    this.emitWire(expr, { node: out, slot: "out" }, peeled.env, peeled.site, span);
  }

  /** Peel non-named `let`/`let*`/`letrec`/`letrec*` and `begin` wrappers into frames/dropped walks. */
  private peelValue(site: Site, env: WalkEnv): { site: Site; env: WalkEnv } {
    let curSite = site;
    let curEnv = env;
    while (curSite.value instanceof APair && curSite.value.car instanceof ASymbol) {
      const expr = curSite.value;
      const form = opName(expr.car);
      if (curEnv.subst.has(form) || this.keepBeginAll.has(expr)) break;
      if (form === "begin") {
        const { env: bodyEnv, forms } = this.enterBody(sitesOf(expr, expr.cdr), curEnv);
        if (forms.length === 0) break;
        for (const dropped of forms.slice(0, -1)) this.walkDropped(dropped, bodyEnv);
        curSite = forms[forms.length - 1]!;
        curEnv = bodyEnv;
        continue;
      }
      if (form === "let" || form === "let*" || form === "letrec" || form === "letrec*") {
        const rest = expr.cdr;
        if (!(rest instanceof APair) || rest.car instanceof ASymbol) break; // named-let is a binder, never peeled
        const entered = this.enterLet(expr, form, rest, curEnv);
        if (entered.forms.length === 0) break;
        for (const dropped of entered.forms.slice(0, -1)) this.walkDropped(dropped, entered.env);
        curSite = entered.forms[entered.forms.length - 1]!;
        curEnv = entered.env;
        continue;
      }
      break;
    }
    return { site: curSite, env: curEnv };
  }

  /**
   * A body: leading/inline internal defines become ONE `letrec*` frame (R7RS body scope — every
   * define visible everywhere in the body, so a closure's capture of a sibling resolves), the
   * remaining forms walk under it; the last is the egress (or value-dropped).
   */
  walkBody(sites: readonly Site[], env: WalkEnv, tail: "egress" | "dropped", span?: string): void {
    const { env: bodyEnv, forms } = this.enterBody(sites, env);
    for (const f of forms.slice(0, -1)) this.walkDropped(f, bodyEnv);
    const last = forms.at(-1);
    if (last === undefined) return;
    if (tail === "egress") this.emitEgress(last, bodyEnv, span);
    else this.walkDropped(last, bodyEnv);
  }

  private enterBody(sites: readonly Site[], env: WalkEnv): { env: WalkEnv; forms: Site[]; defs: InternalDefInfo[] } {
    const defs: InternalDefInfo[] = [];
    const forms: Site[] = [];
    for (const s of sites) {
      const d = this.internalDefine(s.value, env);
      if (d === undefined) forms.push(s);
      else defs.push(d);
    }
    if (defs.length === 0) return { env, forms, defs };
    const subst = new Map(env.subst);
    for (const d of defs) subst.set(d.name, LEAF(d.name));
    const frame: WireFrame = {
      kind: "letrec*",
      entries: defs.map((d) => ({
        name: d.name,
        rhs: d.rhs,
        ...(d.site.cell === undefined ? {} : { cell: d.site.cell }),
      })),
    };
    const defEnv: WalkEnv = { subst, frames: [...env.frames, frame], recur: env.recur };
    for (const d of defs) {
      this.walkForCuts(d.rhs, defEnv, d.site);
      if (d.defForm !== undefined && d.rewrittenForm !== undefined && this.cuts.has(d.rhs)) {
        this.rewrites.set(d.defForm, d.rewrittenForm);
      }
      subst.set(d.name, classify(d.rhs as SchemeValue, this.bctx.reachClassifier, subst));
    }
    return { env: defEnv, forms, defs };
  }

  /** `(define (g x) …)` / `(define g rhs)` as a body-level binding: function forms become the
   *  equivalent `(lambda (x) …)` (cached per AST form so re-visits never mint duplicate closures). */
  private internalDefine(form: unknown, env: WalkEnv): InternalDefInfo | undefined {
    if (!(form instanceof APair) || !(form.car instanceof ASymbol) || opName(form.car) !== "define") return undefined;
    if (env.subst.has("define")) return undefined;
    const cached = this.internalDefCache.get(form);
    if (cached !== undefined) return cached;
    const rest = form.cdr;
    if (!(rest instanceof APair)) return undefined;
    const target = rest.car;
    if (target instanceof APair && target.car instanceof ASymbol) {
      const lam = new APair(sym("lambda"), new APair(target.cdr, rest.cdr), EMPTY_PROVENANCE, form.location);
      const rewrittenForm = new APair(
        sym("define"),
        new APair(target.car, new APair(lam, nil, EMPTY_PROVENANCE, form.location), EMPTY_PROVENANCE, form.location),
        EMPTY_PROVENANCE,
        form.location,
      );
      const info: InternalDefInfo = {
        name: opName(target.car),
        rhs: lam,
        site: holder(lam, form),
        defForm: form,
        rewrittenForm,
      };
      this.internalDefCache.set(form, info);
      return info;
    }
    if (target instanceof ASymbol && rest.cdr instanceof APair) {
      const info: InternalDefInfo = {
        name: opName(target),
        rhs: rest.cdr.car,
        site: { value: rest.cdr.car, cell: rest.cdr, parent: form },
        defForm: form,
      };
      this.internalDefCache.set(form, info);
      return info;
    }
    return undefined;
  }

  private spanOf(expr: unknown): string {
    return (expr !== null && typeof expr === "object" ? this.synthSpans.get(expr) : undefined) ?? scopeId(expr);
  }

  private emitWire(_expr: unknown, consumer: WireConsumer, env: WalkEnv, site: Site, span?: string): void {
    const peeled = env.inGuardBody ? { site, env } : this.peelValue(site, env);
    const targetExpr = peeled.site.value;
    this.walkForCuts(targetExpr, peeled.env, peeled.site);
    const wireSpan =
      span ?? (targetExpr instanceof APair ? this.synthSpans.get(targetExpr) : scopeId(peeled.site.parent));
    const emitted = unevalWire({
      expr: targetExpr,
      ...(wireSpan === undefined ? {} : { span: wireSpan }),
      cutSlots: this.cutSlots,
      occurrenceCuts: this.occurrenceCuts,
      elementCuts: this.elementCuts,
      rewrites: this.rewrites,
      lexicalBound: this.outerBound,
      exprCell: peeled.site.cell,
      ...(peeled.site.element === undefined ? {} : { exprElement: peeled.site.element }),
      frames: this.pruneRootFrame(targetExpr, peeled.env.frames, peeled.site),
      cuts: this.cuts,
      preludeNames: this.bctx.preludeNames,
      materialNames: this.bctx.materialNames,
      isBaseName: this.bctx.isBaseName,
    });
    const fact = this.factTagOf(targetExpr, peeled.env);
    this.wires.push({
      ...emitted,
      consumer,
      // eslint-disable-next-line unicorn/no-negated-condition -- omit fact when the expr has none
      ...(fact !== undefined ? { fact } : {}),
    });
  }

  /**
   * Drop root-frame entries (material value defines) the wire does not reach, folding
   * inner enclosing frames backwards first so inner bindings shadow outer `rootFrame` names.
   */
  private pruneRootFrame(expr: unknown, frames: readonly WireFrame[], site?: Site): readonly WireFrame[] {
    const root = this.rootFrame;
    if (root === undefined) return frames;
    const rootIdx = frames.indexOf(root);
    if (rootIdx === -1) return frames;
    const opts = {
      cuts: this.cuts,
      occurrenceCuts: this.occurrenceCuts,
      elementCuts: this.elementCuts,
      rewrites: this.rewrites,
    };
    const need = foldFramesFreeVars(
      freeVars(expr, {
        ...opts,
        formCell: site?.cell,
        ...(site?.element === undefined ? {} : { formElement: site.element }),
      }),
      frames,
      rootIdx + 1,
      opts,
    );
    const kept: WireFrameEntry[] = [];
    for (let i = root.entries.length - 1; i >= 0; i--) {
      const en = root.entries[i]!;
      if (!need.has(en.name)) continue;
      need.delete(en.name);
      for (const n of freeVars(en.rhs, { ...opts, formCell: en.cell })) need.add(n);
      kept.unshift(en);
    }
    return frames.map((f) => (f === root ? { kind: root.kind, entries: kept } : f)).filter((f) => f.entries.length > 0);
  }

  /**
   * Tag whole-body structural-fact reads only. Guards (match unevalWire FV order):
   * local shadow / pure prelude / material define / non-base name → never tag.
   */
  private factTagOf(expr: unknown, env: WalkEnv): WireFact | undefined {
    if (!(expr instanceof APair) || !(expr.car instanceof ASymbol)) return undefined;
    const op = opName(expr.car);
    if (env.subst.has(op) || !FACT_VERBS.has(op)) return undefined;
    if (this.bctx.preludeNames.has(op) || this.bctx.materialNames.has(op) || !this.bctx.isBaseName(op)) {
      return undefined;
    }
    if (operands(expr as APair<SchemeValue, SchemeValue>).length !== 1) return undefined;
    return { kind: "fact", verb: "length" };
  }

  private selectorReachesPort(selector: unknown, env: WalkEnv): boolean {
    return reachesPort(classify(selector as SchemeValue, this.bctx.reachClassifier, env.subst));
  }

  private isRecurSymbol(fn: unknown, env: WalkEnv): boolean {
    return fn instanceof ASymbol && !env.subst.has(opName(fn)) && env.recur?.name === opName(fn);
  }

  /** Element sites of a `cond`/`case`/`guard` clause: real cells for a paren clause, one stable
   *  synthetic list per bracket clause. */
  private clauseSites(raw: unknown): Site[] | undefined {
    if (raw instanceof APair) return sitesOf(raw, raw);
    if (raw === null || typeof raw !== "object") return undefined;
    const cached = this.synthClauseSites.get(raw);
    if (cached !== undefined) return cached;
    const els = clauseElements(raw);
    if (els === undefined) return undefined;
    const out = els.map((v) => holder(v, raw));
    this.synthClauseSites.set(raw, out);
    return out;
  }

  private condClausesOf(rest: unknown, env: WalkEnv): CondClause[] {
    const out: CondClause[] = [];
    for (const raw of chainOf(rest)) {
      const sites = this.clauseSites(raw);
      if (sites === undefined || sites.length === 0) continue;
      const firstSite = sites[0]!;
      const headSym = firstSite.value;
      const isElse =
        headSym instanceof ASymbol &&
        ((!env.subst.has("else") && opName(headSym) === "else") || opName(headSym) === ":else");
      const arrowSym = sites[1]?.value;
      const arrow =
        !isElse &&
        arrowSym instanceof ASymbol &&
        !opName(arrowSym).startsWith(":") &&
        !env.subst.has("=>") &&
        opName(arrowSym) === "=>";
      const bodySites = arrow ? sites.slice(2, 3) : sites.slice(1);
      out.push({
        test: firstSite.value,
        testSite: firstSite,
        isElse,
        arrow,
        body: bodySites.map((x) => x.value),
        bodySites,
      });
    }
    return out;
  }

  private caseClausesOf(rest: unknown, env: WalkEnv): CaseClause[] {
    const out: CaseClause[] = [];
    for (const raw of chainOf(rest)) {
      const sites = this.clauseSites(raw);
      if (sites === undefined || sites.length === 0) continue;
      const firstSite = sites[0]!;
      const headSym = firstSite.value;
      const isElse =
        headSym instanceof ASymbol &&
        ((!env.subst.has("else") && opName(headSym) === "else") || opName(headSym) === ":else");
      const arrowSym = sites[1]?.value;
      const arrow =
        arrowSym instanceof ASymbol &&
        !opName(arrowSym).startsWith(":") &&
        !env.subst.has("=>") &&
        opName(arrowSym) === "=>";
      const bodySites = arrow ? sites.slice(2, 3) : sites.slice(1);
      out.push({
        datums: firstSite.value,
        isElse,
        arrow,
        body: bodySites.map((x) => x.value),
        bodySites,
      });
    }
    return out;
  }

  /** Capture environment for a top-level material define ref: uses top-level `rootFrame` (when in `main`),
   *  never inner `let` bindings that shadow top-level names at the call site. */
  private defineCaptureEnv(): WalkEnv {
    return {
      subst: new Map(),
      frames: this.rootFrame === undefined ? [] : [this.rootFrame],
    };
  }

  // ── designation walk ───────────────────────────────────────────────────────

  /** Build every designated subterm under `expr`; returns true if `expr` holds any non-`recur` cut. */
  private walkForCuts(expr: unknown, env: WalkEnv, site: Site | null): boolean {
    const cutId = this.cuts.get(expr);
    if (cutId !== undefined) return this.isValueCut(cutId);
    if (site?.cell !== undefined) {
      const occId = this.occurrenceCuts.get(site.cell);
      if (occId !== undefined) return this.isValueCut(occId);
    }
    if (site?.element !== undefined) {
      const elId = this.elementCuts.get(site.element.container)?.get(site.element.index);
      if (elId !== undefined) return this.isValueCut(elId);
    }

    if (expr instanceof ASymbol) {
      const name = opName(expr);
      if (env.subst.has(name)) return false;
      const span = scopeId(site?.parent ?? expr);
      const sid = siteIdOf(site?.parent ?? expr);
      let node: WireframeNode | undefined;
      let capEnv = env;
      if (env.recur !== undefined && env.recur.name === name) {
        node = { kind: "opaque", op: name, span, ...(sid === undefined ? {} : { siteId: sid }) };
      } else if (this.bctx.materialNames.has(name)) {
        const rest = this.bctx.defineRests.get(name);
        const captures = this.bctx.defineCaptures.get(name) ?? [];
        node = {
          kind: "closure",
          span,
          ...(sid === undefined ? {} : { siteId: sid }),
          params: this.bctx.defineParams.get(name) ?? [],
          ...(rest === undefined ? {} : { rest }),
          captures,
          ref: { kind: "define", name },
        };
        capEnv = this.defineCaptureEnv();
      } else {
        const meta = this.bctx.classifier.metaOf(name);
        if (meta !== undefined && !isPurePipeMeta(meta)) {
          const role = meta.parallelizing
            ? "fan"
            : meta.sink || (meta.effectful && meta.outputOrigin === "void")
              ? "sink"
              : "source";
          node = {
            kind: "closure",
            span,
            ...(sid === undefined ? {} : { siteId: sid }),
            params: [],
            captures: [],
            ref: { kind: "port", op: name, role },
          };
        }
      }
      if (node === undefined) return false;
      const id = this.addNode(node);
      if (node.kind === "closure" && node.captures.length > 0) {
        this.pendingCaptures.push({ node: id, names: node.captures, env: capEnv, span });
      }
      if (site?.element !== undefined) {
        let byIdx = this.elementCuts.get(site.element.container);
        if (byIdx === undefined) {
          byIdx = new Map<number, number>();
          this.elementCuts.set(site.element.container, byIdx);
        }
        byIdx.set(site.element.index, id);
      } else if (site?.cell !== undefined) {
        this.occurrenceCuts.set(site.cell, id);
      }
      return true;
    }

    if (!(expr instanceof APair)) {
      // `[…]` / `{…}` literals are EVALUATED — track per-element cuts without keys on interned ASymbol.
      const els = literalElements(expr);
      let hasCut = false;
      if (els !== undefined) {
        for (let i = 0; i < els.length; i++) {
          if (this.walkForCuts(els[i], env, { value: els[i], element: { container: expr, index: i }, parent: expr })) {
            hasCut = true;
          }
        }
      }
      return hasCut;
    }

    const head = expr.car;
    if (head instanceof ASymbol && !env.subst.has(opName(head))) {
      const form = opName(head);
      switch (form) {
        case "quote":
        case "define-syntax":
        case "define-syntax-rule":
          return false;
        case "quasiquote": {
          let hasCut = false;
          const arg = expr.cdr instanceof APair ? expr.cdr.car : undefined;
          walkQuasi(arg, 1, (u, ucell) => {
            const uSite: Site | null = ucell instanceof APair ? { value: u, cell: ucell, parent: expr } : null;
            if (this.walkForCuts(u, env, uSite)) hasCut = true;
          });
          return hasCut;
        }
        case "if":
        case "when":
        case "unless": {
          const rest = expr.cdr;
          if (!(rest instanceof APair)) return false;
          const test = rest.car;
          if (this.selectorReachesPort(test, env)) {
            this.cuts.set(expr, this.buildMux(expr, rest, form, env));
            return true;
          }
          const testHasCut = this.walkForCuts(test, env, { value: test, cell: rest, parent: expr });
          let armHasCut = false;
          for (const arm of sitesOf(expr, rest.cdr)) {
            if (this.walkForCuts(arm.value, env, arm)) armHasCut = true;
          }
          if (armHasCut) {
            this.cuts.set(expr, this.buildMux(expr, rest, form, env));
            return true;
          }
          return testHasCut;
        }
        case "cond": {
          const clauses = this.condClausesOf(expr.cdr, env);
          const coupled = clauses.some(
            (c) =>
              (!c.isElse && this.selectorReachesPort(c.test, env)) ||
              (c.arrow &&
                c.body.length > 0 &&
                (this.isRecurSymbol(c.body[0], env) || this.selectorReachesPort(listOf(c.body[0], c.test), env))),
          );
          if (coupled) {
            this.cuts.set(expr, this.buildCondMux(expr, clauses, env));
            return true;
          }
          let selHasCut = false;
          for (const clause of clauses) {
            if (!clause.isElse && this.walkForCuts(clause.test, env, clause.testSite)) selHasCut = true;
          }
          let armHasCut = false;
          for (const clause of clauses) {
            if (clause.arrow) {
              if (
                clause.bodySites[0] &&
                !(clause.bodySites[0].value instanceof ASymbol) &&
                this.walkForCuts(clause.bodySites[0].value, env, clause.bodySites[0])
              ) {
                armHasCut = true;
              }
            } else {
              for (const b of clause.bodySites) {
                if (this.walkForCuts(b.value, env, b)) armHasCut = true;
              }
            }
          }
          if (armHasCut) {
            this.cuts.set(expr, this.buildCondMux(expr, clauses, env));
            return true;
          }
          return selHasCut;
        }
        case "let":
        case "let*":
        case "letrec":
        case "letrec*":
          return this.walkLet(expr, form, env);
        case "do": {
          const id = this.buildDoBinder(expr, env);
          if (id !== undefined) {
            this.cuts.set(expr, id);
            return true;
          }
          const rest = expr.cdr;
          if (!(rest instanceof APair)) return false;
          let initHasCut = false;
          for (const b of bindingEntries(rest.car, false)) {
            if (b.rest.length === 0) continue;
            const rawCell = b.cells?.[0];
            const initSite: Site =
              rawCell instanceof APair
                ? { value: b.rest[0], cell: rawCell as APair<SchemeValue, SchemeValue>, parent: expr }
                : holder(b.rest[0], expr);
            if (this.walkForCuts(b.rest[0], env, initSite)) initHasCut = true;
          }
          return initHasCut;
        }
        case "while": {
          const id = this.buildWhileBinder(expr, env);
          if (id !== undefined) {
            this.cuts.set(expr, id);
            return true;
          }
          return false;
        }
        case "guard": {
          if (!this.mentionsDesignated(expr.cdr, env)) return false;
          this.cuts.set(expr, this.buildGuard(expr, env));
          return true;
        }
        case "try": {
          if (!this.mentionsDesignated(expr.cdr, env)) return false;
          this.cuts.set(expr, this.buildTry(expr, env));
          return true;
        }
        case "and":
        case "or": {
          const sites = sitesOf(expr, expr.cdr);
          if (sites.length > 1 && sites.slice(0, -1).some((o) => this.selectorReachesPort(o.value, env))) {
            this.cuts.set(expr, this.buildAndOrMux(expr, form, sites, env));
            return true;
          }
          const firstHasCut = sites.length > 0 ? this.walkForCuts(sites[0]!.value, env, sites[0]!) : false;
          let restHasCut = false;
          for (const sub of sites.slice(1)) {
            if (this.walkForCuts(sub.value, env, sub)) restHasCut = true;
          }
          if (sites.length > 1 && restHasCut) {
            this.cuts.set(expr, this.buildAndOrMux(expr, form, sites, env));
            return true;
          }
          return firstHasCut || restHasCut;
        }
        case "case": {
          const rest = expr.cdr;
          if (!(rest instanceof APair)) return false;
          const key = rest.car;
          const keySite: Site = { value: key, cell: rest, parent: expr };
          const clauses = this.caseClausesOf(rest.cdr, env);
          const coupled =
            this.selectorReachesPort(key, env) ||
            clauses.some(
              (c) =>
                c.arrow &&
                c.body.length > 0 &&
                (this.isRecurSymbol(c.body[0], env) || this.selectorReachesPort(listOf(c.body[0], key), env)),
            );
          if (!this.noMux.has(expr) && coupled) {
            this.cuts.set(expr, this.buildCaseMux(expr, keySite, clauses, env));
            return true;
          }
          const keyHasCut = this.walkForCuts(key, env, keySite);
          let armHasCut = false;
          for (const clause of clauses) {
            if (clause.arrow) {
              if (
                clause.bodySites[0] &&
                !(clause.bodySites[0].value instanceof ASymbol) &&
                this.walkForCuts(clause.bodySites[0].value, env, clause.bodySites[0])
              ) {
                armHasCut = true;
              }
            } else {
              for (const b of clause.bodySites) {
                if (this.walkForCuts(b.value, env, b)) armHasCut = true;
              }
            }
          }
          if (!this.noMux.has(expr) && armHasCut) {
            this.cuts.set(expr, this.buildCaseMux(expr, keySite, clauses, env));
            return true;
          }
          return keyHasCut || armHasCut;
        }
        case "let-syntax":
        case "letrec-syntax": {
          const rest = expr.cdr;
          if (!(rest instanceof APair)) return false;
          const macNames = bindingEntries(rest.car, false).map((b) => b.name);
          const nextSubst = new Map(env.subst);
          for (const mn of macNames) nextSubst.set(mn, LEAF(mn));
          const inner: WalkEnv = {
            subst: nextSubst,
            frames: env.frames,
            recur: env.recur,
            inGuardBody: env.inGuardBody,
          };
          let hasCut = false;
          for (const b of sitesOf(expr, rest.cdr)) {
            if (this.walkForCuts(b.value, inner, b)) hasCut = true;
          }
          return hasCut;
        }
        case "begin": {
          const { env: bodyEnv, forms, defs } = this.enterBody(sitesOf(expr, expr.cdr), env);
          let hasCut = defs.some((d) => this.cuts.has(d.rhs));
          if (env.inGuardBody || this.keepBeginAll.has(expr)) {
            for (const f of forms) {
              if (this.walkForCuts(f.value, bodyEnv, f)) hasCut = true;
            }
            return hasCut;
          }
          for (const f of forms.slice(0, -1)) {
            if (this.walkForCuts(f.value, bodyEnv, f)) hasCut = true;
          }
          const last = forms.at(-1);
          const lastHasCut = last === undefined ? false : this.walkForCuts(last.value, bodyEnv, last);
          if (last !== undefined && (forms.length > 1 || defs.length > 0)) {
            if (defs.length === 0 && !(last.cell !== undefined && this.occurrenceCuts.has(last.cell))) {
              this.rewrites.set(expr, last.value);
            } else {
              const defForms = defs
                .map((d) => this.rewrites.get(d.defForm) ?? d.defForm)
                .filter((d): d is NonNullable<typeof d> => d !== undefined);
              this.rewrites.set(
                expr,
                new APair(expr.car, appendChainWithTail(defForms, last), EMPTY_PROVENANCE, expr.location),
              );
            }
          }
          return hasCut || lastHasCut;
        }
        case "lambda": {
          if (!(expr.cdr instanceof APair) || this.pureLambdas.has(expr)) return false;
          const id = this.buildClosure(expr, expr.cdr, env);
          if (id === undefined) {
            this.pureLambdas.add(expr);
            return false;
          }
          this.cuts.set(expr, id);
          return true;
        }
        case "define": {
          const info = this.internalDefine(expr, env);
          if (info !== undefined && info.rewrittenForm !== undefined) {
            const cut = this.walkForCuts(info.rhs, env, info.site);
            if (this.cuts.has(info.rhs)) this.rewrites.set(expr, info.rewrittenForm);
            return cut;
          }
          const rest = expr.cdr;
          if (!(rest instanceof APair)) return false;
          const extended = new Map(env.subst);
          if (rest.car instanceof APair) for (const p of lambdaParams(rest.car.cdr)) extended.set(p, LEAF(p));
          const inner: WalkEnv = { subst: extended, frames: env.frames, recur: env.recur };
          let hasCut = false;
          for (const b of sitesOf(expr, rest.cdr)) {
            if (this.walkForCuts(b.value, inner, b)) hasCut = true;
          }
          return hasCut;
        }
        default:
          break;
      }
    }

    if (head instanceof APair) {
      let hasCut = this.walkForCuts(head, env, { value: head, cell: expr, parent: expr });
      for (const a of sitesOf(expr, expr.cdr)) {
        if (this.walkForCuts(a.value, env, a)) hasCut = true;
      }
      return hasCut;
    }
    if (!(head instanceof ASymbol)) {
      let hasCut = false;
      for (const a of sitesOf(expr, expr.cdr)) {
        if (this.walkForCuts(a.value, env, a)) hasCut = true;
      }
      return hasCut;
    }

    const op = opName(head);
    if (!env.subst.has(op)) {
      if (env.recur !== undefined && op === env.recur.name) {
        const argSites = sitesOf(expr, expr.cdr);
        const { id, argHasCut } = this.buildArgNode({ kind: "recur", span: this.spanOf(expr) }, argSites, env);
        this.cuts.set(expr, id);
        return argHasCut;
      }
      if (this.bctx.materialNames.has(op)) {
        const span = this.spanOf(expr);
        const argSites = sitesOf(expr, expr.cdr);
        const { id } = this.buildArgNode({ kind: "template-ref", name: op, span }, argSites, env);
        const captures = this.bctx.defineCaptures.get(op) ?? [];
        if (captures.length > 0) {
          this.pendingCaptures.push({ node: id, names: captures, env: this.defineCaptureEnv(), span });
        }
        this.cuts.set(expr, id);
        return true;
      }
      const meta = this.bctx.classifier.metaOf(op);
      if (meta !== undefined && !isPurePipeMeta(meta)) {
        if (meta.parallelizing) {
          this.cuts.set(expr, this.buildFan(expr, op, env));
          return true;
        }
        const kind = meta.sink || (meta.effectful && meta.outputOrigin === "void") ? "sink" : "source";
        const argSites = sitesOf(expr, expr.cdr);
        const sid = siteIdOf(expr);
        const { id } = this.buildArgNode(
          { kind, op, span: this.spanOf(expr), ...(sid === undefined ? {} : { siteId: sid }) },
          argSites,
          env,
        );
        this.cuts.set(expr, id);
        return true;
      }
      if (!env.inGuardBody) {
        const fieldId = this.tryBuildFieldProjection(expr, op, env);
        if (fieldId !== undefined) {
          this.cuts.set(expr, fieldId);
          return true;
        }
      }
    }
    let hasCut = false;
    for (const a of sitesOf(expr, expr.cdr)) {
      if (this.walkForCuts(a.value, env, a)) hasCut = true;
    }
    return hasCut;
  }

  /** Does `form` NAME anything designated (material define, non-pipe meta, the loop name)? */
  private mentionsDesignated(form: unknown, env: WalkEnv): boolean {
    for (const name of referencedSymbols(form)) {
      if (env.subst.has(name)) continue;
      if (this.bctx.materialNames.has(name) || env.recur?.name === name) return true;
      const meta = this.bctx.classifier.metaOf(name);
      if (meta !== undefined && !isPurePipeMeta(meta)) return true;
    }
    return false;
  }

  private hasCutInSubtree(root: unknown): boolean {
    const seen = new Set<object>();
    const stack: unknown[] = [root];
    while (stack.length > 0) {
      let cur = stack.pop();
      while (cur !== null && typeof cur === "object") {
        if (this.cuts.has(cur) || this.occurrenceCuts.has(cur) || this.elementCuts.has(cur)) return true;
        if (seen.has(cur)) break;
        seen.add(cur);
        if (cur instanceof APair) {
          stack.push(cur.car);
          cur = cur.cdr;
          continue;
        }
        const els = literalElements(cur);
        if (els !== undefined) {
          for (const el of els) stack.push(el);
        }
        break;
      }
    }
    return false;
  }

  private exprTouchesCut(form: unknown, env: WalkEnv): boolean {
    return this.mentionsDesignated(form, env) || this.selectorReachesPort(form, env) || this.hasCutInSubtree(form);
  }

  private tryUnaliasStep(
    site: Site,
    env: WalkEnv,
    visited: Set<WireFrameEntry>,
  ): { readonly site: Site; readonly env: WalkEnv } | undefined {
    if (!(site.value instanceof ASymbol) || site.value instanceof AKeywordSymbol) return undefined;
    const name = opName(site.value);
    for (let fIdx = env.frames.length - 1; fIdx >= 0; fIdx--) {
      const frame = env.frames[fIdx]!;
      for (let eIdx = frame.entries.length - 1; eIdx >= 0; eIdx--) {
        const entry = frame.entries[eIdx]!;
        if (entry.name !== name) continue;
        if (frame.pinned || (frame.kind !== "let" && frame.kind !== "let*")) return undefined;
        const rhsEnv = this.entryEnv.get(entry);
        if (rhsEnv === undefined || visited.has(entry)) return undefined;
        visited.add(entry);
        const cell = entry.cell instanceof APair ? (entry.cell as APair<SchemeValue, SchemeValue>) : undefined;
        return {
          site: { value: entry.rhs, ...(cell === undefined ? {} : { cell }), parent: site.parent },
          env: rhsEnv,
        };
      }
    }
    return undefined;
  }

  /** Build a `field` projection node when an accessor (`car`/`cdr`/`c[ad]+r`/`list-ref`/
   *  `vector-ref`/`:key`/`dict-ref`/`@`) targets a port-reaching static constructor
   *  (`cons`/`list`/`vector`/`[...]`/`dict`/`{...}`), pruning discarded siblings. */
  private tryBuildFieldProjection(expr: APair<SchemeValue, SchemeValue>, op: string, env: WalkEnv): number | undefined {
    const argSites = sitesOf(expr, expr.cdr);
    const allowQuotedKey = !env.subst.has("quote");
    let steps: WirePathStep[];
    let family: "pair" | "list-index" | "vector" | "dict";
    let defaultSite: Site | undefined;

    if (op === "car" && argSites.length === 1) {
      steps = [{ kind: "car" }];
      family = "pair";
    } else if (op === "cdr" && argSites.length === 1) {
      steps = [{ kind: "cdr" }];
      family = "pair";
    } else if (/^c([ad]{2,4})r$/.test(op) && argSites.length === 1) {
      const inner = /^c([ad]{2,4})r$/.exec(op)![1]!;
      steps = [...inner].reverse().map((c): WirePathStep => (c === "a" ? { kind: "car" } : { kind: "cdr" }));
      family = "pair";
    } else if ((op === "list-ref" || op === "vector-ref") && argSites.length === 2) {
      const idx = nonNegExactIndex(argSites[1]!.value);
      if (idx === undefined) return undefined;
      steps = [{ kind: "index", index: idx }];
      family = op === "list-ref" ? "list-index" : "vector";
    } else if (op.startsWith(":") && op.length > 1 && (argSites.length === 1 || argSites.length === 2)) {
      steps = [{ kind: "key", key: op.slice(1) }];
      family = "dict";
      defaultSite = argSites[1];
    } else if ((op === "dict-ref" || op === "@") && (argSites.length === 2 || argSites.length === 3)) {
      const key = dictKeyOfDatum(argSites[1]!.value, allowQuotedKey);
      if (key === undefined) return undefined;
      steps = [{ kind: "key", key }];
      family = "dict";
      defaultSite = argSites[2];
    } else {
      return undefined;
    }

    const queue: WirePathStep[] = [...steps];
    let curSite = argSites[0]!;
    let curEnv = env;
    let curInline = true;
    const inlineDiscards: { readonly site: Site; readonly env: WalkEnv }[] = [];
    let defaultInlineDiscard = false;
    let touchedCut =
      this.exprTouchesCut(curSite.value, curEnv) ||
      (defaultSite !== undefined && this.exprTouchesCut(defaultSite.value, env));
    const visitedEntries = new Set<WireFrameEntry>();
    let lastStep: WirePathStep = steps[steps.length - 1]!;

    while (queue.length > 0) {
      while (curSite.value instanceof ASymbol && !(curSite.value instanceof AKeywordSymbol)) {
        const unaliased = this.tryUnaliasStep(curSite, curEnv, visitedEntries);
        if (unaliased === undefined) return undefined;
        curSite = unaliased.site;
        curEnv = unaliased.env;
        curInline = false;
        if (this.exprTouchesCut(curSite.value, curEnv)) touchedCut = true;
      }
      if (!touchedCut) return undefined;

      const step = queue.shift()!;
      lastStep = step;
      const val = curSite.value;

      if (family === "dict" && step.kind === "key") {
        if (ADict.isDictLiteral(val) && val.lowerCtor === undefined && !curEnv.subst.has("dict")) {
          const forms = val.literalForms;
          if (forms.length % 2 !== 0) return undefined;
          const entries: { readonly key: string; readonly site: Site }[] = [];
          for (let i = 0; i < forms.length; i += 2) {
            const k = dictKeyOfDatum(forms[i], !curEnv.subst.has("quote"));
            if (k === undefined) return undefined;
            entries.push({
              key: k,
              site: { value: forms[i + 1], element: { container: val, index: i + 1 }, parent: val },
            });
          }
          const matchIdx = entries.findLastIndex((e) => e.key === step.key);
          if (curInline) {
            for (let i = 0; i < entries.length; i++) {
              if (i !== matchIdx) inlineDiscards.push({ site: entries[i]!.site, env: curEnv });
            }
          }
          if (matchIdx !== -1) {
            if (defaultSite !== undefined && queue.length === 0) defaultInlineDiscard = true;
            curSite = entries[matchIdx]!.site;
          } else if (defaultSite === undefined) {
            curSite = holder(listOf(sym("quote"), nil), expr);
          } else {
            curSite = defaultSite;
            curEnv = env;
            curInline = true;
          }
          continue;
        }
        if (
          val instanceof APair &&
          val.car instanceof ASymbol &&
          !(val.car instanceof AKeywordSymbol) &&
          !curEnv.subst.has("dict") &&
          opName(val.car) === "dict"
        ) {
          const cArgs = sitesOf(val, val.cdr);
          if (cArgs.length % 2 !== 0) return undefined;
          const entries: { readonly key: string; readonly site: Site }[] = [];
          for (let i = 0; i < cArgs.length; i += 2) {
            const k = dictKeyOfDatum(cArgs[i]!.value, !curEnv.subst.has("quote"));
            if (k === undefined) return undefined;
            entries.push({ key: k, site: cArgs[i + 1]! });
          }
          const matchIdx = entries.findLastIndex((e) => e.key === step.key);
          if (curInline) {
            for (let i = 0; i < entries.length; i++) {
              if (i !== matchIdx) inlineDiscards.push({ site: entries[i]!.site, env: curEnv });
            }
          }
          if (matchIdx !== -1) {
            if (defaultSite !== undefined && queue.length === 0) defaultInlineDiscard = true;
            curSite = entries[matchIdx]!.site;
          } else if (defaultSite === undefined) {
            curSite = holder(listOf(sym("quote"), nil), expr);
          } else {
            curSite = defaultSite;
            curEnv = env;
            curInline = true;
          }
          continue;
        }
        return undefined;
      }

      if (family === "vector" && step.kind === "index") {
        if (val instanceof AVector && val.evalElements && val.lowerCtor === undefined && !curEnv.subst.has("vector")) {
          const els = val.__vector__;
          if (step.index >= els.length) return undefined;
          const elSites: Site[] = els.map((el, i) => ({
            value: el,
            element: { container: val, index: i },
            parent: val,
          }));
          if (curInline) {
            for (let i = 0; i < elSites.length; i++) {
              if (i !== step.index) inlineDiscards.push({ site: elSites[i]!, env: curEnv });
            }
          }
          curSite = elSites[step.index]!;
          continue;
        }
        if (
          val instanceof APair &&
          val.car instanceof ASymbol &&
          !(val.car instanceof AKeywordSymbol) &&
          !curEnv.subst.has("vector") &&
          opName(val.car) === "vector"
        ) {
          const cArgs = sitesOf(val, val.cdr);
          if (step.index >= cArgs.length) return undefined;
          if (curInline) {
            for (let i = 0; i < cArgs.length; i++) {
              if (i !== step.index) inlineDiscards.push({ site: cArgs[i]!, env: curEnv });
            }
          }
          curSite = cArgs[step.index]!;
          continue;
        }
        return undefined;
      }

      if (
        (family === "pair" || family === "list-index") &&
        val instanceof APair &&
        val.car instanceof ASymbol &&
        !(val.car instanceof AKeywordSymbol)
      ) {
        const ctor = opName(val.car);
        if (curEnv.subst.has(ctor)) return undefined;
        const cArgs = sitesOf(val, val.cdr);
        if (ctor === "cons" && cArgs.length === 2) {
          if (step.kind === "car") {
            if (curInline) inlineDiscards.push({ site: cArgs[1]!, env: curEnv });
            curSite = cArgs[0]!;
            continue;
          }
          if (step.kind === "cdr") {
            if (curInline) inlineDiscards.push({ site: cArgs[0]!, env: curEnv });
            curSite = cArgs[1]!;
            continue;
          }
          if (step.kind === "index") {
            if (step.index === 0) {
              if (curInline) inlineDiscards.push({ site: cArgs[1]!, env: curEnv });
              curSite = cArgs[0]!;
              continue;
            }
            if (curInline) inlineDiscards.push({ site: cArgs[0]!, env: curEnv });
            curSite = cArgs[1]!;
            queue.unshift({ kind: "index", index: step.index - 1 });
            continue;
          }
        }
        if (ctor === "list") {
          if (step.kind === "car" && cArgs.length > 0) {
            if (curInline) {
              for (let i = 1; i < cArgs.length; i++) inlineDiscards.push({ site: cArgs[i]!, env: curEnv });
            }
            curSite = cArgs[0]!;
            continue;
          }
          if (step.kind === "cdr" && cArgs.length > 0) {
            if (curInline) inlineDiscards.push({ site: cArgs[0]!, env: curEnv });
            if (cArgs.length === 1) {
              curSite = holder(listOf(sym("quote"), nil), val);
            } else {
              const tailPair = (val.cdr as APair<SchemeValue, SchemeValue>).cdr;
              const synth = new APair(sym("list"), tailPair, EMPTY_PROVENANCE, val.location);
              curSite = holder(synth, val);
            }
            continue;
          }
          if (step.kind === "index" && step.index < cArgs.length) {
            if (curInline) {
              for (let i = 0; i < cArgs.length; i++) {
                if (i !== step.index) inlineDiscards.push({ site: cArgs[i]!, env: curEnv });
              }
            }
            curSite = cArgs[step.index]!;
            continue;
          }
        }
      }
      return undefined;
    }

    if (!touchedCut) return undefined;
    const id = this.addNode({
      kind: "field",
      op,
      step: lastStep,
      span: this.spanOf(expr),
    });
    for (const d of inlineDiscards) this.walkDropped(d.site, d.env);
    if (defaultInlineDiscard && defaultSite !== undefined) this.walkDropped(defaultSite, env);
    this.emitWire(curSite.value, { node: id, slot: "value" }, curEnv, curSite);
    return id;
  }

  /** Clause env: the condition variable resolves to THIS guard's caught condition. */
  private conditionEnv(id: number, varName: string, env: WalkEnv): WalkEnv {
    const sentinel: unknown = {};
    this.cuts.set(sentinel, id);
    this.cutSlots.set(sentinel, "condition");
    const subst = new Map(env.subst);
    subst.set(varName, LEAF(varName));
    return {
      subst,
      frames: [...env.frames, { kind: "let", entries: [{ name: varName, rhs: sentinel }], pinned: true }],
      recur: env.recur,
    };
  }

  /** `(guard (e clause…) body…)` → guard node: `body` wire, then `selector{k}`/`arm{k}` per clause. */
  private buildGuard(expr: APair<SchemeValue, SchemeValue>, env: WalkEnv): number {
    const rest = expr.cdr as APair<SchemeValue, SchemeValue>;
    const spec = rest.car;
    const varName = spec instanceof APair && spec.car instanceof ASymbol ? opName(spec.car) : "__condition";
    const clauseParseSubst = new Map(env.subst);
    clauseParseSubst.set(varName, LEAF(varName));
    const clauses = spec instanceof APair ? this.condClausesOf(spec.cdr, { ...env, subst: clauseParseSubst }) : [];
    const id = this.addNode({
      kind: "guard",
      op: "guard",
      span: scopeId(expr),
      var: varName,
      clauses: clauses.length,
      hasFinally: false,
    });
    const rawSites = sitesOf(expr, rest.cdr);
    const { env: bodyEnv, forms, defs } = this.enterBody(rawSites, env);
    const bodyList = defs.length === 0 ? rest.cdr : (listOf(...forms.map((f) => f.value)) as SchemeValue);
    const bodyForm = new APair(sym("begin"), bodyList, EMPTY_PROVENANCE, expr.location);
    this.keepBeginAll.add(bodyForm);
    this.emitWire(bodyForm, { node: id, slot: "body" }, { ...bodyEnv, inGuardBody: true }, holder(bodyForm, expr));
    this.emitClauses(id, clauses, this.conditionEnv(id, varName, env), expr);
    return id;
  }

  private emitClauses(
    id: number,
    clauses: readonly CondClause[],
    clauseEnv: WalkEnv,
    expr: APair<SchemeValue, SchemeValue>,
  ): void {
    const parentSpan = scopeId(expr);
    let sel = 0;
    clauses.forEach((clause, k) => {
      if (!clause.isElse) {
        this.emitWire(clause.test, { node: id, slot: `selector${sel++}` }, clauseEnv, clause.testSite);
      }
      for (const dropped of clause.arrow ? [] : clause.bodySites.slice(0, -1)) {
        this.walkForCuts(dropped.value, clauseEnv, dropped);
      }
      let armSite: Site;
      if (clause.arrow) {
        const call = listOf(clause.body[0], clause.test) as object;
        this.synthSpans.set(call, `${parentSpan}#clause${k}`);
        armSite = holder(call, expr);
      } else {
        armSite = clause.bodySites.at(-1) ?? clause.testSite;
      }
      this.emitWire(armSite.value, { node: id, slot: `arm${k}` }, clauseEnv, armSite);
    });
  }

  /** `(try body… (catch (e) handler…) (finally f…))` lowers to the same node. */
  private buildTry(expr: APair<SchemeValue, SchemeValue>, env: WalkEnv): number {
    const rest = expr.cdr as APair<SchemeValue, SchemeValue>;
    const parts = sitesOf(expr, rest);
    const isMarker = (s: Site, name: string): s is Site & { value: APair<SchemeValue, SchemeValue> } =>
      s.value instanceof APair &&
      s.value.car instanceof ASymbol &&
      !env.subst.has(name) &&
      opName(s.value.car) === name;
    const catchSite = parts.find((s) => isMarker(s, "catch"));
    const finallySites = parts.filter((s) => isMarker(s, "finally"));
    const catchForm = catchSite?.value as APair<SchemeValue, SchemeValue> | undefined;
    const catchRest = catchForm?.cdr instanceof APair ? catchForm.cdr : undefined;
    const varSpec = catchRest?.car;
    const varName = varSpec instanceof APair && varSpec.car instanceof ASymbol ? opName(varSpec.car) : "__condition";
    const handlers = catchRest === undefined ? [] : sitesOf(catchForm, catchRest.cdr);
    const id = this.addNode({
      kind: "guard",
      op: "try",
      span: scopeId(expr),
      var: varName,
      clauses: catchForm === undefined ? 0 : 1,
      hasFinally: finallySites.length > 0,
    });
    const bodySites = parts.filter((s) => !isMarker(s, "catch") && !isMarker(s, "finally"));
    const { env: bodyEnv, forms } = this.enterBody(bodySites, env);
    const bodyForm = new APair(
      sym("begin"),
      listOf(...forms.map((x) => x.value)) as SchemeValue,
      EMPTY_PROVENANCE,
      expr.location,
    );
    this.keepBeginAll.add(bodyForm);
    this.emitWire(bodyForm, { node: id, slot: "body" }, { ...bodyEnv, inGuardBody: true }, holder(bodyForm, expr));
    if (catchForm !== undefined) {
      const clauseEnv = this.conditionEnv(id, varName, env);
      for (const dropped of handlers.slice(0, -1)) this.walkForCuts(dropped.value, clauseEnv, dropped);
      const armSite = handlers.at(-1) ?? holder(schemeFalse, expr);
      this.emitWire(schemeTrue, { node: id, slot: "selector0" }, clauseEnv, holder(schemeTrue, expr));
      this.emitWire(armSite.value, { node: id, slot: "arm0" }, clauseEnv, armSite);
    }
    for (const f of finallySites) {
      const fc = f.value.cdr;
      for (const dropped of fc instanceof APair ? sitesOf(f.value, fc) : []) this.walkDropped(dropped, env);
    }
    return id;
  }

  /** A lambda literal → `closure` node with a PRIVATE interior (I5). */
  private buildClosure(
    expr: APair<SchemeValue, SchemeValue>,
    rest: APair<SchemeValue, SchemeValue>,
    env: WalkEnv,
  ): number | undefined {
    const { params, rest: restName } = lambdaFormals(rest.car);
    const formals = restName === undefined ? params : [...params, restName];
    const intSubst = new Map(env.subst);
    for (const p of formals) intSubst.set(p, LEAF(p));
    const interior = new GraphBuilder(this.bctx, new Set(intSubst.keys()));
    const intEnv: WalkEnv = { subst: intSubst, frames: [] };
    interior.walkBody(sitesOf(expr, rest.cdr), intEnv, "egress");
    const template = interior.finish();
    if (template.nodes.every((n) => n.kind === "port")) return undefined;
    const names = captureNames(template, formals);
    const span = scopeId(expr);
    const sid = siteIdOf(expr);
    const id = this.addNode({
      kind: "closure",
      span,
      ...(sid === undefined ? {} : { siteId: sid }),
      params,
      ...(restName === undefined ? {} : { rest: restName }),
      template,
      captures: names,
    });
    this.pendingCaptures.push({ node: id, names, env, span });
    this.bctx.closureSites.set(rest.cdr, { templateHash: hashGraph(template), rootOrdinal: id });
    return id;
  }

  /** Enter a non-named `let`/`let*`/`letrec`/`letrec*` form, walking bindings and internal body defines. */
  private enterLet(
    expr: APair<SchemeValue, SchemeValue>,
    kind: "let" | "let*" | "letrec" | "letrec*",
    rest: APair<SchemeValue, SchemeValue>,
    env: WalkEnv,
  ): { env: WalkEnv; forms: Site[]; defs: InternalDefInfo[]; hasCut: boolean } {
    const entries = this.letEntriesFor(expr, rest.car);
    const sequential = kind !== "let";
    const recursive = kind === "letrec" || kind === "letrec*";
    const extended = new Map(env.subst);
    if (recursive) for (const entry of entries) extended.set(entry.name, LEAF(entry.name));
    const wireEntries = entries.map(frameEntry);
    const fullFrame: WireFrame = { kind, entries: wireEntries };
    const partial: WireFrameEntry[] = [];
    let hasCut = false;
    entries.forEach((entry, idx) => {
      const wireEntry = wireEntries[idx]!;
      const rhsEnv: WalkEnv = recursive
        ? { subst: extended, frames: [...env.frames, fullFrame], recur: env.recur }
        : sequential
          ? { subst: extended, frames: [...env.frames, { kind, entries: [...partial] }], recur: env.recur }
          : env;
      if (!recursive) this.entryEnv.set(wireEntry, rhsEnv);
      if (entry.rhs !== undefined && this.walkForCuts(entry.rhs, rhsEnv, entry.site)) hasCut = true;
      const rhsSubst = sequential ? extended : env.subst;
      const rhsNode: LineageNode =
        entry.rhs === undefined
          ? { kind: "literal" }
          : classify(entry.rhs as SchemeValue, this.bctx.reachClassifier, rhsSubst);
      extended.set(entry.name, rhsNode);
      partial.push(wireEntry);
    });
    const bodyEnv: WalkEnv = { subst: extended, frames: [...env.frames, fullFrame], recur: env.recur };
    const entered = this.enterBody(sitesOf(expr, rest.cdr), bodyEnv);
    if (entered.defs.some((d) => this.cuts.has(d.rhs))) hasCut = true;
    return { env: entered.env, forms: entered.forms, defs: entered.defs, hasCut };
  }

  /** Let-family transparent to designation; named let → binder with interior. */
  private walkLet(
    expr: APair<SchemeValue, SchemeValue>,
    kind: "let" | "let*" | "letrec" | "letrec*",
    env: WalkEnv,
  ): boolean {
    const rest = expr.cdr;
    if (!(rest instanceof APair)) return false;
    if (kind === "let" && rest.car instanceof ASymbol) {
      const id = this.buildNamedLetBinder(expr, rest, env);
      if (id !== undefined) {
        this.cuts.set(expr, id);
        return true;
      }
      const afterName = rest.cdr;
      const entries = afterName instanceof APair ? this.letEntriesFor(expr, afterName.car) : [];
      let initHasCut = false;
      for (const e of entries) {
        if (this.walkForCuts(e.rhs, env, e.site)) initHasCut = true;
      }
      return initHasCut;
    }
    const entered = this.enterLet(expr, kind, rest, env);
    let hasCut = entered.hasCut;
    const forms = entered.forms;
    if (env.inGuardBody) {
      for (const b of forms) {
        if (this.walkForCuts(b.value, entered.env, b)) hasCut = true;
      }
      return hasCut;
    }
    for (const dropped of forms.slice(0, -1)) {
      if (this.walkForCuts(dropped.value, entered.env, dropped)) hasCut = true;
    }
    const last = forms.at(-1);
    if (last !== undefined) {
      if (this.walkForCuts(last.value, entered.env, last)) hasCut = true;
      if (forms.length > 1) {
        const defForms = entered.defs
          .map((d) => this.rewrites.get(d.defForm) ?? d.defForm)
          .filter((d): d is NonNullable<typeof d> => d !== undefined);
        const bodyChain = appendChainWithTail(defForms, last);
        this.rewrites.set(
          expr,
          new APair(
            expr.car,
            new APair(rest.car, bodyChain, EMPTY_PROVENANCE, expr.location),
            EMPTY_PROVENANCE,
            expr.location,
          ),
        );
      }
    }
    return hasCut;
  }

  // ── node constructors ──────────────────────────────────────────────────────

  private buildArgNode(
    node: WireframeNode,
    argSites: readonly Site[],
    env: WalkEnv,
  ): { id: number; argHasCut: boolean } {
    const id = this.addNode(node);
    let argHasCut = false;
    argSites.forEach((a, i) => {
      if (this.walkForCuts(a.value, env, a)) argHasCut = true;
      this.emitWire(a.value, { node: id, slot: `arg${i}` }, env, a);
    });
    return { id, argHasCut };
  }

  private buildMux(
    expr: APair<SchemeValue, SchemeValue>,
    rest: APair<SchemeValue, SchemeValue>,
    form: string,
    env: WalkEnv,
  ): number {
    const testSite: Site = { value: rest.car, cell: rest, parent: expr };
    const bodySites = sitesOf(expr, rest.cdr);
    const arms = form === "if" ? bodySites : bodySites.length > 0 ? [bodySites[bodySites.length - 1]!] : [];
    if (form !== "if") for (const dropped of bodySites.slice(0, -1)) this.walkForCuts(dropped.value, env, dropped);
    const id = this.addNode({ kind: "mux", op: form, span: scopeId(expr), arms: arms.length });
    this.emitWire(testSite.value, { node: id, slot: "selector" }, env, testSite);
    arms.forEach((arm, k) => this.emitWire(arm.value, { node: id, slot: `arm${k}` }, env, arm));
    return id;
  }

  private buildCondMux(expr: APair<SchemeValue, SchemeValue>, clauses: readonly CondClause[], env: WalkEnv): number {
    const parentSpan = scopeId(expr);
    const id = this.addNode({ kind: "mux", op: "cond", span: parentSpan, arms: clauses.length });
    let sel = 0;
    clauses.forEach((clause, k) => {
      if (!clause.isElse) this.emitWire(clause.test, { node: id, slot: `selector${sel++}` }, env, clause.testSite);
      let armSite: Site;
      if (clause.arrow) {
        const call = listOf(clause.body[0], clause.test) as object;
        this.synthSpans.set(call, `${parentSpan}#clause${k}`);
        armSite = holder(call, expr);
      } else {
        armSite = clause.bodySites.length > 0 ? clause.bodySites[clause.bodySites.length - 1]! : clause.testSite;
      }
      for (const dropped of clause.arrow ? [] : clause.bodySites.slice(0, -1)) {
        this.walkForCuts(dropped.value, env, dropped);
      }
      this.emitWire(armSite.value, { node: id, slot: `arm${k}` }, env, armSite);
    });
    return id;
  }

  private buildAndOrMux(
    expr: APair<SchemeValue, SchemeValue>,
    form: string,
    sites: readonly Site[],
    env: WalkEnv,
  ): number {
    const [first, ...rest] = sites;
    if (first === undefined || rest.length === 0) {
      throw new Error("buildAndOrMux requires at least two sites");
    }
    const id = this.addNode({ kind: "mux", op: form, span: scopeId(expr), arms: 1 });
    this.emitWire(first.value, { node: id, slot: "selector" }, env, first);
    const armSite = rest.length === 1 ? rest[0] : undefined;
    const armExpr =
      armSite === undefined ? new APair(expr.car, rest[0]!.cell!, EMPTY_PROVENANCE, expr.location) : armSite.value;
    this.emitWire(armExpr, { node: id, slot: "arm0" }, env, armSite ?? holder(armExpr, expr));
    return id;
  }

  private buildCaseMux(
    expr: APair<SchemeValue, SchemeValue>,
    keySite: Site,
    clauses: readonly CaseClause[],
    env: WalkEnv,
  ): number {
    const key = keySite.value;
    const parentSpan = scopeId(expr);
    const id = this.addNode({ kind: "mux", op: "case", span: parentSpan, arms: clauses.length });
    let sel = 0;
    clauses.forEach((clause, k) => {
      if (!clause.isElse) {
        const test = listOf(sym("case"), key, listOf(clause.datums, schemeTrue), listOf(sym("else"), schemeFalse));
        this.noMux.add(test as object);
        this.emitWire(test, { node: id, slot: `selector${sel++}` }, env, holder(test, expr));
      }
      const bodySites = clause.arrow ? [] : clause.bodySites;
      for (const dropped of bodySites.slice(0, -1)) this.walkForCuts(dropped.value, env, dropped);
      let armSite: Site;
      if (clause.arrow) {
        const call = listOf(clause.body[0], key) as object;
        this.synthSpans.set(call, `${parentSpan}#clause${k}`);
        armSite = holder(call, expr);
      } else {
        armSite = bodySites.at(-1) ?? holder(listOf(sym("if"), schemeFalse, schemeFalse), expr);
      }
      this.emitWire(armSite.value, { node: id, slot: `arm${k}` }, env, armSite);
    });
    return id;
  }

  /** True when a fan callback symbol resolves BY NAME in the hermetic env (prelude / base). */
  private isByName(fn: ASymbol, env: WalkEnv): boolean {
    const name = opName(fn);
    if (env.subst.has(name) || this.bctx.materialNames.has(name)) return false;
    const meta = this.bctx.classifier.metaOf(name);
    if (meta !== undefined && !isPurePipeMeta(meta)) return false;
    return this.bctx.preludeNames.has(name) || this.bctx.isBaseName(name);
  }

  /** Fan = I5 region host; lambda body → private template interior. */
  private buildFan(expr: APair<SchemeValue, SchemeValue>, op: string, env: WalkEnv): number {
    const argSites = sitesOf(expr, expr.cdr);
    const fnSite = argSites[0];
    const fn = fnSite?.value;
    const lengthPreserving = op === "map" || op === "vector-map";
    let template: WireframeGraph | undefined;
    let elementParams: string[] | undefined;
    let elementRest: string | undefined;
    let formals: string[] | undefined;
    let fnOp: string | undefined;
    let fnWire = false;
    let siteKey: object | undefined;
    let captureEnv: WalkEnv = env;
    if (fn instanceof APair && fn.car instanceof ASymbol && opName(fn.car) === "lambda" && fn.cdr instanceof APair) {
      const parsed = lambdaFormals(fn.cdr.car);
      const allFormals = parsed.rest === undefined ? parsed.params : [...parsed.params, parsed.rest];
      const intSubst = new Map(env.subst);
      for (const p of allFormals) intSubst.set(p, LEAF(p));
      const interior = new GraphBuilder(this.bctx, new Set(intSubst.keys()));
      const intEnv: WalkEnv = { subst: intSubst, frames: [] };
      interior.walkBody(sitesOf(fn, fn.cdr.cdr), intEnv, "egress");
      template = interior.finish();
      elementParams = parsed.params;
      elementRest = parsed.rest;
      formals = allFormals;
      siteKey = fn.cdr.cdr;
    } else if (fn instanceof ASymbol && this.isByName(fn, env)) {
      fnOp = opName(fn);
    } else if (fn !== undefined) {
      fnWire = true;
      if (fn instanceof ASymbol && !env.subst.has(opName(fn))) {
        const defForm = this.bctx.materialDefs.get(opName(fn));
        if (defForm !== undefined) {
          const shape = defineShape(defForm);
          const allFormals = shape.rest === undefined ? shape.params : [...shape.params, shape.rest];
          const intSubst = new Map<string, LineageNode>(this.bctx.valueDefineSubst);
          for (const p of allFormals) intSubst.set(p, LEAF(p));
          const interior = new GraphBuilder(this.bctx, new Set(intSubst.keys()));
          const intEnv: WalkEnv = { subst: intSubst, frames: [] };
          interior.walkBody(shape.bodySites, intEnv, "egress");
          template = interior.finish();
          elementParams = shape.params;
          elementRest = shape.rest;
          formals = allFormals;
          siteKey = defineBodyKey(defForm);
          captureEnv = this.defineCaptureEnv();
        }
      }
    }
    const captures = template !== undefined && formals !== undefined ? captureNames(template, formals) : [];
    const span = this.spanOf(expr);
    const sid = siteIdOf(expr);
    const id = this.addNode({
      kind: "fan",
      op,
      span,
      ...(sid === undefined ? {} : { siteId: sid }),
      lengthPreserving,
      // eslint-disable-next-line unicorn/no-negated-condition -- omit template when the fan has none
      ...(template !== undefined ? { template } : {}),
      // eslint-disable-next-line unicorn/no-negated-condition -- omit elementParams when undeclared
      ...(elementParams !== undefined ? { elementParams } : {}),
      // eslint-disable-next-line unicorn/no-negated-condition -- omit elementRest when undeclared
      ...(elementRest !== undefined ? { elementRest } : {}),
      // eslint-disable-next-line unicorn/no-negated-condition -- omit fnOp when the callback is not a named op
      ...(fnOp !== undefined ? { fnOp } : {}),
      captures,
    });
    if (template !== undefined && siteKey !== undefined) {
      this.bctx.closureSites.set(siteKey, { templateHash: hashGraph(template), rootOrdinal: id });
    }
    argSites
      .slice(1)
      .forEach((a, i) => this.emitWire(a.value, { node: id, slot: i === 0 ? "source" : `source${i}` }, env, a));
    if (fnWire && fnSite !== undefined) this.emitWire(fn, { node: id, slot: "fn" }, env, fnSite);
    if (captures.length > 0) this.pendingCaptures.push({ node: id, names: captures, env: captureEnv, span });
    return id;
  }

  /** Named let → binder{cycles} with private interior when interior reaches a port (or outer recur);
   *  pure loops collapse into wire lenses. Deletes `loopName` before adding `params` so an outer
   *  variable with the same spelling does not hide the inner loop recur binding. */
  private buildNamedLetBinder(
    expr: APair<SchemeValue, SchemeValue>,
    rest: APair<SchemeValue, SchemeValue>,
    env: WalkEnv,
  ): number | undefined {
    const loopName = opName(rest.car);
    const afterName = rest.cdr;
    const entries = afterName instanceof APair ? this.letEntriesFor(expr, afterName.car) : [];
    const params = entries.map((e) => e.name);

    const intSubst = new Map(env.subst);
    intSubst.delete(loopName);
    for (const p of params) intSubst.set(p, LEAF(p));
    const interior = new GraphBuilder(this.bctx, new Set(intSubst.keys()));
    const intEnv: WalkEnv = { subst: intSubst, frames: [], recur: { name: loopName } };
    if (afterName instanceof APair) interior.walkBody(sitesOf(afterName, afterName.cdr), intEnv, "egress");

    const interiorGraph = interior.finish();
    const callsOuterRecur =
      env.recur !== undefined &&
      loopName !== env.recur.name &&
      !params.includes(env.recur.name) &&
      afterName instanceof APair &&
      referencedSymbols(afterName.cdr).has(env.recur.name);
    if (!hasInteriorPort(interiorGraph) && !callsOuterRecur) return undefined;

    const captures = captureNames(interiorGraph, params);
    const span = scopeId(expr);
    const id = this.addNode({
      kind: "binder",
      op: "named-let",
      span,
      cycles: true,
      params,
      interior: interiorGraph,
      captures,
    });
    entries.forEach((e, i) => this.emitWire(e.rhs, { node: id, slot: `arg${i}` }, env, e.site));
    if (captures.length > 0) this.pendingCaptures.push({ node: id, names: captures, env, span });
    return id;
  }

  /** `do` → binder{cycles} when interior reaches a port; pure `do` loops collapse into wire lenses. */
  private buildDoBinder(expr: APair<SchemeValue, SchemeValue>, env: WalkEnv): number | undefined {
    const rest = expr.cdr;
    const bindings = rest instanceof APair ? parseDoBindings(rest.car) : [];
    const afterBindings = rest instanceof APair ? rest.cdr : undefined;
    const clause = afterBindings instanceof APair ? parseDoClause(afterBindings.car) : parseDoClause(undefined);
    const bodySites = afterBindings instanceof APair ? sitesOf(afterBindings, afterBindings.cdr) : [];
    const params = bindings.map((b) => b.name);

    const intSubst = new Map(env.subst);
    for (const p of params) intSubst.set(p, LEAF(p));
    const interior = new GraphBuilder(this.bctx, new Set(intSubst.keys()));
    const intEnv: WalkEnv = { subst: intSubst, frames: [] };
    for (const cmd of bodySites) interior.walkDropped(cmd, intEnv);
    const recurId = interior.addRecur(
      scopeId(expr),
      bindings.map((b) => b.step),
      intEnv,
      expr,
    );
    if (clause.test !== undefined) {
      interior.emitWire(clause.test, { node: recurId, slot: "test" }, intEnv, holder(clause.test, expr));
    }
    if (clause.resultForms.length > 0) {
      const resultFrame: WireFrame = {
        kind: "let",
        entries: bindings.map((b, k): WireFrameEntry => {
          const sentinel: unknown = {};
          interior.cuts.set(sentinel, recurId);
          interior.cutSlots.set(sentinel, `arg${k}`);
          return { name: b.name, rhs: sentinel };
        }),
      };
      const resultEnv: WalkEnv = { subst: intSubst, frames: [resultFrame] };
      const doSpan = scopeId(expr);
      const resultSites = clause.resultForms.map((f) => holder(f, expr));
      for (const dropped of resultSites.slice(0, -1)) interior.walkDropped(dropped, resultEnv);
      interior.emitEgress(resultSites[resultSites.length - 1]!, resultEnv, doSpan);
    }

    const interiorGraph = interior.finish();
    if (!hasInteriorPort(interiorGraph)) return undefined;

    const captures = captureNames(interiorGraph, params);
    const span = scopeId(expr);
    const id = this.addNode({
      kind: "binder",
      op: "do",
      span,
      cycles: true,
      params,
      interior: interiorGraph,
      captures,
    });
    bindings.forEach((b, i) => this.emitWire(b.init, { node: id, slot: `arg${i}` }, env, holder(b.init, expr)));
    if (captures.length > 0) this.pendingCaptures.push({ node: id, names: captures, env, span });
    return id;
  }

  /** `(while test body…)` → binder{cycles} when interior reaches a port; pure `while` collapses. */
  private buildWhileBinder(expr: APair<SchemeValue, SchemeValue>, env: WalkEnv): number | undefined {
    const rest = expr.cdr;
    const test = rest instanceof APair ? rest.car : undefined;
    const bodySites = rest instanceof APair ? sitesOf(expr, rest.cdr) : [];
    const span = scopeId(expr);

    const intSubst = new Map(env.subst);
    const interior = new GraphBuilder(this.bctx, new Set(intSubst.keys()));
    const intEnv: WalkEnv = { subst: intSubst, frames: [] };
    const recurId = interior.addNode({ kind: "recur", span });
    if (test !== undefined) {
      const testSite: Site = rest instanceof APair ? { value: test, cell: rest, parent: expr } : holder(test, expr);
      interior.emitWire(test, { node: recurId, slot: "test" }, intEnv, testSite);
    }
    interior.walkBody(bodySites, intEnv, "dropped");

    const interiorGraph = interior.finish();
    if (!hasInteriorPort(interiorGraph)) return undefined;

    const captures = captureNames(interiorGraph, []);
    const id = this.addNode({
      kind: "binder",
      op: "while",
      span,
      cycles: true,
      params: [],
      interior: interiorGraph,
      captures,
    });
    if (captures.length > 0) this.pendingCaptures.push({ node: id, names: captures, env, span });
    return id;
  }

  /** Backedge: next-iteration args; never escapes as graph egress. */
  private addRecur(span: string, args: readonly unknown[], env: WalkEnv, parent: unknown): number {
    const id = this.addNode({ kind: "recur", span });
    args.forEach((a, i) => this.emitWire(a, { node: id, slot: `arg${i}` }, env, holder(a, parent)));
    return id;
  }
}

/** Function-form define (`(define (f x) …)` / `(define f (lambda …))`) → a callable TEMPLATE. */
function isFunctionDefine(form: APair<SchemeValue, SchemeValue>): boolean {
  const rest = form.cdr;
  if (!(rest instanceof APair)) return false;
  if (rest.car instanceof APair) return true;
  const rhs = rest.cdr instanceof APair ? rest.cdr.car : undefined;
  return rhs instanceof APair && rhs.car instanceof ASymbol && opName(rhs.car) === "lambda" && rhs.cdr instanceof APair;
}

/** Extract a lambda RHS (or direct RHS) from an earlier shadowed function define lowered into main. */
function defineLambdaExpr(form: APair<SchemeValue, SchemeValue>): APair<SchemeValue, SchemeValue> | undefined {
  const rest = form.cdr;
  if (!(rest instanceof APair)) return undefined;
  const target = rest.car;
  if (target instanceof APair) {
    return new APair(sym("lambda"), new APair(target.cdr, rest.cdr), EMPTY_PROVENANCE, form.location);
  }
  return undefined;
}

/** Body pair identity used by `evalLambda` / `openClosureCall` (`closureSites` key) for a function define. */
function defineBodyKey(form: APair<SchemeValue, SchemeValue>): object | undefined {
  const rest = form.cdr;
  if (!(rest instanceof APair)) return undefined;
  if (rest.car instanceof APair) return rest.cdr;
  const rhs = rest.cdr instanceof APair ? rest.cdr.car : undefined;
  if (rhs instanceof APair && rhs.car instanceof ASymbol && opName(rhs.car) === "lambda" && rhs.cdr instanceof APair) {
    return rhs.cdr.cdr;
  }
  return undefined;
}

/** Formals + body SITES of a wireframe-material FUNCTION define (function form or lambda RHS). */
function defineShape(form: APair<SchemeValue, SchemeValue>): { params: string[]; rest?: string; bodySites: Site[] } {
  const rest = form.cdr;
  if (!(rest instanceof APair)) return { params: [], bodySites: [] };
  const target = rest.car;
  if (target instanceof APair) {
    return { ...lambdaFormals(target.cdr), bodySites: sitesOf(form, rest.cdr) };
  }
  const rhs = rest.cdr instanceof APair ? rest.cdr.car : undefined;
  if (rhs instanceof APair && rhs.car instanceof ASymbol && opName(rhs.car) === "lambda" && rhs.cdr instanceof APair) {
    return { ...lambdaFormals(rhs.cdr.car), bodySites: sitesOf(rhs, rhs.cdr.cdr) };
  }
  return { params: [], bodySites: rest.cdr instanceof APair ? [{ value: rhs, cell: rest.cdr, parent: form }] : [] };
}

function collectTemplateCallees(graph: WireframeGraph, out: Set<string>): void {
  for (const node of graph.nodes) {
    if (node.kind === "template-ref") out.add(node.name);
    else if (node.kind === "closure") {
      if (node.ref?.kind === "define") out.add(node.ref.name);
      if (node.template !== undefined) collectTemplateCallees(node.template, out);
    } else if (node.kind === "fan" && node.template !== undefined) {
      collectTemplateCallees(node.template, out);
    } else if (node.kind === "binder") {
      collectTemplateCallees(node.interior, out);
    }
  }
}

/**
 * Whole-program prospective layer: prelude partition, port-reaching FUNCTION defines →
 * named templates (2-pass transitive captures), port-reaching VALUE defines → growing frame
 * in main, main forms (last non-define → egress; earlier value-dropped).
 */
export function buildWireframe(forms: readonly SchemeValue[], opts: WireframeBuildOptions): WireframeProgram {
  if (is_promise(forms)) {
    throw new TypeError("buildWireframe(forms, opts): received a Promise for forms — remember `await parse(...)`");
  }
  if (!Array.isArray(forms)) {
    throw new TypeError("buildWireframe(forms, opts): expected parsed forms array for forms");
  }
  if (is_promise(opts)) {
    throw new TypeError(
      "buildWireframe(forms, opts): received a Promise for opts — remember `await defaultWireframeBuildOptions(...)`",
    );
  }
  if (!opts || typeof opts.classifier?.metaOf !== "function") {
    throw new TypeError("buildWireframe(forms, opts): opts.classifier.metaOf must be a function");
  }
  if (typeof opts.isBaseName !== "function") {
    throw new TypeError("buildWireframe(forms, opts): opts.isBaseName must be a function");
  }
  if (opts.defineFormOf !== undefined && typeof opts.defineFormOf !== "function") {
    throw new TypeError("buildWireframe(forms, opts): opts.defineFormOf must be a function");
  }
  validateCallbackEffects(forms, opts.classifier);
  const membership = classifyProgramPrelude(forms, opts.classifier);
  const preludeSource = buildPreludeSource(forms, membership);

  const lastDefineForm = new Map<string, SchemeValue>();
  for (const form of forms) {
    const name = defineNameOf(form);
    if (name !== null) lastDefineForm.set(name, form);
  }

  const templateNames = new Set<string>();
  const valueDefineNames = new Set<string>();
  for (const name of membership.wireframe) {
    const last = lastDefineForm.get(name);
    if (last instanceof APair && isFunctionDefine(last)) templateNames.add(name);
    else valueDefineNames.add(name);
  }

  // Pull non-pure capability `symbol.define` templates transitively so they lower to
  // `DefineTemplate` + `template-ref` instead of degrading to `opaque`.
  if (opts.defineFormOf !== undefined) {
    const queue: SchemeValue[] = [...forms];
    const visitedDefs = new Set<string>();
    for (let cur = queue.pop(); cur !== undefined; cur = queue.pop()) {
      for (const sym of referencedSymbols(cur)) {
        if (visitedDefs.has(sym) || lastDefineForm.has(sym)) continue;
        const capForm = opts.defineFormOf(sym);
        if (capForm === undefined) continue;
        if (!(capForm instanceof APair) || defineNameOf(capForm) === null) {
          throw new TypeError(
            `buildWireframe(forms, opts): opts.defineFormOf("${sym}") must return a (define …) form or undefined`,
          );
        }
        visitedDefs.add(sym);
        lastDefineForm.set(sym, capForm);
        templateNames.add(sym);
        queue.push(capForm);
      }
    }
  }

  const defineParams = new Map<string, readonly string[]>();
  const defineRests = new Map<string, string>();
  const defineCaptures = new Map<string, readonly string[]>();
  const materialDefs = new Map<string, APair<SchemeValue, SchemeValue>>();
  for (const name of templateNames) {
    const form = lastDefineForm.get(name);
    if (!(form instanceof APair)) continue;
    materialDefs.set(name, form);
    const shape = defineShape(form);
    defineParams.set(name, shape.params);
    if (shape.rest !== undefined) defineRests.set(name, shape.rest);
  }

  const valueDefineSubst = new Map<string, LineageNode>();
  for (const vName of valueDefineNames) {
    valueDefineSubst.set(vName, { kind: "source", op: vName });
  }

  const bctx: BuildCtx = {
    classifier: opts.classifier,
    reachClassifier: {
      metaOf: (op) => (membership.wireframe.has(op) ? SYNTHETIC_SOURCE_META : opts.classifier.metaOf(op)),
    },
    preludeNames: membership.pure,
    materialNames: templateNames,
    materialDefs,
    valueDefineSubst,
    defineParams,
    defineRests,
    defineCaptures,
    closureSites: new Map(),
    isBaseName: opts.isBaseName,
  };

  const buildOneTemplate = (
    name: string,
  ): { graph: WireframeGraph; formals: readonly string[]; params: readonly string[]; rest?: string } => {
    const form = lastDefineForm.get(name) as APair<SchemeValue, SchemeValue>;
    const { params, rest, bodySites } = defineShape(form);
    const formals = rest === undefined ? params : [...params, rest];
    const subst = new Map<string, LineageNode>(valueDefineSubst);
    for (const p of formals) subst.set(p, LEAF(p));
    const g = new GraphBuilder(bctx, new Set(subst.keys()));
    const env: WalkEnv = { subst, frames: [] };
    g.walkBody(bodySites, env, "egress");
    return { graph: g.finish(), formals, params, rest };
  };

  // Pass 1: build every template graph and collect direct captures + template callees.
  const directCaptures = new Map<string, string[]>();
  const calleesOf = new Map<string, Set<string>>();
  let templates = new Map<string, DefineTemplate>();
  for (const name of templateNames) {
    const { graph, formals, params, rest } = buildOneTemplate(name);
    const caps = captureNames(graph, formals).filter((c) => valueDefineNames.has(c));
    directCaptures.set(name, caps);
    defineCaptures.set(name, caps);
    const callees = new Set<string>();
    collectTemplateCallees(graph, callees);
    calleesOf.set(name, callees);
    templates.set(name, {
      params,
      ...(rest === undefined ? {} : { rest }),
      ...(caps.length === 0 ? {} : { captures: caps }),
      graph,
    });
  }

  // Transitive fixpoint over template call graph so forward calls & mutual/self recursion see captures.
  const anyCaptures = [...directCaptures.values()].some((c) => c.length > 0);
  if (anyCaptures) {
    let changed = true;
    while (changed) {
      changed = false;
      for (const name of templateNames) {
        const cur = new Set(defineCaptures.get(name));
        for (const callee of calleesOf.get(name) ?? []) {
          if (!templateNames.has(callee)) continue;
          for (const cap of defineCaptures.get(callee) ?? []) {
            if (!cur.has(cap)) {
              cur.add(cap);
              changed = true;
            }
          }
        }
        defineCaptures.set(name, [...cur]);
      }
    }
    // Pass 2: rebuild templates with populated `defineCaptures` so template-ref/closure calls wire `capture:*`.
    bctx.closureSites.clear();
    templates = new Map<string, DefineTemplate>();
    for (const name of templateNames) {
      const { params, rest, graph } = buildOneTemplate(name);
      const caps = [...(defineCaptures.get(name) ?? [])];
      templates.set(name, {
        params,
        ...(rest === undefined ? {} : { rest }),
        ...(caps.length === 0 ? {} : { captures: caps }),
        graph,
      });
    }
  }

  const main = new GraphBuilder(bctx);
  const rootEntries: WireFrameEntry[] = [];
  const rootFrame: WireFrame = { kind: "let*", entries: rootEntries };
  main.rootFrame = rootFrame;
  const rootSubst = new Map<string, LineageNode>();
  const rootEnv: WalkEnv = { subst: rootSubst, frames: [rootFrame] };
  const lastMain = forms.findLastIndex((f) => defineNameOf(f) === null);
  forms.forEach((form, i) => {
    const name = defineNameOf(form);
    if (name !== null) {
      if (!(form instanceof APair)) return;
      if (templateNames.has(name)) {
        if (form === lastDefineForm.get(name)) return;
        // Shadowed earlier non-function define before function redefinition: walk its RHS so ports still land.
        if (!isFunctionDefine(form)) {
          const rest = form.cdr instanceof APair ? form.cdr : undefined;
          const rhsCell = rest?.cdr instanceof APair ? rest.cdr : undefined;
          if (rhsCell !== undefined) main.walkDropped({ value: rhsCell.car, cell: rhsCell, parent: form }, rootEnv);
        }
        return;
      }
      if (!valueDefineNames.has(name)) return;
      if (isFunctionDefine(form)) {
        const lam =
          defineLambdaExpr(form) ??
          (form.cdr instanceof APair && form.cdr.cdr instanceof APair ? form.cdr.cdr.car : undefined);
        if (lam !== undefined) {
          const site = holder(lam, form);
          main.walkDropped(site, rootEnv);
          rootSubst.set(name, classify(lam as SchemeValue, bctx.reachClassifier, rootSubst));
          rootEntries.push({ name, rhs: lam, ...(site.cell === undefined ? {} : { cell: site.cell }) });
        }
        return;
      }
      const rest = form.cdr instanceof APair ? form.cdr : undefined;
      const rhsCell = rest?.cdr instanceof APair ? rest.cdr : undefined;
      const rhs = rhsCell?.car;
      if (rhs !== undefined && rhsCell !== undefined) {
        main.walkDropped({ value: rhs, cell: rhsCell, parent: form }, rootEnv);
      }
      rootSubst.set(
        name,
        rhs === undefined ? { kind: "literal" } : classify(rhs as SchemeValue, bctx.reachClassifier, rootSubst),
      );
      rootEntries.push({ name, rhs, ...(rhsCell === undefined ? {} : { cell: rhsCell }) });
      return;
    }
    const formSite = holder(form, form);
    if (i < lastMain) main.walkDropped(formSite, rootEnv);
    else main.emitEgress(formSite, rootEnv);
  });

  return {
    prelude: { names: membership.pure, source: preludeSource },
    membership,
    templates,
    main: main.finish(),
    closureSites: bctx.closureSites,
  };
}
