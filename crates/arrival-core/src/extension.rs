//! First-class `ValueExtension` registry for user-defined subtypes of R7RS base values
//! (`AString`, `ABool`, `AExact`, `AInexact`, `ADict`, `AVector`).
//!
//! Extensions are keyed by `OriginId` in `SessionSlab` / `WireScratchArena`, so
//! `with_provenance` automatically preserves both `ExtTag` and `ExtPayload` with zero
//! monkey-patching.

use crate::error::ArrivalError;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

/// Extension subtype tag (`0` is always the base un-extended R7RS type).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
pub struct ExtTag(pub u16);

/// Canonical tag for un-extended base R7RS values.
pub const BASE_EXT_TAG: ExtTag = ExtTag(0);

/// R7RS base types eligible for user-defined `ValueExtension` subtyping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BaseType {
    String,
    Bool,
    Exact,
    Inexact,
    Dict,
    Vector,
}

/// Cross-realm opaque handle to a JS/host object or callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct HostHandle {
    pub realm_id: u16,
    pub handle_id: u32,
    pub origin_id: u32,
}

/// Metadata payload carried by an extended value instance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum ExtPayload {
    Json(serde_json::Value),
    HostHandle(HostHandle),
}

/// Stored extension record keyed by `OriginId`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtEntry {
    pub tag: ExtTag,
    pub payload: ExtPayload,
}

/// Hook computing the derived extension payload for a unary operator (e.g. `not`).
pub type UnaryPropagationHook =
    Arc<dyn Fn(&str, &ExtPayload) -> Option<ExtPayload> + Send + Sync>;

/// Hook computing the derived extension payload for a binary operator (e.g. `and`, `+`).
pub type BinaryPropagationHook =
    Arc<dyn Fn(&str, &ExtPayload, &ExtPayload) -> Option<ExtPayload> + Send + Sync>;

/// Propagation rules for an algebraic `ValueExtension`.
#[derive(Clone, Default)]
pub struct AlgebraicHooks {
    pub unary: Option<UnaryPropagationHook>,
    pub binary: Option<BinaryPropagationHook>,
}

impl fmt::Debug for AlgebraicHooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AlgebraicHooks")
            .field("has_unary", &self.unary.is_some())
            .field("has_binary", &self.binary.is_some())
            .finish()
    }
}

/// How extension metadata behaves across derived operations.
#[derive(Debug, Clone, Default)]
pub enum PropagationPolicy {
    /// Drop the extension stamp when any operation derives a new value (e.g. `FilePath`).
    #[default]
    DropOnDerive,
    /// Transform or combine extension payloads via unary/binary hooks (e.g. `JevBool`).
    Algebraic(AlgebraicHooks),
}

/// Encoder hook for persisting an `ExtPayload` to `SigmaStore` JSON.
pub type SigmaEncodeHook =
    Arc<dyn Fn(&ExtPayload) -> Result<serde_json::Value, ArrivalError> + Send + Sync>;

/// Decoder hook for restoring an `ExtPayload` from `SigmaStore` JSON.
pub type SigmaDecodeHook =
    Arc<dyn Fn(&serde_json::Value) -> Result<ExtPayload, ArrivalError> + Send + Sync>;

/// Serialized wire form stored in `SigmaStore` across Durable Object hibernation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EncodedExtension {
    pub type_name: String,
    pub tag: ExtTag,
    pub payload: serde_json::Value,
}

/// JSON codec for persisting and restoring a `ValueExtension` across hibernation.
#[derive(Clone, Default)]
pub struct SigmaCodec {
    encode_fn: Option<SigmaEncodeHook>,
    decode_fn: Option<SigmaDecodeHook>,
}

impl fmt::Debug for SigmaCodec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SigmaCodec")
            .field("custom_encode", &self.encode_fn.is_some())
            .field("custom_decode", &self.decode_fn.is_some())
            .finish()
    }
}

impl SigmaCodec {
    /// Default JSON passthrough codec (rejects raw `HostHandle` payloads).
    pub fn json_passthrough() -> Self {
        Self::default()
    }

    pub fn custom(encode: SigmaEncodeHook, decode: SigmaDecodeHook) -> Self {
        Self {
            encode_fn: Some(encode),
            decode_fn: Some(decode),
        }
    }

