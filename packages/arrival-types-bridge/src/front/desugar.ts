/**
 * Canonical front desugar for the arrival Mercury instance (organ boundary:
 * sugar → core forms before CoreForm classification). Total: never throws;
 * unexpandable `case` / `cond` clauses leave the form for classify() to door.
 *
 * Expands: SRFI-26 `cut`; `->`/`~>`/`->>`/`~>>`; `compose`/`comp`/`pipe`/`flow`;
 * `when`/`unless`/`cond` → `if`. `and`/`or` do NOT desugar (CoreForm nodes for Law T).
 * Semantics match arrival-scheme bootstrap macros.
 */
import { type Atom, isAtom, isList, type ListNode, type Node } from "./nodes.js";

/** Collect parameter symbol names from lambda formals (`(a b . rest)` or `[a b]`). */
function collectParamNames(formals: Node | undefined): string[] {
  if (!formals) return [];
  if (isAtom(formals) && !formals.str) return [formals.atom];
  if (!isList(formals)) return [];
  const out: string[] = [];
  for (const el of formals.list) {
    if (isAtom(el) && !el.str && el.atom !== ".") out.push(el.atom);
  }
  return out;
}

/** Collect top-level value/function `define` names (recursing into `begin`). */
function collectTopDefineNames(forest: readonly Node[]): Set<string> {
  const bound = new Set<string>();
  const visit = (n: Node): void => {
    if (!isList(n) || n.list.length === 0) return;
    const h = isAtom(n.list[0]) && !n.list[0].str ? n.list[0].atom : undefined;
    if (h === "begin") {
      for (const c of n.list.slice(1)) visit(c);
      return;
    }
    if (h === "define" || h === "define/overridable") {
      const sig = n.list[1];
      if (sig && isList(sig) && isAtom(sig.list[0]) && !sig.list[0].str) {
        bound.add(sig.list[0].atom);
      } else if (sig && isAtom(sig) && !sig.str) {
        bound.add(sig.atom);
      }
    }
  };
  for (const f of forest) visit(f);
  return bound;
}

/** Expand every sugar form in a parse forest. Pure: returns a new forest, leaves input alone. */
export function desugar(forest: Node[]): Node[] {
  const topBound = collectTopDefineNames(forest);
  return forest.map((n) => expand(n, topBound));
}

/**
 * Scope-aware bottom-up expansion: children inside a binder/sugar position expand with
 * their proper lexical `bound` set; forms whose head is shadowed in `bound` or sits in
 * `quote` / `quasiquote` / `define-syntax` / `syntax-rules` are preserved without
 * desugaring. `{ ...n, list }` preserves attached `span` metadata.
 */
