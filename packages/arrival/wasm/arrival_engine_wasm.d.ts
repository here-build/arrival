/* tslint:disable */
/* eslint-disable */

/**
 * Stateful Arrival Scheme runtime session exposed to JS/TS (In-Process or Worker).
 */
export class WasmEngineSession {
    free(): void;
    [Symbol.dispose](): void;
    /**
     * Abort the active trampoline with an uncatchable `E-BUDGET-EXCEEDED` / `E-ABORTED` error.
     * When `run_finally` is true, `finally` blocks still unwind (bypassing `catch`/`guard`);
     * when false, the active frame is discarded immediately and live state is restored.
     */
    abortActive(code: string, message: string, run_finally: boolean, run_id?: number | null): any;
    /**
     * Abort a `yieldParallelMap` parent evaluator and clean up all sibling branch runs.
     */
    abortParallelMap(parent_run_id: number, branch_run_ids_json: any, code: string, message: string): any;
    /**
     * Return symbol names currently bound in this session's committed scope chain.
     */
    boundNames(): any;
    /**
     * Commit bindings collected from `startExecPrelude(..., commitDefines: true)` into a
     * new sealed frame above the base capability scope, leaving `preludeOnly` seeds invisible.
     */
    commitPreludes(): void;
    /**
     * Commit a live host call result (with optional provenance `stamp_ids`) to `SigmaStore`
     * and continue the active `resumeExec` session.
     */
    commitResumeLiveCall(value_json: any, stamp_ids?: Uint32Array | number[] | null): any;
    /**
     * Commit a live host call failure (`raised = true`) to `SigmaStore` and continue
     * the active `resumeExec` session.
     */
    commitResumeLiveError(code: string, message: string): any;
    /**
     * Continue stepping an active trampoline after a `yieldTimeSlice` outcome.
     */
    continueSlice(run_id?: number | null): any;
    /**
     * Release `SessionSlab`, mark active regions disposed, and close the session.
     */
    dispose(): void;
    /**
     * Export the durable `SigmaStore` snapshot as JSON for Durable Object hibernation.
     */
    export_sigma_json(): string;
    /**
     * Run a non-moving mark-sweep GC cycle over Epoch 1 slots, side pools, and frames,
     * returning updated diagnostic statistics.
     */
    gcCollect(): any;
    /**
     * Return current GC and arena/frame/side-pool memory telemetry.
     */
    gcStats(): any;
    /**
     * Evaluate a closed pure wire lambda hermetically in a disposable `WireScratchArena`
     * with zero `SigmaStore` emission, promoting only the egress value into `SessionSlab`.
     */
    hermeticApplyWire(wire_expr: string, ingress_json: any, opts_json: any): any;
    /**
     * Restore the durable `SigmaStore` snapshot from JSON.
     */
    import_sigma_json(json: string): void;
    /**
     * Look up a top-level lexical binding by name in the session's live scope and return
     * its boxed Scheme wire representation (or `null` if unbound).
     */
    lookupBindingBoxed(name: string): any;
    /**
     * Construct a new session over `base_roster` + optional `overridable`/`schema`
     * + custom TS `HostCapabilitySpec[]` + `ValueExtension[]`.
     */
    constructor(host_caps_json: any, extensions_json: any, overridable_params_json: any);
    /**
     * Release an exported `__schemeCallable` handle `(export_id, generation)` so its
     * closure and captured lexical environment can be collected on the next GC cycle.
     */
    releaseCallableExport(export_id: number, generation: number): boolean;
    /**
     * Replay `source` strictly against the recorded `SigmaStore` stream for `region_id`,
     * returning `{ values, extDegraded, degradedExtensions, replayedCount, liveCount }`.
     */
    replay_from_sigma(source: string, region_id: string, opts_json: any): any;
    /**
     * Resume a parent evaluator suspended on `yieldParallelMap` once every branch finished.
     */
    resumeParallelMap(parent_run_id: number, branch_run_ids_json: any): any;
    /**
     * Resume a suspended trampoline with a host error (catchable by Scheme `guard`/`try`).
     */
    resume_with_error(code: string, message: string, run_id?: number | null): any;
    /**
     * Resume a suspended trampoline with a JSON value, a `HostHandle`
     * (`{ __hostHandle: { realmId, handleId, originId, kind } }`), or an extended value
     * (`{ value, ext: { tag, payload } }`), returning the next `StepOutcome`.
     */
    resume_with_value(value_json: any, ext_json: any, provenance_point?: number | null, run_id?: number | null, attested?: boolean | null): any;
    /**
     * Invoke an exported Scheme callable (`__schemeCallable.handleId`) directly with a JSON
     * argument array (supporting re-entrant calls while an outer `HostCall` is suspended).
     */
    startCallCallable(handle_id: number, args_json: any, opts_json: any): any;
    /**
     * Parse and expand `source` using the session's active `macros` / `arena`, then evaluate
     * directly inside the session's active turn frame (standalone or re-entrant inside a
     * suspended `yieldHostCall`) so top-level `define`s and macros spill into the caller.
     */
    startExecInFrame(source: string, opts_json: any): any;
    /**
     * Execute a capability prelude against an isolated `preludeOnly` seed frame layered
     * above the current session scope. Macros defined in the prelude persist into `self.macros`,
     * and when `commit_defines` is true, bindings created by the prelude are queued for
     * promotion onto the user-facing session scope via `commitPreludes()`.
     */
    startExecPrelude(source: string, prelude_bindings_json: any, commit_defines: boolean, opts_json: any): any;
    /**
     * Start a `playback -> live` resume execution against `SigmaStore` for `region_id`.
     */
    startResumeExec(source: string, region_id: string, opts_json: any): any;
    /**
     * Parse, expand with `base_macro_prelude()`, start the stackless trampoline, and
     * step until the first `StepOutcome` (`done` | `yieldHostCall` | `yieldHostProcCall` | `yieldReadField` | `error`).
     */
    start_exec(source: string, opts_json: any): any;
}

