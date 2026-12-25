use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Declared provenance origin of a symbol's output value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OutputOrigin {
    AllSource,
    AllPipe,
    Mixed,
    Void,
}

/// Static provenance metadata for a callable argument slot.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallableSlotMeta {
    pub slot: usize,
    pub effectful: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Declaration-driven provenance metadata read off `Contract` (`SymbolProvenanceMeta`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SymbolProvenanceMeta {
    pub effectful: bool,
    pub output_origin: OutputOrigin,
    pub sink: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub callables: Vec<CallableSlotMeta>,
    #[serde(default)]
    pub parallelizing: bool,
    #[serde(default)]
    pub out_of_time: bool,
}

impl SymbolProvenanceMeta {
    pub fn pure_pipe() -> Self {
        Self {
            effectful: false,
            output_origin: OutputOrigin::AllPipe,
            sink: false,
            callables: Vec::new(),
            parallelizing: false,
            out_of_time: false,
        }
    }

    pub fn source() -> Self {
        Self {
            effectful: true,
            output_origin: OutputOrigin::AllSource,
            sink: false,
            callables: Vec::new(),
            parallelizing: false,
            out_of_time: false,
        }
    }

    pub fn sink() -> Self {
        Self {
            effectful: true,
            output_origin: OutputOrigin::Void,
            sink: true,
            callables: Vec::new(),
            parallelizing: false,
            out_of_time: false,
        }
    }

    pub fn fan() -> Self {
        Self {
            effectful: false,
            output_origin: OutputOrigin::AllPipe,
            sink: false,
            callables: vec![CallableSlotMeta {
                slot: 0,
                effectful: false,
                name: Some("fn".to_string()),
            }],
            parallelizing: true,
            out_of_time: false,
        }
    }

    /// True when the symbol neither performs effects nor mints source provenance.
    pub fn is_pure_pipe(&self) -> bool {
        !self.effectful
            && !self.sink
            && matches!(self.output_origin, OutputOrigin::AllPipe | OutputOrigin::Void)
            && !self.parallelizing
            && !self.out_of_time
    }

    /// True when the symbol represents an ordered effect/output sink.
    pub fn is_sink(&self) -> bool {
        self.sink || (self.effectful && self.output_origin == OutputOrigin::Void)
    }

    /// True when the symbol mints new source provenance (`all-source` or `mixed`).
    pub fn is_source(&self) -> bool {
        !self.is_sink() && matches!(self.output_origin, OutputOrigin::AllSource | OutputOrigin::Mixed)
    }

    /// True when the symbol is a parallelizing fan host (e.g. `map`, `filter`).
    pub fn is_fan(&self) -> bool {
        self.parallelizing
    }
}

impl Default for SymbolProvenanceMeta {
    fn default() -> Self {
        Self::pure_pipe()
    }
}

/// Declared caching semantics for a symbol contract.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CacheClass {
    #[default]
    Pure,
    Request,
    Session,
    Volatile,
    Never,
}

/// Value-position lowering policy for a symbol contract.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RefPolicy {
    Eta,
    #[default]
    Shim,
    Door,
}

/// Closed taxonomy of compile-time / static-validation door refusals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DoorCategory {
    ProhibitedDynamics,
    NotImplemented,
    MissingConfiguration,
    UnsupportedForm,
    Opaque,
}

/// Metadata carried by a declared door binding.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoorMeta {
    pub category: DoorCategory,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs_config: Option<String>,
}

/// Instantiated callable signature facts at a particular use site.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallableTypeFacts {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arity: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub param_facts: Vec<TypeFacts>,
}

/// Closed pure-data fact vocabulary matching `@here.build/arrival/emit`'s `TypeFacts`.
///
/// Asyncness and numeric exactness are deliberately excluded per Mercury constitution
/// §3.3 (Laws V and W). Absent facts always degrade conservatively (Law F).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TypeFacts {
    #[serde(default, skip_serializing_if = "is_false")]
    pub boolean: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub non_empty_list: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length_at_least: Option<usize>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub list: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub pair: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub element_facts: Option<Box<TypeFacts>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callable: Option<CallableTypeFacts>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub stringy: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub numeric: bool,
}

fn is_false(v: &bool) -> bool {
    !*v
}

