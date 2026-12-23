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

let sharedApi: API | undefined;

export function getSharedTs7Api(): API {
  if (sharedApi === undefined) {
    sharedApi = new API();
    if (typeof process !== "undefined" && typeof process.once === "function") {
      process.once("exit", () => {
        try {
          sharedApi?.close();
        } catch {
          // Child process may already have exited during worker teardown.
        }
        sharedApi = undefined;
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
  private currentSnapshot: Snapshot | null = null;
  private currentProject: Project | null = null;

  constructor(
    preludeFiles: ReadonlyMap<string, string>,
    supportFiles: ReadonlyMap<string, string>,
    programFile: string,
    compilerOptions: CompilerOptions,
  ) {
    this.api = getSharedTs7Api();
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
    this.currentSnapshot?.dispose();
    this.currentSnapshot = null;
    this.currentProject = null;
    this.baseSnapshot.dispose();
  }
}