/**
 * Incremental red-green semantic model wrapping `SchemeSemanticModel` and Mercury.
 */
export class WasmSemanticModel {
    free(): void;
    [Symbol.dispose](): void;
    /**
     * Compile the semantic model to TypeScript/JS using Mercury (`register`: `"run"` | `"read"`),
     * with optional external `TypeFacts` map keyed by numeric `NodeId` (string or number keys).
     */
    compile_ts(register: string, type_facts_json: any): any;
    /**
     * Emit virtual TypeScript for LSP/tsc type checking (Law V, no async/await).
     */
    emit_virtual_ts(): any;
    /**
     * Construct a new semantic model. When `manifest_json` is null/undefined, defaults
     * to `base_roster_manifest()`.
     */
    constructor(source: string, manifest_json: any);
    /**
     * Run the Layer S/Σ oracle prefix scan against the model's active manifest.
     */
    scan_oracle_prefix(prefix: string): any;
    /**
     * Incrementally update the program source using red-green per-form content hashes.
     */
    set_source(source: string): void;
    /**
     * Run eslint-style static validation over the current program.
     */
    validate_program(): any;
    /**
     * Return `{ hits, misses, earlyCutoffs, ... }` cache telemetry.
     */
    view_stats(): any;
    /**
     * Build the prospective whole-program wireframe graph.
     */
    wireframe_program(): any;
}

/**
 * Statically analyze a capability's `symbol.define` / `symbol.defineSyntax` declarations
 * (parse, FV locality, eager forward-ref, wireframe membership, transitive effectfulness,
 * contract purity, and callback purity).
 */
export function analyzeCapabilityDefines(input: any): any;

/**
 * Return the merged static `CapabilityManifest` covering all of `BASE_ROSTER`.
 */
export function baseRosterManifest(): any;

/**
 * Build a minimal closed runnable Scheme slice for `output_expr` (or the last non-define form).
 */
export function buildSlice(source: string, output_expr?: string | null): any;

/**
 * Compute optimal top-down SLP/MDL collapse decisions over a laminar candidate box forest.
 */
export function collapseMdl(forest_json: any, lambda: number): any;

