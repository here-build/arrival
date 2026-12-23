// compile-host — the diagnose lens's virtual-program compile (diagnose.ts).
//
// Builds a throwaway TS 7 `Snapshot` / `Program` over a single in-memory probe file
// against the real `lib.es2022.d.ts` (strict, skipLibCheck). `createDiagnoseLens` reads
// `getSemanticDiagnostics` off this program.

import { createFileSystemWithLib } from "typescript/fs";
import { API, ScriptTarget, type Checker, type Program, type Snapshot } from "typescript/sync";
import type { SourceFile } from "typescript/ast";

export const PROBE_FILE = "/__query.ts";

const sharedApiBox: { api?: API } = {};

function getSharedApi(): API {
  if (sharedApiBox.api === undefined) {
    sharedApiBox.api = new API();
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
