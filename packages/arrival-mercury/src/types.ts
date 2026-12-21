/** UTF-16 byte/code-unit half-open span `[start, end)`. */
export type Span = readonly [start: number, end: number];

/** Compilation register controlling Law F / Law T strictness. */
export type CompileRegister = "run" | "read";

/** Bidirectional mapping between a source Scheme node and its emitted UTF-16 span. */
export interface WitnessEntry {
  readonly nodeId: number;
  readonly sourceSpan: Span;
  readonly emittedSpan: Span;
}

/** Output of a single lookahead-only Mercury compilation. */
export interface CompileOutput {
  readonly code: string;
  readonly witnessMap: WitnessEntry[];
  readonly imports: string[];
  readonly runtimeRefs: string[];
  readonly doors: string[];
}

/** Output of virtual TypeScript emission for `tsc` / LSP type checking (Law V, no async/await). */
export interface VirtualTsOutput {
  readonly code: string;
  readonly spanMap: WitnessEntry[];
}

/** Red-green incremental query cache telemetry. */
export interface ViewStats {
  readonly hits: number;
  readonly misses: number;
  readonly earlyCutoffs: number;
  readonly revision: number;
}

/** Closed taxonomy of compile-time / static-validation door refusals. */
export type DoorCategory =
  | "prohibited-dynamics"
  | "not-implemented"
  | "missing-configuration"
  | "unsupported-form"
  | "opaque";

/** Metadata carried by a declared door binding. */
export interface DoorMeta {
  readonly category: DoorCategory;
  readonly reason: string;
  readonly owner?: string;
  readonly needsConfig?: string;
}

/** Severity of a static-validation diagnostic. */
export type DiagnosticSeverity = "error" | "warning";

/** Closed static-validation diagnostic code taxonomy. */
export type DiagnosticCode =
  | "unbound-symbol"
  | "bound-to-door"
  | "missing-configuration"
  | "prohibited-dynamics"
  | "syntax-error";

/** One source reference site explained by a diagnostic (cascade fusion). */
export interface SiteRef {
  readonly symbol: string;
  readonly span: Span;
}

/** Cascade-fused diagnostic returned by `validateProgram`. */
export interface ValidationDiagnostic {
  readonly severity: DiagnosticSeverity;
  readonly code: DiagnosticCode;
  readonly sites: SiteRef[];
  readonly message: string;
  readonly door?: DoorMeta;
  readonly suggestions?: string[];
}

/** Structural cursor position inside a scanned Scheme prefix (Layer S). */
export type CursorPosition = "top" | "operator" | "argument" | "quote" | "binder";

/** Structural kind of the innermost enclosing form (Layer S). */
export type OracleFormKind = "top" | "application" | "special" | "quote";

/** Result of Layer S / Σ oracle prefix scanning. */
export interface OraclePrefixResult {
  readonly depth: number;
  readonly openDelims: string[];
  readonly closeSuffix: string;
  readonly inString: boolean;
  readonly inComment: boolean;
  readonly midToken: boolean;
  readonly closeable: boolean;
  readonly overClosed: boolean;
  readonly position: CursorPosition;
  readonly formKind: OracleFormKind;
  readonly strict: boolean;
  readonly scopeLocals: string[];
  readonly validSymbols?: string[];
}

/** Partition of top-level defines into pure prelude vs port-reaching defines. */
export interface PreludeClassification {
  readonly preludeNames: string[];
  readonly portReachingNames: string[];
  readonly preludeSource: string;
}

/** Recorded wire-locality violation. */
export interface LocalityViolation {
  readonly span: Span;
  readonly freeVar: string;
  readonly wireSource: string;
}

/** Directed prospective template graph. */
export interface WireframeGraph {
  readonly nodes: unknown[];
  readonly wires: unknown[];
  readonly egress?: number;
}

/** Template subgraph for a port-reaching top-level `define`. */
export interface DefineTemplate {
  readonly params: string[];
  readonly rest?: string;
  readonly captures?: string[];
  readonly graph: WireframeGraph;
}

/** Whole-program prospective wireframe output. */
export interface WireframeProgram {
  readonly prelude: PreludeClassification;
  readonly templates: Record<string, DefineTemplate>;
  readonly main: WireframeGraph;
  readonly localityErrors?: LocalityViolation[];
}

/** Instantiated callable signature facts at a particular use site. */
export interface CallableTypeFacts {
  readonly arity?: number;
  readonly paramFacts?: TypeFacts[];
}

/** Closed pure-data fact vocabulary matching `@here.build/arrival/emit`'s `TypeFacts`. */
export interface TypeFacts {
  readonly boolean?: boolean;
  readonly nonEmptyList?: boolean;
  readonly lengthAtLeast?: number;
  readonly list?: boolean;
  readonly pair?: boolean;
  readonly elementFacts?: TypeFacts;
  readonly callable?: CallableTypeFacts;
  readonly stringy?: boolean;
  readonly numeric?: boolean;
}

/** Per-node `TypeFacts` side table keyed by numeric `NodeId`. */
export type TypeFactsMap = Record<number, TypeFacts>;
