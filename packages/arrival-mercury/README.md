# @here.build/arrival-mercury

Lookahead-only Arrival Scheme → TypeScript compiler, wireframe builder, static validator,
and virtual TS emitter backed by `arrival_engine_wasm` (`WasmSemanticModel`).

## Exports

All subpaths are browser-safe (no static `node:fs` imports).

| Subpath           | Surface                                                                                                                                                                                        | Browser-safe |
| ----------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------ |
| **`.`**           | Full barrel (`initMercuryWasm`, `SchemeSemanticModel`, `compileSource`, `buildWireframe`, `validateProgram`, `scanOraclePrefix`, `emitTypes`, `encodeSchemeIdent`, `decodeSchemeIdent`, types) | Yes          |
| **`./product`**   | `compileSource`                                                                                                                                                                                | Yes          |
| **`./circuit`**   | `buildWireframe`, `validateProgram`, `scanOraclePrefix`                                                                                                                                        | Yes          |
| **`./type-emit`** | `emitTypes`, `encodeSchemeIdent`, `decodeSchemeIdent`                                                                                                                                          | Yes          |

## Usage

```ts
import { initMercuryWasm } from "@here.build/arrival-mercury";
import { compileSource } from "@here.build/arrival-mercury/product";
import { buildWireframe, validateProgram } from "@here.build/arrival-mercury/circuit";
import { emitTypes, encodeSchemeIdent, decodeSchemeIdent } from "@here.build/arrival-mercury/type-emit";

await initMercuryWasm();

const { code, witnessMap, imports, runtimeRefs, doors, model } = compileSource(`(define (sq x) (* x x))\n(sq 7)`, {
  register: "run",
});
model.dispose();
```
