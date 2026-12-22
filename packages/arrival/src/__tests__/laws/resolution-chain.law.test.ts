/**
 * resolution-chain.law.test.ts — laws for the SEALED ambient artifact (ENV T2 of
 * the environment-resolution-chain design §§1–2).
 *
 * LAW 2 (merge-at-seal): layers merge child-wins into ONE flat map.
 * LAW 4 (content address): deterministic per topology, sensitive to vocabulary. Value
 *   hashing is deferred (design open question 1).
 */
import { describe, expect, it } from "vitest";
import { AmbientRuntime, ResolvingAmbient, type EnvWithInternals } from "../../env/AmbientRuntime.js";
import { sealResolutionChain } from "../../eval/CompiledResolutionChain.js";
import { buildVocabularyMetadata } from "../../env/vocabulary.js";
import { BASE_ROSTER } from "../../env/base-roster.js";
import { AExact } from "../../values/primitives/AExact.js";

const boxed = (n: number) => new AExact(n);

describe("CompiledResolutionChain — LAW 2: merge-at-seal", () => {
  it("layers merge child-wins into ONE flat map", () => {
    const root = AmbientRuntime.root("root", { a: boxed(1), shadowed: boxed(100) });
    const mid = root.child("mid", { b: boxed(2), shadowed: boxed(200) });
    const leaf = mid.child("leaf", { c: boxed(3), shadowed: boxed(300) });

    const chain = sealResolutionChain(leaf);
    expect(chain.steps).toHaveLength(1);
    expect(chain.steps[0]).toBeInstanceOf(Map);
    expect(chain.lookup("a")).toEqual(boxed(1));
    expect(chain.lookup("b")).toEqual(boxed(2));
    expect(chain.lookup("c")).toEqual(boxed(3));
    expect(chain.lookup("shadowed")).toEqual(boxed(300)); // child wins
    expect(chain.names.has("a")).toBe(true);
    expect(chain.names.has("shadowed")).toBe(true);
    expect(chain.names.has("nope")).toBe(false);
  });

  it("THE IN-REPO REALITY: the self-hosted BASE_ROSTER vocabulary compiles to the degenerate ONE-flat-Map form", async () => {
    // STAGE C CUT 3b: the realm bootstrap (`ensureBaseAssembled`/`user_env`/`global_env`) is
    // retired along with the ambient path entirely — a bare `exec("1")` rides the self-hosted
    // vocabulary path exclusively now. Re-pinned here over the SAME shape `generator-exec.ts`'s
    // own `execState` builds: a null-rooted scratch frame flat-bound from the memoized
    // `Vocabulary.map`, then sealed — see that module's `sealedVocabularyChain`.
    const vocabulary = await buildVocabularyMetadata(BASE_ROSTER, undefined);
    const chainFrame = ResolvingAmbient.root("resolution-chain-law-vocabulary") as EnvWithInternals<ResolvingAmbient>;
    for (const [name, value] of vocabulary.map) chainFrame.bind(name, value);

    const chain = sealResolutionChain(chainFrame);
    expect(chain.steps).toHaveLength(1);
    expect(chain.steps[0]).toBeInstanceOf(Map);
    // The merged vocabulary spans the whole self-hosted base: a native, a .scm define.
    expect(chain.lookup("+")).toBeDefined();
    expect(chain.lookup("cons")).toBeDefined();
    expect(chain.lookup("definitely-not-bound-xyz")).toBeUndefined();

    // ONE artifact per baked base — the seal registry memoizes.
    expect(sealResolutionChain(chainFrame)).toBe(chain);
  });
});

describe("CompiledResolutionChain — LAW 4: content address", () => {
  it("deterministic per topology, sensitive to vocabulary", () => {
    const build = () => {
      const root = AmbientRuntime.root("root", { a: boxed(1) });
      return root.child("leaf", { b: boxed(2) });
    };
    const h1 = sealResolutionChain(build()).hash;
    const h2 = sealResolutionChain(build()).hash;
    expect(h2).toBe(h1); // deterministic composition (realm-independent)

    const widened = build() as EnvWithInternals<ResolvingAmbient>;
    widened.bind("c", boxed(3));
    expect(sealResolutionChain(widened).hash).not.toBe(h1); // vocabulary-sensitive
  });
});
