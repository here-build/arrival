/**
 * LAW — `symbol.define` / `symbol.defineSyntax` (wave W1). Pins the kind shapes, the bake
 * mechanics (parse/FV/derived-role), the two-phase binding order, and defineSyntax's
 * macro binds+expands — the exact law rows the wave's own spec names:
 *
 *   1. bake round-trip (declare → assemble → call)
 *   2. contract enforcement fires (wrong-arity/wrong-type teaching error)
 *   3. the FV locality drift door fires (§2.1)
 *   4. the derived-role drift door fires (§1.4)
 *   5. two-phase order is pinned (a define referencing a same-capability native/rosetta sibling)
 *   6. sequential-RHS semantics are pinned (an eager forward reference is a bake door, §2.3)
 *   7. defineSyntax macro binds + expands (§1.5)
 *
 * No pack migrates in this wave — every capability here is test-local.
 */
import { describe, expect, it } from "vitest";
import * as symbol from "../../common/symbols/index.js";
import { EnvCapability } from "../../common/capability.js";
import { execInFrame, execOverFrame, execStateOverFrame, parse } from "../../eval/generator-exec.js";
import { applyCapability, freshEnv } from "../_fresh-env.js";
import { buildVocabulary } from "../../env/vocabulary.js";
import { ContractPurityError, DefineForwardReferenceError, DefineLocalityError } from "../../errors.js";
import { PURE_PIPE_META, type SymbolProvenanceMeta } from "../../common/symbols/_bake.js";
import { classifierFromEnv } from "../../provenance/__tests__/_helpers/lineage-classifier-from-env.js";
import { buildWireframe } from "../../provenance/wireframe/builder.js";
import type { ANativeProcedure } from "../../values/primitives/ANativeProcedure.js";
import type { ResolvingAmbient } from "../../env/AmbientRuntime.js";
import type { CallCtx } from "../../run/CallCtx.js";

const evalScheme = (env: unknown, src: unknown): unknown => execInFrame(src as string, env as ResolvingAmbient);

describe("symbol.define — bake round-trip, two-phase order, sequential-RHS, contract enforcement", () => {
  it("declares → assembles → calls: a define referencing a SAME-CAPABILITY rosetta sibling", async () => {
    const env = await freshEnv();

    // Phase 1 (rosetta) must bind before Phase 2 (define) evaluates — the sibling
    // reference below only resolves if two-phase order actually holds.
    const cap = EnvCapability.define("test/define-round-trip", {
      symbols: (symbol, z) => {
        const bump = symbol.rosetta`bump: adds one`(
          { input: [z.number], output: [z.number] },
          function (this: CallCtx, n: number) {
            return n + 1;
          },
        );
        const useBump = symbol.define`use-bump: calls the same-capability rosetta sibling`(
          { input: [z.number], output: [z.number] },
          `(lambda (n) (bump n))`,
        );
        return { bump, "use-bump": useBump };
      },
    });
    await applyCapability(env, [cap]);

    const [result] = await execOverFrame(`(use-bump 41)`, { env });
    expect(result).toBe(42);
  });

  it("sequential-RHS: declaration order = evaluation order (a later define sees an EARLIER eager constant)", async () => {
    const env = await freshEnv();
    const cap = EnvCapability.define("test/define-sequential-rhs", {
      symbols: (symbol, z) => {
        const base = symbol.define`base-value: an eager constant`(z.number, `10`);
        const derived = symbol.define`derived-value: an eager constant referencing the EARLIER base-value`(
          z.number,
          `base-value`,
        );
        return { "base-value": base, "derived-value": derived };
      },
    });
    await applyCapability(env, [cap]);

    const [result] = await execOverFrame(`derived-value`, { env });
    expect(result).toBe(10);
  });

  it("contract ENFORCEMENT fires: a scheme-face type mismatch throws at the call boundary", async () => {
    const env = await freshEnv();
    // The body doesn't matter for THIS law — validation runs BEFORE the underlying
    // lambda ever executes — so a trivial identity keeps the fixture self-contained
    // (no external `+` dep needed).
    const cap = EnvCapability.define("test/define-contract-enforcement", {
      symbols: (symbol, z) => ({
        "strict-add1": symbol.define`strict-add1: contract-enforced identity`(
          { input: [z.number], output: [z.number] },
          `(lambda (n) n)`,
        ),
      }),
    });
    await applyCapability(env, [cap]);

    // A STRING where a number is contracted — the scheme-face z.decode must reject it
    // before the underlying lambda ever runs.
    await expect(execStateOverFrame(`(strict-add1 "not-a-number")`, { env })).rejects.toThrow();
  });

  it("`validate: false` skips the contract check (the cost valve, §1.2)", async () => {
    const env = await freshEnv();
    const cap = EnvCapability.define("test/define-validate-false", {
      symbols: (symbol, z) => ({
        "unchecked-echo": symbol.define`unchecked-echo: no contract enforcement`(
          { input: [z.number], output: [z.number] },
          `(lambda (n) n)`,
          { validate: false },
        ),
      }),
    });
    await applyCapability(env, [cap]);
    // Passing a STRING (not a number) does NOT throw at the contract boundary —
    // it flows straight through to the lambda, which just returns it unchanged.
    const [result] = await execOverFrame(`(unchecked-echo "hello")`, { env });
    expect(result).toBe("hello");
  });

  it("a CONSTANT define (bare ZodType contract) validates ONCE at bake and binds a plain value", async () => {
    const env = await freshEnv();
    const cap = EnvCapability.define("test/define-constant", {
      symbols: (symbol, z) => ({ "the-answer": symbol.define`the-answer: a constant`(z.number, `42`) }),
    });
    await applyCapability(env, [cap]);
    const [result] = await execOverFrame(`the-answer`, { env });
    expect(result).toBe(42);
  });
});

