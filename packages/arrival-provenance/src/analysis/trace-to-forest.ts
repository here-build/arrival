/**
 * trace → candidate-box forest: the bridge from a real EvalTrace to the
 * laminar forest the MDL collapse optimizer consumes (`mdl-collapse.ts`).
 *
 * The trace records EVERY Pair invocation, ~80% of which is stdlib plumbing
 * (`list`/`cons`/`apply`/`if`/`null?`/`car`/…, including a map's own internal
 * machinery). The forest must filter to MEANINGFUL scopes and re-parent their
 * children *through* the plumbing. Meaningful (the chosen box vocabulary,
 * scheme "A" + promotable defines):
 *   - provenance points (infer/query) — repeated `leaf` boxes
 *   - recognized control forms — map/filter/for-each/vector-map/mapcat (unfold),
 *     reduce/fold (fold), cond/case/when/unless (dnf)
 *   - self-recursion — the BODY of a self-recursive function (loop), ×K iters
 *   - promoted user `define`s — opted-in via `opts.promoted` (suggested/forced)
 * User function calls are otherwise TRANSPARENT (their children re-parent up).
 *
 * Multiplicity uses MEASURED occurrence counts, not per-level products: a box's
 * `n = occurrences / parent-occurrences`. This telescopes (ancestorMult·n =
 * measured occurrences) so conditionals (a node that ran 2 of 3 loop iters) and
 * self-recursion fall out correctly — no integer-multiplicity assumption. (The
 * ×N *display* badge should use measured occurrences; `n` here is the cost-math
 * ratio and may be fractional for conditional scopes.)
 *
 * Ids are STRUCTURAL (`head@line:col`) so the layout is stable across runs
 * (for stability) — not derived from iteration order.
 */
import {
  chain,
  clauseElements,
  headOf,
  isPair,
  isSymbol,
  scopeId,
  snapshotTrace,
  symSourceName,
  type EvalTrace,
  type PlainInv,
} from "@here.build/arrival/provenance";

import { BRANCH_FORMS, CONTROL_TYPE, STRUCTURAL_FORMS, effectivePointSite, loweredOf } from "./forms.js";

export { STRUCTURAL_FORMS } from "./forms.js";

export type BoxType = "unfold" | "loop" | "dnf" | "fold" | "leaf";

/** A collapse/expand verdict for a candidate box — the shape `CandidateBox.force`
 *  references and the MDL optimizer (`mdl-collapse.ts`) emits. Lives here (the
 *  structural/primitive layer) so the forest types own it without importing the
 *  analysis layer. */
export type Decision = "collapsed" | "expanded";

export interface CandidateBox {
  id: string;
  type: BoxType;
  /** Trace multiplicity: iterations (loop), fan-out width (unfold), arms (dnf). */
  n: number;
  /** Description bits of this scope's OWN body structure, excluding children. */
  localBits: number;
  /** External bindings the box connects to — encoded once in the definition AND
   *  per reference (the residual identification cost AST-licensing does NOT make
   *  free). Default 0. */
  boundaryPorts?: number;
  /** Number of DISTINCT structural sub-DAG shapes across the n instances. 1 ⇒
   *  uniform (collapse is residual-free). k>1 ⇒ a collapsed box must encode a
   *  per-instance shape selector (log2 k bits each) — the grammar-derivation
   *  residual, kept STRUCTURAL (topology) so the layout stays value-stable.
   *  Default 1. */
  distinctShapes?: number;
  /** Override the MDL decision (marks-as-override). Unset ⇒
   *  the optimizer decides ("suggested"). `"collapsed"` ⇒ always a box
   *  ("forced", e.g. a promoted user-define). `"expanded"` ⇒ always flattened
   *  (force-suppress a box the MDL wanted). The human's deliberate disagreement
   *  with the optimizer, honored. */
  force?: Decision;
  children: CandidateBox[];
}

/** Does `form`, evaluated in tail position, tail-call `fname`? Walks only the tail
 *  arms of the structural forms (R7RS §3.5): the chosen-arm of `if`/`cond`, the
 *  last form of `begin`/`let*`/`when`/`and`/…; a bare application in tail position
 *  is a self-call iff its head is `fname`. Non-tail sub-positions are irrelevant —
 *  a self-call there grows the stack but is still detected dynamically. */
