import { AKernelKeyword } from "../values/AKernelKeyword.js";
import { ANativeProcedure } from "../values/primitives/ANativeProcedure.js";
import { APair } from "../values/primitives/APair.js";
import { ARosettaProcedure } from "../values/primitives/ARosettaProcedure.js";
import { ASymbol } from "../values/primitives/ASymbol.js";
import { DoorProcedure } from "../values/primitives/ACallable.js";
import { is_applyable, is_macro_value } from "../values/value-guards.js";
import {
  contractOf,
  isAliasDef,
  isDeclarativeDef,
  missingRequiresConfig,
  requiresConfigNeeds,
  requiresConfigReason,
} from "../common/capability-internals.js";
import type { EnvCapability, SymbolDeclaration } from "../common/capability.js";
import { linearizeDag } from "../common/dag-linearize.js";
import type { DoorCause } from "../common/symbols/_bake.js";
import {
  AssembleCycleError,
  AssembleLinearizationError,
  formatLocation,
  VocabularyCapabilityConflictError,
  type SourceLocation,
} from "../errors.js";
import type { LexicalScope } from "../eval/LexicalScope.js";
import { Macro } from "../eval/Macro.js";
import { parseSync } from "../reader/parse.js";
import type { Diagnostic, SiteRef } from "../static-validation/validate-program.js";
import type { EngineWasmApi } from "./engine-loader.js";

/** One source file segment in a multi-file static validation pass (e.g. expanded `(require …)`). */
export interface SourceSegment {
  readonly source: string;
  readonly sourceName?: string;
}

interface RawDoorMeta {
  readonly category: string;
  readonly reason: string;
  readonly owner?: string;
  readonly needsConfig?: string;
}

interface RawSymbolManifest {
  readonly name: string;
  readonly callable: boolean;
  readonly isAsync?: boolean;
  readonly hasEmitRule?: boolean;
  readonly narrows?: boolean;
  readonly cacheClass?: string;
  readonly refPolicy?: string;
  readonly provenance?: unknown;
  readonly door?: RawDoorMeta;
}

interface RawCapabilityManifest {
  readonly id: string;
  readonly symbols: Record<string, RawSymbolManifest>;
  readonly keywords: string[];
  readonly hasImpureResolver: boolean;
}

interface RawSiteRef {
  readonly symbol: string;
  readonly span: readonly [number, number];
}

interface RawValidationDiagnostic {
  readonly severity: "error" | "warning";
  readonly code: "unbound-symbol" | "bound-to-door" | "missing-configuration" | "prohibited-dynamics" | "syntax-error";
  readonly sites: readonly RawSiteRef[];
  readonly message: string;
  readonly door?: RawDoorMeta;
  readonly suggestions?: readonly string[];
}

const cachedBaseManifest = new WeakMap<EngineWasmApi, RawCapabilityManifest>();

function getBaseManifest(wasm: EngineWasmApi): RawCapabilityManifest {
  let cached = cachedBaseManifest.get(wasm);
  if (cached === undefined) {
    cached = wasm.baseRosterManifest() as RawCapabilityManifest;
    cachedBaseManifest.set(wasm, cached);
  }
  return cached;
}

function pureSymbol(name: string, callable = true): RawSymbolManifest {
  return {
    name,
    callable,
    isAsync: false,
    hasEmitRule: false,
    narrows: false,
    cacheClass: "pure",
    refPolicy: "shim",
    provenance: {
      effectful: false,
      outputOrigin: "all-pipe",
      sink: false,
    },
  };
}

function doorSymbol(name: string, door: RawDoorMeta): RawSymbolManifest {
  return {
    name,
    callable: true,
    isAsync: false,
    hasEmitRule: false,
    narrows: false,
    cacheClass: "never",
    refPolicy: "door",
    provenance: {
      effectful: false,
      outputOrigin: "all-pipe",
      sink: false,
    },
    door,
  };
}

function isCallableDeclaration(def: SymbolDeclaration): boolean {
  if (def instanceof ANativeProcedure || def instanceof ARosettaProcedure) return true;
  if (isDeclarativeDef(def)) {
    return def.kind === "define" ? def.callable !== false : true;
  }
  const entity = contractOf(def);
  if (entity?.kind === "value") return false;
  return is_applyable(def) || typeof def === "function";
}

