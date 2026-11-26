/**
 * JSONC (JSON with Comments) — the tsconfig / VS Code dialect:
 *   - `//` line comments and `/* … *\/` block comments
 *   - trailing commas before `}` / `]`
 *
 * Delegates tokenization/parsing to `jsonc-parser` (zero-dep) while throwing a
 * `SyntaxError` on any reported parse diagnostic or empty input so malformed
 * JSONC never silently passes.
 */
import { parse, printParseErrorCode, type ParseError } from "jsonc-parser";

/** Parse JSONC (comments + trailing commas). Throws `SyntaxError` on malformed or empty documents. */
export function parseJsonc(text: string): unknown {
  const errors: ParseError[] = [];
  const result = parse(text, errors, {
    allowTrailingComma: true,
    disallowComments: false,
    allowEmptyContent: false,
  }) as unknown;
  if (errors.length > 0 || result === undefined) {
    const first = errors[0];
    if (first) {
      throw new SyntaxError(`Invalid JSONC (${printParseErrorCode(first.error)}) at offset ${first.offset}`);
    }
    throw new SyntaxError("Invalid JSONC: empty document");
  }
  return result;
}