/**
 * Losslessly decode an encoded JS/TS identifier back into its Scheme identifier.
 */
export function decodeSchemeIdent(ident: string): string;

/**
 * Losslessly encode any Scheme identifier into a valid JS/TS identifier.
 */
export function encodeSchemeIdent(name: string): string;

/**
 * Return the JSON Schema metadata for a named core capability, or `undefined` if unknown.
 */
export function getCapabilityMetadata(name: string): any;

/**
 * Check every leaf of `value_json` against recorded mints in `sigma_json` for `region_id`.
 */
export function groundingVerdictFromSigma(sigma_json: string, region_id: string, value_json: any, prov_ids: Uint32Array | number[]): any;

/**
 * Return the names of all 34 `BASE_ROSTER` capabilities in C3 linearization order.
 */
export function listBaseCapabilityNames(): any;

/**
 * Parse Scheme source into lossless boxed wire datums with exact UTF-16 `[start, end]` spans.
 */
export function parseProgramBoxed(source: string, strict: boolean): any;

/**
 * Run the standalone Layer S/Σ oracle prefix scan with zero `WasmSemanticModel` allocation.
 */
export function scanOraclePrefix(prefix: string, manifest_json: any): any;

/**
 * Strip `[fork_ord, PARALLEL_BRANCH_MARKER, branch_idx]` segments from a canonical JSON ordinal path.
 */
export function stripBranchTrackSegments(path: string): string;

/**
 * Fuse a static prospective `WireframeProgram` with a retrospective `SigmaStore` snapshot.
 */
export function wireframeToFlowGraph(source: string, manifest_json: any, sigma_json: string): any;

export type InitInput = RequestInfo | URL | Response | BufferSource | WebAssembly.Module;

