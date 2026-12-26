// compile-host — the diagnose lens's virtual-program compile (diagnose.ts).
//
// Builds a throwaway TS 7 `Snapshot` / `Program` over a single in-memory probe file
// against the real `lib.es2022.d.ts` (strict, skipLibCheck). `createDiagnoseLens` reads
// `getSemanticDiagnostics` off this program.

import type { createRequire as CreateRequire } from "node:module";
import type { createFileSystemWithLib as CreateFileSystemWithLib } from "typescript/fs";
import type { API, Checker, Program, ScriptTarget, Snapshot } from "typescript/sync";
import type { SourceFile } from "typescript/ast";

type Ts7CompileModules = {
  readonly createFileSystemWithLib: typeof CreateFileSystemWithLib;
  readonly API: typeof API;
  readonly ScriptTarget: typeof ScriptTarget;
};

function getNodeCreateRequire(): typeof CreateRequire {
  const proc = globalThis.process as
    | { readonly getBuiltinModule?: (id: string) => { readonly createRequire?: typeof CreateRequire } | undefined }
    | undefined;
  const createRequire = proc?.getBuiltinModule?.("node:module")?.createRequire;
  if (createRequire === undefined) {
    throw new Error("arrival type-layer compile-host requires Node.js (node:module createRequire unavailable)");
  }
  return createRequire;
}

let cachedTs7: Ts7CompileModules | undefined;
function loadTs7(): Ts7CompileModules {
  if (cachedTs7 === undefined) {
    const req = getNodeCreateRequire()(import.meta.url);
    const fsMod = req("typescript/fs") as { createFileSystemWithLib: typeof CreateFileSystemWithLib };
    const syncMod = req("typescript/sync") as { API: typeof API; ScriptTarget: typeof ScriptTarget };
    cachedTs7 = {
      createFileSystemWithLib: fsMod.createFileSystemWithLib,
      API: syncMod.API,
      ScriptTarget: syncMod.ScriptTarget,
    };
  }
  return cachedTs7;
}

export const PROBE_FILE = "/__query.ts";

const sharedApiBox: { api?: API } = {};

function getSharedApi(): API {
  if (sharedApiBox.api === undefined) {
    const { API: TsApi } = loadTs7();
    sharedApiBox.api = new TsApi();
    if (typeof process !== "undefined" && typeof process.once === "function") {
      process.once("exit", () => {
        try {
          sharedApiBox.api?.close();
        } catch {
          // Child process may already have exited during worker teardown.
        }
        sharedApiBox.api = undefined;
      });
    }
  }
  return sharedApiBox.api;
}

export interface CompiledProbe {
  readonly fileName: string;
  readonly snapshot: Snapshot;
  readonly program: Program;
  readonly checker: Checker;
  readonly sourceFile: SourceFile;
  dispose(): void;
  [Symbol.dispose](): void;
}

/** Type-check one in-memory probe file against the real lib, keeping the program + checker.
 *  Returns `null` when the source file fails to materialize (corrupt probe / host failure). */
export function compile(source: string): CompiledProbe | null {
  const { createFileSystemWithLib, ScriptTarget } = loadTs7();
  const api = getSharedApi();
  const fs = createFileSystemWithLib([[PROBE_FILE, source]]);
  const snapshot = api.createSnapshot({
    fileSystem: fs,
    createPrograms: [
      {
        rootFiles: [PROBE_FILE],
        compilerOptions: {
          strict: true,
          target: ScriptTarget.ES2022,
          lib: ["lib.es2022.d.ts"],
          noEmit: true,
          skipLibCheck: true,
        },
      },
    ],
  });
  const project = snapshot.getProjects()[0];
  if (project === undefined) {
    snapshot.dispose();
    return null;
  }
  const sourceFile = project.program.getSourceFile(PROBE_FILE);
  if (sourceFile === undefined) {
    snapshot.dispose();
    return null;
  }
  const dispose = (): void => {
    snapshot.dispose();
  };
  return {
    fileName: PROBE_FILE,
    snapshot,
    program: project.program,
    checker: project.checker,
    sourceFile,
    dispose,
    [Symbol.dispose]: dispose,
  };
}