impl TypeFacts {
    pub fn proven_boolean() -> Self {
        Self {
            boolean: true,
            ..Self::default()
        }
    }

    pub fn proven_non_empty_list() -> Self {
        Self {
            list: true,
            pair: true,
            non_empty_list: true,
            length_at_least: Some(1),
            ..Self::default()
        }
    }

    pub fn proven_numeric() -> Self {
        Self {
            numeric: true,
            ..Self::default()
        }
    }

    pub fn proven_stringy() -> Self {
        Self {
            stringy: true,
            ..Self::default()
        }
    }
}

/// Static declaration manifest for one bound symbol.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SymbolContractManifest {
    pub name: String,
    #[serde(default = "default_true")]
    pub callable: bool,
    /// Seed for Mercury's `asyncness_of` fixpoint (kept out of `TypeFacts` per Law W).
    #[serde(default)]
    pub is_async: bool,
    /// Whether this symbol ships a direct idiomatic emit rule.
    #[serde(default)]
    pub has_emit_rule: bool,
    /// Static narrowing-form grammar exemption flag (Law N).
    #[serde(default)]
    pub narrows: bool,
    #[serde(default)]
    pub cache_class: CacheClass,
    #[serde(default)]
    pub ref_policy: RefPolicy,
    #[serde(default)]
    pub provenance: SymbolProvenanceMeta,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub door: Option<DoorMeta>,
}

fn default_true() -> bool {
    true
}

impl SymbolContractManifest {
    pub fn pure_fn(name: impl Into<String>, has_emit_rule: bool) -> Self {
        Self {
            name: name.into(),
            callable: true,
            is_async: false,
            has_emit_rule,
            narrows: false,
            cache_class: CacheClass::Pure,
            ref_policy: RefPolicy::Shim,
            provenance: SymbolProvenanceMeta::pure_pipe(),
            door: None,
        }
    }

    pub fn source_fn(name: impl Into<String>, is_async: bool) -> Self {
        Self {
            name: name.into(),
            callable: true,
            is_async,
            has_emit_rule: false,
            narrows: false,
            cache_class: CacheClass::Request,
            ref_policy: RefPolicy::Shim,
            provenance: SymbolProvenanceMeta::source(),
            door: None,
        }
    }

    pub fn sink_fn(name: impl Into<String>, is_async: bool) -> Self {
        Self {
            name: name.into(),
            callable: true,
            is_async,
            has_emit_rule: false,
            narrows: false,
            cache_class: CacheClass::Never,
            ref_policy: RefPolicy::Shim,
            provenance: SymbolProvenanceMeta::sink(),
            door: None,
        }
    }

    pub fn fan_fn(name: impl Into<String>, has_emit_rule: bool) -> Self {
        Self {
            name: name.into(),
            callable: true,
            is_async: false,
            has_emit_rule,
            narrows: false,
            cache_class: CacheClass::Pure,
            ref_policy: RefPolicy::Shim,
            provenance: SymbolProvenanceMeta::fan(),
            door: None,
        }
    }

    pub fn door_symbol(name: impl Into<String>, door: DoorMeta) -> Self {
        Self {
            name: name.into(),
            callable: true,
            is_async: false,
            has_emit_rule: false,
            narrows: false,
            cache_class: CacheClass::Never,
            ref_policy: RefPolicy::Door,
            provenance: SymbolProvenanceMeta::pure_pipe(),
            door: Some(door),
        }
    }

    pub fn with_ref_policy(mut self, policy: RefPolicy) -> Self {
        self.ref_policy = policy;
        self
    }

    pub fn with_narrows(mut self, narrows: bool) -> Self {
        self.narrows = narrows;
        self
    }

    pub fn with_cache_class(mut self, cache_class: CacheClass) -> Self {
        self.cache_class = cache_class;
        self
    }

    pub fn with_async(mut self, is_async: bool) -> Self {
        self.is_async = is_async;
        self
    }
}

/// Complete capability/environment manifest consumed by the static plane and Mercury views.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapabilityManifest {
    pub id: String,
    #[serde(default)]
    pub symbols: BTreeMap<String, SymbolContractManifest>,
    #[serde(default)]
    pub keywords: BTreeSet<String>,
    /// Soundness switch: when true, `unbound-symbol` degrades from error to warning.
    #[serde(default)]
    pub has_impure_resolver: bool,
}

