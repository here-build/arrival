/* tslint:disable */
/* eslint-disable */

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
     * Return `{ hits, misses, earlyCutoffs, revision }` cache telemetry.
     */
    view_stats(): any;
    /**
     * Build the prospective whole-program wireframe graph.
     */
    wireframe_program(): any;
}

/**
 * Return the merged static `CapabilityManifest` covering all of `BASE_ROSTER`.
 */
export function baseRosterManifest(): any;

/**
 * Losslessly decode an encoded JS/TS identifier back into its Scheme identifier.
 */
export function decodeSchemeIdent(ident: string): string;

/**
 * Losslessly encode any Scheme identifier into a valid JS/TS identifier.
 */
export function encodeSchemeIdent(name: string): string;

/**
 * Run the standalone Layer S/Σ oracle prefix scan with zero `WasmSemanticModel` allocation.
 */
export function scanOraclePrefix(prefix: string, manifest_json: any): any;

export type InitInput = RequestInfo | URL | Response | BufferSource | WebAssembly.Module;

export interface InitOutput {
    readonly memory: WebAssembly.Memory;
    readonly __wbg_wasmsemanticmodel_free: (a: number, b: number) => void;
    readonly baseRosterManifest: () => [number, number, number];
    readonly decodeSchemeIdent: (a: number, b: number) => [number, number, number, number];
    readonly encodeSchemeIdent: (a: number, b: number) => [number, number];
    readonly scanOraclePrefix: (a: number, b: number, c: any) => [number, number, number];
    readonly wasmsemanticmodel_compile_ts: (a: number, b: number, c: number, d: any) => [number, number, number];
    readonly wasmsemanticmodel_emit_virtual_ts: (a: number) => [number, number, number];
    readonly wasmsemanticmodel_new: (a: number, b: number, c: any) => [number, number, number];
    readonly wasmsemanticmodel_scan_oracle_prefix: (a: number, b: number, c: number) => [number, number, number];
    readonly wasmsemanticmodel_set_source: (a: number, b: number, c: number) => void;
    readonly wasmsemanticmodel_validate_program: (a: number) => [number, number, number];
    readonly wasmsemanticmodel_view_stats: (a: number) => [number, number, number];
    readonly wasmsemanticmodel_wireframe_program: (a: number) => [number, number, number];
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