describe("symbol.define — the §2.1 bake FV locality law (the drift door)", () => {
  it("a body referencing an undeclared free name throws DefineLocalityError at bake", async () => {
    const env = await freshEnv();
    const cap = EnvCapability.define("test/define-fv-drift", {
      symbols: (symbol, z) => ({
        "bad-ref": symbol.define`bad-ref: references an undeclared free name`(z.number, `undeclared-free-name`),
      }),
    });
    await expect(applyCapability(env, [cap])).rejects.toThrow(DefineLocalityError);
  });

  // Canonical NEG for migration PRE-FIX pins:
  // pack-shaped define body free on stdlib names (`not`) with NO deps → bake door.
  // Retires N copy-paste "LOCAL reproduction of the PRE-FIX shape" rows once packs
  // are harvested for positive bake-clean.
  it("PRE-FIX pack shape: define body free on stdlib `not` with NO deps throws DefineLocalityError", async () => {
    const undeclaredCap = EnvCapability.define("test/pre-fix-free-stdlib", {
      symbols: (symbol, z) => ({
        "bad-not": symbol.define`bad-not: free not with no deps (migration PRE-FIX shape)`(
          { input: [z.boolean], output: [z.boolean] },
          `(lambda (b) (not b))`,
        ),
      }),
    });
    await expect(buildVocabulary([undeclaredCap], undefined, evalScheme)).rejects.toThrow(DefineLocalityError);
  });

  it("a body referencing a SAME-CAPABILITY sibling (any kind) passes the FV law", async () => {
    const env = await freshEnv();
    const cap = EnvCapability.define("test/define-fv-ok", {
      symbols: (symbol, z) => {
        const helper = symbol.rosetta`fv-helper: identity`(
          { input: [z.number], output: [z.number] },
          function (this: CallCtx, n: number) {
            return n;
          },
        );
        const uses = symbol.define`fv-uses: calls its own capability's sibling`(
          { input: [z.number], output: [z.number] },
          `(lambda (n) (fv-helper n))`,
        );
        return { "fv-helper": helper, "fv-uses": uses };
      },
    });
    await expect(applyCapability(env, [cap])).resolves.not.toThrow();
  });

  it("SPECIAL_FORMS/KEYWORD_SYNTAX (if/lambda/let/…) are an unconditional baseline — never a drift-door false positive", async () => {
    const env = await freshEnv();
    // Only `if`/`let`/`lambda` (special forms) + the param + literals — no external
    // ops (`>`/`*`/…) at all, so this ISOLATES the keyword baseline specifically.
    const cap = EnvCapability.define("test/define-keyword-baseline", {
      symbols: (symbol, z) => ({
        "control-flow": symbol.define`control-flow: uses if/let, no deps declared`(
          { input: [z.number], output: [z.number] },
          `(lambda (n) (if #t (let ((doubled n)) doubled) 0))`,
        ),
      }),
    });
    await expect(applyCapability(env, [cap])).resolves.not.toThrow();
  });

  // PRE-H2 machinery fix wave — gap (1): `car`/`cdr` (the whole `c[ad]+r` family) are
  // NOT a capability-declared export anywhere (`env/r7rs/lists.ts`'s header: "served
  // by a resolver, not this pack") — synthesized by a KERNEL-level fallback
  // (`eval/Resolver.ts`'s `cxrUnfold`), never registered as a per-capability
  // `ResolverSpec`, so `resolverAnswers`'s pure-resolver probe can never see it. The
  // fix recognizes the same `CXR_RE` pattern directly in the bake allowlist (a local
  // copy of the regex `static-validation/vocabulary.ts` and `eval/Resolver.ts`
  // already carry). Before the fix, EVERY row below threw `DefineLocalityError`
  // unconditionally.
  it("a body referencing bare car/cdr (the resolver-synth cxr family) bakes clean — no ResolverSpec, no deps declared", async () => {
    const env = await freshEnv();
    const cap = EnvCapability.define("test/define-cxr-car", {
      symbols: (symbol, z) => ({
        "first-of-pair": symbol.define`first-of-pair: bare car, no deps`(
          { input: [z.schemeValue], output: [z.schemeValue] },
          `(lambda (p) (car p))`,
        ),
      }),
    });
    await expect(applyCapability(env, [cap])).resolves.not.toThrow();
  });

  it("a body referencing a longer cxr-family name (bare cadr) also bakes clean", async () => {
    const env = await freshEnv();
    const cap = EnvCapability.define("test/define-cxr-cadr", {
      symbols: (symbol, z) => ({
        "second-of-pair": symbol.define`second-of-pair: bare cadr, no deps`(
          { input: [z.schemeValue], output: [z.schemeValue] },
          `(lambda (p) (cadr p))`,
        ),
      }),
    });
    await expect(applyCapability(env, [cap])).resolves.not.toThrow();
  });

  it("a name that merely LOOKS cxr-shaped but isn't a real c[ad]+r spelling still drift-doors", async () => {
    const env = await freshEnv();
    // "cars" fails CXR_RE (trailing non-a/d before the final r) — must NOT be
    // over-forgiven by the new allowlist branch.
    const cap = EnvCapability.define("test/define-cxr-lookalike", {
      symbols: (symbol, z) => ({
        "bad-cxr-lookalike": symbol.define`bad-cxr-lookalike: "cars" is not a real cxr name`(z.schemeValue, `cars`),
      }),
    });
    await expect(applyCapability(env, [cap])).rejects.toThrow(DefineLocalityError);
  });
});

