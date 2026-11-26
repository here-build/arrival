/**
 * Span-preserving Scheme s-expression forest: source text → plain trees with comments and spans.
 * Backed by the zero-dep DFA lexer in `./lexer.js` and tolerant/strict parser in `./parse-syntax.js`.
 */
export {
  type AtomNode,
  type ListNode,
  type ListOpen,
  type Node,
  parseSexprs,
  parseSexprsTolerant,
  parseSyntax,
  type ParseSyntaxOptions,
  type ParseSyntaxResult,
} from "./parse-syntax.js";
