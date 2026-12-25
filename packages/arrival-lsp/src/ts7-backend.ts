// ts7-backend — TypeScript 7.1.2 (`typescript/sync` + `typescript/fs` + `typescript/ast`)
// backing engine for `arrival-lsp`.
//
// Maintains one shared native `API` worker and a per-service `baseSnapshot` holding
// the constant prelude + stripped ES2022 lib files. Each program edit creates a
// lightweight layered snapshot via `createFileSystemFromSnapshot` + `createFileSystemLayer`
// so only the edited program (and any virtual require modules) cross the IPC boundary.

import type { Declaration, Node, SourceFile } from "typescript/ast";
import { SyntaxKind } from "typescript/ast";
import { isIdentifier } from "typescript/ast/is";
import { createFileSystem, createFileSystemFromSnapshot, createFileSystemLayer } from "typescript/fs";
import {
  API,
  CompletionItemKind,
  SignatureKind,
  SymbolFlags,
  TypeFormatFlags,
  type Checker,
  type CompilerOptions,
  type Diagnostic,
  type NodeHandle,
  type Program,
  type Project,
  type Snapshot,
  type Symbol as TsSymbol,
} from "typescript/sync";
import { instantiateWasm, WasmTransport, type WebAssembly as TsWebAssembly } from "typescript/wasm";

const WASM_PKG = "@typescript/typescript-wasip1-wasm";

type WasmBytes = ArrayBuffer | ArrayBufferView;

interface GlobalWebAssembly {
  Module: new (bytes: WasmBytes) => TsWebAssembly.Module;
  compile(bytes: WasmBytes): Promise<TsWebAssembly.Module>;
  compileStreaming?: (source: Response | PromiseLike<Response>) => Promise<TsWebAssembly.Module>;
}

function getWebAssemblyGlobal(): GlobalWebAssembly {
  const wasm = (globalThis as { WebAssembly?: GlobalWebAssembly }).WebAssembly;
  if (wasm === undefined) {
    throw new Error("[arrival-lsp] WebAssembly is not available in this runtime.");
  }
  return wasm;
}

export class Ts7WasmUnavailableError extends Error {
  constructor(message: string, options?: { cause?: unknown }) {
    super(message, options);
    this.name = "Ts7WasmUnavailableError";
  }
}

export interface InitTs7WasmOptions {
  /** Pre-compiled `WebAssembly.Module`, raw Wasm bytes, or custom URL to `tsc.wasm`. */
  wasmSource?: TsWebAssembly.Module | WasmBytes | URL | string;
  /** Optional stdout/stderr hooks for the WASI reactor. */
  stdout?: (text: string) => void;
  stderr?: (text: string) => void;
}

function isNodeRuntime(): boolean {
  return typeof process !== "undefined" && Boolean(process.versions?.node);
}

async function resolveDefaultTsWasmUrl(): Promise<URL> {
  try {
    // Dynamic import keeps `@typescript/typescript-wasip1-wasm` optional at install & bundle time.
    const mod = (await import(/* @vite-ignore */ WASM_PKG)) as { wasmURL?: URL };
    if (mod.wasmURL instanceof URL) return mod.wasmURL;
    throw new Error(`Module "${WASM_PKG}" did not export a valid wasmURL.`);
  } catch (cause) {
    throw new Ts7WasmUnavailableError(
      `[arrival-lsp] Browser/Wasm TypeScript 7 backend requires the optional peer dependency "${WASM_PKG}", ` +
        `which is not installed or could not be loaded.\n` +
        `Install it with:\n` +
        `  pnpm add ${WASM_PKG}\n` +
        `Or pass a custom \`wasmSource\` to \`initTs7Wasm()\`, or configure \`syntaxOnly: true\` for Layer S mode.`,
      { cause },
    );
  }
}

