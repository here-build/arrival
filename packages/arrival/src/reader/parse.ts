// Reader entry — delegates directly to the Rust/Wasm datum reader (`parseProgramBoxed`).
// Self-contained leaf: the reader is env-free and evaluator-free.
import { initArrivalWasm, isArrivalWasmReady } from "../wasm-host/engine-loader.js";
import { parseProgramViaWasm } from "../wasm-host/session.js";
import type { AString } from "../values/primitives/AString.js";
import type { SchemeValue } from "../values/types.js";

type ParseInput = string | AString;

export const parseSync = (arg: ParseInput, source?: string, strict = false): SchemeValue[] => {
  const src = typeof arg === "string" ? arg : arg.valueOf();
  return parseProgramViaWasm(src, source, strict);
};

export const parse = async (arg: ParseInput, source?: string, strict = false): Promise<SchemeValue[]> => {
  if (!isArrivalWasmReady()) await initArrivalWasm();
  return parseSync(arg, source, strict);
};
