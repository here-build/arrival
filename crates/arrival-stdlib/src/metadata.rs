//! Static JSON Schema capability metadata for all 36 core `EnvCapability` packs
//! (`BASE_ROSTER` C3 closure + `arrival/overridable` + `arrival/schema`).

use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;

const CAPABILITY_METADATA_JSON: &str = include_str!("capability_metadata.json");

struct CapabilityCatalog {
    base_names: Vec<&'static str>,
    all_names: Vec<&'static str>,
    by_name: BTreeMap<&'static str, &'static Value>,
}

fn catalog() -> &'static CapabilityCatalog {
    static CATALOG: OnceLock<CapabilityCatalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let parsed: &'static Vec<Value> = Box::leak(Box::new(
            serde_json::from_str(CAPABILITY_METADATA_JSON)
                .expect("embedded capability_metadata.json must be valid JSON array"),
        ));
        let mut base_names = Vec::new();
        let mut all_names = Vec::with_capacity(parsed.len());
        let mut by_name = BTreeMap::new();
        for entry in parsed {
            let name = entry
                .get("name")
                .and_then(Value::as_str)
                .expect("capability metadata entry must have string `name`");
            let in_base = entry
                .get("inBaseRoster")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if in_base {
                base_names.push(name);
            }
            all_names.push(name);
            by_name.insert(name, entry);
        }
        CapabilityCatalog {
            base_names,
            all_names,
            by_name,
        }
    })
}

/// Return the names of all 34 `BASE_ROSTER` capabilities in C3 linearization order.
pub fn list_base_capability_names() -> Vec<&'static str> {
    catalog().base_names.clone()
}

/// Return the canonical JSON Schema metadata entry for a core capability by name.
pub fn get_capability_metadata(name: &str) -> Option<&'static Value> {
    catalog().by_name.get(name).copied()
}

/// Return the names of all 36 catalogued core capabilities (`BASE_ROSTER` + `arrival/overridable` + `arrival/schema`).
pub fn list_all_capability_names() -> Vec<&'static str> {
    catalog().all_names.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_contains_34_base_plus_overridable_and_schema_with_valid_deps() {
        let base_names = list_base_capability_names();
        let all_names = list_all_capability_names();
        assert_eq!(base_names.len(), 34, "expected 34 BASE_ROSTER capabilities");
        assert_eq!(all_names.len(), 36, "expected 36 total core capabilities");
        assert!(!base_names.contains(&"arrival/overridable"));
        assert!(!base_names.contains(&"arrival/schema"));
        assert!(get_capability_metadata("arrival/overridable").is_some());
        assert!(get_capability_metadata("arrival/schema").is_some());
        assert!(get_capability_metadata("scheme/does-not-exist").is_none());

        for name in &all_names {
            let cap = get_capability_metadata(name).expect("capability present");
            let deps = cap
                .get("deps")
                .and_then(Value::as_array)
                .expect("capability has deps array");
            for dep in deps {
                let dep_name = dep.as_str().expect("dep is string");
                assert!(
                    get_capability_metadata(dep_name).is_some(),
                    "capability `{name}` references missing dep `{dep_name}`"
                );
            }
        }
    }

    #[test]
    fn numeric_plus_and_special_metadata_fields_round_trip() {
        let numeric = get_capability_metadata("scheme/numeric").expect("scheme/numeric");
        let symbols = numeric
            .get("symbols")
            .and_then(Value::as_array)
            .expect("symbols array");
        let plus = symbols
            .iter()
            .find(|s| s.get("name").and_then(Value::as_str) == Some("+"))
            .expect("+ symbol");
        assert_eq!(plus.get("arm").and_then(Value::as_str), Some("native"));
        assert_eq!(plus.get("effectful").and_then(Value::as_bool), Some(false));
        assert_eq!(plus.get("hasEmitRule").and_then(Value::as_bool), Some(true));
        assert!(plus.get("input").is_some());
        assert_eq!(
            plus.get("inputRest")
                .and_then(|r| r.get("x-arrival"))
                .and_then(Value::as_str),
            Some("schemeNumber")
        );
        let out = plus
            .get("output")
            .and_then(Value::as_array)
            .expect("output array");
        assert_eq!(out.len(), 1);
        assert_eq!(
            out[0].get("x-arrival").and_then(Value::as_str),
            Some("schemeNumber")
        );
        assert_eq!(
            out[0].get("x-arrival-pipe").and_then(Value::as_bool),
            Some(true)
        );

        let overridable =
            get_capability_metadata("arrival/overridable").expect("arrival/overridable");
        assert!(overridable.get("configuration").is_some());
        let eq = get_capability_metadata("scheme/equality").expect("scheme/equality");
        let eq_syms = eq.get("symbols").and_then(Value::as_array).expect("eq syms");
        let pair_p = eq_syms
            .iter()
            .find(|s| s.get("name").and_then(Value::as_str) == Some("pair?"))
            .expect("pair?");
        assert_eq!(
            pair_p
                .get("narrows")
                .and_then(|n| n.get("witness"))
                .and_then(Value::as_str),
            Some("pair?")
        );
        assert_eq!(pair_p.get("refPolicy").and_then(Value::as_str), Some("eta"));
        let nil_p = eq_syms
            .iter()
            .find(|s| s.get("name").and_then(Value::as_str) == Some("nil?"))
            .expect("nil?");
        assert_eq!(nil_p.get("arm").and_then(Value::as_str), Some("alias"));
        assert_eq!(
            nil_p.get("aliasTarget").and_then(Value::as_str),
            Some("null?")
        );
    }
}
