//! Standalone WebAssembly ABI for Arrival Mercury (`wasm32-unknown-unknown`,
//! zero `unsafe`), exposing:
//! - [`WasmSemanticModel`]: incremental red-green `SchemeSemanticModel` wrapper with
//!   static validation, S/Σ oracle prefix scan, wireframe construction, Mercury TS
//!   compilation (`run` / `read`), and virtual TypeScript emission.
//! - Standalone static exports: `baseRosterManifest`, `scanOraclePrefix`,
//!   `encodeSchemeIdent`, `decodeSchemeIdent`.

#![forbid(unsafe_code)]
#![deny(unused_must_use)]

use arrival_mercury::{
    CompileRegister, compile_model, compile_model_with_facts, decode_scheme_ident, emit_virtual_ts,
    encode_scheme_ident,
};
use arrival_semantic_model::{
    CapabilityManifest, NodeId, SchemeSemanticModel, TypeFacts, scan_oracle_prefix,
};
use arrival_stdlib::base_roster_manifest;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use wasm_bindgen::prelude::*;

fn to_js<T: Serialize>(value: &T) -> Result<JsValue, JsValue> {
    let serializer = serde_wasm_bindgen::Serializer::new()
        .serialize_maps_as_objects(true)
        .serialize_missing_as_null(true);
    value
        .serialize(&serializer)
        .map_err(|e| JsValue::from_str(&e.to_string()))
}

fn from_js_opt<T: for<'de> Deserialize<'de>>(value: JsValue) -> Result<Option<T>, JsValue> {
    if value.is_undefined() || value.is_null() {
        return Ok(None);
    }
    serde_wasm_bindgen::from_value(value)
        .map(Some)
        .map_err(|e| JsValue::from_str(&format!("invalid argument JSON: {e}")))
}

fn err_js(code: &str, message: impl AsRef<str>) -> JsValue {
    JsValue::from_str(&format!("[{code}] {}", message.as_ref()))
}

fn parse_compile_register(register: &str) -> Result<CompileRegister, JsValue> {
    match register {
        "run" => Ok(CompileRegister::Run),
        "read" => Ok(CompileRegister::Read),
        other => Err(err_js(
            "E-INVALID-REGISTER",
            format!("invalid compile register '{other}'; expected 'run' or 'read'"),
        )),
    }
}

/// Incremental red-green semantic model wrapping `SchemeSemanticModel` and Mercury.
#[wasm_bindgen]
pub struct WasmSemanticModel {
    inner: SchemeSemanticModel,
}

#[wasm_bindgen]
impl WasmSemanticModel {
    /// Construct a new semantic model. When `manifest_json` is null/undefined, defaults
    /// to `base_roster_manifest()`.
    #[wasm_bindgen(constructor)]
    pub fn new(source: &str, manifest_json: JsValue) -> Result<WasmSemanticModel, JsValue> {
        let manifest: CapabilityManifest = match from_js_opt(manifest_json)? {
            Some(m) => m,
            None => base_roster_manifest(),
        };
        Ok(Self {
            inner: SchemeSemanticModel::new(source, manifest),
        })
    }

    /// Incrementally update the program source using red-green per-form content hashes.
    pub fn set_source(&mut self, source: &str) {
        self.inner.set_source(source);
    }

    /// Return `{ hits, misses, earlyCutoffs, revision }` cache telemetry.
    pub fn view_stats(&self) -> Result<JsValue, JsValue> {
        to_js(&self.inner.view_stats())
    }

    /// Run eslint-style static validation over the current program.
    pub fn validate_program(&self) -> Result<JsValue, JsValue> {
        to_js(&self.inner.validate_program())
    }

    /// Run the Layer S/Σ oracle prefix scan against the model's active manifest.
    pub fn scan_oracle_prefix(&self, prefix: &str) -> Result<JsValue, JsValue> {
        to_js(&self.inner.scan_oracle_prefix(prefix))
    }

    /// Build the prospective whole-program wireframe graph.
    pub fn wireframe_program(&self) -> Result<JsValue, JsValue> {
        to_js(&self.inner.wireframe_program())
    }