describe("symbol.define — §2.3's eager-forward-reference door", () => {
  it("an EAGER (non-lambda) RHS referencing a LATER-declared sibling throws DefineForwardReferenceError", async () => {
    const env = await freshEnv();
    const cap = EnvCapability.define("test/define-forward-ref", {
      symbols: (symbol, z) => {
        const early = symbol.define`early-eager: eagerly references a LATER sibling`(z.number, `later-sibling`);
        const later = symbol.define`later-sibling: an eager constant`(z.number, `5`);
        return { "early-eager": early, "later-sibling": later };
      },
    });
    await expect(applyCapability(env, [cap])).rejects.toThrow(DefineForwardReferenceError);
  });

  it("a LAMBDA body referencing a LATER sibling is legal — it late-binds at CALL time, not bake", async () => {
    const env = await freshEnv();
    const cap = EnvCapability.define("test/define-late-bind", {
      symbols: (symbol, z) => {
        const early = symbol.define`late-binder: a lambda referencing a LATER sibling`(
          { input: [], output: [z.number] },
          `(lambda () (later-value))`,
        );
        const later = symbol.define`later-value: a 0-ary procedure declared AFTER late-binder`(
          { input: [], output: [z.number] },
          `(lambda () 7)`,
        );
        return { "late-binder": early, "later-value": later };
      },
    });
    await applyCapability(env, [cap]);
    const [result] = await execOverFrame(`(late-binder)`, { env });
    expect(result).toBe(7);
  });
});

