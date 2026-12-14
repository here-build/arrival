/**
 * CARRIER CORE — lineage data model + static chunk classifier.
 * Pre-execution lens: docs/static-plane.md §4.4 STATIC LINEAGE CLASSIFIER
 * (docs/PROVENANCE.md owns runtime stamp/trace/replay — cross-link, don't duplicate).
 *
 * Provenance is a static lineage TREE (pipe / merge / fan / mux), minted only at
 * Rosetta crossings. Shape is derivable from the parsed AST before execution
 * (operand-arity over non-literal operands). Runtime only stamps Rosetta leaf-ids
 * into skeleton slots. One tree answers full-cone (every leaf) and demand-cone
 * (e.g. count prunes a length-preserving fan).
 *
 * Operates on reader AST (Pair / SchemeSymbol); `classify` never evaluates.
 *
 * SPECIAL FORMS — surface Pairs from SPECIAL_FORMS (never macro-expanded):
 *   - `if` → mux(selector=test, arms=[then, else?])
 *   - `cond` → mux over clauses (`else` arm; `=>` threads test cone into arm)
 *   - `let`/`let*`/`letrec` → transparent: body under subst of each binding's
 *     classify(RHS). Sequential forms thread left-to-right; named let is recursive
 *     (`binder{cycles:true}`, not transparent)
 *   - `begin` → last expression only
 *   - `and`/`or` → value-select: union of operand cones, no predicate-taint
 *     (static over-approx; runtime stays sequential short-circuit)
 *   - `lambda` literal → no provenance at definition site
 *
 * MUX CONSERVATIVE NARROWING (docs/static-plane.md §CONSERVATIVE NARROWING):
 * cone = selector ∪ arms (taken arm unknowable statically). Always over-attribute:
 * reported origin is a SUPERSET of the true one. Control-flow "why"
 * (predicate-taint, failed-clause non-leak) is eager via evaluator wrappers —
 * this classifier owes shape, not a runtime taken-arm protocol.
 *
 * Surface special forms never enter the tagless algebra; matching Pairs is
 * cheaper than a surface→tagless compiler that would only duplicate SPECIAL_FORMS.
 * An adjoint-table reinterpretation waits on per-op adjoint rules; `walk()` is
 * already the backward pass.
 */
import { ASymbol } from "../values/primitives/ASymbol.js";
import { APair } from "../values/primitives/APair.js";
import { AValue } from "../values/primitives/AValue.js";
import { AVector } from "../values/primitives/AVector.js";
import type { CallableSlotMeta } from "../common/scheme-zod/index.js";
import type { SymbolProvenanceMeta } from "../common/symbols/_bake.js";
import { ContractPurityError } from "../errors.js";
import {
  bindingEntries,
  chain,
  clauseElements,
  isSymbol,
  literalElements,
  symSourceName,
  walkQuasi,
} from "./surface.js";

/** Exhaustiveness helper for LineageNode walkers — shared by sibling modules. */
export function assertNever(x: never): never {
  throw new Error(`unhandled LineageNode kind: ${JSON.stringify(x)}`);
}

/**
 * Canonical member-read step (where-provenance). All surface accessors
 * (`(:foo x)` / `(@ x :foo)` / `(car x)` / `(vector-ref x i)`) normalize here so
 * uneval targets minimal scheme. Carrier is SOLE home of the dropped key —
 * `(:field x)` forwards the producer's point; runtime field-point carries no key.
 *
 * Keyword vs positional is one flat union by design: keyword wins a chain,
 * positionals are transparent — resolved at classify by absorption + `stepKey`,
 * not carried as separate kinds.
 */
export type PathStep =
  | { readonly field: string } // a named key — (:foo x) / (@ x :foo): step = {field:"foo"}
  | { readonly car: true } // the head of a pair — (car x)
  | { readonly index: number }; // a positional index — (vector-ref x i) / (list-ref x i), i a LITERAL int

/** Static lineage skeleton. Runtime fills leaf/source slots with stamp sets. */
export type LineageNode =
  | { readonly kind: "literal" } // self-evaluating — never carries provenance
  // `lambda`: shape visible, cone ∅ at the definition site (walk contributes nothing), but the
  // body MAY reach ports when applied (reachesPort / selector coupling through let-bound closures).
  | { readonly kind: "closure"; readonly params: readonly string[]; readonly body: LineageNode }
  | { readonly kind: "leaf"; readonly slot: string }
  | { readonly kind: "source"; readonly op: string; readonly children?: readonly LineageNode[] } // Rosetta-in mint
  | { readonly kind: "pipe"; readonly op: string; readonly child: LineageNode } // ≤1 prov input
  | { readonly kind: "merge"; readonly op: string; readonly children: readonly LineageNode[] } // ≥2 fan-in
  // Where-provenance lens: walk descends FOCUSED child only (siblings pruned at classify).
  | { readonly kind: "field"; readonly op: string; readonly step: PathStep; readonly child: LineageNode }
  // map/filter. `lengthPreserving` gates count-cone prune. `template` (lambda body)
  // is fan×lens structure for composition — walk never descends it (cone from
  // source+introduces only).
  | {
      readonly kind: "fan";
      readonly op: string;
      readonly introduces: boolean;
      readonly lengthPreserving: boolean;
      readonly source: LineageNode;
      readonly template?: LineageNode;
    }
  // if/cond — cone = selector ∪ arms (conservative).
  | { readonly kind: "mux"; readonly op: string; readonly selector: LineageNode; readonly arms: readonly LineageNode[] }
  | { readonly kind: "opaque"; readonly op: string; readonly children: readonly LineageNode[] }
  // Sink: port with no egress. Children still matter (I1 confinement); contributes no mint of its own.
  | { readonly kind: "sink"; readonly op: string; readonly children: readonly LineageNode[] }
  // Binder. `cycles: true` = named-let / do / declared loop. Children = flat barrier
  // (bindings+body); deferred: real backedge topology / per-iteration attribution.
  | {
      readonly kind: "binder";
      readonly op: string;
      readonly cycles: boolean;
      readonly children: readonly LineageNode[];
    };

/** Operator provenance metadata from declaration/schema (`SymbolProvenanceMeta`). */
export type DeclaredMeta = SymbolProvenanceMeta;

/**
 * Operator metadata from DECLARATION only — never guessed from name or duck-read
 * off bound functions. Production: env callable's `.provenanceMeta`
 * (`lineage-classifier-from-env.ts`). `undefined` ≡ pure pipe.
 */
export interface Classifier {
  metaOf(op: string): SymbolProvenanceMeta | undefined;
}

function opName(x: unknown): string {
  if (isSymbol(x)) return symSourceName(x);
  const v = (x as { valueOf?: () => unknown })?.valueOf?.();
  return typeof v === "string" || typeof v === "symbol" ? String(v) : String(x);
}

/**
 * Special forms `classify` models by shape (switch in classify). Live env
 * resolves them as SPECIAL_FORMS macros — consumers that skip "macro heads" must
 * EXCLUDE these. Keep this set lock-step with that switch.
 */
export const CLASSIFIED_SPECIAL_FORMS: ReadonlySet<string> = new Set([
  "if",
  "cond",
  "case",
  "let",
  "let*",
  "letrec",
  "letrec*",
  "begin",
  "when",
  "unless",
  "and",
  "or",
  "lambda",
  "quote",
  "quasiquote",
  "try",
  "guard",
  "do",
  "while",
]);

const isSym = (x: unknown, name: string): boolean => x instanceof ASymbol && opName(x) === name;

function isLiteral(x: unknown): boolean {
  return !(x instanceof ASymbol) && !(x instanceof APair);
}

// Pair slots are `unknown`; narrow by guard. `SchemeValue` over-claims reader slots.
function operands(app: APair<any, any>): unknown[] {
  const out: unknown[] = [];
  let n: unknown = app.cdr;
  while (n instanceof APair) {
    out.push(n.car);
    n = n.cdr;
  }
  return out;
}

const isProvBearing = (n: LineageNode): boolean => n.kind !== "literal";

/** A LITERAL integer datum's value (`(vector-ref x 1)` → `1`), else null. The
 *  index must be a self-evaluating exact integer; a variable index (`(vector-ref
 *  x n)`) leaves the form a plain op (no static field — the key isn't known). */
function literalIndex(x: unknown): number | null {
  if (x instanceof ASymbol || x instanceof APair) return null;
  const v = (x as { valueOf?: () => unknown })?.valueOf?.();
  return typeof v === "number" && Number.isInteger(v) ? v : null;
}

/**
 * Member-read → canonical step + projected arg, else null. Surfaces:
 *   - `(:foo x)` → {field:"foo"}
 *   - `(@ x :foo)` / `(@ x "foo")` / literal index key
 *   - `(car x)` → {car:true}
 *   - `(vector-ref|list-ref x i)` with literal int i → {index:i}
 * Emitting one node shape is what makes field-pin agreement possible without lookahead.
 */
function memberRead(head: unknown, args: unknown[]): { step: PathStep; argExpr: unknown } | null {
  if (!(head instanceof ASymbol)) return null;
  const name = opName(head);

  // (:foo x) — keyword accessor. Head is `:foo`; a bare `:` (no field) is not one.
  if (name.length > 1 && name.startsWith(":") && args.length > 0) {
    return { step: { field: name.slice(1) }, argExpr: args[0] };
  }

  // (@ x :foo) / (@ x "foo") — membrane member-read; same canonical step. The key
  // is the SECOND operand: a `:foo` keyword symbol, a "foo" string, or a literal int.
  if (name === "@" && args.length >= 2) {
    const key = args[1];
    const keyName = key instanceof ASymbol ? opName(key) : null;
    if (keyName !== null && keyName.length > 1 && keyName.startsWith(":")) {
      return { step: { field: keyName.slice(1) }, argExpr: args[0] };
    }
    if (!(key instanceof ASymbol) && !(key instanceof APair)) {
      const kv = (key as { valueOf?: () => unknown })?.valueOf?.();
      if (typeof kv === "string") return { step: { field: kv }, argExpr: args[0] };
      const ki = literalIndex(key);
      if (ki !== null) return { step: { index: ki }, argExpr: args[0] };
    }
    return null; // computed key (`(@ x k)`) — not a static field
  }

  if (name === "car" && args.length > 0) return { step: { car: true }, argExpr: args[0] };

  if ((name === "vector-ref" || name === "list-ref") && args.length >= 2) {
    const i = literalIndex(args[1]);
    if (i !== null) return { step: { index: i }, argExpr: args[0] };
  }

  return null;
}

