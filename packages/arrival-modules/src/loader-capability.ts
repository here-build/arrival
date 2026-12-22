// loader-capability — `arrivalLoaderCapability`: the module system as a plain
// EnvCapability, worked exemplar of docs/environments.md §LOADER.
// `(require …)` / `(require/extension …)` / `(require/register-extension …)` live here;
// per-run state on the capability's own axes (configuration + resources) — nothing
// wired imperatively, nothing pushed out through callbacks.
//
// Model (§LOADER):
//   • `fs` IS configuration; `require` is ALWAYS ENUMERATED, gated by `requiresConfig` —
//     without a derivable loader it binds a DoorProcedure naming `fs`/`loader` (static
//     "missing-configuration", not unbound variable)
//   • run state IS resources: single-flight require session (fresh bag per RunContext =
//     cache reset between runs) + per-live-env RuntimeAssembler (asyncDispose tears
//     extensions out at run teardown)
//   • `require/register-extension` is preludeOnly (must apply before preludes that call
//     it — last in root set / dep edge)
//
// Config consumed by `buildVocabulary` directly. Slice mirrors loader-facing fields of
// the session builder so the ONE shared config bag feeds this capability with no adapter
// (real structural zod checks; ignores the rest of the bag).
import { EnvCapability, execExpr, type EvalTap, type RunContext, type SchemeValue, z } from "@here.build/arrival";
import {
  AmbientRuntime,
  type AmbientValue,
  applyCallback,
  createRuntimeAssembler,
  ensurePreludeDefineFrame,
  expandProgram,
  type EnvPack,
  type EnvWithInternals,
  getCapabilityResources,
  HYGIENE_BINDINGS_KEY,
  is_applyable,
  isAmbientRuntime,
  type ResolvingAmbient,
  type RuntimeAssembler,
  rustExecInFrameOf,
} from "@here.build/arrival/host-internals";
import { ABytevector, AString, theVoid } from "@here.build/arrival/reflect-internals";
import invariant from "tiny-invariant";

import { RequireCycleError, RequireResolverError } from "./errors.js";
import {
  lookupExtensionResolverIn,
  registerExtensionIn,
  registerExtensionTransformer,
  type ExtensionResolverRegistry,
} from "./loader-extensions.js";
import {
  contentsToText,
  dataToScheme,
  dirOf,
  type FsReadLike,
  isBuiltinScmHandler,
  type Loader,
  makeFsLoader,
  pickHandler,
  type RunEnv,
  runEnvOf,
  runResolverOf,
  type SchemeVal,
} from "./loader.js";

/** Structural surface of `RustExecSession` needed to execute `.scm` / eval modules natively
 *  inside the Rust Wasm VM without importing `wasm-host` at runtime. */
export interface RustExecFrameHost {
  execInFrame(code: string): Promise<unknown[]>;
}

const isRustExecFrameHost = (v: unknown): v is RustExecFrameHost =>
  v !== null && typeof v === "object" && typeof (v as RustExecFrameHost).execInFrame === "function";

type ExecInFrameFn = (
  source: string,
  opts?: { boxedResults?: boolean; sitePrefix?: string },
) => Promise<unknown[]>;

function encodeSchemeLiteral(contents: string | Uint8Array): string {
  if (typeof contents === "string") {
    let out = '"';
    for (let i = 0; i < contents.length; i++) {
      const code = contents.codePointAt(i)!;
      if (code > 0xffff) i++;
      switch (code) {
        case 0x22:
          out += '\\"';
          break;
        case 0x5c:
          out += "\\\\";
          break;
        case 0x0a:
          out += "\\n";
          break;
        case 0x0d:
          out += "\\r";
          break;
        case 0x09:
          out += "\\t";
          break;
        default:
          out += code < 0x20 || code === 0x7f ? `\\x${code.toString(16)};` : String.fromCodePoint(code);
      }
    }
    return `${out}"`;
  }
  return `#u8(${Array.from(contents).join(" ")})`;
}

interface LoaderConfigSlice {
  fs?: FsReadLike;
  loader?: Loader;
  tap?: EvalTap;
  dirname?: string;
  execInFrame?: ExecInFrameFn;
  rustSession?: RustExecFrameHost;
}

