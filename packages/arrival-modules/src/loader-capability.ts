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
import { EnvCapability, type EvalTap, type RunContext, z } from "@here.build/arrival";
import { datumToSchemeSource, getCapabilityResources, rustExecInFrameOf } from "@here.build/arrival/host-internals";
import { theVoid } from "@here.build/arrival/reflect-internals";
import invariant from "tiny-invariant";

import { RequireCycleError, RequireResolverError } from "./errors.js";
import { lookupExtensionResolverIn, registerExtensionIn, type ExtensionResolverRegistry } from "./loader-extensions.js";
import {
  contentsToText,
  dataToScheme,
  dirOf,
  type FsReadLike,
  isBuiltinScmHandler,
  type Loader,
  makeFsLoader,
  pickHandler,
  type SchemeVal,
} from "./loader.js";

/** Structural surface of `RustExecSession` needed to execute `.scm` / eval modules natively
 *  inside the Rust Wasm VM without importing `wasm-host` at runtime. */
export interface RustExecFrameHost {
  execInFrame(code: string): Promise<unknown[]>;
}

const isRustExecFrameHost = (v: unknown): v is RustExecFrameHost =>
  v !== null && typeof v === "object" && typeof (v as RustExecFrameHost).execInFrame === "function";

type ExecInFrameFn = (source: string, opts?: { boxedResults?: boolean; sitePrefix?: string }) => Promise<unknown[]>;