export interface InitOutput {
    readonly memory: WebAssembly.Memory;
    readonly __wbg_wasmenginesession_free: (a: number, b: number) => void;
    readonly __wbg_wasmsemanticmodel_free: (a: number, b: number) => void;
    readonly analyzeCapabilityDefines: (a: any) => [number, number, number];
    readonly baseRosterManifest: () => [number, number, number];
    readonly buildSlice: (a: number, b: number, c: number, d: number) => [number, number, number];
    readonly collapseMdl: (a: any, b: number) => [number, number, number];
    readonly decodeSchemeIdent: (a: number, b: number) => [number, number, number, number];
    readonly encodeSchemeIdent: (a: number, b: number) => [number, number];
    readonly getCapabilityMetadata: (a: number, b: number) => [number, number, number];
    readonly groundingVerdictFromSigma: (a: number, b: number, c: number, d: number, e: any, f: number, g: number) => [number, number, number];
    readonly listBaseCapabilityNames: () => [number, number, number];
    readonly parseProgramBoxed: (a: number, b: number, c: number) => [number, number, number];
    readonly scanOraclePrefix: (a: number, b: number, c: any) => [number, number, number];
    readonly stripBranchTrackSegments: (a: number, b: number) => [number, number];
    readonly wasmenginesession_abortActive: (a: number, b: number, c: number, d: number, e: number, f: number, g: number) => [number, number, number];
    readonly wasmenginesession_abortParallelMap: (a: number, b: number, c: any, d: number, e: number, f: number, g: number) => [number, number, number];
    readonly wasmenginesession_boundNames: (a: number) => [number, number, number];
    readonly wasmenginesession_commitPreludes: (a: number) => [number, number];
    readonly wasmenginesession_commitResumeLiveCall: (a: number, b: any, c: number, d: number) => [number, number, number];
    readonly wasmenginesession_commitResumeLiveError: (a: number, b: number, c: number, d: number, e: number) => [number, number, number];
    readonly wasmenginesession_continueSlice: (a: number, b: number) => [number, number, number];
    readonly wasmenginesession_dispose: (a: number) => void;
    readonly wasmenginesession_export_sigma_json: (a: number) => [number, number, number, number];
    readonly wasmenginesession_gcCollect: (a: number) => [number, number, number];
    readonly wasmenginesession_gcStats: (a: number) => [number, number, number];
    readonly wasmenginesession_hermeticApplyWire: (a: number, b: number, c: number, d: any, e: any) => [number, number, number];
    readonly wasmenginesession_import_sigma_json: (a: number, b: number, c: number) => [number, number];
    readonly wasmenginesession_lookupBindingBoxed: (a: number, b: number, c: number) => [number, number, number];
    readonly wasmenginesession_new: (a: any, b: any, c: any) => [number, number, number];
    readonly wasmenginesession_releaseCallableExport: (a: number, b: number, c: number) => number;
    readonly wasmenginesession_replay_from_sigma: (a: number, b: number, c: number, d: number, e: number, f: any) => [number, number, number];
    readonly wasmenginesession_resumeParallelMap: (a: number, b: number, c: any) => [number, number, number];
    readonly wasmenginesession_resume_with_error: (a: number, b: number, c: number, d: number, e: number, f: number) => [number, number, number];
    readonly wasmenginesession_resume_with_value: (a: number, b: any, c: any, d: number, e: number, f: number) => [number, number, number];
    readonly wasmenginesession_startCallCallable: (a: number, b: number, c: any, d: any) => [number, number, number];
    readonly wasmenginesession_startExecInFrame: (a: number, b: number, c: number, d: any) => [number, number, number];
    readonly wasmenginesession_startExecPrelude: (a: number, b: number, c: number, d: any, e: number, f: any) => [number, number, number];
    readonly wasmenginesession_startResumeExec: (a: number, b: number, c: number, d: number, e: number, f: any) => [number, number, number];
    readonly wasmenginesession_start_exec: (a: number, b: number, c: number, d: any) => [number, number, number];
    readonly wasmsemanticmodel_compile_ts: (a: number, b: number, c: number, d: any) => [number, number, number];
    readonly wasmsemanticmodel_emit_virtual_ts: (a: number) => [number, number, number];
    readonly wasmsemanticmodel_new: (a: number, b: number, c: any) => [number, number, number];
    readonly wasmsemanticmodel_scan_oracle_prefix: (a: number, b: number, c: number) => [number, number, number];
    readonly wasmsemanticmodel_set_source: (a: number, b: number, c: number) => void;
    readonly wasmsemanticmodel_validate_program: (a: number) => [number, number, number];
    readonly wasmsemanticmodel_view_stats: (a: number) => [number, number, number];
    readonly wasmsemanticmodel_wireframe_program: (a: number) => [number, number, number];
    readonly wireframeToFlowGraph: (a: number, b: number, c: any, d: number, e: number) => [number, number, number];
    readonly __wbindgen_malloc: (a: number, b: number) => number;
    readonly __wbindgen_realloc: (a: number, b: number, c: number, d: number) => number;
    readonly __wbindgen_free: (a: number, b: number, c: number) => void;
    readonly __wbindgen_exn_store: (a: number) => void;
    readonly __externref_table_alloc: () => number;
    readonly __wbindgen_externrefs: WebAssembly.Table;
    readonly __externref_table_dealloc: (a: number) => void;
    readonly __wbindgen_start: () => void;
}

export type SyncInitInput = BufferSource | WebAssembly.Module;

/**
 * Instantiates the given `module`, which can either be bytes or
 * a precompiled `WebAssembly.Module`.
 *
 * @param {{ module: SyncInitInput }} module - Passing `SyncInitInput` directly is deprecated.
 *
 * @returns {InitOutput}
 */
export function initSync(module: { module: SyncInitInput } | SyncInitInput): InitOutput;

/**
 * If `module_or_path` is {RequestInfo} or {URL}, makes a request and
 * for everything else, calls `WebAssembly.instantiate` directly.
 *
 * @param {{ module_or_path: InitInput | Promise<InitInput> }} module_or_path - Passing `InitInput` directly is deprecated.
 *
 * @returns {Promise<InitOutput>}
 */
export default function __wbg_init (module_or_path?: { module_or_path: InitInput | Promise<InitInput> } | InitInput | Promise<InitInput>): Promise<InitOutput>;