function readModuleError(path: string, error: unknown): Error {
  const code =
    error !== null && typeof error === "object" && "code" in error && typeof error.code === "string"
      ? error.code
      : undefined;
  if (code === "ENOENT" || code === "EISDIR" || code === "EACCES" || code === "ENOTDIR") {
    return new Error(`require: cannot read "${path}" (${code})`);
  }
  return error instanceof Error ? error : new Error(String(error));
}

function annotateRequireChain(error: unknown, chain: readonly string[]): void {
  if (error !== null && typeof error === "object" && !("requireChain" in error)) {
    try {
      (error as { requireChain?: string[] }).requireChain = [...chain];
    } catch {
      /* frozen/sealed error — annotation is best-effort */
    }
  }
}

/** Resolve a `(require/extension :name)` argument to the bare extension name. A keyword
 *  (`:sql`) is a self-evaluating symbol (arrival's keyword-tagless-apply.md) that stringifies
 *  to its own name including the leading `:` — strip it; a bare string passes through
 *  unchanged (so `(require/extension "sql")` also works, though `:sql` is the intended,
 *  path-distinct surface). */
function extensionName(arg: unknown): string {
  return String(arg).replace(/^:/, "");
}

const isFsReadLike = (v: unknown): v is FsReadLike =>
  v !== null && typeof v === "object" && typeof (v as FsReadLike).readFile === "function";

const isLoader = (v: unknown): v is Loader =>
  v !== null &&
  typeof v === "object" &&
  typeof (v as Loader).resolve === "function" &&
  typeof (v as Loader).read === "function" &&
  (v as Loader).resolvers instanceof Map;

/** Per-branch require state key carried immutably on `Resolver.meta`. */
const REQUIRE_FRAME_KEY = Symbol.for("arrival-modules:require-frame");

interface RequireBranchFrame {
  readonly dir: string;
  readonly chain: readonly string[];
}

/** Single-flight module cache for a RunContext. Branch-specific `dir` and `chain`
 *  ride immutably on `Resolver.meta` so concurrent requires across different directories
 *  never overwrite each other or trigger false cycles. */
interface RequireSession {
  /** Each resolved path loads EXACTLY ONCE; sequential repeats and concurrent siblings
   *  await that one promise. */
  readonly inflight: Map<string, Promise<unknown>>;
  /** Initial directory from capability configuration (`dirname ?? ""`). */
  readonly rootDir: string;
  /** LIFO branch frame stack for re-entrant `RustExecSession.execInFrame` module loads
   *  (where `this.resolver` is absent and nested requires suspend sequentially on the VM stack). */
  readonly frameStack: RequireBranchFrame[];
}

/** Per-RunContext resources bag for every loader verb. Built once per run;
 *  `[Symbol.asyncDispose]` (assembler dispose) runs at RunContext teardown. */
interface LoaderRunResources {
  readonly session: RequireSession;
  /** Derived once per run (`loader` wins over `fs`-derived). `undefined` only when neither
   *  armed — unreachable from require (requiresConfig door gates at bind). */
  readonly loader: Loader | undefined;
  /** File-suffix → resolver-verb-name. Fresh empty per run; populated ONLY from a prelude
   *  via `require/register-extension` (preludeOnly — post-prelude registration impossible). */
  readonly extensionResolvers: ExtensionResolverRegistry;
  /** Per-live-env RuntimeAssembler for `(require/extension …)`. Lazy on first touch;
   *  idempotent per env identity. */
  getOrCreateAssembler(env: RunEnv): RuntimeAssembler<RunEnv>;
  [Symbol.asyncDispose](): Promise<void>;
}

/** Extension-resolver registry for a runCtx — ONE decision point for require's lookup and
 *  register-extension's write. vocabulary === undefined is an invariant violation (bare
 *  RunContext never went through a sanctioned exec entry). Lazy-spawns via
 *  getCapabilityResources — same cache a real dispatch's this.resources would hit. */
