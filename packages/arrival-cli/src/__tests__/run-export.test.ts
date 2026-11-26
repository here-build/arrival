import { describe, expect, it } from "vitest";
import { type CallCtx, disposeRunContext, EnvCapability, execState, LexicalScope } from "@here.build/arrival";
import { flushEmission, parseProgram, SigmaStore } from "@here.build/arrival/provenance";

import { exportRunFromSigma, RUN_EXPORT_VERSION } from "../run-export.js";
import type { SigmaRunViewInput } from "../run-view.js";

let seq = 0;

function makeInspectCapability() {
  return EnvCapability.define("cli-run-export-test/ports", {
    symbols: (symbol, sz) => ({
      step: symbol.rosetta`step: recorded inspection test step`(
        { input: [sz.string], output: [sz.string], provenance: "source" },
        function (this: CallCtx, s: string) {
          return `S:${s}`;
        },
      ),
    }),
  });
}

async function runSigma(code: string): Promise<SigmaRunViewInput> {
  const sigma = new SigmaStore();
  const regionId = `cli-re-${seq++}`;
  const parsed = await parseProgram(code);
  const emission = sigma.emissionFor(regionId, {
    templateHash: regionId,
    ordinalPath: [0],
    regionEpoch: "e0",
  });
  const state = await execState(code, {
    scope: LexicalScope.fresh(`cli-re-scope-${seq++}`),
    emission,
    capabilities: [makeInspectCapability()],
    budgetMs: 30_000,
  });
  await disposeRunContext(state.runCtx);
  await flushEmission(emission);
  const mints = await sigma.readMintsByCoordinate(regionId);
  return { forms: parsed.forms, mints };
}

describe("exportRunFromSigma", () => {
  it("carries version, total invocations, and source-ordered forms with multiplicity", async () => {
    const out = exportRunFromSigma(
      await runSigma(`(define xs (list "1" "2" "3" "4" "5" "6"))
(map (lambda (x) (step x)) xs)`),
    );
    expect(out.version).toBe(RUN_EXPORT_VERSION);
    expect(out.invocations).toBe(6);
    const stepForm = out.forms.find((f) => f.head === "step");
    expect(stepForm?.count).toBe(6);
    expect(stepForm?.state).toBe("done");
  });

  it("is plain JSON — round-trips through stringify/parse unchanged", async () => {
    const out = exportRunFromSigma(await runSigma(`(step "ok")`));
    // eslint-disable-next-line unicorn/prefer-structured-clone -- validates JSON wire serialization directly
    expect(JSON.parse(JSON.stringify(out))).toEqual(out);
  });
});
