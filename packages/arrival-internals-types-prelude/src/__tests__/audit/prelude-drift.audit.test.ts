import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { createFileSystemWithLib } from "typescript/fs";
import { API, ScriptTarget, type Diagnostic } from "typescript/sync";
import { afterAll, describe, expect, it } from "vitest";

import { getPreludeFiles } from "../../prelude.js";

const here = path.dirname(fileURLToPath(import.meta.url));
const preludeDir = path.join(here, "..", "..", "..", "src", "prelude");

const api = new API();
afterAll(() => api.close());

function checkWithAllBuiltins(programSource: string): Diagnostic[] {
  const files = getPreludeFiles();
  const entries: [string, string][] = [];
  for (const [k, v] of files) {
    entries.push([k.startsWith("/") ? k : `/${k}`, v]);
  }
  entries.push(["/__program.ts", programSource]);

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
    return [...proj.program.getSemanticDiagnostics("/__program.ts")];
  } finally {
    snap.dispose();
  }
}

describe("Audit 6: arrival-internals-types-prelude stale template & sort signature", () => {
  it("positive: prelude files compile cleanly on car([1, 2, 3])", () => {
    expect(checkWithAllBuiltins(`export {};\ncar([1, 2, 3]);`)).toEqual([]);
  });

  it("negative: _TEMPLATE.d.ts should describe declare function architecture, not retired ArrShape", () => {
    const tpl = readFileSync(path.join(preludeDir, "builtins", "_TEMPLATE.d.ts"), "utf8");
    expect(tpl).not.toContain("interface ArrShape");
  });

  it("negative: sort.d.ts comparator should accept SRFI-95 boolean predicate (<), not JS => number", () => {
    const diags = checkWithAllBuiltins(`export {};\nsort([3, 1, 2], (a, b) => a < b);`);
    expect(diags).toEqual([]);
  });
});