function loaderRegistryOf(runCtx: RunContext): ExtensionResolverRegistry {
  invariant(
    runCtx.vocabulary !== undefined,
    "loaderRegistryOf: runCtx carries no vocabulary — require was dispatched outside a sanctioned exec entry point.",
  );
  const resources = getCapabilityResources(runCtx, arrivalLoaderCapability) as LoaderRunResources;
  return resources.extensionResolvers;
}

// Explicit `<any, any>`: declaration-emit can't portably name the inferred config type
// without referencing internal AmbientRuntime across the package boundary. External use
// goes through exec({ capabilities, config }), generic-erased; symbols body still checked
// against real shapes at the define call site.
export const arrivalLoaderCapability = EnvCapability.define("arrival/loader", {
  configuration: {
    /** PRIMARY: the raw read-capable filesystem arming `(require …)`. The capability derives its own
     *  `Loader` from this (`makeFsLoader`) — no host `makeFsLoader` step. */
    fs: z.custom<FsReadLike>(isFsReadLike, "fs must expose readFile(path)").optional(),
    /** COMPAT: a pre-built `Loader` (WINS over `fs`) — the seam for a caller that injects CUSTOM
     *  resolvers into the table (`./yaml` / `./toml` handlers). */
    loader: z.custom<Loader>(isLoader, "loader must have resolve()/read()/resolvers:Map").optional(),
    tap: z
      .custom<EvalTap>(
        (v: unknown): v is EvalTap => v !== null && typeof v === "object" && typeof (v as EvalTap).enter === "function",
        "tap must implement EvalTap.enter()",
      )
      .optional(),
    /** Base dir for resolving relative `(require …)` — the entry module's dirname. Seeds the
     *  per-run session's initial `dirStack`. (`z.custom` + typeof, not `z.string()`: the
     *  scheme-zod `z.string` export is a scheme AString CODEC, not the plain JS-string schema.) */
    dirname: z.custom<string>((v) => typeof v === "string", "dirname must be a string").optional(),
    /** Host-armed registry of named extension packs for `(require/extension :name)`.
     *  Absent ⇒ the verb DOORS (its `requiresConfig` names this key — same static-gate posture
     *  as `require`'s own fs/loader door). */
    extensionRegistry: z
      .custom<ReadonlyMap<string, EnvPack<RunEnv>>>((v) => v instanceof Map, "extensionRegistry must be a Map")
      .optional(),
    /** Optional callback (`(source) => session.execInFrame(source)`) to execute `.scm` / eval
     *  modules natively inside `RustExecSession` without TS `AmbientRuntime`/`expandProgram`/`execExpr`. */
    execInFrame: z
      .custom<ExecInFrameFn>(
        (v: unknown): v is ExecInFrameFn => typeof v === "function",
        "execInFrame must be a function",
      )
      .optional(),
    /** Optional `RustExecSession` host object exposing `execInFrame(code)` (alternative to
     *  passing the `execInFrame` callback directly). */
    rustSession: z
      .custom<RustExecFrameHost>(isRustExecFrameHost, "rustSession must expose execInFrame(code)")
      .optional(),
  },
  /** One bag per RunContext (docs/execution.md §HERMETIC): session, config-derived loader,
   *  lazy per-env assembler — dispose tears runtime-applied extensions out. */
  resources: (config): LoaderRunResources => {
    const { fs, loader } = config as LoaderConfigSlice;
    let assembler: RuntimeAssembler<RunEnv> | undefined;
    let boundEnv: RunEnv | undefined;
    return {
      session: {
        inflight: new Map(),
        rootDir: (config as LoaderConfigSlice).dirname ?? "",
        frameStack: [],
      },
      loader: loader ?? (fs ? makeFsLoader(fs) : undefined),
      extensionResolvers: new Map(),
      getOrCreateAssembler(env: RunEnv): RuntimeAssembler<RunEnv> {
        if (assembler === undefined || boundEnv !== env) {
          assembler = createRuntimeAssembler(env);
          boundEnv = env;
        }
        return assembler;
      },
      async [Symbol.asyncDispose](): Promise<void> {
        await assembler?.dispose();
      },
    };
  },
  // Flipped form: symbol record STATIC — every verb always enumerated; config-gating via
  // requiresConfig; impls read this.configuration/this.resources at dispatch.
  symbols: (symbol) => {
    // Mid-run `require/extension` seed (TS live-frame path only — never emitted into the
    // capability symbol record so Rust/Wasm stays pure syntax-rules).
    const registerExtensionMidRun = symbol.macro`require/register-extension`(
      registerExtensionTransformer(loaderRegistryOf),
      { preludeOnly: true },
    );
    return {
      "%require/register-extension!": symbol.rosetta`%require/register-extension!: registers a file suffix resolver name in this run's loader registry`(
        {
          input: [z.string, z.foldName],
          output: [],
          preludeOnly: true,
        },
        function (suffix, resolverName) {
          const resources = this.resources as LoaderRunResources | undefined;
          const registry = resources !== undefined ? resources.extensionResolvers : loaderRegistryOf(this.runCtx);
          registerExtensionIn(registry, suffix, resolverName);
        },
      ),
      "require/register-extension": symbol.defineSyntax`require/register-extension: register a file-suffix resolver name during prelude`(
        `(syntax-rules () ((_ suffix resolver) (%require/register-extension! suffix 'resolver)))`,
        { preludeOnly: true },
      ),

      require:
        symbol.native`require: loads a module by specifier and returns its value or spills its defines into the environment`(
          {
            input: [z.schemeValue],
            output: [z.pipe(z.schemeValue)],
            effectful: false,
            // ANY-OF: callable with either fs or loader; both absent ⇒ DoorProcedure naming the pair.
            requiresConfig: [["fs", "loader"]],
          },
          // RAW-BOUND native, never rosetta-wrapped (§LOADER): no provenance mint on the return
          // (callable data born when the proc is INVOKED); no return marshal (eval-module scheme
          // lambda survives where jsToScheme would void it).
          //
          // Within a `.scm`, forms execExpr in order (R5RS load — define-macro before next expand).
          // Requires are NOT globally sequential — `(map …)` parallelizes, so same path can be
          // required concurrently; inflight cache shares one load (a flat Set would misread
          // siblings as a cycle). Cycles THROW (R7RS; spill model has no partial exports) —
          // only `.scm` load can require during its own eval; value/eval modules are leaves.
          async function (...args: unknown[]): Promise<SchemeVal> {
            const resources = this.resources as LoaderRunResources | undefined;
            invariant(
              resources !== undefined,
              "require: no run resources — dispatched outside a resource-armed RunContext.",
            );
            const { session, loader } = resources;
            // requiresConfig already gated both-absent at bind.
            invariant(
              loader !== undefined,
              "require: no loader derivable — the fs/loader door should have bound instead.",
            );
            const { tap, execInFrame: cfgExecInFrame, rustSession } = this.configuration as LoaderConfigSlice;
            const execInFrameFn =
              cfgExecInFrame ??
              (rustSession !== undefined ? (source: string) => rustSession.execInFrame(source) : undefined) ??
              rustExecInFrameOf(this.runCtx);

            if (execInFrameFn !== undefined && this.resolver === undefined) {
              const { inflight, rootDir, frameStack } = session;
              const frame: RequireBranchFrame = frameStack.at(-1) ?? { dir: rootDir, chain: [] };
              const path = await loader.resolve(String(args[0]), frame.dir);

              // Real cycle iff `path` is already an active ancestor on this branch's require chain.
              RequireCycleError.invariant(!frame.chain.includes(path), [...frame.chain, path]);
              const pending = inflight.get(path);
              if (pending) {
                return (await pending) as SchemeVal;
              }

              const load = (async (): Promise<unknown> => {
                let contents: string | Uint8Array;
                try {
                  contents = await loader.read(path);
                } catch (error) {
                  throw readModuleError(path, error);
                }
                const resolverName = lookupExtensionResolverIn(resources.extensionResolvers, path);
                if (resolverName !== undefined) {
                  const values = await execInFrameFn(`(${resolverName} ${encodeSchemeLiteral(contents)})`, {
                    boxedResults: true,
                  });
                  return values.at(-1);
                }
                const handler = pickHandler(path, loader.resolvers);
                RequireResolverError.invariant(handler !== undefined, "no-resolver", path);

                if (isBuiltinScmHandler(handler)) {
                  const source = contentsToText(contents);
                  frameStack.push({ dir: dirOf(path), chain: [...frame.chain, path] });
                  try {
                    await execInFrameFn(source, { sitePrefix: `mod:${path}:` });
                  } finally {
                    frameStack.pop();
                  }
                  return undefined;
                }

                const result = await handler.resolve(contents, { path });
                if (result.kind === "value") {
                  // Preserve list/dict parity across .json/.ndjson/.yaml/.toml on auto-attached Rust sessions;
                  // explicit `cfgExecInFrame`/`rustSession` callers (e.g. rust-loader.test.ts) keep raw JS arrays.
                  return cfgExecInFrame === undefined && rustSession === undefined
                    ? dataToScheme(result.value)
                    : result.value;
                }
                if (result.source === undefined) {
                  throw new Error(
                    `require: custom ${result.kind} handler for "${path}" must include \`source\` when running inside RustExecSession.`,
                  );
                }
                const isLoad = result.kind === "load";
                frameStack.push({
                  dir: dirOf(path),
                  chain: isLoad ? [...frame.chain, path] : frame.chain,
                });
                try {
                  const values = await execInFrameFn(result.source);
                  return isLoad ? undefined : values.at(-1);
                } finally {
                  frameStack.pop();
                }
              })();

              inflight.set(path, load);
              try {
                return (await load) as SchemeVal;
              } catch (error) {
                inflight.delete(path);
                annotateRequireChain(error, [...frame.chain, path]);
                throw error;
              }
            }

            const resolver = runResolverOf(this, "require");
            const { inflight, rootDir } = session;
            const frame = (resolver.meta?.get(REQUIRE_FRAME_KEY) as RequireBranchFrame | undefined) ?? {
              dir: rootDir,
              chain: [],
            };
            const specifierArg = args[0];
            const path = await loader.resolve(String(specifierArg), frame.dir);

            // Real cycle iff `path` is already an active ancestor on THIS branch's require chain.
            RequireCycleError.invariant(!frame.chain.includes(path), [...frame.chain, path]);
            const pending = inflight.get(path);
            if (pending) {
              return (await pending) as SchemeVal;
            }

            const load = (async (): Promise<SchemeValue> => {
              let contents: string | Uint8Array;
              try {
                contents = await loader.read(path);
              } catch (error) {
                throw readModuleError(path, error);
              }
              // Capability-registered suffix wins over builtin table. Registry stores NAME —
              // late-bound against THIS env (resource-armed resolver sees THIS env's resource).
              // Registered but unbound verb ⇒ fall through to builtin; missing handler IS the
              // scoping guarantee (must root the capability).
              const resolverName = lookupExtensionResolverIn(loaderRegistryOf(this.runCtx), path);
              const registered = resolverName === undefined ? undefined : resolver.lookup(resolverName);
              if (is_applyable(registered)) {
                // Scheme verb: contents boxed, return IS the module value (yaml/toml native
                // returns dataToScheme; handlebars native returns the pretreat lambda).
                const boxed = typeof contents === "string" ? new AString(contents) : new ABytevector(contents);
                return applyCallback(registered, [boxed], this);
              }
              const handler = pickHandler(path, loader.resolvers);
              RequireResolverError.invariant(handler !== undefined, "no-resolver", path);
              const result = await handler.resolve(contents, { path });

              let value: SchemeValue = theVoid;
              if (result.kind === "value") {
                // dataToScheme: arrays→lists, objects→member-readable. DATA only — JS function
                // would void (CALLABLE RULE, loader.ts); callables use kind:"eval" + scheme lambda.
                value = dataToScheme(result.value);
              } else {
                // load/eval: thread immutable branch frame on Resolver.meta so nested requires
                // see this module's directory and ancestry without racing sibling fibers.
                const isLoad = result.kind === "load";
                const baseModuleResolver = resolver.withMeta(REQUIRE_FRAME_KEY, {
                  dir: dirOf(path),
                  chain: isLoad ? [...frame.chain, path] : frame.chain,
                } satisfies RequireBranchFrame);
                const expanded = await expandProgram(result.forms, baseModuleResolver, this.runCtx, {
                  sitePrefix: `mod:${path}`,
                });
                const moduleResolver =
                  expanded.hygieneBindings.size > 0
                    ? baseModuleResolver.withMeta(HYGIENE_BINDINGS_KEY, expanded.hygieneBindings)
                    : baseModuleResolver;
                for (const form of expanded.forms) {
                  value = await execExpr(form, { resolver: moduleResolver, tap, runCtx: this.runCtx });
                }
                // load returns void singleton, not raw JS undefined.
                if (isLoad) value = theVoid;
              }
              return value;
            })();

            inflight.set(path, load);
            try {
              return (await load) as SchemeVal;
            } catch (error) {
              // Don't poison cache — drop so path can retry. Annotate requireChain (deepest
              // wins). Best-effort if frozen.
              inflight.delete(path);
              annotateRequireChain(error, [...frame.chain, path]);
              throw error;
            }
          },
        ),

      "require/extension":
        symbol.native`require/extension: applies a host-registered extension pack (by :name) to the current env`(
          {
            input: [z.schemeValue],
            output: [],
            effectful: false,
            // Absent registry ⇒ door naming extensionRegistry (same posture as require's fs/loader).
            requiresConfig: ["extensionRegistry"],
          },
          // RAW-BOUND (§LOADER). Applies pack via per-env RuntimeAssembler; returns void.
          // Mid-run scope shape (ruling 2026-08-13, audit B4): SEED child C' of the live
          // env carries register-extension + any preludeOnly binds (discarded — never
          // main-phase-resolvable); the pack's prelude TEXT evaluates against a child D'
          // of C', and D's OWN defines are copied into the run's persistent
          // prelude-define frame after apply — an extension's prelude defines ARE
          // main-phase bindings ("invocation survives, reference does not"; §PRELUDE).
          async function (...args: unknown[]): Promise<typeof theVoid> {
            const resources = this.resources as LoaderRunResources | undefined;
            invariant(
              resources !== undefined,
              "require/extension: no run resources — dispatched outside a resource-armed RunContext.",
            );
            const { extensionRegistry } = this.configuration as {
              extensionRegistry?: ReadonlyMap<string, EnvPack<RunEnv>>;
            };
            invariant(
              extensionRegistry !== undefined,
              "require/extension: no extensionRegistry — the config door should have bound instead.",
            );
            const env = runEnvOf(this, "require/extension");
            const name = extensionName(args[0]);
            const pack = extensionRegistry.get(name);
            RequireResolverError.invariant(pack !== undefined, "no-extension", name, [...extensionRegistry.keys()]);
            const assembler = resources.getOrCreateAssembler(env);
            // Discarded child, hand-bound (SchemeEnv has no write member) — env.child + env.bind.
            invariant(
              isAmbientRuntime(env),
              "require/extension: the run env is not an arrival AmbientRuntime — a mid-run prelude scope must be minted off a real frame to receive bindings.",
            );
            const preludeScope = env.child(`prelude/${name}`) as EnvWithInternals;
            preludeScope.bind("require/register-extension", registerExtensionMidRun.macro);
            // The eval child: pack prelude defines land HERE, apart from the seed binds.
            const preludeEvalScope = preludeScope.child(`prelude/${name}/defines`);
            await assembler.require(pack, {
              preludeScope: { set: (n, v) => preludeScope.bind(n, v as AmbientValue) },
              // through-unknown widen: assembler typed over structural RunEnv; frame is concrete.
              preludeEvalScope: preludeEvalScope as RunEnv & AmbientRuntime,
            });
            // Persist the pack's prelude defines into this run's define frame (own-record
            // read, sanctioned: list() is own names; values entered through `.bind`).
            const defines = ensurePreludeDefineFrame(this.runCtx) as EnvWithInternals<ResolvingAmbient>;
            for (const defineName of preludeEvalScope.list()) {
              defines.bind(defineName, preludeEvalScope.__env__[defineName]!);
            }
            return theVoid;
          },
        ),
    };
  },
});
