/**
 * `arrival/handlebars` — opt-in EnvCapability that OWNS the handlebars dep
 * (env-quasi-packages: split to isolate an external dependency; optional peer).
 *
 * Import faces:
 *   • `.hbs` require → pretreat to scheme (import executable), not a dict
 *   • verbs: template/handlebars, handlebars/parse, handlebars/run
 *
 * Compiler: Contract.emit → RuntimeRef; RUNTIME_MANIFEST maps those symbols to
 * `@here.build/arrival-modules/handlebars/runtime` (the mercury reference example).
 */
import { EnvCapability, execExpr, parse, toJS, type SchemeValue } from "@here.build/arrival";
import { rustExecInFrameOf } from "@here.build/arrival/host-internals";
import { Call, type EmitRule, type R } from "@here.build/arrival/emit";

import { arrivalLoaderCapability } from "../loader-capability.js";
import { contentsToText, runResolverOf } from "../loader.js";
import { CompiledTemplate, compileTemplate, renderTemplateCall, runCompiledTemplate } from "./compile.js";
import { hbsContentsToSchemeSource } from "./scheme.js";

/** Emit as RuntimeRef(shim) — mercury materializes via RUNTIME_MANIFEST pkg rows. */
const runtimeEmit = (verb: string): EmitRule<R> => ({
  call: (args, ctx) => Call(ctx.runtime(verb), args),
});

export const arrivalHandlebarsCapability = EnvCapability.define("arrival/handlebars", {
  // Loader first in C3: prelude calls require/register-extension (preludeOnly on loader).
  deps: [arrivalLoaderCapability],
  symbols: (symbol, z) => ({
    "template/handlebars":
      symbol.rosetta`template/handlebars: renders a handlebars template source string against the given args`(
        {
          // `args` is genuinely runtime-shaped (any dict/array a caller hands the template) —
          // the rosetta escape hatch, not a real codec.
          input: [z.string, z.dynamic],
          type: "(source: string, args: unknown): string",
          output: [z.pipe(z.string)],
          effectful: false,
          emit: runtimeEmit("template/handlebars"),
        },
        function (source, args) {
          const a = toJS(args as SchemeValue);
          return renderTemplateCall(source, Array.isArray(a) ? a : [a]);
        },
      ),
    // Registered scheme verb: contents boxed, return IS the module value — a lambda
    // (CALLABLE RULE). Eval the pretreat here so require does not unwrap a JS bag.
    "ext/handlebars/resolve": symbol.native`ext/handlebars/resolve: pretreat .hbs to a scheme lambda`(
      { input: [z.union([z.string, z.bytevector])], output: [z.pipe(z.schemeValue)], effectful: false },
      async function (contents) {
        const execInFrameFn = rustExecInFrameOf(this.runCtx);
        if (execInFrameFn !== undefined) {
          const values = await execInFrameFn(hbsContentsToSchemeSource(contentsToText(contents)));
          return values.at(-1) as SchemeValue;
        }
        const resolver = runResolverOf(this, "ext/handlebars/resolve");
        const [form] = await parse(hbsContentsToSchemeSource(contentsToText(contents)));
        return execExpr(form, { resolver, runCtx: this.runCtx });
      },
    ),
    "handlebars/parse": symbol.rosetta`handlebars/parse: compiles a handlebars template source once (cached by source)`(
      {
        input: [z.string],
        output: [z.pipe(z.instance(CompiledTemplate))],
        effectful: false,
        type: "(source: string): CompiledTemplate",
        emit: runtimeEmit("handlebars/parse"),
      },
      function (source) {
        return compileTemplate(source);
      },
    ),
    "handlebars/run": symbol.rosetta`handlebars/run: renders a previously compiled handlebars template with args`(
      {
        input: [z.instance(CompiledTemplate), z.dynamic],
        output: [z.pipe(z.string)],
        effectful: false,
        type: "(compiled: CompiledTemplate, args: unknown): string",
        emit: runtimeEmit("handlebars/run"),
      },
      function (compiled, argsRaw) {
        const a = toJS(argsRaw as SchemeValue);
        return runCompiledTemplate(compiled, Array.isArray(a) ? a : [a]);
      },
    ),
  }),
  // Bare symbol — require/register-extension is a MACRO (unevaluated name).
  prelude: `(require/register-extension ".hbs" ext/handlebars/resolve)`,
});