function registerPreludeBindings(
  prelude: string,
  symbols: Record<string, RawSymbolManifest>,
  keywords: Set<string>,
): void {
  const forms = parseSync(prelude);
  const visit = (form: unknown): void => {
    if (!(form instanceof APair) || !(form.car instanceof ASymbol)) return;
    const head = form.car.__name__;
    if (typeof head !== "string") return;
    if (head === "begin") {
      let cur: unknown = form.cdr;
      while (cur instanceof APair) {
        visit(cur.car);
        cur = cur.cdr;
      }
      return;
    }
    if (!(form.cdr instanceof APair)) return;
    if (head === "define-syntax" || head === "define-syntax-rule") {
      const target = form.cdr.car;
      if (target instanceof APair && target.car instanceof ASymbol && typeof target.car.__name__ === "string") {
        keywords.add(target.car.__name__);
      } else if (target instanceof ASymbol && typeof target.__name__ === "string") {
        keywords.add(target.__name__);
      }
      return;
    }
    if (head === "define" || head === "define/overridable") {
      const target = form.cdr.car;
      if (target instanceof APair && target.car instanceof ASymbol && typeof target.car.__name__ === "string") {
        symbols[target.car.__name__] = pureSymbol(target.car.__name__, true);
      } else if (target instanceof ASymbol && typeof target.__name__ === "string") {
        const rhs = form.cdr.cdr instanceof APair ? form.cdr.cdr.car : undefined;
        const callable =
          head === "define" &&
          (rhs instanceof APair || rhs instanceof ASymbol);
        symbols[target.__name__] = pureSymbol(target.__name__, callable);
      }
    }
  };
  for (const form of forms) visit(form);
}

function buildManifest(
  wasm: EngineWasmApi,
  capabilities: readonly EnvCapability[],
  config: object | undefined,
  scope: LexicalScope | undefined,
  extraBoundNames?: readonly string[],
): RawCapabilityManifest {
  const base = getBaseManifest(wasm);
  if (
    capabilities.length === 0 &&
    scope === undefined &&
    (extraBoundNames === undefined || extraBoundNames.length === 0)
  ) {
    return base;
  }

  const symbols: Record<string, RawSymbolManifest> = { ...base.symbols };
  const keywords = new Set<string>(base.keywords);
  const cfgObj = (config ?? {}) as Record<string, unknown>;

  if (capabilities.length > 0) {
    // C3 linearization — deps-first apply so dependents override dependencies and
    // earlier roots in `capabilities` win over later roots (matching `env/vocabulary.ts`).
    const { order, byName } = linearizeDag(capabilities, {
      onRevisit: (existing, candidate) => {
        if (existing !== candidate) throw new VocabularyCapabilityConflictError(candidate.name);
      },
      onCycle: (path) => {
        throw new AssembleCycleError(path);
      },
      onInconsistent: (owner, conflicting) => {
        throw new AssembleLinearizationError(owner, conflicting);
      },
    });

    for (const capName of [...order].toReversed()) {
      const cap = byName.get(capName)!;
      const symRec = cap.spec.symbols;
      if (symRec !== undefined) {
        for (const [name, rawEntry] of Object.entries(symRec)) {
          let rawDef: SymbolDeclaration = rawEntry;
          if (isAliasDef(rawEntry)) {
            const targetDef = symRec[rawEntry.target];
            if (targetDef !== undefined) rawDef = targetDef;
          }
          if (rawDef instanceof AKernelKeyword) {
            keywords.add(name);
            continue;
          }
          if (isDeclarativeDef(rawDef) && (rawDef.kind === "define-syntax" || rawDef.kind === "macro")) {
            keywords.add(name);
            continue;
          }
          if (rawDef instanceof DoorProcedure) {
            const doorCause = rawDef.door.cause;
            const firstCfgNeed = doorCause?.needs.find((n) => n.kind === "configuration");
            symbols[name] = doorSymbol(name, {
              category: firstCfgNeed ? "missing-configuration" : "not-implemented",
              reason: rawDef.door.reason,
              ...(doorCause?.owner !== undefined ? { owner: doorCause.owner } : { owner: cap.name }),
              ...(firstCfgNeed !== undefined ? { needsConfig: firstCfgNeed.key } : {}),
            });
            continue;
          }
          const entity = contractOf(rawDef);
          if (entity !== undefined && "requiresConfig" in entity) {
            const missing = missingRequiresConfig(entity.requiresConfig, cfgObj);
            if (missing !== undefined) {
              const needs = requiresConfigNeeds(missing);
              symbols[name] = doorSymbol(name, {
                category: "missing-configuration",
                reason: requiresConfigReason(missing, entity.doc),
                owner: cap.name,
                ...(needs[0] !== undefined ? { needsConfig: needs[0] } : {}),
              });
              continue;
            }
          }
          symbols[name] = pureSymbol(name, isCallableDeclaration(rawDef));
        }
      }
      if (cap.spec.prelude !== undefined && cap.spec.prelude.length > 0) {
        registerPreludeBindings(cap.spec.prelude, symbols, keywords);
      }
    }
  }

  if (scope !== undefined) {
    for (const boundName of scope.env.allBoundNames()) {
      if (typeof boundName !== "string") continue;
      const val = scope.env.get(boundName, { throwError: false });
      if (val instanceof DoorProcedure) {
        const doorCause = val.door.cause;
        const firstCfgNeed = doorCause?.needs.find((n) => n.kind === "configuration");
        symbols[boundName] = doorSymbol(boundName, {
          category: firstCfgNeed ? "missing-configuration" : "not-implemented",
          reason: val.door.reason,
          ...(doorCause?.owner !== undefined ? { owner: doorCause.owner } : {}),
          ...(firstCfgNeed !== undefined ? { needsConfig: firstCfgNeed.key } : {}),
        });
      } else if (val instanceof AKernelKeyword || val instanceof Macro || is_macro_value(val)) {
        keywords.add(boundName);
      } else {
        const callable = val === undefined ? true : is_applyable(val) || typeof val === "function";
        symbols[boundName] = pureSymbol(boundName, callable);
      }
    }
  }
  if (extraBoundNames !== undefined) {
    for (const boundName of extraBoundNames) {
      symbols[boundName] = pureSymbol(boundName);
    }
  }

  return {
    id: "validate-source",
    symbols,
    keywords: [...keywords],
    hasImpureResolver: false,
  };
}