impl CapabilityManifest {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            symbols: BTreeMap::new(),
            keywords: BTreeSet::new(),
            has_impure_resolver: false,
        }
    }

    pub fn insert(&mut self, sym: SymbolContractManifest) {
        self.symbols.insert(sym.name.clone(), sym);
    }

    pub fn insert_keyword(&mut self, kw: impl Into<String>) {
        self.keywords.insert(kw.into());
    }

    pub fn lookup(&self, name: &str) -> Option<&SymbolContractManifest> {
        self.symbols.get(name)
    }

    pub fn is_base_name(&self, name: &str) -> bool {
        self.symbols.contains_key(name) || self.keywords.contains(name) || is_cxr_name(name)
    }

    pub fn is_callable(&self, name: &str) -> bool {
        if self.keywords.contains(name) || is_cxr_name(name) {
            return true;
        }
        self.symbols.get(name).is_some_and(|s| s.callable)
    }

    pub fn is_keyword(&self, name: &str) -> bool {
        self.keywords.contains(name)
    }

    pub fn merge(&mut self, other: &CapabilityManifest) {
        for (k, v) in &other.symbols {
            self.symbols.insert(k.clone(), v.clone());
        }
        for kw in &other.keywords {
            self.keywords.insert(kw.clone());
        }
        self.has_impure_resolver |= other.has_impure_resolver;
    }

    /// Minimal built-in arrival-core manifest for tests and standalone usage.
    pub fn default_arrival_core() -> Self {
        let mut m = Self::new("arrival-core");

        for kw in [
            "define",
            "define-syntax",
            "define-syntax-rule",
            "define-macro",
            "lambda",
            "case-lambda",
            "named-lambda",
            "if",
            "cond",
            "case",
            "when",
            "unless",
            "and",
            "or",
            "let",
            "let*",
            "letrec",
            "letrec*",
            "let-syntax",
            "letrec-syntax",
            "do",
            "while",
            "begin",
            "quote",
            "quasiquote",
            "unquote",
            "unquote-splicing",
            "require",
            "else",
            "=>",
            "guard",
            "try",
            "set!",
            "call/cc",
            "dynamic-wind",
        ] {
            m.insert_keyword(kw);
        }

        for emit_sym in [
            "+", "-", "*", "/", "quotient", "modulo", "remainder", "=", "<", ">", "<=", ">=",
            "not", "eq?", "eqv?", "equal?", "list", "vector", "dict", "cons", "append",
            "length", "vector-length", "string-length", "string-append", "list-ref", "vector-ref",
            "dict-ref",
        ] {
            m.insert(SymbolContractManifest::pure_fn(emit_sym, true));
        }

        m.insert(SymbolContractManifest::pure_fn("car", true).with_ref_policy(RefPolicy::Eta));
        m.insert(SymbolContractManifest::pure_fn("cdr", true).with_ref_policy(RefPolicy::Eta));

        for pred in [
            "null?", "pair?", "list?", "number?", "string?", "boolean?", "vector?", "dict?",
            "symbol?", "zero?", "empty?",
        ] {
            m.insert(
                SymbolContractManifest::pure_fn(pred, true)
                    .with_narrows(true)
                    .with_ref_policy(RefPolicy::Eta),
            );
        }

        for fan_sym in ["map", "filter", "for-each"] {
            m.insert(SymbolContractManifest::fan_fn(fan_sym, true));
        }

        for shim_sym in ["fold", "foldl", "foldr", "apply", "reverse", "assoc", "member"] {
            m.insert(SymbolContractManifest::pure_fn(shim_sym, false));
        }

        for sink_sym in ["display", "println", "write", "newline"] {
            m.insert(SymbolContractManifest::sink_fn(sink_sym, false));
        }

        m
    }
}

/// True for synthesized `c[ad]+r` accessors (e.g. `car`, `cdr`, `cadr`, `cddr`).
pub fn is_cxr_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() >= 3
        && bytes[0] == b'c'
        && bytes[bytes.len() - 1] == b'r'
        && bytes[1..bytes.len() - 1]
            .iter()
            .all(|&b| b == b'a' || b == b'd')
}