function tailCallsSelf(form: unknown, fname: string): boolean {
  if (!isPair(form)) return false;
  const items = chain(form);
  const head = isSymbol(form.car) ? symSourceName(form.car) : null;
  const last = (xs: readonly unknown[]): boolean => xs.length > 0 && tailCallsSelf(xs.at(-1), fname);
  switch (head) {
    case "if": // (if c then else) — both arms are tail
      return tailCallsSelf(items[2], fname) || tailCallsSelf(items[3], fname);
    case "cond": // each clause's last expr (or `=> proc`) is tail, bracket clauses included
      return items.slice(1).some((cl) => {
        const els = clauseElements(cl);
        if (!els || els.length === 0) return false;
        if (els.length === 3 && isSymbol(els[1]) && symSourceName(els[1]) === "=>") {
          return isSymbol(els[2]) && symSourceName(els[2]) === fname;
        }
        return last(els);
      });
    case "case": // (case key (datums expr…)…) — each clause body's last (or `=> proc`) is tail
      return items.slice(2).some((cl) => {
        const els = clauseElements(cl);
        if (!els || els.length <= 1) return false;
        const body = els.slice(1);
        if (body.length === 2 && isSymbol(body[0]) && symSourceName(body[0]) === "=>") {
          return isSymbol(body[1]) && symSourceName(body[1]) === fname;
        }
        return last(body);
      });
    case "begin":
    case "when":
    case "unless":
    case "and":
    case "or":
      return last(items.slice(1));
    case "let":
    case "let*":
    case "letrec":
    case "letrec*": // (let [name] bindings body…) — the LAST body form is tail
      return last(items);
    default:
      return head === fname; // a tail-position application of the function itself
  }
}

/** Reads a `(define …)` invocation into `{ fname, body }` for both shapes:
 *  `(define (f …) body…)` → the signature's head + the rest as body forms;
 *  `(define f (lambda (…) body…))` → the target + the lambda's body forms.
 *  Returns null for anything that isn't a function define. */
function defineShape(node: unknown): { fname: string; body: unknown[] } | null {
  if (headOf(node) !== "define") return null;
  const [, target, ...rest] = chain(node);
  if (isPair(target)) {
    const fname = isSymbol(target.car) ? symSourceName(target.car) : null;
    return fname ? { fname, body: rest } : null;
  }
  const fname = isSymbol(target) ? symSourceName(target) : null;
  if (fname && isPair(rest[0]) && isSymbol(rest[0].car) && symSourceName(rest[0].car) === "lambda") {
    return { fname, body: chain(rest[0]).slice(2) };
  }
  return null;
}

/** The function names whose `(define …)` body statically tail-recurses — loops
 *  recognizable before they've run a single iteration. */
export function staticRecursiveHeads(invs: PlainInv[]): Set<string> {
  const heads = new Set<string>();
  for (const inv of invs) {
    const d = defineShape(inv.node);
    if (d && d.body.length > 0 && tailCallsSelf(d.body.at(-1), d.fname)) heads.add(d.fname);
  }
  return heads;
}

/** The exact body-form Pairs of statically-recursive functions — the scopes a loop
 *  re-enters each iteration. */
export function staticLoopBodyScopes(invs: PlainInv[]): Set<object> {
  const scopes = new Set<object>();
  for (const inv of invs) {
    const d = defineShape(inv.node);
    if (!d || d.body.length === 0 || !tailCallsSelf(d.body.at(-1), d.fname)) continue;
    for (const form of d.body) if (form !== null && typeof form === "object") scopes.add(form as object);
  }
  return scopes;
}

export interface ForestOptions {
  /** User-define scopes promoted to boxes: head name → mode. "suggested" enters
   *  as a normal MDL candidate; "forced" pins it collapsed (force-override). */
  promoted?: Map<string, "suggested" | "forced">;
}

function lcaPrefix(chains: readonly (readonly object[])[]): object | null {
  if (chains.length === 0) return null;
  let minLen = chains[0]!.length;
  for (let i = 1; i < chains.length; i++) {
    if (chains[i]!.length < minLen) minLen = chains[i]!.length;
  }
  let shared = 0;
  while (shared < minLen) {
    const cand = chains[0]![shared]!;
    if (chains.every((c) => c[shared] === cand)) shared++;
    else break;
  }
  return shared > 0 ? chains[0]![shared - 1]! : null;
}

