import { EnvCapability, exec } from "@here.build/arrival";
import { getCapabilityResources } from "@here.build/arrival/host-internals";
import { describe, expect, it } from "vitest";
import { arrivalLoaderCapability, loaderFromResolver } from "../index.js";

describe("0.13.1 arrival-modules regressions", () => {
  it('returns AVoid (silent) from (require "lib.scm") instead of ANil', async () => {
    const loader = loaderFromResolver((path) => {
      if (path === "lib.scm") return "(define (inc x) (+ x 1))";
      throw new Error(`missing: ${path}`);
    });
    const out = await exec(`(require "lib.scm") (inc 40)`, {
      capabilities: [arrivalLoaderCapability],
      config: { loader },
    });
    expect(out).toEqual([undefined, 41]);
  });

  it("populates capabilityConfigurations before runRuntimePreludes so getCapabilityResources sees config.loader", async () => {
    let sawLoaderInPrelude = false;
    const extCap = EnvCapability.define("test/prelude-loader-ext", {
      deps: [arrivalLoaderCapability],
      symbols: (symbol, sz) => ({
        "test/install-ext": symbol.rosetta`install`(
          { input: [], output: [sz.boolean], preludeOnly: true },
          function () {
            const res = getCapabilityResources(this.runCtx, arrivalLoaderCapability);
            sawLoaderInPrelude = typeof res === "object" && res !== null && "loader" in res && res.loader !== undefined;
            return sawLoaderInPrelude;
          },
        ),
      }),
      prelude: "(test/install-ext)",
    });

    const loader = loaderFromResolver((path) => {
      if (path === "lib.scm") return "(define answer 42)";
      throw new Error(`missing: ${path}`);
    });
    const out = await exec(`(require "lib.scm") answer`, {
      capabilities: [extCap],
      config: { loader },
    });
    expect(sawLoaderInPrelude).toBe(true);
    expect(out).toEqual([undefined, 42]);
  });
});
