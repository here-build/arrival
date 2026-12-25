import { access, readFile } from "node:fs/promises";
import path from "node:path";

import type { SchemeValue } from "@here.build/arrival";
import { parseProgram, type ParsedProgram } from "@here.build/arrival/lsp-internals";
import { ADict, ANil, APair, AString, ASymbol, AVector } from "@here.build/arrival/reflect-internals";
import { makeFsLoader, RequirePathError } from "@here.build/arrival-modules";

export type StaticRequireExpansion =
  | {
      readonly kind: "expanded";
      readonly program: ParsedProgram;
      readonly hasRequire: boolean;
    }
  | {
      readonly kind: "dynamic";
      readonly reason: string;
    }
  | {
      readonly kind: "error";
      readonly message: string;
    };

interface SourceLocLike {
  readonly line: number;
  readonly col: number;
  readonly source?: string;
}

interface StaticRequireRef {
  readonly specifier: string;
  readonly loc?: SourceLocLike;
}

type FormScanResult =
  | { readonly kind: "ok"; readonly refs: readonly StaticRequireRef[] }
  | { readonly kind: "dynamic"; readonly reason: string };

function dirOf(p: string): string {
  const i = p.lastIndexOf("/");
  return i === -1 ? "" : p.slice(0, i);
}

function formatLoc(loc?: SourceLocLike): string {
  if (loc === undefined) return "";
  return loc.source ? `${loc.source}:${loc.line}:${loc.col}` : `${loc.line}:${loc.col}`;
}

function symbolName(s: ASymbol): string | null {
  return typeof s.__name__ === "string" ? s.__name__ : null;
}

function chainOf(n: unknown): unknown[] {
  const out: unknown[] = [];
  let cur: unknown = n;
  while (cur instanceof APair) {
    out.push(cur.car);
    cur = cur.cdr;
  }
  if (cur instanceof ASymbol) out.push(cur);
  return out;
}

function formalNames(formals: unknown): string[] {
  const out: string[] = [];
  if (formals instanceof ASymbol) {
    const n = symbolName(formals);
    if (n !== null) out.push(n);
    return out;
  }
  if (formals instanceof AVector && formals.evalElements) {
    for (const el of formals.__vector__) {
      if (el instanceof ASymbol) {
        const n = symbolName(el);
        if (n !== null) out.push(n);
      }
    }
    return out;
  }
  let cur: unknown = formals;
  while (cur instanceof APair) {
    if (cur.car instanceof ASymbol) {
      const n = symbolName(cur.car);
      if (n !== null) out.push(n);
    }
    cur = cur.cdr;
  }
  if (cur instanceof ASymbol) {
    const n = symbolName(cur);
    if (n !== null) out.push(n);
  }
  return out;
}

function readBindingNames(bindings: unknown, allowWholeList: boolean): { name: string | null; rest: unknown[] }[] {
  const out: { name: string | null; rest: unknown[] }[] = [];
  const push = (name: unknown, rest: unknown[]): void => {
    if (name instanceof ASymbol) out.push({ name: symbolName(name), rest });
  };
  if (bindings instanceof AVector) {
    if (!bindings.evalElements || !allowWholeList) return out;
    const els = bindings.__vector__;
    for (let i = 0; i + 1 < els.length; i += 2) push(els[i], [els[i + 1]]);
    return out;
  }
  for (const b of chainOf(bindings)) {
    if (b instanceof AVector && b.evalElements) push(b.__vector__[0], b.__vector__.slice(1));
    else if (b instanceof APair) push(b.car, chainOf(b.cdr));
  }
  return out;
}

/**
 * Scope- and quote-aware AST scan of a single form for `require` and `require/extension` calls.
 * Quoted data, `define-syntax*` interiors, and lexically shadowed `require` bindings are skipped.
 */