    pub fn encode(&self, type_name: &str, payload: &ExtPayload) -> Result<serde_json::Value, ArrivalError> {
        if let Some(f) = &self.encode_fn {
            return f(payload);
        }
        match payload {
            ExtPayload::Json(v) => Ok(v.clone()),
            ExtPayload::HostHandle(h) => Err(ArrivalError::door_with_code(
                "E-SIGMA-NON-SERIALIZABLE",
                format!(
                    "extension '{type_name}' holds a HostHandle (realm={}, handle={}) that cannot be persisted to SigmaStore without a custom SigmaCodec",
                    h.realm_id, h.handle_id
                ),
            )),
        }
    }

    pub fn decode(&self, _type_name: &str, value: &serde_json::Value) -> Result<ExtPayload, ArrivalError> {
        if let Some(f) = &self.decode_fn {
            return f(value);
        }
        Ok(ExtPayload::Json(value.clone()))
    }
}

/// Descriptor for a registered user-defined `ValueExtension` subtype.
#[derive(Debug, Clone)]
pub struct ValueExtension {
    pub name: String,
    pub base_type: BaseType,
    pub propagation: PropagationPolicy,
    pub codec: SigmaCodec,
}

impl ValueExtension {
    pub fn new(
        name: impl Into<String>,
        base_type: BaseType,
        propagation: PropagationPolicy,
        codec: SigmaCodec,
    ) -> Self {
        Self {
            name: name.into(),
            base_type,
            propagation,
            codec,
        }
    }

    pub fn drop_on_derive(name: impl Into<String>, base_type: BaseType) -> Self {
        Self::new(
            name,
            base_type,
            PropagationPolicy::DropOnDerive,
            SigmaCodec::json_passthrough(),
        )
    }

    pub fn algebraic(
        name: impl Into<String>,
        base_type: BaseType,
        hooks: AlgebraicHooks,
        codec: SigmaCodec,
    ) -> Self {
        Self::new(name, base_type, PropagationPolicy::Algebraic(hooks), codec)
    }
}

/// Per-runtime registry assigning `ExtTag` IDs to registered `ValueExtension`s.
#[derive(Debug, Default, Clone)]
pub struct ExtensionRegistry {
    by_tag: Vec<ValueExtension>,
    by_name: HashMap<String, ExtTag>,
}

