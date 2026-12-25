// rust-loader.test.ts — End-to-end proof that `arrivalLoaderCapability` executes
// `.scm` (and `source`-bearing eval) modules natively inside `RustExecSession` via
// `execInFrame`, with nested relative resolution, `.json` data loading, single-flight
// caching, and cycle detection — no TS `AmbientRuntime` / `expandProgram` / `execExpr`.
import { describe, expect, it } from "vitest";
import { RustExecSession } from "@here.build/arrival/wasm-host";

import { arrivalLoaderCapability } from "../loader-capability.js";
import { contentsToText, loaderFromResolver, makeFsLoader, type Loader } from "../loader.js";

const files = (table: Record<string, string>) =>
  loaderFromResolver((path) => {
    const hit = table[path];
    if (hit === undefined) throw new Error(`no such file: ${path}`);
    return hit;
  });

async function withRustLoader(
  loader: Loader,
  extraConfig: Record<string, unknown> = {},
  fn: (session: RustExecSession, execInFrameCalls: string[]) => Promise<void>,
): Promise<void> {
  const execInFrameCalls: string[] = [];
  let sessionRef: RustExecSession | undefined;
  const session = await RustExecSession.create({
    capabilities: [arrivalLoaderCapability],
    config: {
      loader,
      ...extraConfig,
      execInFrame: async (source: string) => {
        execInFrameCalls.push(source);
        return sessionRef!.execInFrame(source);
      },
    },
  });
  sessionRef = session;
  try {
    await fn(session, execInFrameCalls);
  } finally {
    await session.disposeAsync();
  }
}

describe("arrivalLoaderCapability inside RustExecSession", () => {
  it("loads .scm defines + define-syntax macros, nested relative requires, and .json data via execInFrame", async () => {
    const loader = files({
      "math.scm": `
        (require "sub/helper.scm")
        (define cfg (require "cfg.json"))
        (define-syntax-rule (bump-with-bias x) (+ x (:bias cfg)))
        (define (compute x) (bump-with-bias (helper-scale x)))
      `,
      "sub/helper.scm": `
        (define weights (require "weights.json"))
        (define (helper-scale x) (* x (:factor weights)))
      `,
      "sub/weights.json": `{ "factor": 3 }`,
      "cfg.json": `{
        // JSONC comment + trailing comma
        "bias": 10,
      }`,
    });

    await withRustLoader(loader, {}, async (session, execInFrameCalls) => {
      const res = await session.exec(`(require "math.scm") (compute 7)`);
      // helper-scale(7) = 7 * 3 = 21; bump-with-bias(21) = 21 + 10 = 31.
      expect(res.at(-1)).toBe(31);
      // Macro spilled from math.scm into the caller turn.
      expect(await session.exec(`(bump-with-bias 5)`)).toEqual([15]);
      // Nested binding spilled from sub/helper.scm.
      expect(await session.exec(`(helper-scale 4)`)).toEqual([12]);
      // Both .scm modules executed natively via execInFrame exactly once.
      expect(execInFrameCalls).toHaveLength(2);

      // Single-flight cache: re-requiring math.scm does not call execInFrame again.
      await session.exec(`(require "math.scm")`);
      expect(execInFrameCalls).toHaveLength(2);
    });
  });

  it("supports top-level .json data loading and byte-returning fs loaders", async () => {
    const byteLoader = makeFsLoader({
      readFile: (path) => {
        const table: Record<string, string> = {
          "src/data.json": `{"name":"arrival","items":[1,2,3]}`,
          "src/lib.scm": `;; UTF-8 comment\n(define greeting "héllo")`,
        };
        const hit = table[path];
        if (hit === undefined) throw new Error(`no such file: ${path}`);
        return new TextEncoder().encode(hit);
      },
    });

    await withRustLoader(byteLoader, { dirname: "src" }, async (session) => {
      const [name, second, greeting] = await session
        .exec(
          `
        (require "lib.scm")
        (define d (require "data.json"))
        (list (:name d) (vector-ref (:items d) 1) greeting)
      `,
        )
        .then((vals) => vals.at(-1) as unknown[]);
      expect([name, second, greeting]).toEqual(["arrival", 2, "héllo"]);
    });
  });

  it("detects mutual and self require cycles and cleans up frameStack + inflight cache", async () => {
    const loader = files({
      "cycle-a.scm": `(require "sub/cycle-b.scm")`,
      "sub/cycle-b.scm": `(require "../cycle-a.scm")`,
      "self.scm": `(require "self.scm")`,
      "ok.scm": `(define ok-value 99)`,
    });

    await withRustLoader(loader, {}, async (session) => {
      await expect(session.exec(`(require "cycle-a.scm")`)).rejects.toThrow(
        /cyclic dependency: cycle-a\.scm → sub\/cycle-b\.scm → cycle-a\.scm/,
      );
      await expect(session.exec(`(require "self.scm")`)).rejects.toThrow(/cyclic dependency: self\.scm → self\.scm/);
      // Stack and cache were unwound cleanly — subsequent valid requires work.
      expect(await session.exec(`(require "ok.scm") ok-value`)).toEqual([99]);
    });
  });

  it("executes custom source-bearing eval handlers (e.g., .hbs-style lambdas) via execInFrame", async () => {
    const base = files({
      "greet.tpl": `hello`,
    });
    const loader: Loader = {
      ...base,
      resolvers: new Map(base.resolvers).set(".tpl", {
        resolve: (contents) => ({
          kind: "eval",
          forms: [],
          source: `(lambda (who) (string-append ${JSON.stringify(`${contentsToText(contents)} `)} who))`,
        }),
      }),
    };

    await withRustLoader(loader, {}, async (session) => {
      expect(await session.exec(`(define greet (require "greet.tpl")) (greet "rust")`)).toEqual(["hello rust"]);
    });
  });
});
