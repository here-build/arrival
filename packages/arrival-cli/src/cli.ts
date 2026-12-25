#!/usr/bin/env node
/**
 * The `arrival` command — three verbs over the public exec surface:
 *
 *   arrival run <file.scm>    parse + expand static `(require …)` → whole-program
 *                             static validation (`validateSource` / `staticValidation: "on"`)
 *                             → execute with the loader capability rooted at the file's dir,
 *                             budgets bounded; one printed value per top-level form.
 *   arrival repl              persistent-scope readline session (see repl.ts).
 *   arrival check <file.scm>  the validation pass ALONE — statically expands `.scm`
 *                             `(require …)` chains, emits the complete Diagnostic list,
 *                             exit 1 iff any error-tier diagnostic; NOTHING evaluates.
 */
import { readFile } from "node:fs/promises";
import path from "node:path";
import { parseArgs } from "node:util";

import { disposeRunContext, exec, type EnvCapability } from "@here.build/arrival";
import { StaticValidationError, validateSource } from "@here.build/arrival/lsp-internals";
import { flushEmission, parseProgram, SigmaStore } from "@here.build/arrival/provenance";
import { arrivalLoaderCapability } from "@here.build/arrival-modules";

import { armCapabilities, type ArmedCapabilities } from "./capabilities.js";
import { readOwnVersion } from "./greeting.js";
import { resolveOutputMode, type OutputMode } from "./output-mode.js";
import { repl } from "./repl.js";
import { formDetailFromSigma, renderFormDetail } from "./form-detail.js";
import { exportRunFromSigma } from "./run-export.js";
import { renderRunOutline } from "./run-outline.js";
import { runViewFromSigma, type SigmaRunViewInput } from "./run-view.js";
import { expandStaticRequires } from "./static-require.js";
import { attuneTerminal, paint, streamColorMode, type ColorMode } from "./tints.js";
import { budgets, loaderSession, paintDiagnostic, printError, printValue } from "./session.js";

const USAGE = `usage: arrival <command>

  arrival run <file.scm>    validate, then execute (require-root = the file's dir)
                            prints each non-define top-level form's value as s-expr
                            (subtle color on a TTY; plain when piped)
  arrival repl              interactive session (persistent defines, Ctrl-D exits)
  arrival check <file.scm> [more.scm …]
                            static diagnostics only — nothing is evaluated;
                            every file is checked, exit 1 if any has errors

options:
  --json                    (run) emit each form's value as JSON on stdout — one value
                            per line (NDJSON), for piping to jq and agent consumers.
                            Machine output is opt-in: default stdout stays s-expr.
  --outline                 (run) after the run, print a source-ordered outline of the
                            forms that executed to stderr — each with its state and its
                            invocation ×count (the dynamic multiplicity behind each form)
  --form <scope>            (run) drill into one form by its scopeId (head@line:col, from
                            --outline): its invocation aggregate, callers, sampled values
  --export                  (run) emit the run introspection as one versioned JSON object
                            on stdout (forms + counts + states + total invocations) — the
                            machine/agent contract; suppresses the normal value output
  --banner <kind>           (repl) greeting banner: quote | wordmark | off
  --sugarcoat               (repl) start with sugarcoat display lens enabled (default: scheme)
  --with <module>           arm a capability module (repeatable) — an npm package,
                            package subpath, or ./relative path exporting
                            EnvCapability instance(s)
  --config <file>           config file (default: ./arrival.config.ts|.json) —
                            { capabilities: [{ module, config? }…], config? }
  --banner quote|wordmark|off
                            (repl) splash at session start. Default: quote
                            (a shibboleth line, not a wordmark). ARRIVAL_BANNER
                            is the env equivalent.
  -h, --help                print this help and exit
  -v, --version             print the installed version and exit

environment:
  ARRIVAL_RUN_BUDGET_MS     wall-clock budget in ms   (default 300000)
  ARRIVAL_BANNER            quote (default) | wordmark | off
`;