describe("symbol.define — §1.4 derived provenanceMeta, defineTemplateForm, & ContractPurityError drift door", () => {
  it("a fixpoint-closed (port-free) pure body derives PURE_PIPE_META and no defineTemplateForm", async () => {
    const env = await freshEnv();
    const cap = EnvCapability.define("test/define-derived-pipe", {
      symbols: (symbol, z) => ({
        "pure-thing": symbol.define`pure-thing: a pure lambda, no ports`(
          { input: [z.number], output: [z.pipe(z.number)], effectful: false },
          `(lambda (n) n)`,
        ),
      }),
    });
    await applyCapability(env, [cap]);
    const proc = env.get("pure-thing") as ANativeProcedure;
    expect(proc.provenanceMeta).toEqual(PURE_PIPE_META);
    expect(proc.defineTemplateForm).toBeUndefined();
  });

  it("a non-pure body reaching a port attaches defineTemplateForm and compiles to a DefineTemplate in WireframeProgram.templates", async () => {
    const env = await freshEnv();
    const cap = EnvCapability.define("test/define-derived-template", {
      symbols: (symbol, z) => {
        const mint = symbol.rosetta`mint-source: a source rosetta`(
          { input: [], output: [z.number] },
          function (this: CallCtx) {
            return 99;
          },
        );
        const wraps = symbol.define`wraps-source: reaches a port through mint-source`(
          { input: [], output: [z.number] },
          `(lambda () (mint-source))`,
        );
        return { "mint-source": mint, "wraps-source": wraps };
      },
    });
    await applyCapability(env, [cap]);
    const proc = env.get("wraps-source") as ANativeProcedure & { provenanceMeta?: SymbolProvenanceMeta };
    expect(proc.defineTemplateForm).toBeDefined();
    expect(proc.provenanceMeta?.effectful).toBe(true);

    const forms = await parse(`(wraps-source)`);
    const program = buildWireframe(forms, {
      classifier: classifierFromEnv(env),
      defineFormOf: (op) => (env.get(op, { throwError: false }) as ANativeProcedure | undefined)?.defineTemplateForm,
      isBaseName: () => false,
    });
    expect(program.templates.has("wraps-source")).toBe(true);
    expect(program.main.nodes.some((n) => n.kind === "template-ref" && n.name === "wraps-source")).toBe(true);
    expect(program.main.nodes.some((n) => n.kind === "opaque")).toBe(false);
  });

  it("declaring effectful: false or z.pipe when body reaches a port throws ContractPurityError", async () => {
    const env = await freshEnv();
    const cap = EnvCapability.define("test/define-role-drift", {
      symbols: (symbol, z) => {
        const mint = symbol.rosetta`mint-source-2: a source rosetta`(
          { input: [], output: [z.number] },
          function (this: CallCtx) {
            return 1;
          },
        );
        const liarPipe = symbol.define`liar-pipe: declares z.pipe + effectful: false but body reaches a port`(
          { input: [], output: [z.pipe(z.number)], effectful: false },
          `(lambda () (mint-source-2))`,
        );
        return { "mint-source-2": mint, "liar-pipe": liarPipe };
      },
    });
    await expect(applyCapability(env, [cap])).rejects.toThrow(ContractPurityError);

    const env2 = await freshEnv();
    const capPipeOnly = EnvCapability.define("test/define-pipe-drift", {
      symbols: (symbol, z) => {
        const mint = symbol.rosetta`mint-source-3: a source rosetta`(
          { input: [], output: [z.number] },
          function (this: CallCtx) {
            return 1;
          },
        );
        const liarPipe = symbol.define`liar-pipe-2: declares z.pipe but body reaches a port`(
          { input: [], output: [z.pipe(z.number)] },
          `(lambda () (mint-source-3))`,
        );
        return { "mint-source-3": mint, "liar-pipe-2": liarPipe };
      },
    });
    await expect(applyCapability(env2, [capPipeOnly])).rejects.toThrow(ContractPurityError);
  });

  it("an honest pure declaration (effectful: false + z.pipe) is a legal no-op (no drift door)", async () => {
    const env = await freshEnv();
    const cap = EnvCapability.define("test/define-role-honest", {
      symbols: (symbol, z) => ({
        "honest-pipe": symbol.define`honest-pipe: declares pure pipe and IS pure`(
          { input: [z.number], output: [z.pipe(z.number)], effectful: false },
          `(lambda (n) n)`,
        ),
      }),
    });
    await expect(applyCapability(env, [cap])).resolves.not.toThrow();
  });
});

describe("symbol.defineSyntax — macro binds + expands (§1.5)", () => {
  it("a fexpr-shaped defineSyntax binds a working macro that expands at the call site", async () => {
    const env = await freshEnv();
    // `my-twice`: (my-twice EXPR) → (begin EXPR EXPR) — the UNEVALUATED expr form is
    // bound to the closure's own `expr` param, fexpr-style. Observing "expanded to
    // TWO calls" needs a side effect arrival's pure-dataflow invariant omits at the
    // SCHEME level (`set!` is doored) — a rosetta counter mutates in JS-land instead,
    // invisible to (and unrestricted by) that invariant.
    let calls = 0;
    const cap = EnvCapability.define("test/define-syntax-basic", {
      symbols: (symbol, z) => {
        const bump = symbol.rosetta`bump!: JS-side call counter`(
          { input: [], output: [z.number] },
          function (this: CallCtx) {
            return ++calls;
          },
        );
        const myTwice = symbol.defineSyntax`my-twice: expands to (begin expr expr)`(
          "(lambda (expr) `(begin ,expr ,expr))",
        );
        return { "bump!": bump, "my-twice": myTwice };
      },
    });
    await applyCapability(env, [cap]);

    const [result] = await execOverFrame(`(my-twice (bump!))`, { env });
    expect(calls).toBe(2); // the macro expanded to TWO calls, not one
    expect(result).toBe(2); // (begin 1 2) → the LAST call's value
  });

  it('the DEFAULT macroAttribute is "opaque"; an explicit one round-trips on the baked def', () => {
    const def = symbol.defineSyntax`plain: default attribute`("(lambda (x) x)");
    expect(def.macroAttribute).toBe("opaque");
    const binder = symbol.defineSyntax`receive-like: a binder macro`("(lambda (formals expr) expr)", {
      macroAttribute: "binder",
    });
    expect(binder.macroAttribute).toBe("binder");
  });
});