async function compileTsWasmModule(
  source: TsWebAssembly.Module | WasmBytes | URL | string,
): Promise<TsWebAssembly.Module> {
  const wasm = getWebAssemblyGlobal();
  if (source instanceof wasm.Module) {
    return source;
  }
  if (source instanceof ArrayBuffer || ArrayBuffer.isView(source)) {
    return wasm.compile(source);
  }
  const url = typeof source === "string" ? new URL(source, import.meta.url) : source;
  // In Node (e.g. vitest exercising WasmTransport directly), global fetch does not support file:// URLs.
  // Use process.getBuiltinModule("node:fs") so browser/Worker bundles stay free of static node:fs imports.
  if (url.protocol === "file:" && isNodeRuntime()) {
    const fsMod =
      typeof process.getBuiltinModule === "function"
        ? (process.getBuiltinModule("node:fs") as { readFileSync: (u: URL) => Uint8Array } | undefined)
        : undefined;
    if (fsMod !== undefined) {
      const bytes = new Uint8Array(fsMod.readFileSync(url));
      return wasm.compile(bytes);
    }
  }
  const response = await fetch(url);
  if (!response.ok) {
    throw new Error(
      `[arrival-lsp] Failed to fetch TypeScript Wasm from ${url.href}: ${response.status} ${response.statusText}`,
    );
  }
  if (typeof wasm.compileStreaming === "function") {
    try {
      return await wasm.compileStreaming(response.clone());
    } catch {
      // Fall back when the server does not send application/wasm Content-Type.
    }
  }
  return wasm.compile(await response.arrayBuffer());
}

/** Create a standalone TS 7 `API` backed by an async-instantiated `WasmTransport` (`tsc.wasm`).
 *  Safe inside WebWorkers, SharedWorkers, and browser main threads (no Node-only APIs). */
export async function createWasmTs7Api(options?: InitTs7WasmOptions): Promise<API> {
  const source = options?.wasmSource ?? (await resolveDefaultTsWasmUrl());
  const module = await compileTsWasmModule(source);
  const instance = await instantiateWasm(module, {
    stdout: options?.stdout,
    stderr: options?.stderr,
  });
  const transport = new WasmTransport({ instance, cwd: "/" });
  return new API({ transport });
}

let sharedApi: API | undefined;
let sharedWasmInitPromise: Promise<API> | null = null;

/** Asynchronously initialize the shared TS 7 `API` using `WasmTransport` (`tsc.wasm`).
 *  Deduplicates concurrent calls and clears the cached promise on failure so retries succeed. */
export async function initTs7Wasm(options?: InitTs7WasmOptions): Promise<API> {
  if (sharedApi !== undefined) return sharedApi;
  if (sharedWasmInitPromise !== null) return sharedWasmInitPromise;
  sharedWasmInitPromise = (async () => {
    const api = await createWasmTs7Api(options);
    sharedApi = api;
    return api;
  })().catch((error: unknown) => {
    sharedWasmInitPromise = null;
    throw error;
  });
  return sharedWasmInitPromise;
}

/** Ensure the shared TS 7 backend is ready for the current runtime:
 *  - Node (without an explicit `wasmSource`): native `API` child process.
 *  - Browser / WebWorker / SharedWorker (or explicit `wasmSource`): async `WasmTransport`. */
export async function ensureTs7BackendReady(options?: InitTs7WasmOptions): Promise<API> {
  if (sharedApi !== undefined) return sharedApi;
  if (isNodeRuntime() && options?.wasmSource === undefined) {
    return getSharedTs7Api();
  }
  return initTs7Wasm(options);
}

/** Close and release the shared TS 7 `API` (and its underlying `WasmTransport` or child process). */
export function disposeSharedTs7Api(): void {
  const api = sharedApi;
  sharedApi = undefined;
  sharedWasmInitPromise = null;
  if (api !== undefined) {
    try {
      api.close();
    } catch {
      // Transport or child process may already be closed during teardown.
    }
  }
}

export function getSharedTs7Api(): API {
  if (sharedApi === undefined) {
    if (!isNodeRuntime()) {
      throw new Error(
        `[arrival-lsp] TypeScript 7 Wasm backend is not initialized. ` +
          `Call \`await initTs7Wasm()\` (or \`await ensureTs7BackendReady()\`) before creating a browser SchemeLanguageService.`,
      );
    }
    sharedApi = new API();
    if (typeof process !== "undefined" && typeof process.once === "function") {
      process.once("exit", () => {
        disposeSharedTs7Api();
      });
    }
  }
  return sharedApi;
}

