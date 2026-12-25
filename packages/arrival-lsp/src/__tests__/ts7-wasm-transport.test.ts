import { getPreludeFiles, PROGRAM_FILE } from "@here.build/arrival-internals-types-prelude";
import { ScriptTarget } from "typescript/sync";
import { describe, expect, it } from "vitest";

import { createBrowserSchemeLanguageService, TS_LIB_FILES } from "../browser.js";
import { connectSchemeLs, type LsPort } from "../ls-client.js";
import { peekSharedService, serveSchemeLs } from "../ls-server.js";
import { createWasmTs7Api, Ts7Session } from "../ts7-backend.js";

function pair(): { server: LsPort; client: LsPort } {
  const ch = new MessageChannel();
  return { server: ch.port1 as unknown as LsPort, client: ch.port2 as unknown as LsPort };
}

describe("TS 7 WasmTransport backend (D6)", () => {
  it("instantiates tsc.wasm asynchronously via WasmTransport and answers diagnostics + quickInfo + dispose", async () => {
    const api = await createWasmTs7Api();
    try {
      const session = new Ts7Session(
        getPreludeFiles(),
        new Map(TS_LIB_FILES),
        PROGRAM_FILE,
        {
          noEmit: true,
          strict: true,
          target: ScriptTarget.ES2022,
          types: [],
          skipLibCheck: true,
        },
        api,
      );
      try {
        session.setProgram(`const n: number = "bad";\nexport {};\n`);
        const diags = session.getSemanticDiagnostics();
        expect(diags.length).toBeGreaterThan(0);
        expect(diags[0]!.code).toBe(2322);

        session.setProgram(`const x = 42;\nexport {};\n`);
        expect(session.getSemanticDiagnostics()).toHaveLength(0);
        const info = session.getQuickInfoAtPosition("const ".length);
        expect(info?.displayText).toContain("42");
      } finally {
        session.dispose();
        // Idempotent second dispose must not throw.
        session.dispose();
      }
    } finally {
      api.close();
    }
  }, 30_000);

  it("syntaxOnly (Layer S) mode works without instantiating Ts7Session", () => {
    const ls = createBrowserSchemeLanguageService({ syntaxOnly: true });
    try {
      expect(ls.getSemanticDiagnostics(`(define x (+ 1 2))`)).toHaveLength(0);
      const bad = ls.getSemanticDiagnostics(`(define x (+ 1 2`);
      expect(bad.length).toBeGreaterThan(0);
      expect(bad[0]!.severity).toBe("error");
      expect(ls.getQuickInfoAtPosition(`(define x 1)`, 8)).toBeNull();
      expect(ls.getTypeValidCandidates(`(car `, 5, ["list", "odd?"])).toEqual(["list", "odd?"]);
      expect(ls.getSlotIsArray(`(car `, 5)).toBeNull();
    } finally {
      ls.dispose();
    }
  });

  it("ls-server refcounts shared services and disposes Ts7Session when the last port disconnects", async () => {
    const opts = { compilerOptions: { noImplicitAny: false }, syntaxOnly: true };
    const a = pair();
    const b = pair();
    serveSchemeLs(a.server);
    serveSchemeLs(b.server);

    const lsA = await connectSchemeLs(a.client, opts);
    const shared = peekSharedService(opts);
    expect(shared).toBeDefined();

    const lsB = await connectSchemeLs(b.client, opts);
    expect(peekSharedService(opts)).toBe(shared);

    await lsA.dispose();
    // Still held by lsB.
    expect(peekSharedService(opts)).toBe(shared);
    expect(await lsB.getSemanticDiagnostics(`(define ok 1)`)).toHaveLength(0);

    await lsB.dispose();
    // Last reference released → evicted and disposed.
    expect(peekSharedService(opts)).toBeUndefined();
  });
});
