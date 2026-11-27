/* eslint-disable unicorn/filename-case, unicorn/no-empty-file --
   This is the copy-paste STUB, not a real leaf: its declaration is commented
   out as a placeholder, and the `_TEMPLATE` filename is intentional so the stub
   sorts first and is never mistaken for a builtin. */
// ─────────────────────────────────────────────────────────────────────────────
// `<scheme-name>` — COPY THIS STUB to author one leaf.
//
//   1. Rename this file to `<slug>.d.ts` (e.g. `cdr.d.ts`, `string-append.d.ts`).
//      The slug is the scheme name; operator names get a readable slug
//      (`+`→`plus`, `<`→`compares` for the chained-compare family).
//      Multi-name families (compares, math) → ONE file, several declarations.
//   2. Encode each scheme name with `encodeSchemeIdent` (`@here.build/arrival-types-bridge`):
//      e.g. `string-append` → `string$dash$append`, `null?` → `null$qmark$`,
//      `+` → `$plus$`.
//   3. Replace the citation below with the real runtime-truth `file:line`
//      (from `stdlib.ts` / `env/`). Do NOT import that impl; you are authoring
//      a precise ambient `declare function` signature for it.
//   4. Write the signature in plain TS scalars (`string`/`number`/`boolean`/`void`)
//      plus PRE's structural types (`List<T>`, `Tuple<A,B>`, plain records,
//      `Field<O,K>`, `sexpr`). The membrane makes a boundary value its plain JS
//      type, so no scalar dialect is needed.
//
// Scheme semantics: (<scheme-name> <args>) → <result>.
// Runtime truth (the `any` impl this SHARPENS — do NOT import it):
//   <file>:<line>
// ─────────────────────────────────────────────────────────────────────────────

// declare function <encodeSchemeIdent(scheme-name)>(...args): Result;