function argAstNodes(node: unknown): Set<unknown> {
  const set = new Set<unknown>();
  if (!isPair(node)) return set;
  for (const arg of chain(node.cdr)) {
    set.add(arg);
    set.add(loweredOf(arg));
  }
  return set;
}

export function traceToForest(trace: EvalTrace, opts: ForestOptions = {}): CandidateBox[] {
  const promoted = opts.promoted ?? new Map<string, "suggested" | "forced">();
  const all: PlainInv[] = snapshotTrace(trace).invocations;

  const hasSelfAncestor = (inv: PlainInv): boolean => {
    for (let p = inv.parent; p; p = p.parent) if (p.node === inv.node) return true;
    return false;
  };
  const recursiveFnHeads = staticRecursiveHeads(all);
  for (const inv of all) {
    if (STRUCTURAL_FORMS.has(headOf(inv.node))) continue;
    if (hasSelfAncestor(inv)) recursiveFnHeads.add(headOf(inv.node));
  }
  const loopScopes = staticLoopBodyScopes(all);
  for (const inv of all) {
    if (inv.parent && hasSelfAncestor(inv) && recursiveFnHeads.has(headOf(inv.parent.node))) {
      loopScopes.add(inv.node as object);
    }
  }

  const isContainer = (inv: PlainInv): boolean =>
    headOf(inv.node) in CONTROL_TYPE || promoted.has(headOf(inv.node)) || loopScopes.has(inv.node as object);

  const meaningful = (inv: PlainInv): boolean => inv.isProvenancePoint || isContainer(inv);

  // Container ancestor chain for one invocation (outermost-first, skipping non-container
  // provenance points and `keyNode` itself).
  const containerChain = (inv: PlainInv, keyNode: object): object[] => {
    const start = effectivePointSite(inv).parent;
    const raw: object[] = [];
    for (let p = start; p; p = p.parent) {
      if (p.node !== keyNode && isContainer(p)) raw.push(p.node as object);
    }
    raw.reverse();
    const out: object[] = [];
    const seen = new Set<object>();
    for (const node of raw) {
      if (!seen.has(node)) {
        seen.add(node);
        out.push(node);
      }
    }
    return out;
  };

  interface Group {
    invs: PlainInv[];
    scope: string;
    container: boolean;
  }
  const groups = new Map<object, Group>();
  for (const inv of all) {
    if (!meaningful(inv)) continue;
    const site = effectivePointSite(inv);
    const keyNode = site.node as object;
    const g = groups.get(keyNode);
    if (g) {
      g.invs.push(inv);
      if (isContainer(inv)) g.container = true;
    } else {
      groups.set(keyNode, { invs: [inv], scope: site.scope, container: isContainer(inv) });
    }
  }

  const occ = (scope: object): number => groups.get(scope)?.invs.length ?? 0;
  const parentOf = new Map<object, object | null>();
  for (const [scope, g] of groups) {
    parentOf.set(scope, lcaPrefix(g.invs.map((inv) => containerChain(inv, scope))));
  }
  // Break any mutual-recursion cycle in parentOf by lifting the back-link to root.
  for (const [scope] of groups) {
    const visited = new Set<object>([scope]);
    let cur = parentOf.get(scope) ?? null;
    while (cur !== null) {
      if (visited.has(cur)) {
        parentOf.set(scope, null);
        break;
      }
      visited.add(cur);
      cur = parentOf.get(cur) ?? null;
    }
  }

  // Structural topology signature for one instance (pure AST/scope shape, zero values).
  const shapeSig = (inst: PlainInv, rootScope: object): string => {
    const tokens: string[] = [];
    const walk = (n: PlainInv): void => {
      for (const c of n.children) {
        if (c.node === rootScope) continue;
        if (meaningful(c)) {
          tokens.push(effectivePointSite(c).scope);
          continue;
        }
        if (BRANCH_FORMS.has(headOf(c.node))) {
          tokens.push(`{${scopeId(c.node)}`);
          walk(c);
          tokens.push("}");
          continue;
        }
        walk(c);
      }
    };
    walk(inst);
    return tokens.join(",");
  };

  const boxes = new Map<object, CandidateBox>();
  for (const [scope, g] of groups) {
    const rep = g.invs[0]!;
    const head = headOf(scope);
    const type: BoxType = loopScopes.has(scope) ? "loop" : (CONTROL_TYPE[head] ?? "leaf");
    const mode = promoted.get(head);

    let distinctShapes = 1;
    if (g.container) {
      const ctrl = CONTROL_TYPE[head];
      const instances =
        ctrl === "unfold" || ctrl === "fold"
          ? g.invs.flatMap((inv) => {
              const args = argAstNodes(inv.node);
              return inv.children.filter((c) => !args.has(c.node));
            })
          : g.invs;
      if (instances.length > 1) {
        distinctShapes = Math.max(1, new Set(instances.map((inst) => shapeSig(inst, scope))).size);
      }
    }

    boxes.set(scope, {
      id: g.scope,
      type,
      n: 1, // filled below once parent occurrences are known
      localBits: 1 + rep.children.filter((c) => !meaningful(c)).length,
      distinctShapes,
      ...(mode === "forced" ? { force: "collapsed" as const } : {}),
      children: [],
    });
  }

  // Wire nesting and multiplicity (n = occurrences / parent-occurrences).
  const roots: CandidateBox[] = [];
  for (const [scope, box] of boxes) {
    const ps = parentOf.get(scope) ?? null;
    const parentOcc = ps ? occ(ps) : 1;
    box.n = occ(scope) / (parentOcc || 1);
    const parentBox = ps ? boxes.get(ps) : undefined;
    if (parentBox) parentBox.children.push(box);
    else roots.push(box);
  }

  // Derive boundaryPorts per region box from point-to-point causal crossings.
  const ancestorsOf = new Map<string, string[]>();
  const regions = new Set<CandidateBox>();
  const walkAnc = (box: CandidateBox, ancestors: string[]): void => {
    ancestorsOf.set(box.id, ancestors);
    const isReg = box.type !== "leaf" && box.children.length > 0;
    if (isReg) regions.add(box);
    const nextAnc = isReg ? [...ancestors, box.id] : ancestors;
    for (const child of box.children) walkAnc(child, nextAnc);
  };
  for (const r of roots) walkAnc(r, []);

  if (regions.size > 0) {
    const pointScopeById = new Map<number, string>();
    const points: PlainInv[] = [];
    for (const inv of all) {
      if (inv.isProvenancePoint) {
        points.push(inv);
        pointScopeById.set(inv.id, effectivePointSite(inv).scope);
      }
    }
    const symbolsOf = new Map<number, Iterable<ReadonlySet<number>>>();
    for (const rec of trace.records.values()) {
      for (const inv of rec.bindings) {
        if (inv.isProvenancePoint && inv.symbolContributions) symbolsOf.set(inv.id, inv.symbolContributions);
      }
    }
    const entrance = new Map<string, Set<string>>();
    const exit = new Map<string, Set<string>>();
    const addPort = (map: Map<string, Set<string>>, reg: string, producer: string): void => {
      (map.get(reg) ?? map.set(reg, new Set<string>()).get(reg)!).add(producer);
    };
    for (const inv of points) {
      const toScope = pointScopeById.get(inv.id);
      if (toScope === undefined) continue;
      const toAnc = ancestorsOf.get(toScope) ?? [];
      const toSet = new Set(toAnc);
      const take = (u: number): void => {
        if (u === inv.id) return;
        const fromScope = pointScopeById.get(u);
        if (fromScope === undefined) return;
        const fromAnc = ancestorsOf.get(fromScope) ?? [];
        const fromSet = new Set(fromAnc);
        for (const r of toAnc) if (!fromSet.has(r)) addPort(entrance, r, fromScope);
        for (const r of fromAnc) if (!toSet.has(r)) addPort(exit, r, fromScope);
      };
      for (const ch of inv.children) for (const u of ch.provenance) take(u);
      for (const s of symbolsOf.get(inv.id) ?? []) for (const u of s) take(u);
    }
    for (const reg of regions) {
      const count = (entrance.get(reg.id)?.size ?? 0) + (exit.get(reg.id)?.size ?? 0);
      if (count > 0) reg.boundaryPorts = count;
    }
  }

  return roots;
}