    /// Compile the semantic model to TypeScript/JS using Mercury (`register`: `"run"` | `"read"`),
    /// with optional external `TypeFacts` map keyed by numeric `NodeId` (string or number keys).
    pub fn compile_ts(
        &self,
        register: &str,
        type_facts_json: JsValue,
    ) -> Result<JsValue, JsValue> {
        let reg = parse_compile_register(register)?;
        let facts_opt: Option<BTreeMap<String, TypeFacts>> = from_js_opt(type_facts_json)?;
        let output = match facts_opt {
            None => compile_model(&self.inner, reg),
            Some(raw_map) => {
                let mut facts = BTreeMap::new();
                for (k, v) in raw_map {
                    let node_id = k.parse::<u32>().map_err(|_| {
                        err_js(
                            "E-INVALID-NODE-ID",
                            format!("type_facts key '{k}' must be an unsigned integer NodeId"),
                        )
                    })?;
                    facts.insert(NodeId(node_id), v);
                }
                compile_model_with_facts(&self.inner, reg, &facts)
            }
        };
        to_js(&output)
    }

    /// Emit virtual TypeScript for LSP/tsc type checking (Law V, no async/await).
    pub fn emit_virtual_ts(&self) -> Result<JsValue, JsValue> {
        to_js(&emit_virtual_ts(&self.inner))
    }
}

/// Return the merged static `CapabilityManifest` covering all of `BASE_ROSTER`.
#[wasm_bindgen(js_name = "baseRosterManifest")]
pub fn wasm_base_roster_manifest() -> Result<JsValue, JsValue> {
    to_js(&base_roster_manifest())
}

/// Run the standalone Layer S/Σ oracle prefix scan with zero `WasmSemanticModel` allocation.
#[wasm_bindgen(js_name = "scanOraclePrefix")]
pub fn wasm_scan_oracle_prefix(prefix: &str, manifest_json: JsValue) -> Result<JsValue, JsValue> {
    let manifest: Option<CapabilityManifest> = from_js_opt(manifest_json)?;
    to_js(&scan_oracle_prefix(prefix, manifest.as_ref()))
}

/// Losslessly encode any Scheme identifier into a valid JS/TS identifier.
#[wasm_bindgen(js_name = "encodeSchemeIdent")]
pub fn wasm_encode_scheme_ident(name: &str) -> String {
    encode_scheme_ident(name)
}

/// Losslessly decode an encoded JS/TS identifier back into its Scheme identifier.
#[wasm_bindgen(js_name = "decodeSchemeIdent")]
pub fn wasm_decode_scheme_ident(ident: &str) -> Result<String, JsValue> {
    decode_scheme_ident(ident).map_err(|e| err_js("E-IDENT-DECODE", e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mercury_semantic_model_compile_virtual_ts_and_ident_roundtrip() {
        let manifest = base_roster_manifest();
        let mut sm = SchemeSemanticModel::new(
            "(define a (+ 1 2))\n(define b (+ 3 4))\n(car xs)",
            manifest.clone(),
        );
        let _ = sm.validate_program();
        sm.reset_view_stats();
        sm.set_source("(define a (+ 1 2))\n(define b (+ 30 40))\n(car xs)");
        let _ = sm.validate_program();
        assert!(sm.view_stats().hits >= 1);

        let run_out = compile_model(&sm, CompileRegister::Run);
        let read_out = compile_model(&sm, CompileRegister::Read);
        assert!(run_out.code.contains("car(xs)"));
        assert!(read_out.code.contains("xs[0]"));

        let vt = emit_virtual_ts(&sm);
        assert!(!vt.code.contains("async"));

        let oracle = scan_oracle_prefix("(let ((x 1)) (+ x ", Some(&manifest));
        assert!(oracle.depth >= 2);
        assert!(oracle.scope_locals.iter().any(|s| s == "x"));

        let enc = encode_scheme_ident("string->number");
        assert_eq!(decode_scheme_ident(&enc).unwrap(), "string->number");
    }
}
