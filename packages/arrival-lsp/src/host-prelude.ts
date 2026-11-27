// host-prelude — assemble a lens `host` option from a host's rosetta type registry.
//
// THE SINGLE-SOURCE SEAM. A host registers each tool with a TS
// signature string and lands it on the env's rosetta-type registry
// (`rosettaTypesOf(env)` — via `symbol.rosetta` / internal bind). This function
// turns that registry into the two coupled artifacts the type-lens needs — both
// derived from the ONE registration, so type knowledge lives WITH the rosetta
// and cannot drift into a parallel hand-maintained `.d.ts`:
//
//   • `prelude` — ambient `.d.ts` text: the host's entity-type `preamble` followed
//     by one `declare function <encodeSchemeIdent(name)>…` per tool. Same global
//     ambient scope as the builtin leaves, so `typeof <encoded>` resolves (the
//     CANDIDATE side of the mask narrows).
//   • `members` — the tool names (scheme spelling). The emitter lowers a head in
//     this set via bare `encodeSchemeIdent(name)(…)` like a builtin, so
//     `Parameters<typeof head>` resolves (the SLOT side narrows).
//
// The result plugs straight into `createSchemeLanguageService({ host })`.
//
// CONTRACT: each `type` is either
//   • a function TAIL `"(ip: SchemeIP): boolean"` → `declare function encoded(…): R`
//   • an arrow `"(list: List<string>) => string"` or overload object `{ <T>(…): R; }`
//     → `declare const encoded: <sig>` (authored `type:` / `signatureOf` harvest)
// The name is encoded (`"ip/x?"` → `ip$slash$x$qmark$`). Base types (`List`,
// scalars, `Tuple`) are in scope from the lens prelude (`types.d.ts`); host
// entity types MUST be declared in `preamble` (ambient, no import/export).

import { decodeSchemeIdent, encodeSchemeIdent } from "@here.build/arrival-types-bridge";

export interface HostPrelude {
  /** Ambient `.d.ts` text — the entity preamble + host `declare function`s. */
  prelude: string;
  /** The host member names (scheme spelling) — the emitter's head roster. */
  members: string[];
  /**
   * Heads whose Contract `inputRest` is a **plain record** (kwargs channel).
   * Threaded into `emitTypes({ kwargsMembers })` so trailing `:k v` collapse
   * only for true kwargs callees — not for positional HOFs like `map`/`where`.
   * Path-suffix kwargs (`(require "x.prompt")`) are a separate host option
   * (`kwargsRequireSuffixes` on the language service).
   */
  kwargsMembers: string[];
}

export interface AssembleHostPreludeOptions {
  /**
   * Ambient TS declaring the host's entity + row types referenced by the tool
   * signatures (`interface Connection { … }`, `interface SchemeIP { … }`, …). No
   * `import`/`export` — it is concatenated into the shared global ambient scope.
   */
  preamble?: string;
  /**
   * Subset of entry names with record-shaped `inputRest`. When omitted, empty
   * (path-suffix kwargs are `kwargsRequireSuffixes` on the language service).
   */
  kwargsMembers?: readonly string[];
}

/** Skip a quoted string starting at `i` (returns index after closing quote). */
function skipQuoted(s: string, i: number): number {
  const q = s[i]!;
  let j = i + 1;
  while (j < s.length) {
    if (s[j] === "\\") {
      j += 2;
      continue;
    }
    if (s[j] === q) return j + 1;
    j += 1;
  }
  return j;
}

/**
 * True when `sig` is a function TAIL (`(args): R` or `<T>(args): R`) rather than
 * an arrow (`(args) => R`) or overload object (`{ ... }`). Scans balanced
 * `<...>` and `(...)` at the top level so both callback parameters and
 * higher-order return types (`(x: number): (y: number) => string`) are handled
 * accurately.
 */
export function isFunctionTailSignature(sig: string): boolean {
  const s = sig.trim();
  if (s.startsWith("{")) return false;
  let i = 0;
  // Optional leading generic parameter list `<...>`
  if (s[i] === "<") {
    let depth = 1;
    i += 1;
    while (i < s.length && depth > 0) {
      const ch = s[i]!;
      if (ch === "'" || ch === '"' || ch === "`") {
        i = skipQuoted(s, i);
      } else if (ch === "=" && s[i + 1] === ">") {
        i += 2;
      } else if (ch === "<") {
        depth += 1;
        i += 1;
      } else if (ch === ">") {
        depth -= 1;
        i += 1;
      } else {
        i += 1;
      }
    }
    while (i < s.length && /\s/.test(s[i]!)) i += 1;
  }
  if (s[i] !== "(") return !s.includes("=>");
  let parenDepth = 1;
  i += 1;
  while (i < s.length && parenDepth > 0) {
    const ch = s[i]!;
    if (ch === "'" || ch === '"' || ch === "`") {
      i = skipQuoted(s, i);
    } else if (ch === "(") {
      parenDepth += 1;
      i += 1;
    } else if (ch === ")") {
      parenDepth -= 1;
      i += 1;
    } else {
      i += 1;
    }
  }
  if (parenDepth !== 0) return !s.includes("=>");
  while (i < s.length && /\s/.test(s[i]!)) i += 1;
  if (s[i] === ":") return true;
  if (s.startsWith("=>", i)) return false;
  return !s.includes("=>");
}

function hostDeclare(name: string, type: string): string {
  const enc = encodeSchemeIdent(name);
  const sig = type.trim();
  if (isFunctionTailSignature(sig)) return `declare function ${enc}${sig};`;
  return `declare const ${enc}: ${sig};`;
}

/**
 * Build the `{ prelude, members, kwargsMembers }` host option from `[name, type]`
 * rosetta entries (e.g. `[...rosettaTypesOf(env)]`). Order-independent; duplicate
 * names keep the last entry (a re-registration overrides).
 */
export function assembleHostPrelude(
  entries: Iterable<readonly [name: string, type: string]>,
  opts?: AssembleHostPreludeOptions,
): HostPrelude {
  const byName = new Map<string, string>(entries);
  const members = [...byName.keys()];
  const kwargsSet = new Set(opts?.kwargsMembers);
  // Only keep kwargs names that are also host members (no orphans).
  const kwargsMembers = members.filter((m) => kwargsSet.has(m));

  return {
    prelude: [
      "// Host-injected ambient prelude (assembled from the rosetta type registry).",
      opts?.preamble ?? "",
      ...members.map((name) => hostDeclare(name, byName.get(name)!)),
      "",
    ].join("\n"),
    members,
    kwargsMembers,
  };
}
