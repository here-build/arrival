import type { ListNode, Node } from "./parse-syntax.js";

export interface NormalizePolyglotOptions {
  /** Allow `{a + b}` curly-infix lowering for odd brace forms (used by Sugarcoat). Default: `false`. */
  readonly allowCurlyInfix?: boolean;
  /** Also rewrite `[...]` / `{...}` inside `quote` / `quasiquote` (used by Sugarcoat). Default: `false`. */
  readonly lowerContainersInQuote?: boolean;
}

const POLY_LET_FAMILY = new Set(["let", "let*", "letrec", "letrec*"]);
const POLY_CLAUSE_HEADS = new Set(["cond", "case"]);
const POLY_QUOTE_HEADS = new Set(["quote", "quasiquote"]);
const POLY_SYNTAX_OPAQUE = new Set(["define-syntax", "define-syntax-rule", "syntax-rules"]);
const POLY_LET_SYNTAX = new Set(["let-syntax", "letrec-syntax"]);

const isAtom = (nd: Node | undefined): nd is { atom: string; str?: boolean } => nd != null && "atom" in nd;
const isList = (nd: Node | undefined): nd is ListNode => nd != null && "list" in nd;

/** Preserve `lead`, `trail`, `span` on a rewritten list while stripping container `open`. */
function withParenList(nd: ListNode, list: Node[]): ListNode {
  const out: ListNode = { list };
  if (nd.lead !== undefined) out.lead = nd.lead;
  if (nd.trail !== undefined) out.trail = nd.trail;
  if (nd.span !== undefined) out.span = nd.span;
  return out;
}

/** Binding pair shape `(name value)` — single atom name + one value expression. */
const isPairBinding = (nd: Node): boolean => isList(nd) && nd.list.length === 2 && isAtom(nd.list[0]);

/** Suffix keyword flip for dict keys: `name:` -> `:name`, rejecting `::` (`name::` stays unflipped). */
export const flipSuffixKey = (nd: Node): Node => {
  if (!isAtom(nd) || nd.str) return nd;
  const a = nd.atom;
  if (a.length > 1 && a.endsWith(":") && !a.endsWith("::") && !a.startsWith(":")) {
    return { ...nd, atom: `:${a.slice(0, -1)}` };
  }
  return nd;
};

function stripJsonColons(items: Node[]): Node[] {
  const out: Node[] = [];
  for (let i = 0; i < items.length; i++) {
    const cur = items[i]!;
    if (out.length % 2 === 1 && isAtom(cur) && !cur.str && cur.atom === ":" && i + 1 < items.length) {
      continue;
    }
    out.push(cur);
  }
  return out;
}

function lowerBrace(nd: ListNode, mapChild: (n: Node) => Node, allowCurlyInfix: boolean): ListNode {
  const rawKids = nd.list.map(mapChild);
  const kids = stripJsonColons(rawKids);

  if (allowCurlyInfix && kids.length >= 3 && kids.length % 2 === 1) {
    const op0 = kids[1];
    if (isAtom(op0) && !op0.str) {
      const op = op0.atom;
      let ok = true;
      for (let i = 1; i < kids.length; i += 2) {
        const o = kids[i];
        if (!isAtom(o) || o.str || o.atom !== op) {
          ok = false;
          break;
        }
      }
      if (ok) {
        const operands: Node[] = [];
        for (let i = 0; i < kids.length; i += 2) operands.push(kids[i]!);
        return withParenList(nd, [{ atom: op }, ...operands]);
      }
    }
  }

  if (!allowCurlyInfix || kids.length % 2 === 0) {
    const out: Node[] = [{ atom: "dict" }];
    for (const [i, kid] of kids.entries()) {
      out.push(i % 2 === 0 ? flipSuffixKey(kid) : kid);
    }
    return withParenList(nd, out);
  }

  // Fallback for malformed odd non-infix brace expression under Sugarcoat.
  return withParenList(nd, kids);
}

function lowerBindings(binds: Node, form: string, mapChild: (n: Node) => Node): Node {
  if (!isList(binds)) return binds;
  const open = binds.open ?? "(";
  const els = binds.list;

  // BG2a whole-list: `[a 1 b 2]` -> `((a 1) (b 2))`.
  if (open === "[" && (els.length === 0 || !els.every(isPairBinding))) {
    if (form === "do" || els.length % 2 !== 0) {
      return withParenList(binds, [{ atom: "vector" }, ...els.map(mapChild)]);
    }
    const pairs: Node[] = [];
    for (let i = 0; i < els.length; i += 2) {
      pairs.push({ list: [mapChild(els[i]!), mapChild(els[i + 1]!)] });
    }
    return withParenList(binds, pairs);
  }

  // BG2b per-element: `([a 1] [b 2])` or `(do ([i 0 (+ i 1)]) ...)`.
  return withParenList(
    binds,
    els.map((el) => {
      if (!isList(el)) return el;
      if (el.list.length === 2 || (form === "do" && el.list.length === 3)) {
        return withParenList(el, el.list.map(mapChild));
      }
      return mapChild(el);
    }),
  );
}