function expand(n: Node, bound: ReadonlySet<string>): Node {
  if (!isList(n)) return n;
  const rawHead = isAtom(n.list[0]) && !n.list[0].str ? n.list[0].atom : undefined;
  const h = rawHead !== undefined && !bound.has(rawHead) ? rawHead : undefined;

  if (
    h === "quote" ||
    h === "quasiquote" ||
    h === "define-syntax" ||
    h === "define-syntax-rule" ||
    h === "syntax-rules"
  ) {
    return n;
  }

  if (h === "let-syntax" || h === "letrec-syntax") {
    const claws = n.list[1];
    const mNames: string[] = [];
    if (claws && isList(claws)) {
      for (const cl of claws.list) {
        if (isList(cl) && isAtom(cl.list[0]) && !cl.list[0].str) mNames.push(cl.list[0].atom);
      }
    }
    const innerBound = mNames.length === 0 ? bound : new Set([...bound, ...mNames]);
    return {
      ...n,
      list: [
        n.list[0]!,
        ...(n.list.length > 1 ? [n.list[1]!] : []),
        ...n.list.slice(2).map((c) => expand(c, innerBound)),
      ],
    };
  }

  if (h === "lambda") {
    const params = collectParamNames(n.list[1]);
    const inner = params.length === 0 ? bound : new Set([...bound, ...params]);
    return {
      ...n,
      list: [n.list[0]!, ...(n.list.length > 1 ? [n.list[1]!] : []), ...n.list.slice(2).map((c) => expand(c, inner))],
    };
  }

  if (h === "case-lambda") {
    return {
      ...n,
      list: [
        n.list[0]!,
        ...n.list.slice(1).map((clause) => {
          if (!isList(clause) || clause.list.length === 0) return expand(clause, bound);
          const params = collectParamNames(clause.list[0]);
          const inner = params.length === 0 ? bound : new Set([...bound, ...params]);
          return {
            ...clause,
            list: [clause.list[0]!, ...clause.list.slice(1).map((c) => expand(c, inner))],
          };
        }),
      ],
    };
  }

  if (h === "define" || h === "define/overridable") {
    const sig = n.list[1];
    if (sig && isList(sig)) {
      const fnName = isAtom(sig.list[0]) && !sig.list[0].str ? [sig.list[0].atom] : [];
      const params = collectParamNames({ list: sig.list.slice(1) });
      const inner = new Set([...bound, ...fnName, ...params]);
      return {
        ...n,
        list: [n.list[0]!, sig, ...n.list.slice(2).map((c) => expand(c, inner))],
      };
    }
    const vName = sig && isAtom(sig) && !sig.str ? [sig.atom] : [];
    const inner = vName.length === 0 ? bound : new Set([...bound, ...vName]);
    return {
      ...n,
      list: [n.list[0]!, ...(sig ? [sig] : []), ...n.list.slice(2).map((c) => expand(c, inner))],
    };
  }

  if (h === "let" || h === "let*" || h === "letrec" || h === "letrec*") {
    const named = isAtom(n.list[1]) && !n.list[1].str;
    const loopName = named ? [(n.list[1] as Atom).atom] : [];
    const bindingsNode = named ? n.list[2] : n.list[1];
    const bodyStart = named ? 3 : 2;
    const isStar = h === "let*";
    const isRec = h === "letrec" || h === "letrec*";
    const boundNames: string[] = [...loopName];
    if (bindingsNode && isList(bindingsNode)) {
      for (const b of bindingsNode.list) {
        if (isList(b) && isAtom(b.list[0]) && !b.list[0].str) boundNames.push(b.list[0].atom);
      }
    }
    const bodyBound = boundNames.length === 0 ? bound : new Set([...bound, ...boundNames]);
    let expandedBindings = bindingsNode;
    if (bindingsNode && isList(bindingsNode)) {
      let curBound: ReadonlySet<string> = isRec ? bodyBound : bound;
      const newPairs: Node[] = [];
      for (const b of bindingsNode.list) {
        if (isList(b) && b.list.length >= 2) {
          newPairs.push({ ...b, list: [b.list[0]!, ...b.list.slice(1).map((v) => expand(v, curBound))] });
          if (isStar && isAtom(b.list[0]) && !b.list[0].str) curBound = new Set([...curBound, b.list[0].atom]);
        } else {
          newPairs.push(b);
        }
      }
      expandedBindings = { ...bindingsNode, list: newPairs };
    }
    return {
      ...n,
      list: [
        n.list[0]!,
        ...(named ? [n.list[1]!] : []),
        ...(expandedBindings ? [expandedBindings] : []),
        ...n.list.slice(bodyStart).map((c) => expand(c, bodyBound)),
      ],
    };
  }

  const list = n.list.map((c) => expand(c, bound));
  if (h === undefined) return { ...n, list };

  switch (h) {
    case "cut":
      return { ...n, list: cutLambda(list) }; // keep the form's span on the synthetic node
    case "->":
    case "~>":
    case "some->":
      return withSpan(n, thread(list[1], list.slice(2), "first"));
    case "->>":
    case "~>>":
    case "some->>":
      return withSpan(n, thread(list[1], list.slice(2), "last"));
    case "compose":
    case "comp":
      return { ...n, list: composeLambda(list.slice(1), "right-to-left") };
    case "pipe":
    case "flow":
      return { ...n, list: composeLambda(list.slice(1), "left-to-right") };
    case "when":
      return withSpan(n, { list: [SYM.if, list[1]!, body(list.slice(2))] });
    case "unless":
      return withSpan(n, { list: [SYM.if, { list: [SYM.not, list[1]!] }, body(list.slice(2))] });
    case "cond": {
      // Unexpandable clause shapes (`=>` receivers, bare `(test)`) leave the whole form
      // for classify() to door — a loud door beats a possibly-divergent expansion.
      const expanded = expandCond(list.slice(1), bound);
      return expanded === undefined ? { ...n, list } : withSpan(n, expanded);
    }
    case "case":
      // Unused by any example; its datum eqv/quoting semantics are subtle enough that a
      // clean door beats a possibly-divergent expansion. Left unexpanded for classify()
      // to door (`unsupported-form/case`). Desugar to `cond` (or-of-`equal?`) if needed.
      return { ...n, list };
    default:
      return { ...n, list };
  }
}

/** Reused atom heads for synthesized forms. */
const SYM = { if: { atom: "if" } as Atom, not: { atom: "not" } as Atom, begin: { atom: "begin" } as Atom };

/** A clause/`when` body: one expr stays bare; many wrap in `begin` (an IIFE/block downstream). */
function body(forms: Node[]): Node {
  return forms.length === 1 ? forms[0]! : { list: [SYM.begin, ...forms] };
}

const isElse = (n: Node, bound: ReadonlySet<string>): boolean =>
  isAtom(n) && !n.str && (n.atom === ":else" || (n.atom === "else" && !bound.has("else")));

