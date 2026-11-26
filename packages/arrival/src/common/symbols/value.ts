// symbol.value — host data constant bound by name (never a scheme call target).
// docs/environments.md §SYMBOL-KINDS.

import { parseNameDoc, type MetadataRecord, type ValueSymbolDef } from "./_bake.js";
import { jsToScheme } from "../../membrane/rosetta.js";
import { CONSTANT_CTX } from "../../run/RunContext.js";
import type { AmbientValue } from "../../env/AmbientRuntime.js";
import { schemeFalse, schemeTrue, type ABool } from "../../values/primitives/ABool.js";
import { ANil, nil } from "../../values/primitives/ANil.js";
import { ASymbol } from "../../values/primitives/ASymbol.js";
import { AVoid, theVoid } from "../../values/primitives/AVoid.js";

/** Honest return: AmbientValue minus bare host functions (jsToScheme mints an ARosettaProcedure). */
type NonCallableAmbientValue = Exclude<AmbientValue, (...args: any[]) => any>;

/** Never stamp a shared singleton in place (schemeTrue/schemeFalse/nil/theVoid/interned
 *  ASymbol): clone the singleton cleanly so two `symbol.value` declarations never collide
 *  or pollute every runtime singleton with a non-configurable `.contract`. */
function cloneSharedSingleton(boxed: AmbientValue): AmbientValue {
  if (boxed === schemeTrue || boxed === schemeFalse) {
    return (boxed as ABool).withProvenance((boxed as ABool).provenance);
  }
  if (boxed === nil) {
    return (boxed as ANil).withProvenance((boxed as ANil).provenance);
  }
  if (boxed === theVoid) {
    return (boxed as AVoid).withProvenance((boxed as AVoid).provenance);
  }
  if (
    boxed instanceof ASymbol &&
    !boxed.is_gensym() &&
    typeof boxed.__name__ === "string" &&
    new ASymbol(boxed.__name__) === boxed
  ) {
    return boxed.withProvenance(boxed.provenance);
  }
  return boxed;
}

/** Stamp def onto boxed's own `.contract` — non-enumerable, define-once (same slot every kind
 *  uses for contractOf / harvest presence).
 *  - Fresh box: stamp unconditionally (writable/configurable false).
 *  - Pre-boxed already contracted under same name: idempotent no-op.
 *  - Different name: throw — a value belongs to exactly one declaration.
 *  Primitive leaf (bigint) skips stamping — cannot carry a hidden property. */
function stampValueContract(boxed: unknown, def: ValueSymbolDef): void {
  if (typeof boxed !== "object" || boxed === null) return;
  const existing = (boxed as { contract?: unknown }).contract;
  if (existing === undefined) {
    Object.defineProperty(boxed, "contract", {
      value: def,
      writable: false,
      enumerable: false,
      configurable: false,
    });
    return;
  }
  const existingName = (existing as { name?: unknown }).name;
  if (existingName !== def.name) {
    throw new Error(
      `symbol.value\`${def.name}\`: this value is already contracted under a different name ` +
        `("${String(existingName)}") — a value belongs to exactly ONE declaration; declare a ` +
        `fresh value for "${def.name}" instead of reusing an already-declared one.`,
    );
  }
}

/** Raw value binding. Boxes at define time through jsToScheme; clones shared singletons; stamps .contract. */
export function value(
  tpl: TemplateStringsArray,
  ...sub: unknown[]
): (v: unknown, opts?: { metadata?: MetadataRecord }) => NonCallableAmbientValue {
  const { name, doc } = parseNameDoc(tpl, sub);
  return (v: unknown, opts?: { metadata?: MetadataRecord }): NonCallableAmbientValue => {
    const def: ValueSymbolDef = {
      kind: "value",
      name,
      doc,
      ...(opts?.metadata === undefined ? {} : { metadata: opts.metadata }),
    };
    const boxed = cloneSharedSingleton(jsToScheme(CONSTANT_CTX, v) as AmbientValue);
    stampValueContract(boxed, def);
    return boxed as NonCallableAmbientValue;
  };
}