async function readSource(file: string): Promise<string> {
  try {
    return await readFile(path.resolve(file), "utf8");
  } catch (error) {
    throw new Error(`arrival: cannot read ${file}: ${error instanceof Error ? error.message : String(error)}`);
  }
}

/** Color mode for the stderr inspection surfaces (outline / form detail): follows
 *  stderr's OWN isTTY (clig.dev per-stream rule) — a piped stderr stays uncolored. */
function stderrMode(): ColorMode {
  return streamColorMode(process.stderr.isTTY === true);
}

/** Color mode for check's stdout (diagnostics ARE the product). */
function stdoutMode(): ColorMode {
  return streamColorMode(process.stdout.isTTY === true);
}

/** Render the trace-free Σ run outline to stderr (never stdout — stdout is the program's values, kept
 *  clean for `| jq`). `absFile` (the run file's absolute path) lets each location become a clickable
 *  OSC 8 hyperlink on a colored terminal. */
function emitOutline(input: SigmaRunViewInput, absFile: string): void {
  const nodes = runViewFromSigma(input);
  if (nodes.length === 0) return;
  process.stderr.write(`\n— run outline: ${nodes.length} forms, ${input.mints.length} crossings —\n`);
  for (const line of renderRunOutline(nodes, stderrMode(), absFile)) process.stderr.write(`${line}\n`);
}

/** Drill down into one form (its `scopeId`, from `--outline`) — its aggregate, callers, and sampled
 *  crossing values, to stderr. `absFile` threads through the same as above. */
function emitFormDetail(input: SigmaRunViewInput, scope: string, absFile: string): void {
  process.stderr.write("\n");
  for (const line of renderFormDetail(formDetailFromSigma(input, scope), stderrMode(), absFile))
    process.stderr.write(`${line}\n`);
}

interface Inspect {
  readonly outline: boolean;
  readonly form?: string;
  /** `--export`: emit the run-introspection JSON contract to stdout, suppress values. */
  readonly export: boolean;
}

const CLI_REGION_ID = "arrival-cli-run";

async function runFile(file: string, mode: OutputMode, inspect: Inspect, armed?: ArmedCapabilities): Promise<number> {
  const source = await readSource(file);
  // Resolved once — the absolute path the inspection surfaces hyperlink into (OSC 8), not
  // re-derived per emit.
  const absFile = path.resolve(file);
  const inspecting = inspect.outline || inspect.form !== undefined || inspect.export;
  const sigma = inspecting ? new SigmaStore() : undefined;
  const emission = sigma?.emissionFor(CLI_REGION_ID, {
    templateHash: CLI_REGION_ID,
    ordinalPath: [0],
    regionEpoch: "0",
  });
  const parsed = inspecting ? await parseProgram(source) : undefined;
  try {
    let values: unknown[];
    const expansion = await expandStaticRequires(source, file);
    if (expansion.kind === "error") {
      throw new Error(expansion.message);
    }
    const useLoader = expansion.kind === "dynamic" || expansion.hasRequire;
    if (useLoader) {
      const rootDir = path.dirname(absFile);
      if (expansion.kind === "dynamic") {
        process.stderr.write(
          `${paint(`note: static validation skipped — ${expansion.reason}; runtime doors remain the backstop.`, "gutter", stderrMode())}\n`,
        );
      } else {
        const diagnostics = await validateSource(source, {
          program: expansion.program,
          capabilities: [arrivalLoaderCapability, ...(armed?.capabilities ?? [])],
          config: {
            ...armed?.config,
            fs: { readFile: (p: string) => readFile(path.resolve(rootDir, p), "utf8") },
            dirname: "",
          },
        });
        if (diagnostics.some((d) => d.severity === "error")) {
          throw new StaticValidationError(diagnostics);
        }
      }
      const { capabilities, config, runCtx, scope } = await loaderSession(
        rootDir,
        `arrival-file:${path.basename(file)}`,
        armed,
        emission,
      );
      try {
        values = await exec(source, {
          capabilities,
          config,
          runCtx,
          scope,
          ...budgets(),
          ...(parsed === undefined ? {} : { program: parsed }),
        });
      } finally {
        await disposeRunContext(runCtx);
      }
    } else {
      // THE CUT: default base, whole-program diagnostics before the first form fires.
      // Armed capabilities join the assembly (their declared symbols enter the
      // validation vocabulary; `staticValidation: "on"` lowers them with
      // `degradation: "doors"`, so a config-listed capability missing an optional
      // enabling key reports the causal "provide X" diagnostic). Unarmed runs keep
      // the byte-identical realm-default path.
      values = await exec(source, {
        ...budgets(),
        staticValidation: "on",
        ...(parsed === undefined ? {} : { program: parsed }),
        ...(emission === undefined ? {} : { emission }),
        ...(armed === undefined ? {} : { capabilities: armed.capabilities, config: armed.config }),
      });
    }
    if (sigma !== undefined && emission !== undefined && parsed !== undefined) {
      await flushEmission(emission);
      const mints = await sigma.readMintsByCoordinate(CLI_REGION_ID);
      const viewInput: SigmaRunViewInput = { forms: parsed.forms, mints };
      if (inspect.export) {
        process.stdout.write(`${JSON.stringify(exportRunFromSigma(viewInput))}\n`);
      } else {
        for (const v of values) printValue(v, mode);
        emitInspection(viewInput, inspect, absFile);
      }
    } else {
      for (const v of values) printValue(v, mode);
    }
    return 0;
  } catch (error) {
    printError(error);
    if (sigma !== undefined && emission !== undefined && parsed !== undefined) {
      await flushEmission(emission);
      const mints = await sigma.readMintsByCoordinate(CLI_REGION_ID);
      const viewInput: SigmaRunViewInput = { forms: parsed.forms, mints, failed: true };
      if (inspect.export) process.stdout.write(`${JSON.stringify(exportRunFromSigma(viewInput))}\n`);
      else emitInspection(viewInput, inspect, absFile);
    }
    return 1;
  }
}