/**
 * `(cond (t1 e1…) (t2 e2…) (else e…))` → nested `(if t1 e1 (if t2 e2 e))`, built right-to-left.
 * Nested `if` lowers to a chained ternary downstream, so a `cond` is an expression — no
 * statement-position needed. Matches the bootstrap `cond` macro for the `(test body…)` +
 * `else` clause forms; the rarer `=>` / bare-`(test)` clauses return `undefined` so
 * Mercury's classify() sees the unexpanded form while Arrival's `emit.ts` handles them directly.
 */
function expandCond(clauses: Node[], bound: ReadonlySet<string>): Node | undefined {
  let acc: Node | undefined;
  for (let i = clauses.length - 1; i >= 0; i--) {
    const c = clauses[i];
    if (!isList(c) || c.list.length === 0) continue;
    const test = c.list[0]!;
    if (isElse(test, bound)) {
      acc = body(c.list.slice(1));
      continue;
    }
    const isArrow =
      !bound.has("=>") && isAtom(c.list[1]) && !(c.list[1] as Atom).str && (c.list[1] as Atom).atom === "=>";
    if (c.list.length === 1 || isArrow) {
      return undefined; // `=>` / bare-test clause — unexpandable, classify() doors the form
    }
    const e = body(c.list.slice(1));
    acc = acc === undefined ? { list: [SYM.if, test, e] } : { list: [SYM.if, test, e, acc] };
  }
  return acc ?? { atom: "undefined" };
}

/** Keep `n`'s span on a replacement node when the replacement is a list; pass atoms through. */
function withSpan(n: ListNode, replacement: Node): Node {
  return isList(replacement) ? { ...n, list: replacement.list } : replacement;
}

/**
 * Threading macros (Clojure/Racket positional — NOT a `_` placeholder). Thread `x` through
 * each step, inserting it as the FIRST arg (`->`/`~>`) or LAST arg (`->>`/`~>>`). A bare
 * symbol step `f` becomes `(f x)`; a call step `(f a b)` becomes `(f x a b)` / `(f a b x)`.
 * The result is an inline nested call — exactly what the bootstrap macro produces, so the
 * view matches execution.
 */
function thread(x: Node | undefined, forms: Node[], where: "first" | "last"): Node {
  if (x === undefined) return { list: [] };
  return forms.reduce<Node>((acc, form) => {
    if (!isList(form)) return { list: [form, acc] }; // bare `f` / `:kw` → (f acc)
    return where === "first"
      ? { list: [form.list[0]!, acc, ...form.list.slice(1)] } // (f a b) → (f acc a b)
      : { list: [...form.list, acc] }; // (f a b) → (f a b acc)
  }, x);
}

/**
 * `(compose f g h)` / `(pipe f g h)` → `(lambda (it) (f (g (h it))))` (compose, right-to-left)
 * or `(lambda (it) (h (g (f it))))` (pipe, left-to-right). Returns the lambda node's `.list`.
 * NESTING (rather than calling a runtime `compose`) keeps every function — including keyword
 * accessors — in head position, so `(compose :state last :versions)` lowers cleanly to
 * `(it) => last(it.versions).state` instead of erroring on a bare `:versions`. Faithful for
 * the unary pipelines `compose` is always used for here.
 */
function composeLambda(fns: Node[], dir: "right-to-left" | "left-to-right"): Node[] {
  const param: Atom = { atom: "it" };
  const ref: Atom = { atom: "it" };
  const wrap = (acc: Node, fn: Node): Node => ({ list: [fn, acc] });
  const body = dir === "left-to-right" ? fns.reduce(wrap, ref as Node) : fns.reduceRight(wrap, ref as Node);
  return [{ atom: "lambda" }, { list: [param] }, body];
}

/**
 * `(cut proc a <> b <>)` → `(lambda (a-slot b-slot) (proc a a-slot b b-slot))` — the `.list`
 * of a lambda node. One param per `<>` hole, filled left-to-right; non-slot items (already
 * expanded) pass through untouched. Slot naming matches the former emit-time lowerers exactly
 * (`it` for a single hole, then `a b c d e f`), so the projected output is byte-identical —
 * `cut` is just visible to the earlier passes now.
 */
function cutLambda(expandedCutList: Node[]): Node[] {
  const items = expandedCutList.slice(1);
  const isSlot = (x: Node): boolean => isAtom(x) && !x.str && x.atom === "<>";
  const names = items.filter(isSlot).length === 1 ? ["it"] : ["a", "b", "c", "d", "e", "f"];
  const slots: Atom[] = [];
  const fill = (x: Node): Node => {
    if (!isSlot(x)) return x;
    const g: Atom = { atom: names[slots.length] ?? `arg${slots.length + 1}` };
    slots.push(g);
    return g;
  };
  const call: ListNode = { list: items.map(fill) };
  return [{ atom: "lambda" }, { list: slots }, call];
}
