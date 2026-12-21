// Reader entry — collects the Parser's datum stream. Self-contained leaf: the reader is
// env-free and evaluator-free, so exec imports it statically with no exec<->reader cycle.
import { initSyntaxWasm, isSyntaxWasmReady } from "@here.build/arrival-syntax";
import { Parser } from "./Parser.js";
import { eof } from "../values/primitives/EOF.js";
import type { AString } from "../values/primitives/AString.js";
import type { SchemeValue } from "../values/types.js";

// Reader input: raw source text (`string`/`AString`, `Parser.parse`'s input type) or a
// pre-seeded `Parser`. `arg instanceof Parser` reuses it; everything else is fed to a
// fresh one via `Parser.parse(arg)`.
type ParseInput = string | AString | Parser;

export const parseSync = (arg: ParseInput, source?: string, strict = false): SchemeValue[] => {
  let parser;
  if (arg instanceof Parser) {
    parser = arg;
  } else {
    parser = new Parser({ source, strict });
    parser.parse(arg);
  }
  const result: SchemeValue[] = [];
  while (true) {
    const expr = parser.read_object_sync();
    if (expr === eof) {
      break;
    }
    result.push(expr);
  }
  return result;
};

export const parse = async (arg: ParseInput, source?: string, strict = false): Promise<SchemeValue[]> => {
  if (!isSyntaxWasmReady()) await initSyntaxWasm();
  return parseSync(arg, source, strict);
};