function lowerClause(cl: Node, isCase: boolean, mapExpr: (n: Node) => Node): Node {
  if (!isList(cl)) return mapExpr(cl);
  if (cl.open !== "[" && cl.open !== undefined) return mapExpr(cl);
  if (isCase && cl.list.length > 0) {
    // `(case key ((datum1 datum2) body...))`: never rewrite the datum list `cl.list[0]` as an expr!
    return withParenList(cl, [cl.list[0]!, ...cl.list.slice(1).map(mapExpr)]);
  }
  return withParenList(cl, cl.list.map(mapExpr));
}

function isFlatSymbolVector(nd: Node | undefined): nd is ListNode {
  return isList(nd) && nd.open === "[" && nd.list.every((el) => isAtom(el) && !el.str && el.atom !== ".");
}

/**
 * Lower Arrival polyglot supersets (`[...]` vectors, `{...}` dicts/infix, BG2a/b `let`,
 * Decision 1 flat `(lambda [x y] ...)`, BG9 `cond`/`case`/`do` clauses) into canonical paren forms
 * while preserving R7RS `#(...)` and `#u8(...)` containers and node spans/comments.
 */
export function normalizePolyglotScheme(forms: readonly Node[], opts: NormalizePolyglotOptions = {}): Node[] {
  const allowCurlyInfix = Boolean(opts.allowCurlyInfix);
  const lowerContainersInQuote = Boolean(opts.lowerContainersInQuote);

  const mapExpr = (nd: Node): Node => mapNode(nd, "expr");

  function mapQuoteNode(nd: Node): Node {
    if (!isList(nd)) return nd;
    const open = nd.open ?? "(";
    if (lowerContainersInQuote) {
      if (open === "[") return withParenList(nd, [{ atom: "vector" }, ...nd.list.map(mapQuoteNode)]);
      if (open === "{") return lowerBrace(nd, mapQuoteNode, allowCurlyInfix);
    }
    if (nd.open === "#(" || nd.open === "#u8(" || nd.open === "[" || nd.open === "{") {
      return { ...nd, list: nd.list.map(mapQuoteNode) };
    }
    if (nd.list.length > 0 && isAtom(nd.list[0]) && !nd.list[0].str && POLY_QUOTE_HEADS.has(nd.list[0].atom)) {
      return withParenList(nd, [nd.list[0], ...nd.list.slice(1).map(mapQuoteNode)]);
    }
    return withParenList(nd, nd.list.map(mapQuoteNode));
  }

  function mapNode(nd: Node, ctx: "expr" | "quote"): Node {
    if (!isList(nd)) return nd;
    if (ctx === "quote") return mapQuoteNode(nd);

    const open = nd.open ?? "(";
    const items = nd.list;

    // R7RS constant vectors and bytevectors stay untouched structurally (handled via `open`).
    if (open === "#(" || open === "#u8(") {
      return { ...nd, list: items.map(mapExpr) };
    }

    if (items.length > 0 && isAtom(items[0]) && !items[0].str) {
      const h = items[0].atom;

      if (POLY_SYNTAX_OPAQUE.has(h)) {
        return nd;
      }

      if (POLY_LET_SYNTAX.has(h)) {
        return withParenList(nd, [items[0]!, ...(items.length > 1 ? [items[1]!] : []), ...items.slice(2).map(mapExpr)]);
      }

      if (POLY_QUOTE_HEADS.has(h) && items.length >= 2) {
        return withParenList(nd, [items[0], mapQuoteNode(items[1]!), ...items.slice(2).map(mapExpr)]);
      }

      if (h === "lambda" && items.length >= 2 && isFlatSymbolVector(items[1])) {
        return withParenList(nd, [items[0], withParenList(items[1], items[1].list), ...items.slice(2).map(mapExpr)]);
      }

      if (POLY_LET_FAMILY.has(h) || h === "do") {
        const named = h !== "do" && items.length > 2 && isAtom(items[1]) && !items[1].str;
        const bindIdx = named ? 2 : 1;
        if (items.length > bindIdx && items[bindIdx] !== undefined) {
          const out: Node[] = [items[0]!];
          if (named) out.push(items[1]!);
          out.push(lowerBindings(items[bindIdx]!, h, mapExpr));
          for (const rest of items.slice(bindIdx + 1)) {
            if (h === "do" && rest === items[bindIdx + 1] && isList(rest) && rest.open === "[") {
              out.push(withParenList(rest, rest.list.map(mapExpr)));
            } else {
              out.push(mapExpr(rest));
            }
          }
          return withParenList(nd, out);
        }
      }

      if (POLY_CLAUSE_HEADS.has(h)) {
        const clauseStart = h === "case" ? 2 : 1;
        const out: Node[] = items.slice(0, clauseStart).map((c, i) => (i === 0 ? c : mapExpr(c)));
        for (const cl of items.slice(clauseStart)) {
          out.push(lowerClause(cl, h === "case", mapExpr));
        }
        return withParenList(nd, out);
      }
    }

    if (open === "[") {
      return withParenList(nd, [{ atom: "vector" }, ...items.map(mapExpr)]);
    }
    if (open === "{") {
      return lowerBrace(nd, mapExpr, allowCurlyInfix);
    }
    return withParenList(nd, items.map(mapExpr));
  }

  return forms.map((f) => mapNode(f, "expr"));
}
