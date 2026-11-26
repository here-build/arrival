/**
 * SDK-free content-block union. Mirrors the shape of MCP's `CallToolResult["content"]`
 * structurally, without importing `@modelcontextprotocol/sdk` — the runner must never
 * depend on the SDK (a wrapper widens this to the real SDK type at its own boundary).
 */

export interface TextBlock {
  type: "text";
  text: string;
}

export type ContentBlock = TextBlock;