function scanFormRequires(root: SchemeValue): FormScanResult {
  const refs: StaticRequireRef[] = [];
  const seen = new Set<unknown>();
  let dynamicReason: string | undefined;

  const walkQuasi = (n: unknown, depth: number, bound: ReadonlySet<string>, loc?: SourceLocLike): void => {
    if (dynamicReason !== undefined) return;
    if (n instanceof AVector) {
      if (seen.has(n)) return;
      seen.add(n);
      const nextLoc = n.location ?? loc;
      for (const el of n.__vector__) walkQuasi(el, depth, bound, nextLoc);
      return;
    }
    if (ADict.isDictLiteral(n)) {
      if (seen.has(n)) return;
      seen.add(n);
      const nextLoc = n.location ?? loc;
      for (const el of n.literalForms) walkQuasi(el, depth, bound, nextLoc);
      return;
    }
    if (!(n instanceof APair)) return;
    if (seen.has(n)) return;
    seen.add(n);
    const nextLoc = n.location ?? loc;
    const head = n.car;
    if (head instanceof ASymbol) {
      const hn = symbolName(head);
      if (hn !== null && !bound.has(hn)) {
        if (hn === "unquote" || hn === "unquote-splicing") {
          const arg = n.cdr instanceof APair ? n.cdr.car : undefined;
          if (depth === 1) walk(arg, bound, nextLoc);
          else walkQuasi(arg, depth - 1, bound, nextLoc);
          return;
        }
        if (hn === "quasiquote") {
          const arg = n.cdr instanceof APair ? n.cdr.car : undefined;
          walkQuasi(arg, depth + 1, bound, nextLoc);
          return;
        }
      }
    }
    for (const el of chainOf(n)) walkQuasi(el, depth, bound, nextLoc);
  };

  const walkBody = (body: unknown, bound: ReadonlySet<string>, loc?: SourceLocLike): void => {
    for (const f of chainOf(body)) walk(f, bound, loc);
  };

  const walk = (n: unknown, bound: ReadonlySet<string>, loc?: SourceLocLike): void => {
    if (dynamicReason !== undefined) return;
    if (n instanceof AVector && n.evalElements) {
      if (seen.has(n)) return;
      seen.add(n);
      const nextLoc = n.location ?? loc;
      for (const el of n.__vector__) walk(el, bound, nextLoc);
      return;
    }
    if (ADict.isDictLiteral(n)) {
      if (seen.has(n)) return;
      seen.add(n);
      const nextLoc = n.location ?? loc;
      const forms = n.literalForms;
      for (let i = 0; i + 1 < forms.length; i += 2) {
        const k = forms[i];
        if (k instanceof APair && k.car instanceof ASymbol && symbolName(k.car) === "unquote") {
          walk(k.cdr instanceof APair ? k.cdr.car : k.cdr, bound, nextLoc);
        }
        walk(forms[i + 1], bound, nextLoc);
      }
      return;
    }
    if (!(n instanceof APair)) return;
    if (seen.has(n)) return;
    seen.add(n);
    const nextLoc = n.location ?? loc;
    const head = n.car;

    if (head instanceof ASymbol) {
      const hn = symbolName(head);
      if (hn !== null && !bound.has(hn)) {
        switch (hn) {
          case "quote":
          case "define-syntax":
          case "define-syntax-rule":
            return;
          case "quasiquote": {
            const arg = n.cdr instanceof APair ? n.cdr.car : undefined;
            walkQuasi(arg, 1, bound, nextLoc);
            return;
          }
          case "lambda": {
            if (!(n.cdr instanceof APair)) return;
            const params = formalNames(n.cdr.car);
            walkBody(n.cdr.cdr, new Set([...bound, ...params]), nextLoc);
            return;
          }
          case "let": {
            if (!(n.cdr instanceof APair)) return;
            if (n.cdr.car instanceof ASymbol) {
              const loopName = symbolName(n.cdr.car);
              const afterName = n.cdr.cdr;
              if (!(afterName instanceof APair)) return;
              const names: string[] = loopName === null ? [] : [loopName];
              for (const b of readBindingNames(afterName.car, true)) {
                if (b.name !== null) names.push(b.name);
                if (b.rest.length > 0) walk(b.rest[0], bound, nextLoc);
              }
              walkBody(afterName.cdr, new Set([...bound, ...names]), nextLoc);
              return;
            }
            const names: string[] = [];
            for (const b of readBindingNames(n.cdr.car, true)) {
              if (b.name !== null) names.push(b.name);
              if (b.rest.length > 0) walk(b.rest[0], bound, nextLoc);
            }
            walkBody(n.cdr.cdr, new Set([...bound, ...names]), nextLoc);
            return;
          }
          case "let*": {
            if (!(n.cdr instanceof APair)) return;
            let cur: ReadonlySet<string> = bound;
            for (const b of readBindingNames(n.cdr.car, true)) {
              if (b.rest.length > 0) walk(b.rest[0], cur, nextLoc);
              if (b.name !== null) cur = new Set([...cur, b.name]);
            }
            walkBody(n.cdr.cdr, cur, nextLoc);
            return;
          }
          case "letrec":
          case "letrec*": {
            if (!(n.cdr instanceof APair)) return;
            const names: string[] = [];
            const inits: unknown[] = [];
            for (const b of readBindingNames(n.cdr.car, true)) {
              if (b.name !== null) names.push(b.name);
              if (b.rest.length > 0) inits.push(b.rest[0]);
            }
            const all = new Set([...bound, ...names]);
            for (const init of inits) walk(init, all, nextLoc);
            walkBody(n.cdr.cdr, all, nextLoc);
            return;
          }
          case "do": {
            if (!(n.cdr instanceof APair)) return;
            const names: string[] = [];
            const laters: unknown[] = [];
            for (const b of readBindingNames(n.cdr.car, false)) {
              if (b.name !== null) names.push(b.name);
              if (b.rest.length > 0) walk(b.rest[0], bound, nextLoc);
              for (const step of b.rest.slice(1)) laters.push(step);
            }
            const inner = new Set([...bound, ...names]);
            for (const step of laters) walk(step, inner, nextLoc);
            walkBody(n.cdr.cdr, inner, nextLoc);
            return;
          }
          case "define":
          case "define/overridable": {
            if (!(n.cdr instanceof APair)) return;
            const target = n.cdr.car;
            if (target instanceof APair) {
              const fnName = target.car instanceof ASymbol ? symbolName(target.car) : null;
              const params = formalNames(target.cdr);
              const inner = new Set([...bound, ...(fnName === null ? [] : [fnName]), ...params]);
              walkBody(n.cdr.cdr, inner, nextLoc);
              return;
            }
            if (target instanceof ASymbol) {
              const dn = symbolName(target);
              const inner = dn === null ? bound : new Set([...bound, dn]);
              walkBody(n.cdr.cdr, inner, nextLoc);
              return;
            }
            break;
          }
          case "try": {
            if (!(n.cdr instanceof APair)) return;
            walk(n.cdr.car, bound, nextLoc);
            for (const clause of chainOf(n.cdr.cdr)) {
              if (!(clause instanceof APair) || !(clause.car instanceof ASymbol)) continue;
              const marker = symbolName(clause.car);
              if (marker === null || bound.has(marker)) continue;
              if (marker === "catch") {
                const rest = clause.cdr;
                if (!(rest instanceof APair)) continue;
                const varSpec = rest.car;
                const varName =
                  varSpec instanceof APair && varSpec.car instanceof ASymbol ? symbolName(varSpec.car) : null;
                const inner = varName === null ? bound : new Set([...bound, varName]);
                walkBody(rest.cdr, inner, nextLoc);
              } else if (marker === "finally") {
                walkBody(clause.cdr, bound, nextLoc);
              }
            }
            return;
          }
          case "require/extension": {
            const locStr = formatLoc(nextLoc);
            dynamicReason = `(require/extension …)${locStr ? ` at ${locStr}` : ""} binds capabilities dynamically at runtime`;
            return;
          }
          case "require": {
            if (n.cdr instanceof APair && n.cdr.cdr instanceof ANil && n.cdr.car instanceof AString) {
              refs.push({ specifier: n.cdr.car.valueOf(), loc: nextLoc });
            } else {
              const locStr = formatLoc(nextLoc);
              dynamicReason = `dynamic (require …)${locStr ? ` at ${locStr}` : ""}`;
            }
            return;
          }
        }
      }
    }

    for (const el of chainOf(n)) walk(el, bound, nextLoc);
  };

  walk(root, new Set<string>(), root instanceof APair ? root.location : undefined);
  return dynamicReason === undefined ? { kind: "ok", refs } : { kind: "dynamic", reason: dynamicReason };
}