/** `--form` (drill into one form) takes precedence over `--outline` (the overview) when
 *  both are set — you asked for the specific thing. */
function emitInspection(input: SigmaRunViewInput, inspect: Inspect, absFile: string): void {
  if (inspect.form !== undefined) emitFormDetail(input, inspect.form, absFile);
  else if (inspect.outline) emitOutline(input, absFile);
}

async function checkFile(file: string, armed?: ArmedCapabilities): Promise<number> {
  const source = await readSource(file);
  const mode = stdoutMode();
  try {
    const expansion = await expandStaticRequires(source, file);
    if (expansion.kind === "error") {
      console.log(`${file}:`);
      const errText = `error: ${expansion.message}`;
      console.log(mode === "none" ? errText : paint(errText, "error", mode));
      console.log(paint("1 problem (1 error)", "gutter", mode));
      return 1;
    }
    if (expansion.kind === "dynamic") {
      const note = `note: static validation skipped — ${expansion.reason}; runtime doors remain the backstop.`;
      console.log(`${paint(note, "gutter", mode)}\n${file}: ${paint("skipped", "gutter", mode)}`);
      return 0;
    }

    const rootDir = path.dirname(path.resolve(file));
    const capabilities: readonly EnvCapability[] | undefined = expansion.hasRequire
      ? [...(armed?.capabilities ?? []), arrivalLoaderCapability]
      : armed?.capabilities;
    const config: Record<string, unknown> | undefined = expansion.hasRequire
      ? {
          ...armed?.config,
          fs: { readFile: (p: string) => readFile(path.resolve(rootDir, p), "utf8") },
          dirname: "",
        }
      : armed?.config;

    const diagnostics = await validateSource(source, {
      ...(expansion.hasRequire ? { program: expansion.program } : {}),
      ...(capabilities === undefined ? {} : { capabilities }),
      ...(config === undefined ? {} : { config }),
    });
    if (diagnostics.length === 0) {
      console.log(`${file}: ${paint("ok", "done", mode)}`);
      return 0;
    }
    console.log(`${file}:`); // per-file attribution — `check` accepts many files
    for (const d of diagnostics) console.log(paintDiagnostic(d, mode));
    const errors = diagnostics.filter((d) => d.severity === "error").length;
    const summary = `${diagnostics.length} problem${diagnostics.length === 1 ? "" : "s"} (${errors} error${errors === 1 ? "" : "s"})`;
    console.log(paint(summary, "gutter", mode));
    return errors > 0 ? 1 : 0;
  } catch (error) {
    printError(error); // reader/parse error — still a diagnostic outcome
    return 1;
  }
}

