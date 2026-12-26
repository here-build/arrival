import { describe, expect, it } from "vitest";
import { EnvCapability, LexicalScope, exec, execState, parse, toJS } from "../../index.js";
import { arrival } from "../../membrane/interop-access.js";
import { replayProgramWithPlayback } from "../../provenance/index.js";

describe("post-0.15.0 consumer regressions", () => {
  it("1. sz.box returning a primitive string encodes without Reflect.getPrototypeOf crash", async () => {
    const cap = EnvCapability.define("test/box-primitive", {
      symbols: (symbol, sz) => ({
        "test/shell": symbol.rosetta`test/shell: returns primitive through sz.box`(
          { input: [sz.string], output: [sz.box] },
          function (cmd: string) {
            return `shell:ok:${cmd}` as unknown as object;
          },
        ),
      }),
    });

    const out = await exec(`(test/shell "git status")`, { capabilities: [cap] });
    expect(out[0]).toBe("shell:ok:git status");
  });

  it("2. bytecode Op::Car and Op::Cdr work on opt-in arrival/opaque-elements @arrival.private handles", async () => {
    const OPAQUE_ELEMENTS = Symbol.for("arrival/opaque-elements");
    class ArchiveHandle {
      constructor(readonly items: readonly { name: string }[]) {}
      [OPAQUE_ELEMENTS]() {
        return this.items;
      }
    }
    arrival.private(ArchiveHandle);

    const cap = EnvCapability.define("test/opaque-car-cdr", {
      symbols: (symbol, sz) => ({
        "test/archive": symbol.rosetta`test/archive: returns opt-in list-like opaque handle`(
          { input: [], output: [sz.instance(ArchiveHandle)] },
          function () {
            return new ArchiveHandle([{ name: "a.txt" }, { name: "b.csv" }]);
          },
        ),
      }),
    });

    // Inside a lambda so the bytecode compiler emits Op::Car and Op::Cdr.
    const out = await exec(`((lambda (a) (list (:name (car a)) (length (cdr a)))) (test/archive))`, {
      capabilities: [cap],
    });
    expect(out[0]).toEqual(["a.txt", 1]);
  });

  it("3. AInexact(-0) preserves negative zero across parse -> execState round-trip", async () => {
    const forms = await parse("(eqv? -0.0 0.0)");
    const form = forms[0];
    expect(form).toBeDefined();
    expect(String(form)).toBe("(eqv? -0.0 0.0)");
    const st = await execState(form!);
    const val = st.values[0];
    expect(val).toBeDefined();
    expect(toJS(val!)).toBe(false);
  });

  it("4. concurrent execState calls sharing a LexicalScope without explicit runCtx do not throw RunContextBusyError", async () => {
    const cap = EnvCapability.define("test/slow-op", {
      symbols: (symbol, sz) => ({
        "test/delay": symbol.rosetta`test/delay: async delay`(
          { input: [sz.number], output: [sz.number] },
          async function (n: number) {
            await new Promise((resolve) => setTimeout(resolve, 25));
            return n + 1;
          },
        ),
      }),
    });

    const scope = LexicalScope.fresh("concurrent-scope");
    // Prime the scope so rustSessionByScope already holds a session.
    await execState("(+ 1 2)", { capabilities: [cap], scope });

    const [a, b] = await Promise.all([
      execState("(test/delay 10)", { capabilities: [cap], scope }),
      execState("(test/delay 20)", { capabilities: [cap], scope }),
    ]);
    expect(toJS(a.values[0]!)).toBe(11);
    expect(toJS(b.values[0]!)).toBe(21);
  });

  it("5. replayProgramWithPlayback accepts callable arguments on higher-order rosetta verbs", async () => {
    const source = `(test/with-fallback (lambda () (test/flaky)) (lambda (e) (string-append "fb:" e)))`;
    const replayed = await replayProgramWithPlayback({
      source,
      playback: new Map([["test/with-fallback", [{ value: "fb:upstream 503", stampIds: [1] }]]]),
    });
    expect(replayed.value).toBe("fb:upstream 503");
  });
});
