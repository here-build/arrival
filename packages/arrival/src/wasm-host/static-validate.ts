import { AKernelKeyword } from "../values/AKernelKeyword.js";
import { DoorProcedure } from "../values/primitives/ACallable.js";
import {
  contractOf,
  missingRequiresConfig,
  requiresConfigNeeds,
  requiresConfigReason,
} from "../common/capability-internals.js";
import type { EnvCapability } from "../common/capability.js";
import type { DoorCause } from "../common/symbols/_bake.js";
import { formatLocation, type SourceLocation } from "../errors.js";
import type { LexicalScope } from "../eval/LexicalScope.js";
import type { Diagnostic, SiteRef } from "../static-validation/validate-program.js";
import type { EngineWasmApi } from "./engine-loader.js";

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

function pureSymbol(name: string): RawSymbolManifest {
  return {
    name,
    callable: true,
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

function buildManifest(
  wasm: EngineWasmApi,
  capabilities: readonly EnvCapability[],
  config: object | undefined,
  scope: LexicalScope | undefined,
  extraBoundNames?: readonly string[],
): RawCapabilityManifest {
  const base = getBaseManifest(wasm);
  if (capabilities.length === 0 && scope === undefined && (extraBoundNames === undefined || extraBoundNames.length === 0)) {
    return base;
  }

  const symbols: Record<string, RawSymbolManifest> = { ...base.symbols };
  const keywords = new Set<string>(base.keywords);
  const cfgObj = (config ?? {}) as Record<string, unknown>;
  const seen = new Set<EnvCapability>();

  const visitCap = (cap: EnvCapability): void => {
    if (seen.has(cap)) return;
    seen.add(cap);
    if (cap.spec.deps !== undefined) {
      for (const dep of cap.spec.deps) visitCap(dep);
    }
    const symRec = cap.spec.symbols;
    if (symRec === undefined) return;
    for (const [name, rawDef] of Object.entries(symRec)) {
      if (rawDef instanceof AKernelKeyword) {
        keywords.add(name);
        continue;
      }
      if (typeof rawDef === "object" && rawDef !== null && "kind" in rawDef) {
        const kind = (rawDef as { readonly kind: unknown }).kind;
        if (kind === "define-syntax" || kind === "macro") {
          keywords.add(name);
          continue;
        }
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
      symbols[name] = pureSymbol(name);
    }
  };

  for (let i = capabilities.length - 1; i >= 0; i--) {
    visitCap(capabilities[i]!);
  }

  if (scope !== undefined) {
    for (const boundName of scope.env.allBoundNames()) {
      if (typeof boundName === "string") {
        symbols[boundName] = pureSymbol(boundName);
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

function adaptDiagnostic(
  raw: RawValidationDiagnostic,
  lineStarts: readonly number[],
  sourceName?: string,
): Diagnostic {
  const sites: SiteRef[] = raw.sites.map((s) => ({
    symbol: s.symbol,
    span: offsetToLocation(s.span[0], lineStarts, sourceName),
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
    case "bound-to-door":
    case "prohibited-dynamics":
    case "syntax-error": {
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
  }
}

export function validateSourceViaWasm(
  wasm: EngineWasmApi,
  source: string,
  capabilities: readonly EnvCapability[],
  config: object | undefined,
  scope: LexicalScope | undefined,
  sourceName?: string,
  extraBoundNames?: readonly string[],
): readonly Diagnostic[] {
  const manifest = buildManifest(wasm, capabilities, config, scope, extraBoundNames);
  const model = new wasm.WasmSemanticModel(source, manifest);
  try {
    const raw = model.validate_program() as RawValidationDiagnostic[];
    if (raw.length === 0) return [];
    const lineStarts = buildLineStarts(source);
    return raw.map((d) => adaptDiagnostic(d, lineStarts, sourceName));
  } finally {
    model.free();
  }
}
