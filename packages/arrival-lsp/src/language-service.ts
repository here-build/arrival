// Node entry. Supplies disk prelude + direct `typescript` package libs
// (fs + strip). Keeps the exact same "empty barrel" world as the browser path.

import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";

import { getPreludeFiles } from "@here.build/arrival-internals-types-prelude";

import {
  createSchemeLanguageServiceCore,
  type SchemeLanguageService,
  type SchemeLanguageServiceOptions,
} from "./service-core.js";
import { stripLibFiles } from "./ts-lib-strip.js";
import { TS_LIB_RAW } from "./ts-libs-raw.generated.js";
import { TS_DEFAULT_LIB, TS_LIB_FILE_NAMES } from "./ts-libs.generated.js";

export type {
  SchemeDiagnostic,
  SchemeQuickInfo,
  SchemeClassifiedSpan,
  SchemeCompletionEntry,
  SchemeRichCompletion,
  SchemeCompletionContext,
  SchemeDefinition,
  SchemeLanguageService,
  SchemeLanguageServiceOptions,
  ServiceEnvironment,
} from "./service-core.js";
export { createSchemeLanguageServiceCore, schemeifyTsText } from "./service-core.js";

// Prefer installed `@typescript/typescript-wasip1-wasm/lib` (fs + strip) when present,
// and fall back cleanly to the bundled `TS_LIB_RAW` when the optional peer dep is absent.
function loadNodeTsLibFiles(): readonly (readonly [string, string])[] {
  try {
    const require = createRequire(import.meta.url);
    const tsLibDir = path.dirname(require.resolve("@typescript/typescript-wasip1-wasm/lib/libFiles.json"));
    return stripLibFiles(TS_LIB_FILE_NAMES, (name) => readFileSync(path.join(tsLibDir, name), "utf8"));
  } catch {
    return stripLibFiles(TS_LIB_FILE_NAMES, (name) => {
      const raw = TS_LIB_RAW[name];
      if (raw === undefined) {
        throw new Error(`[arrival-lsp] missing bundled ?raw for ${name} (fix: pnpm generate:bundles)`);
      }
      return raw;
    });
  }
}

const TS_LIB_FILES = loadNodeTsLibFiles();

export function createSchemeLanguageService(opts?: SchemeLanguageServiceOptions): SchemeLanguageService {
  return createSchemeLanguageServiceCore(
    {
      rootFiles: getPreludeFiles(),
      supportFiles: new Map(TS_LIB_FILES),
      getDefaultLibFileName: () => TS_DEFAULT_LIB,
    },
    opts,
  );
}