function buildLineStarts(source: string): number[] {
  const starts = [0];
  for (let i = 0; i < source.length; i++) {
    const ch = source.charCodeAt(i);
    if (ch === 10) {
      starts.push(i + 1);
    } else if (ch === 13) {
      if (i + 1 < source.length && source.charCodeAt(i + 1) === 10) {
        i++;
      }
      starts.push(i + 1);
    }
  }
  return starts;
}

function offsetToLocation(offset: number, lineStarts: readonly number[], sourceName?: string): SourceLocation {
  let lo = 0;
  let hi = lineStarts.length - 1;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (lineStarts[mid]! <= offset) lo = mid;
    else hi = mid - 1;
  }
  return {
    line: lo + 1,
    col: offset - lineStarts[lo]!,
    offset,
    ...(sourceName !== undefined ? { source: sourceName } : {}),
  };
}

interface IndexedSegment {
  readonly startOffset: number;
  readonly endOffset: number;
  readonly sourceName?: string;
  readonly lineStarts: readonly number[];
}

function makeOffsetMapper(
  input: string | readonly SourceSegment[],
  sourceName?: string,
): { readonly combinedSource: string; readonly mapOffset: (offset: number) => SourceLocation } {
  if (typeof input === "string") {
    let lineStarts: number[] | undefined;
    return {
      combinedSource: input,
      mapOffset: (offset) => {
        if (lineStarts === undefined) lineStarts = buildLineStarts(input);
        return offsetToLocation(offset, lineStarts, sourceName);
      },
    };
  }
  if (input.length === 1) {
    const only = input[0]!;
    let lineStarts: number[] | undefined;
    return {
      combinedSource: only.source,
      mapOffset: (offset) => {
        if (lineStarts === undefined) lineStarts = buildLineStarts(only.source);
        return offsetToLocation(offset, lineStarts, only.sourceName ?? sourceName);
      },
    };
  }

  const indexed: IndexedSegment[] = [];
  const parts: string[] = [];
  let cursor = 0;
  for (let i = 0; i < input.length; i++) {
    const seg = input[i]!;
    if (i > 0) {
      parts.push("\n");
      cursor += 1;
    }
    const startOffset = cursor;
    parts.push(seg.source);
    cursor += seg.source.length;
    indexed.push({
      startOffset,
      endOffset: cursor,
      ...(seg.sourceName !== undefined ? { sourceName: seg.sourceName } : {}),
      lineStarts: buildLineStarts(seg.source),
    });
  }

  return {
    combinedSource: parts.join(""),
    mapOffset: (offset) => {
      for (const seg of indexed) {
        if (offset <= seg.endOffset) {
          const local = Math.max(0, offset - seg.startOffset);
          return offsetToLocation(local, seg.lineStarts, seg.sourceName);
        }
      }
      const last = indexed[indexed.length - 1]!;
      return offsetToLocation(Math.max(0, offset - last.startOffset), last.lineStarts, last.sourceName);
    },
  };
}