/** Normalize a virtual file path to a rooted POSIX path (`/...`). */
export function toRootedPath(fn: string): string {
  const clean = fn.replace(/^\.\//, "");
  return clean.startsWith("/") ? clean : `/${clean}`;
}

function completionKindToString(kind: CompletionItemKind | undefined): string {
  switch (kind) {
    case CompletionItemKind.Function:
      return "function";
    case CompletionItemKind.Method:
      return "method";
    case CompletionItemKind.Variable:
      return "var";
    case CompletionItemKind.Constant:
      return "const";
    case CompletionItemKind.Property:
    case CompletionItemKind.Field:
      return "property";
    case CompletionItemKind.Class:
      return "class";
    case CompletionItemKind.Interface:
      return "interface";
    case CompletionItemKind.Module:
      return "module";
    case CompletionItemKind.Keyword:
      return "keyword";
    case CompletionItemKind.TypeParameter:
      return "type parameter";
    case CompletionItemKind.Enum:
      return "enum";
    case CompletionItemKind.EnumMember:
      return "enum member";
    default:
      return "unknown";
  }
}

function declKindOf(kind: SyntaxKind | undefined): string {
  switch (kind) {
    case SyntaxKind.Parameter:
      return "parameter";
    case SyntaxKind.FunctionDeclaration:
      return "function";
    case SyntaxKind.MethodDeclaration:
    case SyntaxKind.MethodSignature:
      return "method";
    case SyntaxKind.PropertySignature:
    case SyntaxKind.PropertyAssignment:
    case SyntaxKind.PropertyDeclaration:
    case SyntaxKind.ShorthandPropertyAssignment:
      return "property";
    case SyntaxKind.ClassDeclaration:
      return "class";
    case SyntaxKind.InterfaceDeclaration:
      return "interface";
    case SyntaxKind.TypeAliasDeclaration:
      return "type";
    case SyntaxKind.TypeParameter:
      return "typeParameter";
    case SyntaxKind.VariableDeclaration:
      return "const";
    default:
      return "unknown";
  }
}

function semanticKindOfSymbol(sym: TsSymbol, checker: Checker): string | undefined {
  const decls = sym.declarations;
  if (decls !== undefined && decls.length > 0) {
    const k = decls[0]!.kind;
    switch (k) {
      case SyntaxKind.Parameter:
        return "parameter";
      case SyntaxKind.FunctionDeclaration:
        return "function";
      case SyntaxKind.MethodDeclaration:
      case SyntaxKind.MethodSignature:
        return "method";
      case SyntaxKind.PropertySignature:
      case SyntaxKind.PropertyAssignment:
      case SyntaxKind.PropertyDeclaration:
      case SyntaxKind.ShorthandPropertyAssignment:
        return "property";
      case SyntaxKind.ClassDeclaration:
        return "class";
      case SyntaxKind.InterfaceDeclaration:
        return "interface";
      case SyntaxKind.TypeAliasDeclaration:
        return "type";
      case SyntaxKind.TypeParameter:
        return "typeParameter";
      case SyntaxKind.VariableDeclaration: {
        const t = checker.getTypeOfSymbol(sym);
        if (checker.getSignaturesOfType(t, SignatureKind.Call).length > 0) return "function";
        return "variable";
      }
    }
  }
  const flags = sym.flags;
  if (flags & SymbolFlags.Function) return "function";
  if (flags & SymbolFlags.Method) return "method";
  if (flags & SymbolFlags.Property) return "property";
  if (flags & SymbolFlags.Class) return "class";
  if (flags & SymbolFlags.Interface) return "interface";
  if (flags & SymbolFlags.TypeAlias) return "type";
  if (flags & SymbolFlags.TypeParameter) return "typeParameter";
  if (flags & (SymbolFlags.Variable | SymbolFlags.BlockScopedVariable)) return "variable";
  return undefined;
}

/** Find the tightest AST node whose span covers `offset` (preferring identifiers). */
function findNodeAtOffset(sf: SourceFile, offset: number): Node | undefined {
  let best: Node | undefined;
  const visit = (node: Node): void => {
    const start = node.getStart(sf);
    const end = node.getEnd();
    if (start <= offset && offset < end) {
      if (best === undefined || end - start <= best.getEnd() - best.getStart(sf)) {
        best = node;
      }
      node.forEachChild(visit);
    }
  };
  visit(sf);
  return best;
}

/** Extract leading JSDoc comment text for a declaration handle, if present. */
function jsDocForDeclaration(handle: NodeHandle<Declaration>, proj: Project): string {
  const decl = handle.resolve(proj);
  if (decl === undefined) return "";
  const sf = decl.getSourceFile();
  if (!sf) return "";
  const fullStart = decl.pos;
  const start = decl.getStart(sf);
  if (start <= fullStart) return "";
  const trivia = sf.text.slice(fullStart, start);
  const match = /\/\*\*([\s\S]*?)\*\//.exec(trivia);
  if (!match) return "";
  return match[1]!
    .split("\n")
    .map((line) => line.replace(/^\s*\*\s?/, "").trimEnd())
    .join("\n")
    .trim();
}

export interface Ts7QuickInfo {
  readonly displayText: string;
  readonly documentation: string;
  readonly textSpan: { readonly start: number; readonly length: number };
}

export interface Ts7Definition {
  readonly fileName: string;
  readonly name: string;
  readonly kind: string;
  readonly textSpan: { readonly start: number; readonly length: number };
}

export interface Ts7SemanticToken {
  readonly start: number;
  readonly length: number;
  readonly kind: string;
}

export interface Ts7CompletionEntry {
  readonly name: string;
  readonly kind: string;
  readonly sortText: string;
  readonly insertText?: string;
}

export class Ts7Session {
  private readonly api: API;
  private readonly baseSnapshot: Snapshot;
  private readonly staticRootPaths: readonly string[];
  private readonly programPath: string;
  private readonly compilerOptions: CompilerOptions;

  private programText = "export {};\n";
  private dataModules = new Map<string, string>();
  private dirty = true;
  private disposed = false;
  private currentSnapshot: Snapshot | null = null;
  private currentProject: Project | null = null;

  constructor(
    preludeFiles: ReadonlyMap<string, string>,
    supportFiles: ReadonlyMap<string, string>,
    programFile: string,
    compilerOptions: CompilerOptions,
    api?: API,
  ) {
    this.api = api ?? getSharedTs7Api();
    this.programPath = toRootedPath(programFile);
    this.compilerOptions = {
      ...compilerOptions,
      noLib: true,
    };

    const baseEntries: [string, string][] = [];
    const rootPaths: string[] = [];
    const seen = new Set<string>();

    for (const [fn, content] of supportFiles) {
      const p = toRootedPath(fn);
      if (seen.has(p)) continue;
      seen.add(p);
      baseEntries.push([p, content]);
      rootPaths.push(p);
    }
    for (const [fn, content] of preludeFiles) {
      const p = toRootedPath(fn);
      if (seen.has(p)) continue;
      seen.add(p);
      baseEntries.push([p, content]);
      rootPaths.push(p);
    }

    this.staticRootPaths = rootPaths;
    const baseFs = createFileSystem(baseEntries);
    this.baseSnapshot = this.api.createSnapshot({
      fileSystem: baseFs,
    });
  }

  setProgram(text: string): void {
    if (this.programText !== text) {
      this.programText = text;
      this.dirty = true;
    }
  }

  setDataModules(modules: ReadonlyMap<string, string>): void {
    this.dataModules = new Map();
    for (const [k, v] of modules) {
      this.dataModules.set(toRootedPath(k), v);
    }
    this.dirty = true;
  }

  private ensureProject(): Project {
    if (!this.dirty && this.currentProject !== null) {
      return this.currentProject;
    }
    const dynamicEntries: [string, string][] = [[this.programPath, this.programText]];
    const dataPaths: string[] = [];
    for (const [p, content] of this.dataModules) {
      dynamicEntries.push([p, content]);
      dataPaths.push(p);
    }

    const fs = createFileSystemFromSnapshot(this.baseSnapshot, createFileSystemLayer(dynamicEntries));
    const nextSnap = this.api.createSnapshot({
      fileSystem: fs,
      userPreferences: {
        includeCompletionsForModuleExports: false,
        includeCompletionsForImportStatements: false,
      },
      createPrograms: [
        {
          rootFiles: [this.programPath, ...this.staticRootPaths, ...dataPaths],
          compilerOptions: this.compilerOptions,
        },
      ],
    });
    const nextProj = nextSnap.getProjects()[0];
    if (nextProj === undefined) {
      nextSnap.dispose();
      throw new Error("[arrival-lsp] TS 7 snapshot failed to create program");
    }
    this.currentSnapshot?.dispose();
    this.currentSnapshot = nextSnap;
    this.currentProject = nextProj;
    this.dirty = false;
    return nextProj;
  }

  getProgram(): Program {
    return this.ensureProject().program;
  }

  getChecker(): Checker {
    return this.ensureProject().checker;
  }

  getProgramSourceFile(): SourceFile | undefined {
    return this.ensureProject().program.getSourceFile(this.programPath);
  }

  getSemanticDiagnostics(): readonly Diagnostic[] {
    const proj = this.ensureProject();
    return proj.program.getSemanticDiagnostics(this.programPath);
  }

  getCompletionsAtPosition(offset: number): { readonly entries: readonly Ts7CompletionEntry[] } | undefined {
    const proj = this.ensureProject();
    const info = proj.languageService.getCompletionsAtPosition(this.programPath, offset);
    if (info === undefined) return undefined;
    return {
      entries: info.entries.map((e) => ({
        name: e.name,
        kind: completionKindToString(e.kind),
        sortText: e.sortText ?? "",
        ...(e.insertText === undefined ? {} : { insertText: e.insertText }),
      })),
    };
  }

  getQuickInfoAtPosition(offset: number): Ts7QuickInfo | null {
    const proj = this.ensureProject();
    const sf = proj.program.getSourceFile(this.programPath);
    if (sf === undefined) return null;
    const node = findNodeAtOffset(sf, offset);
    if (node === undefined) return null;
    const checker = proj.checker;
    let sym = checker.getSymbolAtLocation(node);
    if (sym !== undefined && sym.flags & SymbolFlags.Alias) {
      try {
        sym = checker.getAliasedSymbol(sym);
      } catch {
        // Keep original symbol if unresolvable alias
      }
    }
    const type = checker.getTypeAtLocation(node);
    const typeStr = checker.typeToString(type, node, TypeFormatFlags.NoTruncation);
    let displayText: string;
    let documentation = "";

    if (sym !== undefined) {
      const decls = sym.declarations;
      const firstDecl = decls?.[0];
      if (firstDecl !== undefined) {
        documentation = jsDocForDeclaration(firstDecl, proj);
      }
      const name = sym.name;
      const sigs = checker.getSignaturesOfType(type, SignatureKind.Call);
      const firstKind = firstDecl?.kind;
      if (firstKind === SyntaxKind.FunctionDeclaration || (sym.flags & SymbolFlags.Function) !== 0) {
        if (sigs.length > 0) {
          displayText = `function ${name}${checker.signatureToString(sigs[0]!, node, TypeFormatFlags.NoTruncation)}`;
        } else {
          displayText = `function ${name}: ${typeStr}`;
        }
      } else if (firstKind === SyntaxKind.Parameter) {
        displayText = `(parameter) ${name}: ${typeStr}`;
      } else if (
        firstKind === SyntaxKind.PropertySignature ||
        firstKind === SyntaxKind.PropertyAssignment ||
        firstKind === SyntaxKind.PropertyDeclaration ||
        firstKind === SyntaxKind.ShorthandPropertyAssignment
      ) {
        displayText = `(property) ${name}: ${typeStr}`;
      } else {
        displayText = `const ${name}: ${typeStr}`;
      }
    } else {
      displayText = typeStr;
    }

    const start = node.getStart(sf);
    return {
      displayText,
      documentation,
      textSpan: { start, length: node.getEnd() - start },
    };
  }

  getDefinitionAtPosition(offset: number): Ts7Definition[] {
    const proj = this.ensureProject();
    const sf = proj.program.getSourceFile(this.programPath);
    if (sf === undefined) return [];
    const node = findNodeAtOffset(sf, offset);
    if (node === undefined) return [];
    const checker = proj.checker;
    let sym = checker.getSymbolAtLocation(node);
    if (sym === undefined) return [];
    if (sym.flags & SymbolFlags.Alias) {
      try {
        sym = checker.getAliasedSymbol(sym);
      } catch {
        // Keep original symbol
      }
    }
    const decls = sym.declarations;
    if (decls === undefined || decls.length === 0) return [];
    const out: Ts7Definition[] = [];
    for (const handle of decls) {
      const decl = handle.resolve(proj);
      if (decl === undefined) continue;
      const declSf = decl.getSourceFile();
      if (declSf === undefined) continue;
      const nameNode =
        "name" in decl && decl.name !== undefined && typeof decl.name === "object" ? (decl.name as Node) : decl;
      const start = nameNode.getStart(declSf);
      const end = nameNode.getEnd();
      out.push({
        fileName: declSf.fileName,
        name: sym.name,
        kind: declKindOf(handle.kind),
        textSpan: { start, length: Math.max(0, end - start) },
      });
    }
    return out;
  }

  getSemanticClassifications(): Ts7SemanticToken[] {
    const proj = this.ensureProject();
    const sf = proj.program.getSourceFile(this.programPath);
    if (sf === undefined) return [];
    const checker = proj.checker;
    const out: Ts7SemanticToken[] = [];
    const visit = (node: Node): void => {
      if (isIdentifier(node) && node.kind === SyntaxKind.Identifier) {
        const sym = checker.getSymbolAtLocation(node);
        if (sym !== undefined) {
          const kind = semanticKindOfSymbol(sym, checker);
          if (kind !== undefined) {
            const start = node.getStart(sf);
            out.push({ start, length: node.getEnd() - start, kind });
          }
        }
      }
      node.forEachChild(visit);
    };
    visit(sf);
    return out;
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.currentSnapshot?.dispose();
    this.currentSnapshot = null;
    this.currentProject = null;
    this.baseSnapshot.dispose();
  }
}
