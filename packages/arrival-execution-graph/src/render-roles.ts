import type { SymbolProvenanceMeta } from "@here.build/arrival";

/** Metadata key storing execution-graph-only callback render roles on a symbol contract. */
export const EXECUTION_GRAPH_ROLE_KEY = "arrival/execution-graph/callback-roles";

/** How a host callback is rendered in the execution graph. */
export type CallbackRole = "element-transformer" | "control" | "effect" | "accumulator";

/** Build a symbol `opts.metadata` entry declaring execution-graph callback roles per lambda arm. */
export function executionGraphCallbackRoles(roles: readonly CallbackRole[]): Record<string, readonly CallbackRole[]> {
  return { [EXECUTION_GRAPH_ROLE_KEY]: roles };
}

const STDLIB_RENDER_ROLES: Readonly<Record<string, readonly CallbackRole[]>> = {
  filter: ["control"],
  find: ["control"],
  sort: ["control"],
  "take-while": ["control"],
  "drop-while": ["control"],
  member: ["control"],
  assoc: ["control"],
  reduce: ["accumulator"],
  "reduce-right": ["accumulator"],
  "fold-right": ["accumulator"],
  "vector-fold": ["accumulator"],
  "vector-fold-right": ["accumulator"],
};

const VALID_CALLBACK_ROLES: ReadonlySet<string> = new Set(["element-transformer", "control", "effect", "accumulator"]);

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null;
}

function isCallbackRole(v: unknown): v is CallbackRole {
  return typeof v === "string" && VALID_CALLBACK_ROLES.has(v);
}

function isProvenanceMetaShape(v: unknown): v is Pick<SymbolProvenanceMeta, "outputOrigin" | "parallelizing"> {
  return isRecord(v) && typeof v["outputOrigin"] === "string" && typeof v["parallelizing"] === "boolean";
}

function readVocabEntry(entry: unknown): {
  readonly metaRoles: unknown;
  readonly provenanceMeta: Pick<SymbolProvenanceMeta, "outputOrigin" | "parallelizing"> | undefined;
} {
  if (!isRecord(entry)) return { metaRoles: undefined, provenanceMeta: undefined };
  const contract = isRecord(entry["contract"]) ? entry["contract"] : undefined;
  const metadata = contract !== undefined && isRecord(contract["metadata"]) ? contract["metadata"] : undefined;
  const metaRoles = metadata?.[EXECUTION_GRAPH_ROLE_KEY];
  const directMeta = entry["provenanceMeta"];
  const contractMeta = contract?.["provenanceMeta"];
  const provenanceMeta = isProvenanceMetaShape(directMeta)
    ? directMeta
    : isProvenanceMetaShape(contractMeta)
      ? contractMeta
      : undefined;
  return { metaRoles, provenanceMeta };
}

/**
 * Resolve the render-only callback role for operand arm `armIndex` of `op`:
 * 1. Explicit `contract.metadata[EXECUTION_GRAPH_ROLE_KEY]` override on `entry`
 * 2. Built-in stdlib render-role map
 * 3. Derivation from `entry.provenanceMeta` (`outputOrigin === "void"` -> `"effect"`, else `parallelizing` -> `"element-transformer"`)
 */
export function resolveRenderCallbackRole(op: string, entry: unknown, armIndex: number): CallbackRole | undefined {
  const { metaRoles, provenanceMeta } = readVocabEntry(entry);
  if (Array.isArray(metaRoles)) {
    const candidate = metaRoles[armIndex];
    return isCallbackRole(candidate) ? candidate : undefined;
  }

  const stdlib = Object.hasOwn(STDLIB_RENDER_ROLES, op) ? STDLIB_RENDER_ROLES[op] : undefined;
  if (stdlib !== undefined) return stdlib[armIndex];

  if (provenanceMeta !== undefined) {
    if (provenanceMeta.outputOrigin === "void") return "effect";
    if (provenanceMeta.parallelizing) return "element-transformer";
  }

  return undefined;
}