function encodeSchemeLiteral(contents: string | Uint8Array): string {
  if (typeof contents === "string") {
    let out = '"';
    for (let i = 0; i < contents.length; i++) {
      const code = contents.codePointAt(i)!;
      if (code > 0xff_ff) i++;
      switch (code) {
        case 0x22:
          out += String.raw`\"`;
          break;
        case 0x5c:
          out += "\\\\";
          break;
        case 0x0a:
          out += String.raw`\n`;
          break;
        case 0x0d:
          out += String.raw`\r`;
          break;
        case 0x09:
          out += String.raw`\t`;
          break;
        default:
          out += code < 0x20 || code === 0x7f ? String.raw`\x${code.toString(16)};` : String.fromCodePoint(code);
      }
    }
    return `${out}"`;
  }
  return `#u8(${[...contents].join(" ")})`;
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

const isFsReadLike = (v: unknown): v is FsReadLike =>
  v !== null && typeof v === "object" && typeof (v as FsReadLike).readFile === "function";

const isLoader = (v: unknown): v is Loader =>
  v !== null &&
  typeof v === "object" &&
  typeof (v as Loader).resolve === "function" &&
  typeof (v as Loader).read === "function" &&
  (v as Loader).resolvers instanceof Map;

interface RequireBranchFrame {
  readonly dir: string;
  readonly chain: readonly string[];
}

interface BranchStore {
  getStore(): RequireBranchFrame | undefined;
  run<T>(store: RequireBranchFrame, fn: () => Promise<T>): Promise<T>;
}

function createBranchStore(): BranchStore | undefined {
  const proc = (globalThis as { process?: { getBuiltinModule?: (id: string) => unknown } }).process;
  const mod = proc?.getBuiltinModule?.("node:async_hooks") as { AsyncLocalStorage?: new () => BranchStore } | undefined;
  return mod?.AsyncLocalStorage ? new mod.AsyncLocalStorage() : undefined;
}

/** Single-flight module cache for a RunContext. Branch-specific `dir` and `chain`
 *  ride immutably on `AsyncLocalStorage` (when available) or `frameStack` fallback so
 *  concurrent requires across different directories never overwrite each other or trigger false cycles. */
interface RequireSession {
  /** Each resolved path loads EXACTLY ONCE; sequential repeats and concurrent siblings
   *  await that one promise. */
  readonly inflight: Map<string, Promise<unknown>>;
  /** Initial directory from capability configuration (`dirname ?? ""`). */
  readonly rootDir: string;
  /** LIFO branch frame stack fallback for environments without `AsyncLocalStorage`. */
  readonly frameStack: RequireBranchFrame[];
  /** Per-async-branch frame store when running in Node/Workers with `node:async_hooks`. */
  readonly branchStore: BranchStore | undefined;
}

/** Per-RunContext resources bag for every loader verb. Built once per run. */
interface LoaderRunResources {
  readonly session: RequireSession;
  /** Derived once per run (`loader` wins over `fs`-derived). `undefined` only when neither
   *  armed — unreachable from require (requiresConfig door gates at bind). */
  readonly loader: Loader | undefined;
  /** File-suffix → resolver-verb-name. Fresh empty per run; populated ONLY from a prelude
   *  via `require/register-extension` (preludeOnly — post-prelude registration impossible). */
  readonly extensionResolvers: ExtensionResolverRegistry;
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
export const arrivalLoaderCapability: EnvCapability = EnvCapability.define("arrival/loader", {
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
    /** @deprecated Dynamic mid-run `(require/extension …)` is no longer supported; pass extension
     *  capabilities in the host `capabilities` list instead. Retained on config for TS compatibility. */
    extensionRegistry: z
      .custom<ReadonlyMap<string, unknown>>((v) => v instanceof Map, "extensionRegistry must be a Map")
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
   *  and per-run extension-resolver map. */
  resources: (config): LoaderRunResources => {
    const slice = (config ?? {}) as LoaderConfigSlice;
    const { fs, loader } = slice;
    return {
      session: {
        inflight: new Map(),
        rootDir: slice.dirname ?? "",
        frameStack: [],
        branchStore: createBranchStore(),
      },
      loader: loader ?? (fs ? makeFsLoader(fs) : undefined),
      extensionResolvers: new Map(),
      async [Symbol.asyncDispose](): Promise<void> {},
    };
  },
  // Flipped form: symbol record STATIC — every verb always enumerated; config-gating via
  // requiresConfig; impls read this.configuration/this.resources at dispatch.
  symbols: (symbol) => {
    return {
      "%require/register-extension!":
        symbol.rosetta`%require/register-extension!: registers a file suffix resolver name in this run's loader registry`(
          {
            input: [z.string, z.foldName],
            output: [],
            preludeOnly: true,
          },
          function (suffix, resolverName) {
            const resources = this.resources as LoaderRunResources | undefined;
            const registry = resources === undefined ? loaderRegistryOf(this.runCtx) : resources.extensionResolvers;
            registerExtensionIn(registry, suffix, resolverName);
          },
        ),
      "require/register-extension":
        symbol.defineSyntax`require/register-extension: register a file-suffix resolver name during prelude`(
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
            const { execInFrame: cfgExecInFrame, rustSession } = this.configuration as LoaderConfigSlice;
            const execInFrameFn =
              cfgExecInFrame ??
              (rustSession === undefined ? undefined : (source: string) => rustSession.execInFrame(source)) ??
              rustExecInFrameOf(this.runCtx);

            if (execInFrameFn !== undefined && this.resolver === undefined) {
              const { inflight, rootDir, frameStack, branchStore } = session;
              const frame: RequireBranchFrame = branchStore?.getStore() ??
                frameStack.at(-1) ?? { dir: rootDir, chain: [] };
              const runWithFrame = async <T>(nextFrame: RequireBranchFrame, fn: () => Promise<T>): Promise<T> => {
                if (branchStore !== undefined) {
                  return branchStore.run(nextFrame, fn);
                }
                frameStack.push(nextFrame);
                try {
                  return await fn();
                } finally {
                  frameStack.pop();
                }
              };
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
                  await runWithFrame({ dir: dirOf(path), chain: [...frame.chain, path] }, () =>
                    execInFrameFn(source, { sitePrefix: `mod:${path}:` }),
                  );
                  return theVoid;
                }

                const result = await handler.resolve(contents, { path });
                if (result.kind === "value") {
                  // Preserve list/dict parity across .json/.ndjson/.yaml/.toml on auto-attached Rust sessions;
                  // explicit `cfgExecInFrame`/`rustSession` callers (e.g. rust-loader.test.ts) keep raw JS arrays.
                  return cfgExecInFrame === undefined && rustSession === undefined
                    ? dataToScheme(result.value)
                    : result.value;
                }
                const source =
                  result.source ??
                  (Array.isArray(result.forms) && result.forms.length > 0
                    ? result.forms.map((form) => datumToSchemeSource(form)).join("\n")
                    : undefined);
                if (source === undefined) {
                  throw new Error(
                    `require: custom ${result.kind} handler for "${path}" must include \`source\` when running inside RustExecSession.`,
                  );
                }
                const isLoad = result.kind === "load";
                return runWithFrame(
                  {
                    dir: dirOf(path),
                    chain: isLoad ? [...frame.chain, path] : frame.chain,
                  },
                  async () => {
                    const values = await execInFrameFn(source, { boxedResults: !isLoad });
                    return isLoad ? theVoid : values.at(-1);
                  },
                );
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

            throw new Error(
              "require: the legacy TS evaluator has been removed; run inside RustExecSession or supply `execInFrame` / `rustSession` in loader config.",
            );
          },
        ),

      "require/extension": symbol.notImplemented`require/extension: mid-run dynamic extension loading is not supported in the Rust/Wasm runtime — declare extension capabilities (e.g. arrivalYamlCapability, arrivalTomlCapability, arrivalHandlebarsCapability) in the host capabilities list before execution instead`,
    };
  },
});
