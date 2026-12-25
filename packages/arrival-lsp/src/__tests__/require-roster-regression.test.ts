// require-roster-regression — guards the END-TO-END path that broke in the
// codemirror plugin: the require-type shape only reaches the editor if the host
// roster the lens is built from actually contains `require`.
//
// The earlier `require-shape.test.ts` proves the lens works when handed a
// HAND-BUILT roster (`[["require", "(specifier: SStr): unknown"]]`). In studio,
// the roster is derived from the live capability set (not a hand-built map),
// and if `require` is missing from that derivation the emitter lowers
// `(require "x.json")` to a BARE `require(...)` (Node's global → `any`), the
// ArrShape overload is never consulted, and the editor shows `unknown` with no
// error and no crash — exactly the "requireIsHostMember= false" symptom we
// chased.
//
// This suite verifies `require` is present in the live session vocabulary,
// feeds the corresponding roster through `assembleHostPrelude`, and confirms
// the lens resolves `(require "personas.json")` to its shape — turning red if
// the vocabulary drops `require` or `assembleHostPrelude` drops a member.
//
// Per `.claude/rules/tests.md` this is a `__tests__/` verdict (boolean pass/fail).

import { disposeRunContext, execState, LexicalScope } from "@here.build/arrival";
import { arrivalLoaderCapability, loaderFromResolver, resolveRequireType } from "@here.build/arrival-modules";
import { beforeAll, describe, expect, it } from "vitest";

import { assembleHostPrelude } from "../host-prelude.js";
import { createSchemeLanguageService } from "../language-service.js";

// The project's data files, keyed by require path → raw source.
const FILES: Record<string, string> = {
  "personas.json": `[{"name":"Ada","age":36}]`,
};

const resolveFile = (p: string): string => {
  const content = FILES[p];
  if (content === undefined) throw new Error(`missing fixture: ${p}`);
  return content;
};

// Stub: this session never executes requires (the lens only checks its vocabulary).
const stubLoader = loaderFromResolver(resolveFile);

/** Live session mint over the in-repo loader pack. `require` is bound as a
 *  `symbol.native` verb on the run's vocabulary, so we check `runCtx.vocabulary`
 *  directly and seed its host signature into the roster. Built async (eval has no sync path). */
let hasRequire = false;
let roster: Map<string, string>;
beforeAll(async () => {
  const capabilities = [arrivalLoaderCapability] as const;
  const config: Record<string, unknown> = { loader: stubLoader };
  const scope = LexicalScope.fresh("regression");
  const first = await execState("(begin)", { capabilities, config, scope });
  hasRequire = first.runCtx.vocabulary?.has("require") ?? false;
  roster = new Map<string, string>();
  if (hasRequire) roster.set("require", "(specifier: SStr): unknown");
  await disposeRunContext(first.runCtx);
});

// The seam studio synthesizes host-side: route a file's source through the
// SAME loader registry the runtime parses with → a TS type string.
const dataLoader = loaderFromResolver(resolveFile);
const resolveReqType = (p: string): string | null =>
  FILES[p] === undefined ? null : resolveRequireType(dataLoader, p, FILES[p]!);

describe("require roster reaches the lens (the codemirror-plugin bug)", () => {
  it("the runtime vocabulary registers `require`", () => {
    // The invariant that, when violated, manifested as `requireIsHostMember=false`.
    expect(hasRequire).toBe(true);
  });

  it("the studio-derived host roster carries `require` as a member", () => {
    const host = assembleHostPrelude([...roster]);
    // Without this, the emitter writes bare `require(...)` and the shape is lost.
    expect(host.members).toContain("require");
  });

  it("a lens built from the REAL env roster resolves (require) to its shape", () => {
    const host = assembleHostPrelude([...roster]);
    const ls = createSchemeLanguageService({
      compilerOptions: { noImplicitAny: false },
      host,
      resolveModule: (p) => FILES[p] ?? null,
      resolveRequireType: resolveReqType,
    });
    const scheme = `(define personas (require "personas.json"))\n(car personas)`;
    const at = scheme.lastIndexOf("personas") + 1;
    const info = ls.getQuickInfoAtPosition(scheme, at);
    expect(info).not.toBeNull();
    expect(info!.displayText).toContain("name");
    expect(info!.displayText).toContain("age");
  });

  it("REPRO: an EMPTY roster (the bug state) silently drops the shape", () => {
    // This is the failure the plugin exhibited: the service was created/memoized
    // BEFORE the roster was published, so `require` was not a host member. The
    // emitter then lowers to a bare `require(...)`, the overload is bypassed, and
    // the editor shows no shape and no error — a silent degradation. We pin it so
    // the contrast with the green case above is explicit and can't drift away.
    const emptyHost = assembleHostPrelude([]);
    const ls = createSchemeLanguageService({
      compilerOptions: { noImplicitAny: false },
      host: emptyHost,
      resolveModule: (p) => FILES[p] ?? null,
      resolveRequireType: resolveReqType,
    });
    const scheme = `(define personas (require "personas.json"))\n(car personas)`;
    const at = scheme.lastIndexOf("personas") + 1;
    const info = ls.getQuickInfoAtPosition(scheme, at);
    // No `require` member → no `require` lowering → no granular shape.
    expect(info?.displayText ?? "").not.toContain("age");
  });
});