function errorCodeOf(error: unknown): string | undefined {
  return error !== null && typeof error === "object" && "code" in error && typeof error.code === "string"
    ? error.code
    : undefined;
}

/**
 * Statically expand `.scm` `(require …)` chains relative to `entryFile` by splicing each
 * required `.scm` module's parsed top-level forms inline ahead of the requiring form.
 *
 * Uses `makeFsLoader` from `@here.build/arrival-modules` for identical POSIX normalization
 * and traversal-jail semantics, checks cycles and readability (both `.scm` and data files),
 * and evaluates zero Scheme code.
 */
export async function expandStaticRequires(source: string, entryFile: string): Promise<StaticRequireExpansion> {
  const absEntry = path.resolve(entryFile);
  const rootDir = path.dirname(absEntry);
  const entryRel = path.basename(absEntry);

  const entryProg = await parseProgram(source);
  const loader = makeFsLoader({
    readFile: (p: string) => readFile(path.resolve(rootDir, p), "utf8"),
  });

  const loaded = new Set<string>();
  const segments: { readonly source: string; readonly sourceName?: string }[] = [];
  let hasRequire = false;

  const expandForms = async (
    forms: readonly SchemeValue[],
    curDir: string,
    activeChain: readonly string[],
  ): Promise<
    | { readonly kind: "ok"; readonly forms: SchemeValue[] }
    | { readonly kind: "dynamic"; readonly reason: string }
    | { readonly kind: "error"; readonly message: string }
  > => {
    const outForms: SchemeValue[] = [];
    for (const form of forms) {
      const scan = scanFormRequires(form);
      if (scan.kind === "dynamic") return scan;
      if (scan.refs.length > 0) hasRequire = true;

      for (const ref of scan.refs) {
        let resolvedRel: string;
        try {
          resolvedRel = await loader.resolve(ref.specifier, curDir);
        } catch (error) {
          if (error instanceof RequirePathError) {
            const locStr = formatLoc(ref.loc);
            return {
              kind: "error",
              message: `${error.message}${locStr ? ` (referenced at ${locStr})` : ""}`,
            };
          }
          throw error;
        }

        if (resolvedRel.endsWith(".scm")) {
          if (activeChain.includes(resolvedRel)) {
            return {
              kind: "error",
              message: `require cycle: ${[...activeChain, resolvedRel].join(" → ")}`,
            };
          }
          if (loaded.has(resolvedRel)) continue;

          let depSource: string;
          try {
            depSource = await readFile(path.resolve(rootDir, resolvedRel), "utf8");
          } catch (error) {
            const code = errorCodeOf(error) ?? (error instanceof Error ? error.message : String(error));
            const locStr = formatLoc(ref.loc);
            return {
              kind: "error",
              message: `require: cannot read "${resolvedRel}" (${code})${locStr ? ` (referenced at ${locStr})` : ""}`,
            };
          }

          let depProg: ParsedProgram;
          try {
            depProg = await parseProgram(depSource, { source: resolvedRel });
          } catch (error) {
            return {
              kind: "error",
              message: error instanceof Error ? error.message : String(error),
            };
          }

          const depExpanded = await expandForms(depProg.forms, dirOf(resolvedRel), [...activeChain, resolvedRel]);
          if (depExpanded.kind !== "ok") return depExpanded;

          loaded.add(resolvedRel);
          segments.push({ source: depSource, sourceName: resolvedRel });
          outForms.push(...depExpanded.forms);
        } else {
          try {
            await access(path.resolve(rootDir, resolvedRel));
          } catch (error) {
            const code = errorCodeOf(error) ?? (error instanceof Error ? error.message : String(error));
            const locStr = formatLoc(ref.loc);
            return {
              kind: "error",
              message: `require: cannot read "${resolvedRel}" (${code})${locStr ? ` (referenced at ${locStr})` : ""}`,
            };
          }
        }
      }

      outForms.push(form);
    }
    return { kind: "ok", forms: outForms };
  };

  const expanded = await expandForms(entryProg.forms, "", [entryRel]);
  if (expanded.kind !== "ok") return expanded;

  segments.push({ source });
  return {
    kind: "expanded",
    program: { forms: expanded.forms, source, segments, strict: entryProg.strict },
    hasRequire,
  };
}
