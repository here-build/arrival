// Direct unit tests for the unified @here.build/arrival-syntax Lexer (and tokenize adapter).
import { lexScheme } from "@here.build/arrival-syntax";
import { describe, expect, it } from "vitest";
import { tokenize } from "../tokenize.js";

/** Collect every meaningful non-trivia token (string form) from an input. */
function lex(input: string): string[] {
  return lexScheme(input, { attachTrivia: false, tolerant: true }).tokens.map((t) => t.raw);
}

describe("Lexer — atoms & numbers", () => {
  it.each([
    { name: "bare symbol", input: "foo", tokens: ["foo"] },
    { name: "integer", input: "42", tokens: ["42"] },
    { name: "decimal", input: "3.14", tokens: ["3.14"] },
    { name: "negative integer", input: "-7", tokens: ["-7"] },
    { name: "whitespace-separated atoms", input: "a b c", tokens: ["a", "b", "c"] },
    { name: "booleans", input: "#t #f", tokens: ["#t", "#f"] },
    { name: "boolean long spellings", input: "#true #false", tokens: ["#true", "#false"] },
    { name: "boolean long spelling in a list", input: "(#true)", tokens: ["(", "#true", ")"] },
    { name: "char literal", input: String.raw`#\a`, tokens: [String.raw`#\a`] },
    { name: "apostrophe char", input: String.raw`#\'`, tokens: [String.raw`#\'`] },
    { name: "double-quote char", input: String.raw`#\"`, tokens: [String.raw`#\"`] },
  ])("tokenizes $name", ({ input, tokens }) => {
    expect(lex(input)).toEqual(tokens);
  });
});

describe("Lexer — character payloads that are also delimiters", () => {
  it.each([
    {
      name: "apostrophe in a list (must not become a quote)",
      input: String.raw`(char=? x #\')`,
      tokens: ["(", "char=?", "x", String.raw`#\'`, ")"],
    },
    {
      name: "double-quote in a list (must not open a string)",
      input: String.raw`(char=? x #\")`,
      tokens: ["(", "char=?", "x", String.raw`#\"`, ")"],
    },
    { name: "comma char", input: String.raw`#\,`, tokens: [String.raw`#\,`] },
    { name: "open-paren char", input: String.raw`#\(`, tokens: [String.raw`#\(`] },
  ])("tokenizes $name", ({ input, tokens }) => {
    expect(lex(input)).toEqual(tokens);
  });
});

describe("Lexer — structure", () => {
  it.each([
    { name: "parens as distinct tokens", input: "(+ 1 2)", tokens: ["(", "+", "1", "2", ")"] },
    { name: "nested lists", input: "(a (b c) d)", tokens: ["(", "a", "(", "b", "c", ")", "d", ")"] },
    { name: "brackets", input: "[a b]", tokens: ["[", "a", "b", "]"] },
    { name: "the dotted-pair dot", input: "(a . b)", tokens: ["(", "a", ".", "b", ")"] },
    { name: "vector opener", input: "#(1 2)", tokens: ["#(", "1", "2", ")"] },
    { name: "bytevector opener", input: "#u8(1 2)", tokens: ["#u8(", "1", "2", ")"] },
    {
      name: "attachment tag is one token; payload is the next",
      input: '#attachment "att-1 (image/png, 10B)"',
      tokens: ["#attachment", '"att-1 (image/png, 10B)"'],
    },
  ])("tokenizes $name", ({ input, tokens }) => {
    expect(lex(input)).toEqual(tokens);
  });
});

describe("Lexer — strings & quote sugar", () => {
  it.each([
    { name: "string literal as one token", input: '"hello world"', tokens: ['"hello world"'] },
    { name: "escapes inside a string kept as one token", input: String.raw`"a\"b"`, tokens: [String.raw`"a\"b"`] },
    { name: "quote prefix", input: "'x", tokens: ["'", "x"] },
    { name: "quasiquote prefix", input: "`x", tokens: ["`", "x"] },
    { name: "unquote prefix", input: ",x", tokens: [",", "x"] },
    { name: "unquote-splicing prefix", input: ",@x", tokens: [",@", "x"] },
  ])("tokenizes $name", ({ input, tokens }) => {
    expect(lex(input)).toEqual(tokens);
  });
});

describe("Lexer — edge cases", () => {
  it.each([
    { name: "empty input", input: "", tokens: [] },
    { name: "whitespace-only input", input: "   \n\t ", tokens: [] },
  ])("returns nothing for $name", ({ input, tokens }) => {
    expect(lex(input)).toEqual(tokens);
  });

  it(String.raw`tokenize emits exact UTF-16 offsets across CRLF without stripping \r`, () => {
    const src = "(+ 1)\r\n(+ 2)";
    const toks = tokenize(src, true);
    const secondOpen = toks.find((t) => t.offset === src.indexOf("(+ 2)"));
    expect(secondOpen?.line).toBe(1);
    expect(secondOpen?.col).toBe(0);
  });
});
