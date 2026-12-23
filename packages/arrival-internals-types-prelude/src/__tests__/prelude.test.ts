// ─────────────────────────────────────────────────────────────────────────────
// Bite + leaf-ambient proof for the PRE prelude.
//
// Proves the leaf → ambient-global → bite chain works BEFORE the full fan-out:
//   1. PRE declares only shared carriers (`List`, `Tuple`, field helpers, `sexpr`).
//      Builtin leaves each `declare function <encodeSchemeIdent(name)>…` into the
//      same ambient global scope (no `__arr` / `ArrShape` bag).
//   2. A well-typed call (`car([1,2,3])`) is clean (0 diagnostics) and its type
//      resolves to `number`.
//   3. An ill-typed call (`car(5)`) BITES — exactly one diagnostic.
//   4. `car` is supplied by the LEAF file, not by PRE — PRE alone yields
//      "Cannot find name 'car'" (2304).
//
// We run the REAL prelude `.d.ts` files from disk through a bare
// `ts.LanguageService` over an in-memory host (the same shape the lens's MCP
// typecheck path will use). Per `.claude/rules/tests.md` this is a `__tests__/`
// verdict (boolean pass/fail).
// ─────────────────────────────────────────────────────────────────────────────
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { createFileSystemWithLib } from "typescript/fs";
import { API, ScriptTarget, type Diagnostic } from "typescript/sync";
import { afterAll, describe, expect, it } from "vitest";

const here = path.dirname(fileURLToPath(import.meta.url));
const preludeDir = path.join(here, "..", "prelude");

const PRE = readFileSync(path.join(preludeDir, "types.d.ts"), "utf8");
const CAR_LEAF = readFileSync(path.join(preludeDir, "builtins", "car.d.ts"), "utf8");

const api = new API();
afterAll(() => api.close());

/** Build a one-shot virtual program over the given files and return diagnostics for `/__program.ts`. */
function checkFiles(entries: readonly (readonly [string, string])[]): { diagnostics: Diagnostic[] } {
  const fs = createFileSystemWithLib(entries);
  const snap = api.createSnapshot({
    fileSystem: fs,
    createPrograms: [
      {
        rootFiles: entries.map(([f]) => f),
        compilerOptions: {
          noEmit: true,
          strict: true,
          target: ScriptTarget.ES2022,
          lib: ["lib.es2022.d.ts"],
          types: [],
          skipLibCheck: false,
        },
      },
    ],
  });
  try {
    const proj = snap.getProjects()[0]!;
    return { diagnostics: [...proj.program.getSemanticDiagnostics("/__program.ts")] };
  } finally {
    snap.dispose();
  }
}

function check(programSource: string): { diagnostics: Diagnostic[] } {
  return checkFiles([
    ["/__pre.d.ts", PRE],
    ["/__car.d.ts", CAR_LEAF],
    ["/__program.ts", programSource],
  ]);
}

describe("PRE prelude — bite + leaf ambient contract", () => {
  it("a well-typed (car (list …)) call is clean", () => {
    const { diagnostics } = check(`export {};\ncar([1, 2, 3]);`);
    expect(diagnostics).toHaveLength(0);
  });

  it("(car (list of numbers)) resolves to number — the leaf signature is precise, not any", () => {
    const { diagnostics } = check(`export {};\nconst s: string = car([1, 2, 3]);`);
    expect(diagnostics).toHaveLength(1);
    expect(diagnostics[0]!.code).toBe(2322);
  });

  it("an ill-typed (car 5) call BITES — exactly one diagnostic", () => {
    const { diagnostics } = check(`export {};\ncar(5);`);
    expect(diagnostics).toHaveLength(1);
    expect(diagnostics[0]!.code).toBe(2345);
    expect(diagnostics[0]!.text).toContain("not assignable");
  });

  it("car is supplied by the LEAF file (PRE alone has no ambient car)", () => {
    const { diagnostics: diags } = checkFiles([
      ["/__pre.d.ts", PRE],
      ["/__program.ts", `export {};\ncar([1, 2, 3]);`],
    ]);
    expect(diags).toHaveLength(1);
    expect(diags[0]!.code).toBe(2304);
    expect(diags[0]!.text).toContain("car");
  });

  it("an ordinary record + field accessor bite on a mis-keyed read", () => {
    const { diagnostics } = check(
      `export {};
type Row = { name: string; age: number };
declare const row: Row;
const nm: string = row.name;
const ag: number = row.age;
// @ts-expect-error — "naem" is not a key of Row
const bad = row.naem;`,
    );
    expect(diagnostics).toHaveLength(0);
  });
});