impl ExtensionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a new extension subtype and return its assigned `ExtTag` (`>= 1`).
    pub fn register(&mut self, ext: ValueExtension) -> Result<ExtTag, ArrivalError> {
        if self.by_name.contains_key(&ext.name) {
            return Err(ArrivalError::redefinition(format!("extension:{}", ext.name)));
        }
        let next_idx = self.by_tag.len() + 1;
        let tag_num = u16::try_from(next_idx).map_err(|_| {
            ArrivalError::budget_exceeded("maximum number of ValueExtensions (65535) exceeded")
        })?;
        let tag = ExtTag(tag_num);
        self.by_name.insert(ext.name.clone(), tag);
        self.by_tag.push(ext);
        Ok(tag)
    }

    pub fn get(&self, tag: ExtTag) -> Option<&ValueExtension> {
        if tag == BASE_EXT_TAG {
            return None;
        }
        self.by_tag.get((tag.0 - 1) as usize)
    }

    pub fn get_by_name(&self, name: &str) -> Option<(ExtTag, &ValueExtension)> {
        let &tag = self.by_name.get(name)?;
        let ext = self.get(tag)?;
        Some((tag, ext))
    }

    pub fn propagate_unary(&self, op: &str, entry: &ExtEntry) -> Option<ExtEntry> {
        let ext = self.get(entry.tag)?;
        match &ext.propagation {
            PropagationPolicy::DropOnDerive => None,
            PropagationPolicy::Algebraic(hooks) => {
                let hook = hooks.unary.as_ref()?;
                let payload = hook(op, &entry.payload)?;
                Some(ExtEntry {
                    tag: entry.tag,
                    payload,
                })
            }
        }
    }

    pub fn propagate_binary(&self, op: &str, lhs: &ExtEntry, rhs: &ExtEntry) -> Option<ExtEntry> {
        if lhs.tag != rhs.tag {
            return None;
        }
        let ext = self.get(lhs.tag)?;
        match &ext.propagation {
            PropagationPolicy::DropOnDerive => None,
            PropagationPolicy::Algebraic(hooks) => {
                let hook = hooks.binary.as_ref()?;
                let payload = hook(op, &lhs.payload, &rhs.payload)?;
                Some(ExtEntry {
                    tag: lhs.tag,
                    payload,
                })
            }
        }
    }

    pub fn encode_sigma(&self, entry: &ExtEntry) -> Result<EncodedExtension, ArrivalError> {
        let ext = self.get(entry.tag).ok_or_else(|| {
            ArrivalError::door_with_code(
                "E-UNKNOWN-EXTENSION",
                format!("unknown extension tag {}", entry.tag.0),
            )
        })?;
        let payload = ext.codec.encode(&ext.name, &entry.payload)?;
        Ok(EncodedExtension {
            type_name: ext.name.clone(),
            tag: entry.tag,
            payload,
        })
    }

    pub fn decode_sigma(&self, encoded: &EncodedExtension) -> Result<ExtEntry, ArrivalError> {
        let (tag, ext) = self.get_by_name(&encoded.type_name).ok_or_else(|| {
            ArrivalError::door_with_code(
                "E-UNKNOWN-EXTENSION",
                format!("unknown extension type '{}'", encoded.type_name),
            )
        })?;
        let payload = ext.codec.decode(&ext.name, &encoded.payload)?;
        Ok(ExtEntry { tag, payload })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn jev_bool_algebraic_not_and_sigma_round_trip() {
        let mut reg = ExtensionRegistry::new();
        let jev_tag = reg
            .register(ValueExtension::algebraic(
                "JevBool",
                BaseType::Bool,
                AlgebraicHooks {
                    unary: Some(Arc::new(|op, payload| {
                        if op != "not" {
                            return None;
                        }
                        let ExtPayload::Json(obj) = payload else {
                            return None;
                        };
                        let conf = obj.get("confidence")?.as_f64()?;
                        let alts = obj.get("alternatives")?.clone();
                        Some(ExtPayload::Json(json!({
                            "confidence": conf,
                            "alternatives": alts,
                            "negated": true,
                        })))
                    })),
                    binary: None,
                },
                SigmaCodec::json_passthrough(),
            ))
            .unwrap();

        let entry = ExtEntry {
            tag: jev_tag,
            payload: ExtPayload::Json(json!({
                "confidence": 0.92,
                "alternatives": [
                    { "value": true, "p": 0.92 },
                    { "value": false, "p": 0.08 }
                ]
            })),
        };

        let negated = reg.propagate_unary("not", &entry).unwrap();
        assert_eq!(negated.tag, jev_tag);
        if let ExtPayload::Json(v) = &negated.payload {
            assert_eq!(v["confidence"], 0.92);
            assert_eq!(v["negated"], true);
        } else {
            panic!("expected JSON payload");
        }

        // SigmaCodec round-trip through JSON string (simulating DO hibernation).
        let encoded = reg.encode_sigma(&entry).unwrap();
        let wire = serde_json::to_string(&encoded).unwrap();
        let restored: EncodedExtension = serde_json::from_str(&wire).unwrap();
        let decoded = reg.decode_sigma(&restored).unwrap();
        assert_eq!(decoded, entry);
    }

    #[test]
    fn file_path_drops_on_derive() {
        let mut reg = ExtensionRegistry::new();
        let fp_tag = reg
            .register(ValueExtension::drop_on_derive("FilePath", BaseType::String))
            .unwrap();

        let entry = ExtEntry {
            tag: fp_tag,
            payload: ExtPayload::Json(json!({ "root": "/workspace", "verified": true })),
        };
        assert!(reg.propagate_unary("string-upcase", &entry).is_none());
        assert!(reg.propagate_binary("string-append", &entry, &entry).is_none());
    }

    #[test]
    fn host_handle_refuses_default_sigma_encoding() {
        let mut reg = ExtensionRegistry::new();
        let tag = reg
            .register(ValueExtension::drop_on_derive("HostRef", BaseType::Dict))
            .unwrap();
        let entry = ExtEntry {
            tag,
            payload: ExtPayload::HostHandle(HostHandle {
                realm_id: 1,
                handle_id: 42,
                origin_id: 7,
            }),
        };
        assert_eq!(reg.encode_sigma(&entry).unwrap_err().code(), "E-SIGMA-NON-SERIALIZABLE");
    }
}
