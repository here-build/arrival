// toml — the `.toml` file-type resolver as an opt-in capability.
//
// The twin of `ext-yaml.ts` (see its header for the whole story — the
// dep-isolation split AND the lost-in-translation recovery): this capability
// OWNS the `smol-toml` parser (optional peer), registers `.toml` by name at
// bootstrap, and returns the parse as a dict so a `.toml` require yields the
// same shape as its `.json` twin.
import { EnvCapability } from "@here.build/arrival/capability";
import { parse as parseToml } from "smol-toml";

import { arrivalLoaderCapability } from "../loader-capability.js";
import { contentsToText, dataToScheme, normalizeToJson, valueToTsType, type ExtensionHandler } from "../loader.js";

/** Standalone `.toml` extension handler for host loaders and editor `resolveRequireType`. */
export const tomlExtensionHandler: ExtensionHandler = {
  resolve: (contents) => ({
    kind: "value",
    value: normalizeToJson(parseToml(contentsToText(contents))),
  }),
  type: (source) => {
    try {
      return valueToTsType(normalizeToJson(parseToml(source)));
    } catch {
      return null;
    }
  },
};

export const arrivalTomlCapability = EnvCapability.define("toml", {
  // Loader first in C3: prelude calls require/register-extension (preludeOnly on loader).
  deps: [arrivalLoaderCapability],
  symbols: (symbol, z) => ({
    "toml/parse": symbol.native`toml/parse: parse .toml contents to Scheme data with .json parity`(
      { input: [z.union([z.string, z.bytevector])], output: [z.pipe(z.schemeValue)], effectful: false },
      function (contents) {
        return dataToScheme(normalizeToJson(parseToml(contentsToText(contents))));
      },
    ),
  }),
  // Bare symbol — `require/register-extension` is a MACRO (unevaluated resolver name).
  prelude: `(require/register-extension ".toml" toml/parse)`,
});