async function main(argv: string[]): Promise<number> {
  let values: {
    help?: boolean;
    version?: boolean;
    with?: string[];
    config?: string;
    json?: boolean;
    outline?: boolean;
    form?: string;
    export?: boolean;
    banner?: string;
    sugarcoat?: boolean;
  };
  let positionals: string[];
  try {
    ({ values, positionals } = parseArgs({
      args: argv,
      allowPositionals: true,
      options: {
        help: { type: "boolean", short: "h" },
        version: { type: "boolean", short: "v" },
        with: { type: "string", multiple: true },
        config: { type: "string" },
        json: { type: "boolean" },
        outline: { type: "boolean" },
        form: { type: "string" },
        export: { type: "boolean" },
        banner: { type: "string" },
        sugarcoat: { type: "boolean" },
      },
    }));
  } catch (error) {
    process.stderr.write(`arrival: ${error instanceof Error ? error.message : String(error)}\n${USAGE}`);
    return 2;
  }
  if (values.help === true) {
    process.stdout.write(USAGE);
    return 0;
  }
  if (values.version === true) {
    process.stdout.write(`${await readOwnVersion()}\n`);
    return 0;
  }
  const [command, ...files] = positionals;
  switch (command) {
    case "run": {
      const [file, ...extra] = files;
      if (file === undefined) {
        process.stderr.write(`arrival run: missing <file.scm>\n${USAGE}`);
        return 2;
      }
      if (extra.length > 0) {
        // Never silently drop a positional: a green run that "looked like" it ran the whole
        // list is the false positive `check` used to ship. One program per invocation —
        // compose multi-file programs with (require …) instead.
        process.stderr.write(
          `arrival run: takes exactly ONE <file.scm> — also got ${extra.join(", ")}.\n` +
            `Run each program in its own invocation, or fold them into one entry file with (require …).\n`,
        );
        return 2;
      }
      const mode = resolveOutputMode({
        stdoutIsTTY: process.stdout.isTTY === true,
        env: process.env,
        json: values.json === true,
      });
      const [armed] = await Promise.all([
        armCapabilities(values.with ?? [], values.config, process.cwd()),
        mode.color ? attuneTerminal() : Promise.resolve(),
      ]);
      return runFile(
        file,
        mode,
        { outline: values.outline === true, form: values.form, export: values.export === true },
        armed,
      );
    }
    case "check": {
      if (files.length === 0) {
        process.stderr.write(`arrival check: missing <file.scm>\n${USAGE}`);
        return 2;
      }
      const [armed] = await Promise.all([
        armCapabilities(values.with ?? [], values.config, process.cwd()),
        attuneTerminal(),
      ]);
      // EVERY file is checked (no fail-fast — CI wants the complete list), exit is the worst
      // per-file outcome: any error-tier diagnostic anywhere ⇒ 1.
      let worst = 0;
      for (const file of files) worst = Math.max(worst, await checkFile(file, armed));
      return worst;
    }
    case "repl": {
      const armed = await armCapabilities(values.with ?? [], values.config, process.cwd());
      return repl(armed, { banner: values.banner, sugarcoat: values.sugarcoat === true });
    }
    case undefined:
      process.stderr.write(USAGE);
      return 2;
    default:
      process.stderr.write(`arrival: unknown command ${JSON.stringify(command)}\n${USAGE}`);
      return 2;
  }
}

main(process.argv.slice(2)).then(
  (code) => {
    process.exitCode = code;
  },
  (error: unknown) => {
    printError(error);
    process.exitCode = 1;
  },
);