function adaptDiagnostic(
  raw: RawValidationDiagnostic,
  mapOffset: (offset: number) => SourceLocation,
): Diagnostic {
  const sites: SiteRef[] = raw.sites.map((s) => ({
    symbol: s.symbol,
    span: mapOffset(s.span[0]),
  }));
  const siteList = sites.map((s) => formatLocation(s.span)).join(", ");
  const suggestions = raw.suggestions && raw.suggestions.length > 0 ? [...raw.suggestions] : undefined;

  switch (raw.code) {
    case "unbound-symbol": {
      const name = sites[0]?.symbol ?? "";
      const hint =
        suggestions === undefined ? "" : ` — did you mean ${suggestions.map((s) => `\`${s}\``).join(" or ")}?`;
      const message = `Unbound symbol \`${name}\`${hint} Referenced at ${siteList}${
        raw.severity === "warning"
          ? " (a dynamic resolver in this assembly may still answer it at runtime)."
          : " — this program would crash there."
      }`;
      const publicMessage = `symbol ${name} does not exist - look at list of available functions at tool description${
        suggestions === undefined ? "" : ` (did you mean ${suggestions.map((s) => `\`${s}\``).join(" or ")}?)`
      }`;
      return {
        severity: raw.severity,
        code: "unbound-symbol",
        sites,
        message,
        publicMessage,
        ...(suggestions !== undefined ? { suggestions } : {}),
      };
    }
    case "missing-configuration": {
      const key = raw.door?.needsConfig ?? "";
      const owner = raw.door?.owner;
      const bySymbol = new Map<string, SiteRef[]>();
      for (const s of sites) {
        const list = bySymbol.get(s.symbol);
        if (list) list.push(s);
        else bySymbol.set(s.symbol, [s]);
      }
      const doorClause = [...bySymbol.entries()]
        .map(([sym, symSites]) => {
          const id = owner === undefined ? `\`${sym}\`` : `\`${sym} @ ${owner}\``;
          return `${id} (referenced at ${symSites.map((s) => formatLocation(s.span)).join(", ")})`;
        })
        .join(" and ");
      const names = [...bySymbol.keys()];
      const message =
        `Configuration key \`${key}\` was not provided in the exec configuration. ` +
        `It disables ${doorClause} — this program would crash there. Provide \`${key}\` to enable it.`;
      const publicMessage =
        `configuration key "${key}" is missing: ${names.join(", ")} cannot run without it. ` +
        `Add "${key}" to the exec configuration to enable ${names.length === 1 ? "it" : "them"}.`;
      const cause: DoorCause | undefined =
        owner !== undefined && key !== ""
          ? { owner, needs: [{ kind: "configuration", key }] }
          : undefined;
      return {
        severity: "error",
        code: "missing-configuration",
        sites,
        message,
        publicMessage,
        ...(cause !== undefined ? { cause } : {}),
      };
    }
    case "bound-to-door": {
      const name = sites[0]?.symbol ?? raw.code;
      const owner = raw.door?.owner;
      const reason = raw.door?.reason ?? raw.message;
      const identity = owner === undefined ? `\`${name}\`` : `\`${name} @ ${owner}\``;
      const message =
        `${identity} is not available in this assembly — ${reason}. ` +
        `Referenced at ${siteList} — this program would crash there.`;
      const publicMessage = `${name} is not available: ${reason}`;
      const cause: DoorCause | undefined = owner !== undefined ? { owner, needs: [] } : undefined;
      return {
        severity: "error",
        code: "bound-to-door",
        sites,
        message,
        publicMessage,
        ...(cause !== undefined ? { cause } : {}),
      };
    }
    case "prohibited-dynamics": {
      const reason = raw.door?.reason ?? raw.message;
      const message =
        `Prohibited dynamics — ${reason}. ` +
        `Referenced at ${siteList} — this program would crash there.`;
      const publicMessage = `prohibited dynamics: ${reason}`;
      return {
        severity: "error",
        code: "prohibited-dynamics",
        sites,
        message,
        publicMessage,
      };
    }
    case "syntax-error": {
      const reason = raw.door?.reason ?? raw.message;
      const message = `Syntax error — ${reason}. Referenced at ${siteList}.`;
      const publicMessage = `syntax error: ${reason}`;
      return {
        severity: "error",
        code: "syntax-error",
        sites,
        message,
        publicMessage,
      };
    }
  }
}

export function validateSourceViaWasm(
  wasm: EngineWasmApi,
  source: string | readonly SourceSegment[],
  capabilities: readonly EnvCapability[],
  config: object | undefined,
  scope: LexicalScope | undefined,
  sourceName?: string,
  extraBoundNames?: readonly string[],
): readonly Diagnostic[] {
  const manifest = buildManifest(wasm, capabilities, config, scope, extraBoundNames);
  const { combinedSource, mapOffset } = makeOffsetMapper(source, sourceName);
  const model = new wasm.WasmSemanticModel(combinedSource, manifest);
  try {
    const raw = model.validate_program() as RawValidationDiagnostic[];
    if (raw.length === 0) return [];
    return raw.map((d) => adaptDiagnostic(d, mapOffset));
  } finally {
    model.free();
  }
}
