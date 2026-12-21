import type { DecodeResult } from "./decode.js";
import type { Span } from "./errors.js";
import type { LexOptions, LexResult, Token } from "./lexer.js";
import type { NormalizePolyglotOptions } from "./normalize.js";
import type { Node, ParseSyntaxOptions, ParseSyntaxResult } from "./parse-syntax.js";

/** Minimal structural MessagePort / Worker interface working in Browser Worker, SharedWorker, and Node MessageChannel. */
export interface MessagePortLike {
  postMessage(message: unknown): void;
  addEventListener(type: "message", listener: (event: { readonly data: unknown }) => void): void;
  removeEventListener(type: "message", listener: (event: { readonly data: unknown }) => void): void;
  start?(): void;
}

export interface SharedWorkerScopeLike {
  addEventListener(type: "connect", listener: (event: { readonly ports: readonly MessagePortLike[] }) => void): void;
}

export type SyntaxRpcMethod =
  | "ping"
  | "lexScheme"
  | "parseSyntax"
  | "parseSexprs"
  | "parseSexprsTolerant"
  | "normalizePolyglotScheme"
  | "closeSuffix"
  | "balanceSchemePrefix"
  | "tokenAtOffset"
  | "trailingAtomRange"
  | "decodeSchemeString"
  | "encodeSchemeString"
  | "formatBarSymbol";

export interface SyntaxRpcRequestMap {
  readonly ping: readonly [];
  readonly lexScheme: readonly [src: string, opts?: LexOptions];
  readonly parseSyntax: readonly [src: string, opts?: ParseSyntaxOptions];
  readonly parseSexprs: readonly [src: string];
  readonly parseSexprsTolerant: readonly [src: string];
  readonly normalizePolyglotScheme: readonly [forms: readonly Node[], opts?: NormalizePolyglotOptions];
  readonly closeSuffix: readonly [src: string];
  readonly balanceSchemePrefix: readonly [src: string];
  readonly tokenAtOffset: readonly [src: string, offset: number];
  readonly trailingAtomRange: readonly [src: string];
  readonly decodeSchemeString: readonly [rawInner: string];
  readonly encodeSchemeString: readonly [value: string];
  readonly formatBarSymbol: readonly [name: string];
}

export interface SyntaxRpcResponseMap {
  readonly ping: { readonly ready: boolean; readonly engine: string };
  readonly lexScheme: LexResult;
  readonly parseSyntax: ParseSyntaxResult;
  readonly parseSexprs: Node[];
  readonly parseSexprsTolerant: ParseSyntaxResult;
  readonly normalizePolyglotScheme: Node[];
  readonly closeSuffix: string;
  readonly balanceSchemePrefix: string;
  readonly tokenAtOffset: Token | null;
  readonly trailingAtomRange: Span;
  readonly decodeSchemeString: DecodeResult;
  readonly encodeSchemeString: string;
  readonly formatBarSymbol: string;
}

export interface SyntaxRpcRequest<M extends SyntaxRpcMethod = SyntaxRpcMethod> {
  readonly kind: "arrival-syntax-rpc:req";
  readonly id: number;
  readonly method: M;
  readonly args: SyntaxRpcRequestMap[M];
}

export interface SerializedSyntaxError {
  readonly kind: "ArrivalSyntaxError";
  readonly code: string;
  readonly message: string;
  readonly span: Span;
  readonly unterminated: boolean;
  readonly hint?: string;
}

export type SyntaxRpcResponse =
  | {
      readonly kind: "arrival-syntax-rpc:res";
      readonly id: number;
      readonly ok: true;
      readonly value: unknown;
    }
  | {
      readonly kind: "arrival-syntax-rpc:res";
      readonly id: number;
      readonly ok: false;
      readonly error: SerializedSyntaxError | { readonly kind: "Error"; readonly message: string };
    };

export function isSyntaxRpcRequest(value: unknown): value is SyntaxRpcRequest {
  return (
    typeof value === "object" &&
    value !== null &&
    (value as { kind?: unknown }).kind === "arrival-syntax-rpc:req" &&
    typeof (value as { id?: unknown }).id === "number" &&
    typeof (value as { method?: unknown }).method === "string"
  );
}

export function isSyntaxRpcResponse(value: unknown): value is SyntaxRpcResponse {
  return (
    typeof value === "object" &&
    value !== null &&
    (value as { kind?: unknown }).kind === "arrival-syntax-rpc:res" &&
    typeof (value as { id?: unknown }).id === "number"
  );
}