/** Pull the parameter symbols out of a lambda's formal list — `(it)` → ["it"],
 *  `(a b)` → ["a","b"]. A dotted rest tail (`(a . r)`) or a bare-symbol formal (`r`) is
 *  INCLUDED: it shadows an outer binding of the same name inside the body, and treating
 *  it as an element leaf over-approximates (never under) what flows in. */
function lambdaParams(formals: unknown): string[] {
  const out: string[] = [];
  if (formals instanceof AVector && formals.evalElements) {
    for (const el of formals.__vector__) {
      if (el instanceof ASymbol) out.push(opName(el));
    }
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

/**
 * Build a fan's per-element TEMPLATE when its function is a `(lambda (p…) body)`:
 * classify the body with each param bound to an ELEMENT leaf (`leaf{slot: p}`), so
 * a field projected inside the body nests under the fan (the fan×lens parametric
 * path). Returns undefined for a bare function symbol / non-lambda — those keep the
 * template-less fan. The template is a viz-/carrier-shaping structure; walk() never
 * descends it (cone neutrality).
 */
function classifyFanTemplate(fn: unknown, c: Classifier, subst: Subst): LineageNode | undefined {
  if (fn instanceof ASymbol) {
    const bound = subst.get(opName(fn));
    if (bound?.kind === "closure") return bound.body;
    return undefined;
  }
  if (!(fn instanceof APair) || !isSym(fn.car, "lambda")) return undefined;
  const afterKw = fn.cdr;
  if (!(afterKw instanceof APair)) return undefined;
  const params = lambdaParams(afterKw.car);
  const bodyForms = afterKw.cdr; // (body…) — classify the LAST (begin pass-through)
  // The element binds the params as leaves; the surrounding subst still applies to
  // free vars captured from the enclosing scope (e.g. an outer `let`-bound source).
  const extended = new Map(subst);
  for (const p of params) extended.set(p, { kind: "leaf", slot: p });
  return classifyBegin(bodyForms, c, extended);
}

/** Does `meta` introduce a fresh mint or sink boundary? */
function isPortBearingMeta(meta: SymbolProvenanceMeta | undefined): boolean {
  return (
    meta !== undefined &&
    (meta.sink || meta.outputOrigin === "all-source" || meta.outputOrigin === "mixed" || meta.effectful)
  );
}

/**
 * Pipe-vs-merge arity cut: drop non-bearing, singleton → pipe, ≥2 → merge.
 * Static node count, not runtime set identity: two operands that resolve to the
 * SAME set still merge here (runtime would forward). fullCone equal either way;
 * fieldCone hits the demand barrier conservatively — over-approx, never under.
 */
function combine(op: string, nodes: readonly LineageNode[]): LineageNode {
  const bearing = nodes.filter(isProvBearing);
  if (bearing.length === 0) return { kind: "literal" };
  if (bearing.length === 1) return { kind: "pipe", op, child: bearing[0] };
  return { kind: "merge", op, children: bearing };
}

/** Let-family transparency: bound symbol → classify(RHS). Wireframe builder
 *  threads its let-walk subst so selectors resolve through bindings. */
export type Subst = ReadonlyMap<string, LineageNode>;
/** Shared empty subst: frozen so no call site can mutate the default for every classify. */
const NO_SUBST: Subst = Object.freeze(
  Object.assign(new Map<string, LineageNode>(), {
    set(): never {
      throw new TypeError("NO_SUBST is frozen — copy it (new Map(subst)) before extending");
    },
  }),
);

function inlineLineage(node: LineageNode, bindings: ReadonlyMap<string, LineageNode>): LineageNode {
  if (bindings.size === 0) return node;
  switch (node.kind) {
    case "literal":
      return node;
    case "source":
      return node.children === undefined
        ? node
        : { ...node, children: node.children.map((ch) => inlineLineage(ch, bindings)) };
    case "leaf":
      return bindings.get(node.slot) ?? node;
    case "closure": {
      const inner = new Map(bindings);
      for (const p of node.params) inner.delete(p);
      return inner.size === 0 ? node : { kind: "closure", params: node.params, body: inlineLineage(node.body, inner) };
    }
    case "pipe":
    case "field":
      return { ...node, child: inlineLineage(node.child, bindings) };
    case "fan":
      return {
        ...node,
        source: inlineLineage(node.source, bindings),
        ...(node.template ? { template: inlineLineage(node.template, bindings) } : {}),
      };
    case "mux":
      return {
        ...node,
        selector: inlineLineage(node.selector, bindings),
        arms: node.arms.map((arm) => inlineLineage(arm, bindings)),
      };
    case "merge":
    case "opaque":
    case "sink":
    case "binder":
      return { ...node, children: node.children.map((ch) => inlineLineage(ch, bindings)) };
    default:
      return assertNever(node);
  }
}

function applyLineage(callee: LineageNode, args: readonly LineageNode[], op: string): LineageNode {
  if (callee.kind === "closure") {
    const bindings = new Map<string, LineageNode>();
    const count = callee.params.length;
    for (let i = 0; i < count; i++) {
      const p = callee.params[i]!;
      if (i === count - 1 && args.length > count) {
        bindings.set(p, combine(op, args.slice(i)));
      } else {
        bindings.set(p, args[i] ?? { kind: "literal" });
      }
    }
    return inlineLineage(callee.body, bindings);
  }
  return combine(op, [callee, ...args]);
}

function classifySpecialForm(
  form: string,
  ast: APair<any, any>,
  rest: unknown,
  c: Classifier,
  subst: Subst,
): LineageNode | undefined {
  switch (form) {
    case "if":
      return classifyIf(rest, c, subst);
    case "cond":
      return classifyCond(rest, c, subst);
    case "case":
      return classifyCase(rest, c, subst);
    case "let":
    case "let*":
    case "letrec":
    case "letrec*":
      return classifyLet(rest, c, subst, form);
    case "begin":
      return classifyBegin(rest, c, subst);
    case "when":
    case "unless":
      return classifyGuardedBody(rest, c, subst, form);
    case "and":
    case "or":
      return combine(
        form,
        operands(ast).map((a) => classify(a, c, subst)),
      );
    case "lambda": {
      if (!(rest instanceof APair)) return { kind: "literal" };
      const params = lambdaParams(rest.car);
      const extended = new Map(subst);
      for (const p of params) extended.set(p, { kind: "leaf", slot: p });
      return { kind: "closure", params, body: classifyBegin(rest.cdr, c, extended) };
    }
    case "quote":
      return { kind: "literal" };
    case "quasiquote":
      return classifyQuasiquote(rest, c, subst);
    case "try":
      return classifyTry(rest, c, subst);
    case "guard":
      return classifyGuard(rest, c, subst);
    case "do":
      return classifyDo(rest, c, subst);
    case "while":
      return classifyWhile(rest, c, subst);
    default:
      return undefined;
  }
}

/**
 * Static lineage skeleton from AST — no evaluation. Pipe/merge by bearing-operand
 * count; special forms by shape (file header). Optional `subst` seeds let
 * transparency from outside (wireframe selector reachability).
 */
export function classify(ast: unknown, c: Classifier, subst: Subst = NO_SUBST): LineageNode {
  // `[…]` / `{…}` literals are evaluated: a pure constructor over their element cones
  // (keyword keys are self-evaluating — skipped, they carry nothing).
  const literal = literalElements(ast);
  if (literal !== undefined) {
    return combine(
      "literal-form",
      literal
        .filter((el) => !(el instanceof ASymbol && opName(el).startsWith(":")))
        .map((el) => classify(el, c, subst)),
    );
  }
  if (isLiteral(ast)) return { kind: "literal" };
  if (ast instanceof ASymbol) {
    const slot = opName(ast);
    return subst.get(slot) ?? { kind: "leaf", slot };
  }

  const pairAst = ast as APair<any, any>;
  const head = pairAst.car;

  if (head instanceof ASymbol) {
    const form = opName(head);
    if (!subst.has(form)) {
      const special = classifySpecialForm(form, pairAst, pairAst.cdr, c, subst);
      if (special !== undefined) return special;
    }
  }

  // Application. Computed operator `((f a) b)` or let-bound closure/var resolves first.
  const op = opName(head);
  const args = operands(pairAst);
  const argNodes = () => args.map((a) => classify(a, c, subst));

  if (!(head instanceof ASymbol)) {
    return applyLineage(classify(head, c, subst), argNodes(), op);
  }
  if (subst.has(op)) {
    return applyLineage(subst.get(op)!, argNodes(), op);
  }

  // Where-provenance before role dispatch so projection heads aren't pure ops.
  // cdr/cadr/rest stay pipes (over-approx — consumers pin keyword/car/index only).
  const projected = memberRead(head, args);
  if (projected !== null) {
    const child = classify(projected.argExpr, c, subst);
    // Absorption: field-under-field keeps base + ONE step (no composed path).
    // Keyword-priority: runtime `accessorField` sees only keyword heads, so
    // `(:verdict (car x))` → {field:"verdict"}, not {car}.
    if (child.kind === "field") {
      const innerIsKeyword = "field" in child.step;
      const outerIsKeyword = "field" in projected.step;
      if (innerIsKeyword) return child;
      if (outerIsKeyword) return { kind: "field", op, step: projected.step, child };
      return child;
    }
    return { kind: "field", op, step: projected.step, child };
  }

  const meta = c.metaOf(op);

  if (meta !== undefined) {
    if (meta.parallelizing) {
      const fn = args[0];
      const fanOp = opName(fn);
      const fanMeta = c.metaOf(fanOp);
      const lengthPreserving = op === "map" || op === "vector-map";
      const template = classifyFanTemplate(fn, c, subst);
      const sourceNodes = args.slice(1).map((a) => classify(a, c, subst));
      const source = sourceNodes.length === 1 ? sourceNodes[0]! : combine(op, sourceNodes);
      return {
        kind: "fan",
        op: fanOp,
        introduces: isPortBearingMeta(fanMeta),
        lengthPreserving,
        source,
        // eslint-disable-next-line unicorn/no-negated-condition -- omit template when the fan has none
        ...(template !== undefined ? { template } : {}),
      };
    }

    if (meta.sink || (meta.effectful && meta.outputOrigin === "void")) {
      const children = argNodes().filter(isProvBearing);
      return { kind: "sink", op, children };
    }

    if (meta.outputOrigin === "all-source") {
      return { kind: "source", op };
    }

    if (meta.outputOrigin === "mixed") {
      const children = argNodes().filter(isProvBearing);
      return children.length === 0 ? { kind: "source", op } : { kind: "source", op, children };
    }
  }

  // pure pipe (or effectful pass-through) → combine input cones.
  return combine(op, argNodes());
}

function classifyIf(rest: unknown, c: Classifier, subst: Subst): LineageNode {
  if (!(rest instanceof APair)) return { kind: "literal" };
  const test = rest.car;
  const afterTest = rest.cdr;
  const then_ = afterTest instanceof APair ? afterTest.car : undefined;
  const elseRest = afterTest instanceof APair ? afterTest.cdr : undefined;
  const else_ = elseRest instanceof APair ? elseRest.car : undefined;
  const arms = [then_, else_].filter((a) => a !== undefined).map((a) => classify(a, c, subst));
  return { kind: "mux", op: "if", selector: classify(test, c, subst), arms };
}

/** `(when/unless test body…)` ≡ a one-armed `if` over `(begin body…)`. */
function classifyGuardedBody(rest: unknown, c: Classifier, subst: Subst, op: string): LineageNode {
  if (!(rest instanceof APair)) return { kind: "literal" };
  const test = rest.car;
  const body = classifyBegin(rest.cdr, c, subst);
  return { kind: "mux", op, selector: classify(test, c, subst), arms: [body] };
}

/**
 * `(cond …)` → mux: selector = union of tests; arms = bodies. `else` is a plain
 * arm; `(test => proc)` unions proc cone with test cone. Cone = selector ∪ arms
 * (matched-clause-only "why" is eager, not here).
 */
function classifyCond(rest: unknown, c: Classifier, subst: Subst): LineageNode {
  const tests: LineageNode[] = [];
  const arms: LineageNode[] = [];
  let node: unknown = rest;
  while (node instanceof APair) {
    const parts = clauseElements(node.car); // bracket `[test body…]` ≡ paren clause
    node = node.cdr;
    if (parts === undefined || parts.length === 0) continue;
    const test = parts[0];
    const body = parts.slice(1);

    if ((!subst.has("else") && isSym(test, "else")) || isSym(test, ":else")) {
      arms.push(classifyBody(body, c, subst)); // else: no selector, the body is the value
      continue;
    }

    const testNode = classify(test, c, subst);
    tests.push(testNode);

    if (body.length > 0 && !subst.has("=>") && isSym(body[0], "=>")) {
      const procNode = body.length > 1 ? classify(body[1], c, subst) : ({ kind: "literal" } as LineageNode);
      arms.push(applyLineage(procNode, [testNode], "=>"));
    } else if (body.length > 0) {
      arms.push(classifyBody(body, c, subst));
    } else {
      arms.push(testNode); // `(test)` with no body returns the test value itself
    }
  }
  return { kind: "mux", op: "cond", selector: combine("cond", tests), arms };
}

function classifyCase(rest: unknown, c: Classifier, subst: Subst): LineageNode {
  if (!(rest instanceof APair)) return { kind: "literal" };
  const keyNode = classify(rest.car, c, subst);
  const arms: LineageNode[] = [];
  let node: unknown = rest.cdr;
  while (node instanceof APair) {
    const parts = clauseElements(node.car);
    node = node.cdr;
    if (parts === undefined || parts.length === 0) continue;
    const body = parts.slice(1);
    if (body.length === 0) continue;
    if (!subst.has("=>") && isSym(body[0], "=>")) {
      const procNode = body.length > 1 ? classify(body[1], c, subst) : ({ kind: "literal" } as LineageNode);
      arms.push(applyLineage(procNode, [keyNode], "=>"));
    } else {
      arms.push(classifyBody(body, c, subst));
    }
  }
  return { kind: "mux", op: "case", selector: keyNode, arms };
}

function classifyQuasiquote(rest: unknown, c: Classifier, subst: Subst): LineageNode {
  if (!(rest instanceof APair)) return { kind: "literal" };
  const holes: LineageNode[] = [];
  walkQuasi(rest.car, 1, (expr) => holes.push(classify(expr, c, subst)));
  return combine("quasiquote", holes);
}

function classifyTry(rest: unknown, c: Classifier, subst: Subst): LineageNode {
  if (!(rest instanceof APair)) return { kind: "literal" };
  const bodyForms: unknown[] = [];
  const arms: LineageNode[] = [];
  let node: unknown = rest;
  while (node instanceof APair) {
    const item = node.car;
    node = node.cdr;
    if (item instanceof APair && isSym(item.car, "catch") && !subst.has("catch") && item.cdr instanceof APair) {
      const varSpec = item.cdr.car;
      const catchSubst = new Map(subst);
      if (varSpec instanceof APair && varSpec.car instanceof ASymbol) {
        const varName = opName(varSpec.car);
        catchSubst.set(varName, { kind: "leaf", slot: varName });
      }
      arms.push(classifyBegin(item.cdr.cdr, c, catchSubst));
    } else if (item instanceof APair && isSym(item.car, "finally") && !subst.has("finally")) {
      for (const f of chain(item.cdr)) arms.push(classify(f, c, subst));
    } else {
      bodyForms.push(item);
    }
  }
  return { kind: "mux", op: "try", selector: classifyBody(bodyForms, c, subst), arms };
}

function classifyGuard(rest: unknown, c: Classifier, subst: Subst): LineageNode {
  if (!(rest instanceof APair)) return { kind: "literal" };
  const spec = rest.car;
  let condNode: LineageNode = { kind: "literal" };
  if (spec instanceof APair) {
    const clauseSubst = new Map(subst);
    if (spec.car instanceof ASymbol) {
      const varName = opName(spec.car);
      clauseSubst.set(varName, { kind: "leaf", slot: varName });
    }
    condNode = classifyCond(spec.cdr, c, clauseSubst);
  }
  const bodyNode = classifyBegin(rest.cdr, c, subst);
  const arms = condNode.kind === "mux" ? [bodyNode, ...condNode.arms] : [bodyNode];
  const selector = condNode.kind === "mux" ? condNode.selector : condNode;
  return { kind: "mux", op: "guard", selector, arms };
}

function classifyWhile(rest: unknown, c: Classifier, subst: Subst): LineageNode {
  const children = chain(rest)
    .map((form) => classify(form, c, subst))
    .filter(isProvBearing);
  return { kind: "binder", op: "while", cycles: true, children };
}

/**
 * Let-family TRANSPARENT: body under subst name → classify(RHS). Sequential forms
 * thread left-to-right; `letrec`/`letrec*` pre-shadow all bound names; named let →
 * `binder{cycles:true}` over outer RHSs + shadowed body.
 */
function classifyLet(
  rest: unknown,
  c: Classifier,
  subst: Subst,
  form: "let" | "let*" | "letrec" | "letrec*",
): LineageNode {
  if (!(rest instanceof APair)) return { kind: "literal" };

  if (form === "let" && rest.car instanceof ASymbol) {
    const loopName = opName(rest.car);
    const afterName = rest.cdr;
    if (!(afterName instanceof APair)) return { kind: "literal" };
    const entries = bindingEntries(afterName.car);
    const rhss = entries.map((b) =>
      b.rest.length > 0 ? classify(b.rest[0], c, subst) : ({ kind: "literal" } as LineageNode),
    );
    const bodySubst = new Map(subst);
    bodySubst.set(loopName, { kind: "leaf", slot: loopName });
    for (const b of entries) {
      const bName = opName(b.symbol);
      bodySubst.set(bName, { kind: "leaf", slot: bName });
    }
    const body = classifyBegin(afterName.cdr, c, bodySubst);
    return { kind: "binder", op: "named-let", cycles: true, children: [...rhss, body].filter(isProvBearing) };
  }

  const bindings = rest.car;
  const body = rest.cdr;
  const entries = bindingEntries(bindings);
  const sequential = form !== "let";
  const isRec = form === "letrec" || form === "letrec*";

  const workingSubst = new Map(subst);
  if (isRec) {
    for (const entry of entries) {
      const name = opName(entry.symbol);
      workingSubst.set(name, { kind: "leaf", slot: name });
    }
  }
  const parallelOuterSubst = subst;
  for (const entry of entries) {
    const rhsSubst = sequential ? workingSubst : parallelOuterSubst;
    const rhsNode =
      entry.rest.length === 0 ? ({ kind: "literal" } as LineageNode) : classify(entry.rest[0], c, rhsSubst);
    workingSubst.set(opName(entry.symbol), rhsNode);
  }

  return classifyBegin(body, c, workingSubst);
}

/**
 * `(do …)` → `binder{cycles:true}`: inits run in outer subst; steps, exit clause,
 * and body run under shadowed iteration bindings.
 */
function classifyDo(rest: unknown, c: Classifier, subst: Subst): LineageNode {
  if (!(rest instanceof APair)) return { kind: "literal" };
  const children: LineageNode[] = [];
  const entries = bindingEntries(rest.car, false);
  const loopSubst = new Map(subst);

  for (const entry of entries) {
    const bName = opName(entry.symbol);
    loopSubst.set(bName, { kind: "leaf", slot: bName });
    if (entry.rest.length > 0) children.push(classify(entry.rest[0], c, subst));
  }
  for (const entry of entries) {
    for (const stepForm of entry.rest.slice(1)) children.push(classify(stepForm, c, loopSubst));
  }

  const afterBindings = rest.cdr;
  if (afterBindings instanceof APair) {
    for (const form of clauseElements(afterBindings.car) ?? []) children.push(classify(form, c, loopSubst));
    for (const form of chain(afterBindings.cdr)) children.push(classify(form, c, loopSubst));
  }

  return { kind: "binder", op: "do", cycles: true, children: children.filter(isProvBearing) };
}

function extendSubstWithDefine(form: unknown, c: Classifier, subst: Subst): Subst {
  if (!(form instanceof APair) || !isSym(form.car, "define") || subst.has("define") || !(form.cdr instanceof APair)) {
    return subst;
  }
  const defTarget = form.cdr.car;
  if (defTarget instanceof ASymbol) {
    const name = opName(defTarget);
    const rhsNode = classifyBody(chain(form.cdr.cdr), c, subst);
    const next = new Map(subst);
    next.set(name, rhsNode);
    return next;
  }
  if (defTarget instanceof APair && defTarget.car instanceof ASymbol) {
    const name = opName(defTarget.car);
    const params = lambdaParams(defTarget.cdr);
    const bodyEnv = new Map(subst);
    bodyEnv.set(name, { kind: "leaf", slot: name });
    for (const p of params) bodyEnv.set(p, { kind: "leaf", slot: p });
    const next = new Map(subst);
    next.set(name, { kind: "closure", params, body: classifyBegin(form.cdr.cdr, c, bodyEnv) });
    return next;
  }
  return subst;
}

/** `(begin e…)` — internal defines extend `subst`, returning last expression's lineage. */
function classifyBegin(body: unknown, c: Classifier, subst: Subst): LineageNode {
  return classifyBody(chain(body), c, subst);
}

/** `classifyBegin` over an already-split body list. */
function classifyBody(body: readonly unknown[], c: Classifier, subst: Subst): LineageNode {
  if (body.length === 0) return { kind: "literal" };
  let curSubst = subst;
  for (let i = 0; i < body.length - 1; i++) {
    curSubst = extendSubstWithDefine(body[i], c, curSubst);
  }
  return classify(body[body.length - 1], c, curSubst);
}

/** Runtime bindings: a slot/source name → the provenance ids it carries. */
export type Bindings = Record<string, readonly number[]>;

/**
 * One parameterized backward fold. Knobs:
 *   - `countOnly` — cardinality prunes length-preserving fan transform
 *   - `demand` — projection: only matching field; non-match is pruned sibling
 */
function walk(n: LineageNode, b: Bindings, out: Set<number>, opts: { countOnly?: boolean; demand?: PathStep }): void {
  switch (n.kind) {
    case "literal":
    case "closure": // definition site contributes nothing to any cone
      return;
    case "leaf":
      (b[n.slot] ?? []).forEach((x) => out.add(x));
      return;
    case "source":
      (b[n.op] ?? []).forEach((x) => out.add(x));
      if (n.children !== undefined) {
        const subOpts = opts.demand ? { countOnly: opts.countOnly } : opts;
        for (const ch of n.children) walk(ch, b, out, subOpts);
      }
      return;
    case "pipe":
      walk(n.child, b, out, opts);
      return;
    case "field":
      if (opts.demand) {
        // Match → full cone of child (demand satisfied). Miss → pruned sibling.
        if (sameStep(n.step, opts.demand)) walk(n.child, b, out, {});
        return;
      }
      // Cone: focused child only; key does not change the set walk.
      walk(n.child, b, out, opts);
      return;
    case "merge":
    case "opaque":
    case "sink":
    case "binder":
      // DEMAND BARRIERS — children walked with demand dropped, countOnly kept:
      //   merge: fan-in to a FRESH value; field cannot be attributed to one child
      //   opaque: no visible structure to justify narrowing
      //   sink/binder: same children-array shape; conservative barrier is sound
      //
      // TERMINATION for binder{cycles}: `cycles` is a semantic marker, not a tree
      // back-edge. classify builds only by finite downward recursion over a finite
      // AST — never expands call sites — so children stay acyclic. No visit-set
      // until real backedge topology exists (would guard a cycle this layer cannot produce).
      for (const ch of n.children) walk(ch, b, out, opts.demand ? { countOnly: opts.countOnly } : opts);
      return;
    case "mux":
      // selector ∪ every arm; field demand crosses into both arms (over-approx, not barrier).
      walk(n.selector, b, out, opts);
      n.arms.forEach((arm) => walk(arm, b, out, opts));
      return;
    case "fan":
      // Length-preserving map: count does not depend on per-element transform.
      walk(n.source, b, out, opts);
      if (opts.countOnly && n.lengthPreserving) return;
      if (n.introduces) (b[n.op] ?? []).forEach((x) => out.add(x));
      if (n.template !== undefined) walk(n.template, b, out, opts.demand ? { countOnly: opts.countOnly } : opts);
      return;
    default:
      assertNever(n);
  }
}

export function fullCone(n: LineageNode, b: Bindings): number[] {
  const out = new Set<number>();
  walk(n, b, out, {});
  return [...out].toSorted((a, z) => a - z);
}

/** Minimal demand-cone for a cardinality observation (a count): prunes the
 *  length-preserving transforms a count cannot depend on. */
export function countCone(n: LineageNode, b: Bindings): number[] {
  const out = new Set<number>();
  walk(n, b, out, { countOnly: true });
  return [...out].toSorted((a, z) => a - z);
}

/** Sorted provenance ids on a value; `[]` for non-AValue. Eager-stamp reader for
 *  golden-prov / checkpoint / conservation laws. */
export function provOf(v: unknown): number[] {
  return v instanceof AValue ? [...v.provenance].toSorted((a, b) => a - b) : [];
}

function sameStep(a: PathStep, z: PathStep): boolean {
  if ("field" in a) return "field" in z && a.field === z.field;
  if ("car" in a) return "car" in z;
  return "index" in z && a.index === z.index;
}

/**
 * Demand-as-projection: cone when only one field is observed. Matching field
 * followed; non-matching field is pruned sibling. Other nodes propagate demand
 * toward the producer. One walk parameter — no separate optic machinery.
 */
export function fieldCone(n: LineageNode, b: Bindings, step: PathStep): number[] {
  const out = new Set<number>();
  walk(n, b, out, { demand: step });
  return [...out].toSorted((a, z) => a - z);
}

/** Named location only: keyword field → bare name; positional car/index → null
 *  (forwards). Index stays on `.step` for fan axis; never a fields key. */
function stepKey(step: PathStep): string | null {
  if ("field" in step) return step.field;
  return null;
}

/**
 * Field projection → join consumers:
 *   - `base` — producer points (`fullCone` of focused child; key discarded)
 *   - `key` — innermost projected step after absorption (no composed path)
 * Non-field: `key = null`, `base = fullCone(node)`.
 */
export interface FieldResolution {
  readonly base: number[];
  readonly key: string | null; // named field-name or forwarded; never a positional index
}

export function fieldResolve(n: LineageNode, b: Bindings): FieldResolution {
  if (n.kind === "field") {
    return { base: fullCone(n.child, b), key: stepKey(n.step) };
  }
  return { base: fullCone(n, b), key: null };
}

/**
 * Opaque quarantine counter — opaque is a citizen, not an error; corpus counts
 * are a shrink-only drift alarm. Population walk (visits fan templates and every
 * branch), not cone reachability. Baseline pinning is the caller's concern.
 */
export function countOpaqueNodes(n: LineageNode): number {
  switch (n.kind) {
    case "literal":
    case "leaf":
      return 0;
    case "source":
      return n.children === undefined ? 0 : n.children.reduce((sum, ch) => sum + countOpaqueNodes(ch), 0);
    case "closure":
      return countOpaqueNodes(n.body);
    case "pipe":
    case "field":
      return countOpaqueNodes(n.child);
    case "fan":
      return countOpaqueNodes(n.source) + (n.template ? countOpaqueNodes(n.template) : 0);
    case "mux":
      return countOpaqueNodes(n.selector) + n.arms.reduce((sum, arm) => sum + countOpaqueNodes(arm), 0);
    case "merge":
    case "sink":
    case "binder":
      return n.children.reduce((sum, ch) => sum + countOpaqueNodes(ch), 0);
    case "opaque":
      return 1 + n.children.reduce((sum, ch) => sum + countOpaqueNodes(ch), 0);
    default:
      // Same exhaustiveness contract as walk(): a new LineageNode kind without a
      // count arm fails to compile here rather than silently under-counting.
      assertNever(n);
  }
}

/** Contagious effectfulness analysis over AST forms:
 *  - an application `(op args…)` is effectful iff `meta.effectful`, any arg expression
 *    is effectful, OR (for effect-polymorphic HOFs) any callback argument is effectful;
 *  - a `lambda` expression itself is pure at definition site, while `isCallableEffectful`
 *    determines whether invoking it executes an effectful body (contagious);
 *  - `validateCallbackEffects` enforces `z.lambda({ effectful: false | true })` constraints,
 *    throwing `ContractPurityError` on mismatch. */
function extractSlotArgs(cb: CallableSlotMeta, args: readonly unknown[]): readonly unknown[] {
  if (cb.kind === "positional") {
    return args[cb.position] === undefined ? [] : [args[cb.position]];
  }
  if (cb.kind === "rest") {
    return args.slice(cb.startPosition);
  }
  const out: unknown[] = [];
  for (let i = 0; i + 1 < args.length; i += 2) {
    const a = args[i];
    if (!(a instanceof ASymbol)) continue;
    const raw = a.valueOf();
    if (typeof raw === "string" && (raw === `:${cb.key}` || raw === `#:${cb.key}`)) {
      out.push(args[i + 1]);
    }
  }
  return out;
}

function describeCallableSlot(cb: CallableSlotMeta): string {
  if (cb.kind === "positional") return `position ${cb.position}`;
  if (cb.kind === "rest") return `rest position >= ${cb.startPosition}`;
  return `keyword :${cb.key}`;
}

type SymKey = string | symbol;

const MAX_PURITY_DEPTH = 8;

const PURE_DISCARD_PROCS: ReadonlySet<string> = new Set([
  "void",
  "not",
  "null?",
  "boolean?",
  "number?",
  "integer?",
  "real?",
  "string?",
  "symbol?",
  "keyword?",
  "pair?",
  "list?",
  "vector?",
  "dict?",
  "procedure?",
  "char?",
  "eof-object?",
  "zero?",
  "positive?",
  "negative?",
  "odd?",
  "even?",
  "exact?",
  "inexact?",
  "length",
  "vector-length",
  "string-length",
]);

interface LocalFnDef {
  readonly params: readonly SymKey[];
  readonly rest?: SymKey;
  readonly body: readonly unknown[];
  closureState?: PurityState;
}

type PurityMode = "call" | "eff" | "lam";

interface PurityState {
  readonly shadowed: ReadonlySet<SymKey>;
  readonly callableEff: ReadonlyMap<SymKey, boolean>;
  readonly fnDefs: ReadonlyMap<SymKey, LocalFnDef>;
  readonly opAliases: ReadonlyMap<SymKey, string>;
  readonly activeCalls: ReadonlyMap<LocalFnDef, ReadonlySet<string>>;
  readonly fnIdOf: (fn: LocalFnDef) => number;
  readonly depth: number;
}

function symKey(s: ASymbol): SymKey {
  return s.valueOf();
}

function isUnshadowedSym(x: unknown, name: string, state: PurityState): boolean {
  return x instanceof ASymbol && opName(x) === name && !state.shadowed.has(symKey(x));
}

function makePurityState(shadowed: ReadonlySet<string>, callableEff: ReadonlyMap<string, boolean>): PurityState {
  const fnIds = new Map<LocalFnDef, number>();
  let nextId = 1;
  return {
    shadowed,
    callableEff,
    fnDefs: new Map(),
    opAliases: new Map(),
    activeCalls: new Map(),
    fnIdOf: (fn) => {
      let id = fnIds.get(fn);
      if (id === undefined) {
        id = nextId++;
        fnIds.set(fn, id);
      }
      return id;
    },
    depth: 0,
  };
}

function parseFormals(formals: unknown): { readonly params: readonly SymKey[]; readonly rest?: SymKey } {
  const params: SymKey[] = [];
  if (formals instanceof AVector && formals.evalElements) {
    for (const el of formals.__vector__) {
      if (el instanceof ASymbol) params.push(symKey(el));
    }
    return { params };
  }
  let n: unknown = formals;
  while (n instanceof APair) {
    if (n.car instanceof ASymbol) params.push(symKey(n.car));
    n = n.cdr;
  }
  if (n instanceof ASymbol) {
    return { params, rest: symKey(n) };
  }
  return { params };
}

function formalNames(parsed: { readonly params: readonly SymKey[]; readonly rest?: SymKey }): readonly SymKey[] {
  return parsed.rest === undefined ? parsed.params : [...parsed.params, parsed.rest];
}

interface ParsedDefineForm {
  readonly name: SymKey;
  readonly params: readonly SymKey[];
  readonly rest?: SymKey;
  readonly body: readonly unknown[];
  readonly rhs: unknown | undefined;
}

function parseDefineForm(expr: unknown): ParsedDefineForm | undefined {
  if (!(expr instanceof APair) || !isSym(expr.car, "define") || !(expr.cdr instanceof APair)) return undefined;
  const target = expr.cdr.car;
  if (target instanceof APair && target.car instanceof ASymbol) {
    const formals = parseFormals(target.cdr);
    return {
      name: symKey(target.car),
      params: formals.params,
      ...(formals.rest === undefined ? {} : { rest: formals.rest }),
      body: chain(expr.cdr.cdr),
      rhs: undefined,
    };
  }
  if (target instanceof ASymbol) {
    const rhsList = chain(expr.cdr.cdr);
    return {
      name: symKey(target),
      params: [],
      body: rhsList,
      rhs: rhsList[0],
    };
  }
  return undefined;
}

function shadowParams(state: PurityState, names: Iterable<SymKey>): PurityState {
  const nextShadowed = new Set(state.shadowed);
  let nextCallable: Map<SymKey, boolean> | undefined;
  let nextFnDefs: Map<SymKey, LocalFnDef> | undefined;
  let nextOpAliases: Map<SymKey, string> | undefined;
  for (const p of names) {
    nextShadowed.add(p);
    if (state.callableEff.has(p)) {
      nextCallable ??= new Map(state.callableEff);
      nextCallable.delete(p);
    }
    if (state.fnDefs.has(p)) {
      nextFnDefs ??= new Map(state.fnDefs);
      nextFnDefs.delete(p);
    }
    if (state.opAliases.has(p)) {
      nextOpAliases ??= new Map(state.opAliases);
      nextOpAliases.delete(p);
    }
  }
  return {
    shadowed: nextShadowed,
    callableEff: nextCallable ?? state.callableEff,
    fnDefs: nextFnDefs ?? state.fnDefs,
    opAliases: nextOpAliases ?? state.opAliases,
    activeCalls: state.activeCalls,
    fnIdOf: state.fnIdOf,
    depth: state.depth,
  };
}

function resolveOpAlias(expr: unknown, state: PurityState, c: Classifier): string | undefined {
  if (expr instanceof APair && isUnshadowedSym(expr.car, "begin", state)) {
    const forms = chain(expr.cdr);
    if (forms.length === 0) return undefined;
    return resolveOpAlias(forms[forms.length - 1], state, c);
  }
  if (!(expr instanceof ASymbol)) return undefined;
  const key = symKey(expr);
  const aliased = state.opAliases.get(key);
  if (aliased !== undefined) return aliased;
  if (state.shadowed.has(key)) return undefined;
  const name = opName(expr);
  return c.metaOf(name) === undefined ? undefined : name;
}

function extractApplyFlattenedArgs(args: readonly unknown[], state: PurityState): readonly unknown[] | undefined {
  if (args.length < 2) return undefined;
  const prefix = args.slice(1, -1);
  const tail = args[args.length - 1];
  if (tail instanceof APair && isUnshadowedSym(tail.car, "list", state)) {
    return [...prefix, ...operands(tail)];
  }
  if (tail instanceof APair && isUnshadowedSym(tail.car, "quote", state) && tail.cdr instanceof APair) {
    return [...prefix, ...chain(tail.cdr.car)];
  }
  return prefix;
}

function bindCallArgs(
  fn: LocalFnDef,
  mode: PurityMode,
  args: readonly unknown[],
  c: Classifier,
  callState: PurityState,
  targetBaseState: PurityState,
): PurityState | undefined {
  const scoped = shadowParams(targetBaseState, formalNames(fn));
  const nextCallable = new Map(scoped.callableEff);
  const nextFnDefs = new Map(scoped.fnDefs);
  const nextOpAliases = new Map(scoped.opAliases);
  const sigParts: string[] = [mode];

  for (let i = 0; i < fn.params.length; i++) {
    const param = fn.params[i];
    if (param === undefined) continue;
    if (i >= args.length) {
      nextCallable.set(param, false);
      sigParts.push("u");
      continue;
    }
    const arg = args[i];
    if (!(arg instanceof APair) && !(arg instanceof ASymbol)) {
      nextCallable.set(param, false);
      sigParts.push("0");
      continue;
    }
    const eff = isCallableEffectfulIn(arg, c, callState);
    nextCallable.set(param, eff);
    const argLambdas = resolveLambdaValues(arg, c, callState);
    let lamTag = "";
    if (argLambdas.length === 1 && argLambdas[0] !== undefined) {
      nextFnDefs.set(param, argLambdas[0]);
      lamTag = `L${callState.fnIdOf(argLambdas[0])}`;
    }
    const argAlias = resolveOpAlias(arg, callState, c);
    if (argAlias !== undefined) {
      nextOpAliases.set(param, argAlias);
    }
    sigParts.push(`${eff ? "1" : "0"}:${lamTag}:${argAlias ?? ""}`);
  }

  if (fn.rest !== undefined) {
    const restArgs = args.slice(fn.params.length);
    const restEff = restArgs.some((a) => isCallableEffectfulIn(a, c, callState));
    nextCallable.set(fn.rest, restEff);
    sigParts.push(restEff ? "r1" : "r0");
  }

  const sig = sigParts.join("|");
  const prevSet = callState.activeCalls.get(fn);
  if (prevSet?.has(sig)) return undefined;
  const nextActive = new Map(callState.activeCalls);
  const nextSet = new Set(prevSet);
  nextSet.add(sig);
  nextActive.set(fn, nextSet);

  return {
    shadowed: scoped.shadowed,
    callableEff: nextCallable,
    fnDefs: nextFnDefs,
    opAliases: nextOpAliases,
    activeCalls: nextActive,
    fnIdOf: callState.fnIdOf,
    depth: callState.depth + 1,
  };
}

function resolveLambdaValues(expr: unknown, c: Classifier, state: PurityState): readonly LocalFnDef[] {
  if (state.depth >= MAX_PURITY_DEPTH) return [];
  if (expr instanceof ASymbol) {
    const def = state.fnDefs.get(symKey(expr));
    return def === undefined ? [] : [def];
  }
  if (!(expr instanceof APair)) return [];

  const head = expr.car;
  if (head instanceof ASymbol && !state.shadowed.has(symKey(head))) {
    const form = opName(head);
    if (form === "quote") return [];
    if (form === "lambda" && expr.cdr instanceof APair) {
      const formals = parseFormals(expr.cdr.car);
      return [
        {
          params: formals.params,
          ...(formals.rest === undefined ? {} : { rest: formals.rest }),
          body: chain(expr.cdr.cdr),
          closureState: state,
        },
      ];
    }
    if (form === "begin") {
      const seq = chain(expr.cdr);
      if (seq.length === 0) return [];
      const solved = solveSequenceDefines(seq, c, state);
      return resolveLambdaValues(seq[seq.length - 1], c, solved);
    }
    if (form === "if") {
      const parts = chain(expr.cdr);
      const out: LocalFnDef[] = [];
      if (parts.length >= 2) out.push(...resolveLambdaValues(parts[1], c, state));
      if (parts.length >= 3) out.push(...resolveLambdaValues(parts[2], c, state));
      return out;
    }
    if ((form === "when" || form === "unless") && expr.cdr instanceof APair) {
      const seq = chain(expr.cdr.cdr);
      if (seq.length === 0) return [];
      const solved = solveSequenceDefines(seq, c, state);
      return resolveLambdaValues(seq[seq.length - 1], c, solved);
    }
    if (form === "and") {
      const els = chain(expr.cdr);
      return els.length === 0 ? [] : resolveLambdaValues(els[els.length - 1], c, state);
    }
    if (form === "or") {
      return chain(expr.cdr).flatMap((el) => resolveLambdaValues(el, c, state));
    }
    if (form === "let" || form === "let*" || form === "letrec" || form === "letrec*") {
      const resolved = resolveLetForm(form, expr.cdr, c, state, () => false);
      if (resolved === undefined || resolved.aborted || resolved.body.length === 0) return [];
      const solved = solveSequenceDefines(resolved.body, c, resolved.state);
      return resolveLambdaValues(resolved.body[resolved.body.length - 1], c, solved);
    }
  }

  const callees = resolveLambdaValues(head, c, state);
  if (callees.length === 0) return [];
  const args = operands(expr);
  const out: LocalFnDef[] = [];
  for (const fn of callees) {
    if (fn.body.length === 0) continue;
    const baseState = fn.closureState === undefined ? state : { ...fn.closureState, depth: state.depth };
    const boundState = bindCallArgs(fn, "lam", args, c, state, baseState);
    if (boundState === undefined) continue;
    const solved = solveSequenceDefines(fn.body, c, boundState);
    out.push(...resolveLambdaValues(fn.body[fn.body.length - 1], c, solved));
  }
  return out;
}

function applyFnForCallable(fn: LocalFnDef, args: readonly unknown[], c: Classifier, callState: PurityState): boolean {
  if (callState.depth >= MAX_PURITY_DEPTH) return false;
  const baseState = fn.closureState === undefined ? callState : { ...fn.closureState, depth: callState.depth };
  const boundState = bindCallArgs(fn, "call", args, c, callState, baseState);
  if (boundState === undefined) return false;
  return isCallableEffectfulSequence(fn.body, c, boundState);
}

function applyFnForEffectful(fn: LocalFnDef, args: readonly unknown[], c: Classifier, callState: PurityState): boolean {
  if (callState.depth >= MAX_PURITY_DEPTH) return false;
  const baseState = fn.closureState === undefined ? callState : { ...fn.closureState, depth: callState.depth };
  const boundState = bindCallArgs(fn, "eff", args, c, callState, baseState);
  if (boundState === undefined) return false;
  return isEffectfulSequence(fn.body, c, boundState);
}

function collectDefines(seqForms: readonly unknown[], shadowed: ReadonlySet<SymKey>): ParsedDefineForm[] {
  const collected: ParsedDefineForm[] = [];
  for (const form of seqForms) {
    if (form instanceof APair && isSym(form.car, "define") && !shadowed.has(symKey(form.car))) {
      const def = parseDefineForm(form);
      if (def !== undefined) collected.push(def);
      continue;
    }
    if (form instanceof APair && isSym(form.car, "begin") && !shadowed.has(symKey(form.car))) {
      collected.push(...collectDefines(chain(form.cdr), shadowed));
    }
  }
  return collected;
}

function solveSequenceDefines(seqForms: readonly unknown[], c: Classifier, baseState: PurityState): PurityState {
  const defs = collectDefines(seqForms, baseState.shadowed);
  if (defs.length === 0) return baseState;
  // Last-define-wins per name + monotonic `false -> true` transitions guarantee termination
  // on redefinitions and mutually recursive `(define ...)` forms.
  const latestByName = new Map<SymKey, ParsedDefineForm>();
  const nextShadowed = new Set(baseState.shadowed);
  const nextCallableEff = new Map(baseState.callableEff);
  const nextFnDefs = new Map(baseState.fnDefs);
  const nextOpAliases = new Map(baseState.opAliases);
  for (const def of defs) {
    latestByName.set(def.name, def);
    nextShadowed.add(def.name);
    nextCallableEff.delete(def.name);
    nextFnDefs.delete(def.name);
    nextOpAliases.delete(def.name);
  }
  const makeState = (): PurityState => ({
    shadowed: nextShadowed,
    callableEff: nextCallableEff,
    fnDefs: nextFnDefs,
    opAliases: nextOpAliases,
    activeCalls: baseState.activeCalls,
    fnIdOf: baseState.fnIdOf,
    depth: baseState.depth,
  });
  const createdFns: LocalFnDef[] = [];
  for (const def of latestByName.values()) {
    if (def.rhs === undefined) {
      const fnDef: LocalFnDef = {
        params: def.params,
        ...(def.rest === undefined ? {} : { rest: def.rest }),
        body: def.body,
      };
      nextFnDefs.set(def.name, fnDef);
      createdFns.push(fnDef);
    }
  }
  for (const def of defs) {
    if (def.rhs === undefined || latestByName.get(def.name) !== def) continue;
    const preState = makeState();
    const directLambda =
      def.rhs instanceof APair && isUnshadowedSym(def.rhs.car, "lambda", preState) && def.rhs.cdr instanceof APair;
    const lambdas = resolveLambdaValues(def.rhs, c, preState);
    if (lambdas.length === 1 && lambdas[0] !== undefined) {
      const l = lambdas[0];
      const fnDef: LocalFnDef = {
        params: l.params,
        ...(l.rest === undefined ? {} : { rest: l.rest }),
        body: l.body,
        ...(l.closureState === undefined ? {} : { closureState: l.closureState }),
      };
      nextFnDefs.set(def.name, fnDef);
      if (directLambda) createdFns.push(fnDef);
      continue;
    }
    const alias = resolveOpAlias(def.rhs, preState, c);
    if (alias !== undefined) nextOpAliases.set(def.name, alias);
  }

  let changed = true;
  while (changed) {
    changed = false;
    for (const def of latestByName.values()) {
      if (nextCallableEff.get(def.name) === true) continue;
      const stateNow = makeState();
      const next =
        def.rhs === undefined
          ? isEffectfulSequence(def.body, c, shadowParams(stateNow, formalNames(def)))
          : isCallableEffectfulIn(def.rhs, c, stateNow);
      if (next) {
        nextCallableEff.set(def.name, true);
        changed = true;
      }
    }
  }
  const finalState = makeState();
  for (const fnDef of createdFns) {
    fnDef.closureState = finalState;
  }
  return finalState;
}

function isEffectfulSequence(seqForms: readonly unknown[], c: Classifier, state: PurityState): boolean {
  const solved = solveSequenceDefines(seqForms, c, state);
  return seqForms.some((f) => isEffectfulExprIn(f, c, solved));
}

function isCallableEffectfulSequence(seqForms: readonly unknown[], c: Classifier, state: PurityState): boolean {
  if (seqForms.length === 0) return false;
  const solved = solveSequenceDefines(seqForms, c, state);
  for (let i = 0; i < seqForms.length - 1; i++) {
    if (isEffectfulExprIn(seqForms[i], c, solved)) return true;
  }
  return isCallableEffectfulIn(seqForms[seqForms.length - 1], c, solved);
}

type LetResolveResult =
  | { readonly aborted: true }
  | {
      readonly aborted: false;
      readonly state: PurityState;
      readonly body: readonly unknown[];
    };

function resolveLetForm(
  form: "let" | "let*" | "letrec" | "letrec*",
  rest: unknown,
  c: Classifier,
  state: PurityState,
  inspectRhs: (rhs: unknown, rhsState: PurityState) => boolean,
): LetResolveResult | undefined {
  if (!(rest instanceof APair)) return undefined;
  const isNamed = form === "let" && rest.car instanceof ASymbol;
  const loopKey = isNamed ? symKey(rest.car as ASymbol) : undefined;
  const afterName = isNamed ? rest.cdr : rest;
  if (!(afterName instanceof APair)) return undefined;
  const entries = bindingEntries(afterName.car);
  const nextShadowed = new Set(state.shadowed);
  const nextCallable = new Map(state.callableEff);
  const nextFnDefs = new Map(state.fnDefs);
  const nextOpAliases = new Map(state.opAliases);
  if (loopKey !== undefined) {
    nextShadowed.add(loopKey);
    nextCallable.delete(loopKey);
    nextFnDefs.delete(loopKey);
    nextOpAliases.delete(loopKey);
  }
  const makeState = (): PurityState => ({
    shadowed: nextShadowed,
    callableEff: nextCallable,
    fnDefs: nextFnDefs,
    opAliases: nextOpAliases,
    activeCalls: state.activeCalls,
    fnIdOf: state.fnIdOf,
    depth: state.depth,
  });

  const isRecursive = form === "letrec" || form === "letrec*";
  if (isRecursive) {
    for (const entry of entries) {
      const key = symKey(entry.symbol as ASymbol);
      nextShadowed.add(key);
      nextCallable.delete(key);
      nextFnDefs.delete(key);
      nextOpAliases.delete(key);
    }
    const createdFns: LocalFnDef[] = [];
    for (const entry of entries) {
      const rhs = entry.rest[0];
      if (rhs === undefined) continue;
      const key = symKey(entry.symbol as ASymbol);
      const curState = makeState();
      const directLambda =
        rhs instanceof APair && isUnshadowedSym(rhs.car, "lambda", curState) && rhs.cdr instanceof APair;
      const lambdas = resolveLambdaValues(rhs, c, curState);
      if (lambdas.length === 1 && lambdas[0] !== undefined) {
        const l = lambdas[0];
        const fnDef: LocalFnDef = {
          params: l.params,
          ...(l.rest === undefined ? {} : { rest: l.rest }),
          body: l.body,
          ...(l.closureState === undefined ? {} : { closureState: l.closureState }),
        };
        nextFnDefs.set(key, fnDef);
        if (directLambda) createdFns.push(fnDef);
        continue;
      }
      const alias = resolveOpAlias(rhs, curState, c);
      if (alias !== undefined) nextOpAliases.set(key, alias);
    }
    let changed = true;
    while (changed) {
      changed = false;
      for (const entry of entries) {
        const rhs = entry.rest[0];
        if (rhs === undefined) continue;
        const key = symKey(entry.symbol as ASymbol);
        if (nextCallable.get(key) === true) continue;
        if (isCallableEffectfulIn(rhs, c, makeState())) {
          nextCallable.set(key, true);
          changed = true;
        }
      }
    }
    const finalState = makeState();
    for (const fnDef of createdFns) fnDef.closureState = finalState;
    for (const entry of entries) {
      const rhs = entry.rest[0];
      if (rhs !== undefined && inspectRhs(rhs, finalState)) return { aborted: true };
    }
    return { aborted: false, state: finalState, body: chain(afterName.cdr) };
  }

  for (const entry of entries) {
    const rhs = entry.rest[0];
    const key = symKey(entry.symbol as ASymbol);
    if (rhs === undefined) {
      nextCallable.delete(key);
      nextFnDefs.delete(key);
      nextOpAliases.delete(key);
    } else {
      const rhsState = form === "let" ? state : makeState();
      if (inspectRhs(rhs, rhsState)) return { aborted: true };
      nextCallable.set(key, isCallableEffectfulIn(rhs, c, rhsState));
      const lambdas = resolveLambdaValues(rhs, c, rhsState);
      if (lambdas.length === 1 && lambdas[0] !== undefined) {
        nextFnDefs.set(key, lambdas[0]);
      } else {
        nextFnDefs.delete(key);
      }
      const alias = resolveOpAlias(rhs, rhsState, c);
      if (alias === undefined) {
        nextOpAliases.delete(key);
      } else {
        nextOpAliases.set(key, alias);
      }
    }
    nextShadowed.add(key);
  }
  return { aborted: false, state: makeState(), body: chain(afterName.cdr) };
}

function isPureDiscardProc(proc: unknown, state: PurityState, c: Classifier): boolean {
  if (!(proc instanceof ASymbol)) return false;
  if (state.fnDefs.has(symKey(proc)) || state.callableEff.has(symKey(proc))) return false;
  const targetOp = resolveOpAlias(proc, state, c);
  if (targetOp !== undefined) {
    const meta = c.metaOf(targetOp);
    if (meta?.sink || meta?.outputOrigin === "void") return true;
    return PURE_DISCARD_PROCS.has(targetOp);
  }
  return !state.shadowed.has(symKey(proc)) && PURE_DISCARD_PROCS.has(opName(proc));
}

function isArrowClauseCallableEffectful(arrowArg: unknown, proc: unknown, c: Classifier, state: PurityState): boolean {
  const procLambdas = resolveLambdaValues(proc, c, state);
  if (procLambdas.length > 0) {
    const callArgs = arrowArg === undefined ? [] : [arrowArg];
    return procLambdas.some((fn) => applyFnForCallable(fn, callArgs, c, state));
  }
  if (isCallableEffectfulIn(proc, c, state)) return true;
  if (arrowArg !== undefined && isCallableEffectfulIn(arrowArg, c, state)) {
    return !isPureDiscardProc(proc, state, c);
  }
  return false;
}

function isClauseListCallableEffectful(
  clauses: readonly unknown[],
  c: Classifier,
  state: PurityState,
  hasTest: boolean,
  caseKey?: unknown,
): boolean {
  for (const clause of clauses) {
    const els = clauseElements(clause);
    if (els === undefined) {
      if (isEffectfulExprIn(clause, c, state)) return true;
      continue;
    }
    if (els.length === 0) continue;
    const test = els[0];
    const body = els.slice(1);
    const isElse = hasTest && (isUnshadowedSym(test, "else", state) || isSym(test, ":else"));
    if (body.length === 0) {
      if (hasTest && !isElse && isCallableEffectfulIn(test, c, state)) return true;
      continue;
    }
    if (hasTest && !isElse && isEffectfulExprIn(test, c, state)) return true;
    if (body.length >= 2 && isUnshadowedSym(body[0], "=>", state)) {
      const arrowArg = hasTest ? test : caseKey;
      if (isArrowClauseCallableEffectful(arrowArg, body[1], c, state)) return true;
    } else if (isCallableEffectfulSequence(body, c, state)) {
      return true;
    }
  }
  return false;
}

function isClauseListEffectful(
  clauses: readonly unknown[],
  c: Classifier,
  state: PurityState,
  hasTest = true,
  caseKey?: unknown,
): boolean {
  for (const clause of clauses) {
    const els = clauseElements(clause);
    if (els === undefined) {
      if (isEffectfulExprIn(clause, c, state)) return true;
      continue;
    }
    if (els.length === 0) continue;
    const test = els[0];
    const body = els.slice(1);
    const isElse = hasTest && (isUnshadowedSym(test, "else", state) || isSym(test, ":else"));
    if (hasTest && !isElse && isEffectfulExprIn(test, c, state)) return true;
    if (body.length >= 2 && isUnshadowedSym(body[0], "=>", state)) {
      const proc = body[1];
      const arrowArg = hasTest ? test : caseKey;
      if (isEffectfulExprIn(proc, c, state)) return true;
      if (isCallableEffectfulIn(proc, c, state)) return true;
      const procLambdas = resolveLambdaValues(proc, c, state);
      if (
        procLambdas.length > 0 &&
        arrowArg !== undefined &&
        procLambdas.some((fn) => applyFnForEffectful(fn, [arrowArg], c, state))
      ) {
        return true;
      }
      continue;
    }
    if (body.some((e) => isEffectfulExprIn(e, c, state))) return true;
  }
  return false;
}

function resolveDoScope(
  entries: readonly ReturnType<typeof bindingEntries>[number][],
  c: Classifier,
  state: PurityState,
): PurityState | undefined {
  for (const e of entries) {
    if (e.rest[0] !== undefined && isEffectfulExprIn(e.rest[0], c, state)) return undefined;
  }
  const doScope = shadowParams(
    state,
    entries.map((e) => symKey(e.symbol as ASymbol)),
  );
  const nextCallable = new Map(doScope.callableEff);
  const nextFnDefs = new Map(doScope.fnDefs);
  for (const e of entries) {
    const rhs = e.rest[0];
    if (rhs === undefined) continue;
    const key = symKey(e.symbol as ASymbol);
    if (rhs instanceof APair || rhs instanceof ASymbol) {
      if (isCallableEffectfulIn(rhs, c, state)) nextCallable.set(key, true);
      if (e.rest.length <= 1) {
        const lambdas = resolveLambdaValues(rhs, c, state);
        if (lambdas.length === 1 && lambdas[0] !== undefined) nextFnDefs.set(key, lambdas[0]);
      }
    }
  }
  let changed = true;
  while (changed) {
    changed = false;
    const stepState: PurityState = { ...doScope, callableEff: nextCallable, fnDefs: nextFnDefs };
    for (const e of entries) {
      const key = symKey(e.symbol as ASymbol);
      if (nextCallable.get(key) === true) continue;
      if (e.rest.slice(1).some((s) => isCallableEffectfulIn(s, c, stepState))) {
        nextCallable.set(key, true);
        changed = true;
      }
    }
  }
  return { ...doScope, callableEff: nextCallable, fnDefs: nextFnDefs };
}

function isDoFormEffectful(
  pairAst: APair<any, any>,
  c: Classifier,
  state: PurityState,
  callableResult: boolean,
): boolean {
  if (!(pairAst.cdr instanceof APair)) return false;
  const entries = bindingEntries(pairAst.cdr.car, false);
  const doState = resolveDoScope(entries, c, state);
  if (doState === undefined) return true;
  for (const e of entries) {
    if (e.rest.slice(1).some((s) => isEffectfulExprIn(s, c, doState))) return true;
  }
  const afterBindings = pairAst.cdr.cdr;
  if (!(afterBindings instanceof APair)) return false;
  if (isEffectfulSequence(chain(afterBindings.cdr), c, doState)) return true;
  const exitEls = clauseElements(afterBindings.car) ?? [];
  if (exitEls.length === 0) return false;
  if (!callableResult) {
    return exitEls.some((e) => isEffectfulExprIn(e, c, doState));
  }
  if (isEffectfulExprIn(exitEls[0], c, doState)) return true;
  return exitEls.length > 1 && isCallableEffectfulSequence(exitEls.slice(1), c, doState);
}

function isGuardFormEffectful(
  pairAst: APair<any, any>,
  c: Classifier,
  state: PurityState,
  callableResult: boolean,
): boolean {
  if (!(pairAst.cdr instanceof APair)) return false;
  const bodyForms = chain(pairAst.cdr.cdr);
  const bodyHit = callableResult
    ? isCallableEffectfulSequence(bodyForms, c, state)
    : isEffectfulSequence(bodyForms, c, state);
  if (bodyHit) return true;
  const spec = pairAst.cdr.car;
  if (!(spec instanceof APair)) return false;
  const clauseScope = spec.car instanceof ASymbol ? shadowParams(state, [symKey(spec.car)]) : state;
  const clauses = chain(spec.cdr);
  return callableResult
    ? isClauseListCallableEffectful(clauses, c, clauseScope, true)
    : isClauseListEffectful(clauses, c, clauseScope, true);
}

function isOpCallEffectful(targetOp: string, args: readonly unknown[], c: Classifier, state: PurityState): boolean {
  const meta = c.metaOf(targetOp);
  if (meta !== undefined) {
    if (meta.effectful) return true;
    for (const cb of meta.callables) {
      for (const arg of extractSlotArgs(cb, args)) {
        if (isCallableEffectfulIn(arg, c, state) && (cb.effectful === undefined || cb.effectful)) {
          return true;
        }
      }
    }
  }
  return args.some((a) => isEffectfulExprIn(a, c, state));
}

function isCallableEffectfulSpecialForm(
  form: string,
  expr: APair<any, any>,
  c: Classifier,
  state: PurityState,
): boolean | undefined {
  if (form === "quote") return false;
  if (form === "lambda" && expr.cdr instanceof APair) {
    const bodyScope = shadowParams(state, formalNames(parseFormals(expr.cdr.car)));
    return isEffectfulSequence(chain(expr.cdr.cdr), c, bodyScope);
  }
  if (form === "if") {
    const parts = chain(expr.cdr);
    if (parts.length === 0) return false;
    if (isEffectfulExprIn(parts[0], c, state)) return true;
    if (parts.length >= 2 && isCallableEffectfulIn(parts[1], c, state)) return true;
    return parts.length >= 3 && isCallableEffectfulIn(parts[2], c, state);
  }
  if (form === "begin") return isCallableEffectfulSequence(chain(expr.cdr), c, state);
  if ((form === "when" || form === "unless") && expr.cdr instanceof APair) {
    if (isEffectfulExprIn(expr.cdr.car, c, state)) return true;
    return isCallableEffectfulSequence(chain(expr.cdr.cdr), c, state);
  }
  if (form === "and") {
    const els = chain(expr.cdr);
    if (els.length === 0) return false;
    for (let i = 0; i < els.length - 1; i++) {
      if (isEffectfulExprIn(els[i], c, state)) return true;
    }
    return isCallableEffectfulIn(els[els.length - 1], c, state);
  }
  if (form === "or") return chain(expr.cdr).some((el) => isCallableEffectfulIn(el, c, state));
  if (form === "cond") return isClauseListCallableEffectful(chain(expr.cdr), c, state, true);
  if (form === "case" && expr.cdr instanceof APair) {
    if (isEffectfulExprIn(expr.cdr.car, c, state)) return true;
    return isClauseListCallableEffectful(chain(expr.cdr.cdr), c, state, false, expr.cdr.car);
  }
  if (form === "do") return isDoFormEffectful(expr, c, state, true);
  if (form === "guard") return isGuardFormEffectful(expr, c, state, true);
  if (form === "let" || form === "let*" || form === "letrec" || form === "letrec*") {
    const resolved = resolveLetForm(form, expr.cdr, c, state, (rhs, rhsState) => isEffectfulExprIn(rhs, c, rhsState));
    if (resolved === undefined) return false;
    if (resolved.aborted) return true;
    return isCallableEffectfulSequence(resolved.body, c, resolved.state);
  }
  return undefined;
}

function isCallableEffectfulIn(expr: unknown, c: Classifier, state: PurityState): boolean {
  if (expr instanceof ASymbol) {
    const key = symKey(expr);
    const seen = state.callableEff.get(key);
    if (seen !== undefined) return seen;
    const aliased = state.opAliases.get(key);
    if (aliased !== undefined) return c.metaOf(aliased)?.effectful ?? false;
    if (state.shadowed.has(key)) return false;
    return c.metaOf(opName(expr))?.effectful ?? false;
  }
  if (!(expr instanceof APair)) return isEffectfulExprIn(expr, c, state);

  const head = expr.car;
  if (head instanceof ASymbol && !state.shadowed.has(symKey(head))) {
    const form = opName(head);
    const special = isCallableEffectfulSpecialForm(form, expr, c, state);
    if (special !== undefined) return special;
    if (form === "apply") {
      const args = operands(expr);
      if (args.length >= 2) {
        if (args.some((a) => isEffectfulExprIn(a, c, state))) return true;
        const flatArgs = extractApplyFlattenedArgs(args, state) ?? [];
        const targetOp = resolveOpAlias(args[0], state, c);
        if (targetOp !== undefined && c.metaOf(targetOp)?.effectful) return true;
        const callees = resolveLambdaValues(args[0], c, state);
        if (callees.some((fn) => applyFnForCallable(fn, flatArgs, c, state))) return true;
        return isCallableEffectfulIn(args[0], c, state);
      }
    }
  }

  const args = operands(expr);
  if (args.some((a) => isEffectfulExprIn(a, c, state))) return true;
  const targetOp = resolveOpAlias(head, state, c);
  if (targetOp !== undefined && c.metaOf(targetOp)?.effectful) return true;
  const callees = resolveLambdaValues(head, c, state);
  if (callees.some((fn) => applyFnForCallable(fn, args, c, state))) return true;
  return isEffectfulExprIn(expr, c, state);
}

/** Return true when `expr` evaluates an effectful body when called as a callable
 *  (e.g. a lambda literal or a reference to a declared/local effectful symbol). */
export function isCallableEffectful(
  expr: unknown,
  c: Classifier,
  shadowed: ReadonlySet<string> = new Set(),
  seenCallables: ReadonlyMap<string, boolean> = new Map(),
): boolean {
  return isCallableEffectfulIn(expr, c, makePurityState(shadowed, seenCallables));
}

function isEffectfulSpecialForm(
  form: string,
  pairAst: APair<any, any>,
  c: Classifier,
  state: PurityState,
): boolean | undefined {
  if (form === "quote" || form === "lambda") return false;
  if (form === "quasiquote" && pairAst.cdr instanceof APair) {
    let hit = false;
    walkQuasi(pairAst.cdr.car, 1, (hole) => {
      if (isEffectfulExprIn(hole, c, state)) hit = true;
    });
    return hit;
  }
  if (form === "let" || form === "let*" || form === "letrec" || form === "letrec*") {
    const resolved = resolveLetForm(form, pairAst.cdr, c, state, (rhs, rhsState) =>
      isEffectfulExprIn(rhs, c, rhsState),
    );
    if (resolved === undefined) return false;
    if (resolved.aborted) return true;
    return isEffectfulSequence(resolved.body, c, resolved.state);
  }
  if (form === "define") {
    const def = parseDefineForm(pairAst);
    if (def === undefined || def.rhs === undefined) return false;
    return isEffectfulExprIn(def.rhs, c, state);
  }
  if (form === "begin") return isEffectfulSequence(chain(pairAst.cdr), c, state);
  if (form === "and" || form === "or" || form === "when" || form === "unless" || form === "if" || form === "while") {
    return chain(pairAst.cdr).some((f) => isEffectfulExprIn(f, c, state));
  }
  if (form === "cond") return isClauseListEffectful(chain(pairAst.cdr), c, state, true);
  if (form === "case") {
    if (!(pairAst.cdr instanceof APair)) return false;
    if (isEffectfulExprIn(pairAst.cdr.car, c, state)) return true;
    return isClauseListEffectful(chain(pairAst.cdr.cdr), c, state, false, pairAst.cdr.car);
  }
  if (form === "do") return isDoFormEffectful(pairAst, c, state, false);
  if (form === "guard") return isGuardFormEffectful(pairAst, c, state, false);
  return undefined;
}

function isEffectfulExprIn(expr: unknown, c: Classifier, state: PurityState): boolean {
  const literal = literalElements(expr);
  if (literal !== undefined) {
    return literal.some((el) => isEffectfulExprIn(el, c, state));
  }
  if (!(expr instanceof APair)) return false;

  const head = expr.car;
  if (head instanceof ASymbol && !state.shadowed.has(symKey(head))) {
    const form = opName(head);
    const special = isEffectfulSpecialForm(form, expr, c, state);
    if (special !== undefined) return special;
    if (form === "apply") {
      const args = operands(expr);
      if (args.length >= 2) {
        if (args.some((a) => isEffectfulExprIn(a, c, state))) return true;
        const flatArgs = extractApplyFlattenedArgs(args, state) ?? [];
        const targetOp = resolveOpAlias(args[0], state, c);
        if (targetOp !== undefined && isOpCallEffectful(targetOp, flatArgs, c, state)) return true;
        const callees = resolveLambdaValues(args[0], c, state);
        if (callees.some((fn) => applyFnForEffectful(fn, flatArgs, c, state))) return true;
        return isCallableEffectfulIn(args[0], c, state);
      }
    }
  }

  const args = operands(expr);
  const targetOp = resolveOpAlias(head, state, c);
  if (targetOp !== undefined) {
    return isOpCallEffectful(targetOp, args, c, state);
  }
  if (isEffectfulExprIn(head, c, state)) return true;
  if (head instanceof ASymbol && state.callableEff.get(symKey(head)) === true) return true;
  if (args.some((a) => isEffectfulExprIn(a, c, state))) return true;
  const callees = resolveLambdaValues(head, c, state);
  return callees.some((fn) => applyFnForEffectful(fn, args, c, state));
}

export function isEffectfulExpr(
  expr: unknown,
  c: Classifier,
  shadowed: ReadonlySet<string> = new Set(),
  callableEff: ReadonlyMap<string, boolean> = new Map(),
): boolean {
  return isEffectfulExprIn(expr, c, makePurityState(shadowed, callableEff));
}

function validateCallSlotConstraints(
  targetOp: string,
  args: readonly unknown[],
  c: Classifier,
  state: PurityState,
): void {
  const meta = c.metaOf(targetOp);
  if (meta === undefined) return;
  for (const cb of meta.callables) {
    if (cb.effectful === undefined) continue;
    for (const arg of extractSlotArgs(cb, args)) {
      const eff = isCallableEffectfulIn(arg, c, state);
      if (cb.effectful === false && eff) {
        throw new ContractPurityError(
          targetOp,
          `callback argument at ${describeCallableSlot(cb)} is effectful, but this slot requires effectful: false`,
        );
      }
      if (cb.effectful === true && !eff) {
        throw new ContractPurityError(
          targetOp,
          `callback argument at ${describeCallableSlot(cb)} is pure, but this slot requires effectful: true`,
        );
      }
    }
  }
}

/** Walk `forms` and throw `ContractPurityError` when any call violates a callback slot's
 *  explicit `z.lambda({ effectful: false | true })` constraint. */
export function validateCallbackEffects(forms: readonly unknown[], c: Classifier): void {
  const visitSequence = (seqForms: readonly unknown[], state: PurityState): void => {
    const solved = solveSequenceDefines(seqForms, c, state);
    for (const f of seqForms) visit(f, solved);
  };

  const visit = (expr: unknown, state: PurityState): void => {
    const literal = literalElements(expr);
    if (literal !== undefined) {
      for (const el of literal) visit(el, state);
      return;
    }
    if (!(expr instanceof APair)) return;
    const head = expr.car;
    if (head instanceof ASymbol && !state.shadowed.has(symKey(head))) {
      const form = opName(head);
      if (form === "quote") return;
      if (form === "quasiquote" && expr.cdr instanceof APair) {
        walkQuasi(expr.cdr.car, 1, (hole) => visit(hole, state));
        return;
      }
      if (form === "begin") {
        visitSequence(chain(expr.cdr), state);
        return;
      }
      if (form === "lambda" && expr.cdr instanceof APair) {
        const bodyScope = shadowParams(state, formalNames(parseFormals(expr.cdr.car)));
        visitSequence(chain(expr.cdr.cdr), bodyScope);
        return;
      }
      if (form === "define") {
        const def = parseDefineForm(expr);
        if (def === undefined) return;
        const bodyScope = shadowParams(state, formalNames(def));
        visitSequence(def.body, bodyScope);
        return;
      }
      if (form === "do" && expr.cdr instanceof APair) {
        const entries = bindingEntries(expr.cdr.car, false);
        const varKeys: SymKey[] = [];
        for (const e of entries) {
          if (e.rest[0] !== undefined) visit(e.rest[0], state);
          varKeys.push(symKey(e.symbol as ASymbol));
        }
        const doScope = shadowParams(state, varKeys);
        for (const e of entries) {
          for (const s of e.rest.slice(1)) visit(s, doScope);
        }
        const afterBindings = expr.cdr.cdr;
        if (afterBindings instanceof APair) {
          for (const el of clauseElements(afterBindings.car) ?? []) visit(el, doScope);
          visitSequence(chain(afterBindings.cdr), doScope);
        }
        return;
      }
      if (form === "guard" && expr.cdr instanceof APair) {
        const spec = expr.cdr.car;
        if (spec instanceof APair) {
          const clauseScope = spec.car instanceof ASymbol ? shadowParams(state, [symKey(spec.car)]) : state;
          for (const clause of chain(spec.cdr)) {
            const els = clauseElements(clause);
            if (els === undefined) {
              visit(clause, clauseScope);
            } else {
              for (const el of els) visit(el, clauseScope);
            }
          }
        }
        visitSequence(chain(expr.cdr.cdr), state);
        return;
      }
      if (form === "let" || form === "let*" || form === "letrec" || form === "letrec*") {
        const resolved = resolveLetForm(form, expr.cdr, c, state, (rhs, rhsState) => {
          visit(rhs, rhsState);
          return false;
        });
        if (resolved === undefined || resolved.aborted) return;
        visitSequence(resolved.body, resolved.state);
        return;
      }
      if (form === "apply") {
        const args = operands(expr);
        const targetOp = args.length >= 2 ? resolveOpAlias(args[0], state, c) : undefined;
        const flatArgs = extractApplyFlattenedArgs(args, state);
        if (targetOp !== undefined && flatArgs !== undefined) {
          validateCallSlotConstraints(targetOp, flatArgs, c, state);
        }
        for (const a of args) visit(a, state);
        return;
      }
    }

    const args = operands(expr);
    const targetOp = resolveOpAlias(head, state, c);
    if (targetOp !== undefined) {
      validateCallSlotConstraints(targetOp, args, c, state);
    }
    if (!(head instanceof ASymbol)) visit(head, state);
    for (const a of args) visit(a, state);
  };

  visitSequence(forms, makePurityState(new Set(), new Map()));
}
