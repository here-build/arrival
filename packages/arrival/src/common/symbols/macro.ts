// symbol.macro — raw JS Macro/Syntax transformer bound as-is.
// docs/environments.md §SYMBOL-KINDS; preludeOnly is §PRELUDE.

import { Macro } from "../../eval/Macro.js";
import { parseNameDoc, type MacroSymbolDef, type MetadataRecord } from "./_bake.js";

export interface MacroFactoryOptions {
  /** Assembly-time-only binding — see MacroSymbolDef.preludeOnly. */
  readonly preludeOnly?: boolean;
  readonly metadata?: MetadataRecord;
}

/** Non-evaluating macro: name:doc template + transformer. Optional preludeOnly/metadata. */
export function macro(tpl: TemplateStringsArray, ...sub: unknown[]) {
  const { name, doc } = parseNameDoc(tpl, sub);
  return (fn: ConstructorParameters<typeof Macro>[1], opts?: MacroFactoryOptions): MacroSymbolDef => {
    const mac = new Macro(name, fn);
    const def: MacroSymbolDef = {
      kind: "macro",
      name,
      ...(doc === undefined ? {} : { doc }),
      macro: mac,
      preludeOnly: opts?.preludeOnly,
      ...(opts?.metadata === undefined ? {} : { metadata: opts.metadata }),
    };
    Object.defineProperty(mac, "contract", {
      value: def,
      writable: false,
      enumerable: false,
      configurable: false,
    });
    return def;
  };
}
