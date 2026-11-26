import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";
import { describe, expect, it } from "vitest";

import { getPreludeFiles } from "../../prelude.js";

const here = path.dirname(fileURLToPath(import.meta.url));
const preludeDir = path.join(here, "..", "..", "..", "src", "prelude");

function checkWithAllBuiltins(programSource: string): ts.Diagnostic[] {
  const files = getPreludeFiles();
  files.set("__program.ts", programSource);

  const options: ts.CompilerOptions = {
    noEmit: true,
    strict: true,
    target: ts.ScriptTarget.ES2022,
    lib: ["lib.es2022.d.ts"],
    types: [],
    skipLibCheck: false,
  };

  const host: ts.LanguageServiceHost = {
    getScriptFileNames: () => [...files.keys()],
    getScriptVersion: () => "1",
    getScriptSnapshot: (fn) => {
      const mem = files.get(fn);
      if (mem !== undefined) return ts.ScriptSnapshot.fromString(mem);
      try {
        return ts.ScriptSnapshot.fromString(readFileSync(fn, "utf8"));
      } catch {
        return undefined;
      }
    },
    getCurrentDirectory: () => here,
    getCompilationSettings: () => options,
    getDefaultLibFileName: (o) => ts.getDefaultLibFilePath(o),
    fileExists: (fn) => files.has(fn) || ts.sys.fileExists(fn),
    readFile: (fn) => (files.has(fn) ? files.get(fn) : ts.sys.readFile(fn)),
    readDirectory: ts.sys.readDirectory,
    directoryExists: ts.sys.directoryExists,
    getDirectories: ts.sys.getDirectories,
  };

  const service = ts.createLanguageService(host, ts.createDocumentRegistry());
  return [...service.getSemanticDiagnostics("__program.ts")];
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
