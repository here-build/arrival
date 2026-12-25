pub mod coreform;
pub mod define_bake;
pub mod manifest;
pub mod mercury_views;
pub mod query_db;
pub mod static_plane;
pub mod wireframe;

pub use coreform::{
    Binding, CoreForm, CoreFormKind, CoreProgram, DictEntry, LetKind, Literal, NodeId, ParamList,
    classify_forms, content_hash_form, free_vars, hash_value, render_core_form,
};
pub use define_bake::{
    AnalyzeCapabilityDefinesErr, AnalyzeCapabilityDefinesInput, AnalyzeCapabilityDefinesOk,
    AnalyzeCapabilityDefinesOutput, DefineBakeErrorJson, DefineCallableSlotMeta, DefineEntryInput,
    DefineExistingMeta, KEYWORD_SYNTAX_BASELINE, analyze_capability_defines,
};
pub use manifest::{
    CacheClass, CallableSlotMeta, CallableTypeFacts, CapabilityManifest, DoorCategory, DoorMeta,
    OutputOrigin, RefPolicy, SymbolContractManifest, SymbolProvenanceMeta, TypeFacts, is_cxr_name,
};
pub use mercury_views::{
    AllocatedNames, Asyncness, AsyncnessPlan, BindingCensus, BindingSite, GuardForm, ImportPlan,
    KeepReason, LoweringDecision, RequireImport, ShakeDecision, ShakePlan, allocate_names,
    binding_census, compute_asyncness, compute_imports, guard_form_at, lowering_decision_for,
    sanitize_js_ident, shake_program,
};
pub use query_db::{FormKey, FormRecord, FormWireframeSummary, QueryDb, Revision, ViewStats};
pub use static_plane::{
    CursorPosition, DiagnosticCode, DiagnosticSeverity, FormKind, OraclePrefixResult, SiteRef,
    ValidationDiagnostic, scan_oracle_prefix, suggest_from_vocabulary, validate_program,
};
pub use wireframe::{
    ClosureRefTarget, DefineTemplate, EmittedWire, FactVerb, LocalityViolation,
    PreludeClassification, Wire, WireConsumer, WireFact, WireParam, WirePathStep, WireframeGraph,
    WireframeNode, WireframeProgram, build_wireframe, classify_program_prelude,
    summarize_form_wireframe, verify_wire_locality,
};

use arrival_syntax::{ParseSyntaxOptions, SyntaxDiagnostic, parse_syntax};
use std::collections::{BTreeMap, BTreeSet};

/// Unified Roslyn/Salsa-style incremental semantic model over an Arrival Scheme program.
///
/// Unifies Arrival's static plane (`S/Σ` oracle, static validator, `WireframeProgram`)
/// and Mercury's lookahead-only decision queries (`shake_of`, `asyncness_of`,
/// `lowering_decision_at`, `guard_form_of`, `binding_census_of`, `allocate_names`,
/// `imports_of`) behind one red-green memoized query database.
pub struct SchemeSemanticModel {
    source: String,
    manifest: CapabilityManifest,
    syntax_diagnostics: Vec<SyntaxDiagnostic>,
    program: CoreProgram,
    type_facts: BTreeMap<NodeId, TypeFacts>,
    exported_roots: BTreeSet<String>,
    db: QueryDb,
}

impl SchemeSemanticModel {
    /// Parses, normalizes, and classifies `source` against `manifest`.
    pub fn new(source: &str, manifest: CapabilityManifest) -> Self {
        let (program, syntax_diagnostics) = parse_and_classify(source);
        let manifest_hash = hash_value(&manifest);
        let db = QueryDb::new(&program.forms, manifest_hash);
        Self {
            source: source.to_string(),
            manifest,
            syntax_diagnostics,
            program,
            type_facts: BTreeMap::new(),
            exported_roots: BTreeSet::new(),
            db,
        }
    }

    /// Incrementally updates the source text using red-green per-form content hashes.
    ///
    /// Unchanged top-level forms preserve their cached query results with early cutoff.
    pub fn set_source(&mut self, source: &str) {
        if self.source == source {
            return;
        }
        let (program, syntax_diagnostics) = parse_and_classify(source);
        self.db.update_forms(&program.forms);
        self.source = source.to_string();
        self.program = program;
        self.syntax_diagnostics = syntax_diagnostics;
    }

    /// Replaces the capability manifest, invalidating manifest-dependent queries only if changed.
    pub fn set_manifest(&mut self, manifest: CapabilityManifest) {
        let new_hash = hash_value(&manifest);
        self.db.update_manifest_hash(new_hash);
        self.manifest = manifest;
    }

    /// Replaces the external `TypeFacts` side table (Law F applies for absent entries).
    pub fn set_type_facts(&mut self, facts: BTreeMap<NodeId, TypeFacts>) {
        self.type_facts = facts;
    }

    /// Inserts or updates a single node's `TypeFacts` entry.
    pub fn insert_type_fact(&mut self, node_id: NodeId, fact: TypeFacts) {
        self.type_facts.insert(node_id, fact);
    }

    /// Marks top-level define names as explicit export roots for `shake_of`.
    pub fn set_exported_roots(&mut self, roots: BTreeSet<String>) {
        self.exported_roots = roots;
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn revision(&self) -> Revision {
        self.db.revision()
    }

    pub fn program(&self) -> &CoreProgram {
        &self.program
    }

    pub fn manifest(&self) -> &CapabilityManifest {
        &self.manifest
    }

    pub fn syntax_diagnostics(&self) -> &[SyntaxDiagnostic] {
        &self.syntax_diagnostics
    }

    pub fn view_stats(&self) -> ViewStats {
        self.db.view_stats()
    }

    pub fn reset_view_stats(&self) {
        self.db.reset_view_stats();
    }

    pub fn changed_form_indices(&self) -> &[usize] {
        self.db.changed_indices()
    }

    /// Cached per-form free variable references (red-green memoized, respects lexical shadowing).
    pub fn form_refs(&self, form_idx: usize) -> BTreeSet<String> {
        let Some((key, input_hash)) = self.db.form_with_manifest_hash(form_idx) else {
            return BTreeSet::new();
        };
        let Some(form) = self.program.forms.get(form_idx) else {
            return BTreeSet::new();
        };
        self.db
            .form_refs_cache
            .fetch(&key, input_hash, self.db.revision(), self.db.stats(), || {
                free_vars(form, &BTreeSet::new())
            })
    }

    /// Cached per-form effectfulness bit (red-green memoized).
    pub fn form_is_effectful(&self, form_idx: usize) -> bool {
        let Some((key, input_hash)) = self.db.form_with_manifest_hash(form_idx) else {
            return false;
        };
        let Some(form) = self.program.forms.get(form_idx) else {
            return false;
        };
        let manifest = &self.manifest;
        self.db
            .form_effect_cache
            .fetch(&key, input_hash, self.db.revision(), self.db.stats(), || {
                let mut eff = false;
                form.visit(&mut |node| {
                    if eff {
                        return;
                    }
                    if let CoreFormKind::App { callee, .. } = &node.kind
                        && let CoreFormKind::Ref { name } = &callee.kind
                        && let Some(sym) = manifest.lookup(name)
                        && (sym.provenance.effectful || sym.provenance.is_sink() || sym.is_async)
                    {
                        eff = true;
                    }
                });
                eff
            })
    }

    /// Cached per-form wireframe summary (red-green memoized).
    pub fn form_wireframe_summary(&self, form_idx: usize) -> Option<FormWireframeSummary> {
        let (key, input_hash) = self.db.form_with_manifest_hash(form_idx)?;
        let form = self.program.forms.get(form_idx)?;
        let manifest = &self.manifest;
        Some(self.db.form_wireframe_cache.fetch(
            &key,
            input_hash,
            self.db.revision(),
            self.db.stats(),
            || summarize_form_wireframe(form, manifest),
        ))
    }

    /// Layer S/Σ oracle prefix scan against this model's active manifest.
    pub fn scan_oracle_prefix(&self, prefix: &str) -> OraclePrefixResult {
        static_plane::scan_oracle_prefix(prefix, Some(&self.manifest))
    }

    /// Complete eslint-style static validation pass over the current program.
    pub fn validate_program(&self) -> Vec<ValidationDiagnostic> {
        // Warm per-form ref cache so red-green stats reflect incremental reuse.
        for idx in 0..self.program.forms.len() {
            let _ = self.form_refs(idx);
        }
        let mut diagnostics = static_plane::validate_program(&self.program.forms, &self.manifest);
        for d in &mut diagnostics {
            if d.code == DiagnosticCode::ProhibitedDynamics {
                for site in &mut d.sites {
                    if site.symbol == "prohibited-dynamics"
                        && let Some(sym) = extract_head_symbol(&self.source, site.span)
                    {
                        site.symbol = sym;
                    }
                }
            }
        }
        diagnostics
    }

    /// Whole-program prospective wireframe graph with pure-selector mux collapse.
    pub fn wireframe_program(&self) -> WireframeProgram {
        for idx in 0..self.program.forms.len() {
            let _ = self.form_wireframe_summary(idx);
        }
        wireframe::build_wireframe(&self.program.forms, &self.manifest)
    }

    /// Mercury decision view: dead pure top-level defines pruned; effects survive.
    pub fn shake_of(&self) -> ShakePlan {
        let refs: Vec<BTreeSet<String>> = (0..self.program.forms.len())
            .map(|idx| self.form_refs(idx))
            .collect();
        let effs: Vec<bool> = (0..self.program.forms.len())
            .map(|idx| self.form_is_effectful(idx))
            .collect();
        mercury_views::shake_program(&self.program.forms, &refs, &effs, &self.exported_roots)
    }

    /// Mercury decision view: `{Sync, Async}` dataflow fixpoint.
    pub fn asyncness_of(&self) -> AsyncnessPlan {
        for idx in 0..self.program.forms.len() {
            let _ = self.form_is_effectful(idx);
        }
        mercury_views::compute_asyncness(&self.program.forms, &self.manifest)
    }

    /// Mercury decision view: per-node lowering rung (`EmitRule | Eta | RuntimeShim | Door`).
    pub fn lowering_decision_at(&self, node_id: NodeId) -> Option<LoweringDecision> {
        let node = self.program.find(node_id)?;
        mercury_views::lowering_decision_for(node, &self.manifest, self.type_facts.get(&node_id))
    }

    /// Mercury decision view: truthiness guard form driven by `TypeFacts` (Law F).
    pub fn guard_form_of(&self, node_id: NodeId) -> GuardForm {
        mercury_views::guard_form_at(self.type_facts.get(&node_id))
    }

    /// Mercury lookahead census over the shaken program.
    pub fn binding_census_of(&self) -> BindingCensus {
        let shake = self.shake_of();
        mercury_views::binding_census(&self.program.forms, &shake, &self.manifest, &self.type_facts)
    }

    /// Global lookahead JS-safe identifier allocation (zero ad-hoc `fresh()` during emit).
    pub fn allocate_names(&self) -> AllocatedNames {
        let census = self.binding_census_of();
        mercury_views::allocate_names(&census)
    }

    /// Lookahead import manifest derived from the shaken program.
    pub fn imports_of(&self) -> ImportPlan {
        let shake = self.shake_of();
        let census = mercury_views::binding_census(
            &self.program.forms,
            &shake,
            &self.manifest,
            &self.type_facts,
        );
        mercury_views::compute_imports(&self.program.forms, &shake, &census)
    }
}

fn extract_head_symbol(source: &str, span: [u32; 2]) -> Option<String> {
    let target = span[0] as usize;
    let mut utf16_pos = 0usize;
    let mut byte_start = None;
    for (idx, ch) in source.char_indices() {
        if utf16_pos == target {
            byte_start = Some(idx);
            break;
        }
        utf16_pos += ch.len_utf16();
    }
    let slice = source.get(byte_start?..)?;
    let trimmed = slice.trim_start_matches(|c: char| c == '(' || c == '[' || c.is_whitespace());
    let end = trimmed
        .find(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '"'))
        .unwrap_or(trimmed.len());
    if end == 0 {
        None
    } else {
        Some(trimmed[..end].to_string())
    }
}

fn parse_and_classify(source: &str) -> (CoreProgram, Vec<SyntaxDiagnostic>) {
    match parse_syntax(
        source,
        &ParseSyntaxOptions {
            tolerant: true,
            ..Default::default()
        },
    ) {
        Ok(parsed) => {
            let program = classify_forms(&parsed.forms);
            (program, parsed.diagnostics)
        }
        Err(err) => (
            CoreProgram::default(),
            vec![SyntaxDiagnostic {
                code: err.code,
                message: err.message,
                span: err.span,
                unterminated: Some(err.unterminated),
                hint: err.hint,
            }],
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_manifest() -> CapabilityManifest {
        let mut m = CapabilityManifest::default_arrival_core();
        m.insert(SymbolContractManifest::source_fn("fetch-user", true));
        m.insert(SymbolContractManifest::source_fn("read-flag", false));
        m.insert(SymbolContractManifest::sink_fn("emit-log", true));
        m.insert(SymbolContractManifest::door_symbol(
            "legacy-eval",
            DoorMeta {
                category: DoorCategory::NotImplemented,
                reason: "dynamic eval is not available".to_string(),
                owner: Some("core".to_string()),
                needs_config: None,
            },
        ));
        m.insert(SymbolContractManifest::door_symbol(
            "read-secret",
            DoorMeta {
                category: DoorCategory::MissingConfiguration,
                reason: "secret store is unconfigured".to_string(),
                owner: Some("secrets".to_string()),
                needs_config: Some("secrets.provider".to_string()),
            },
        ));
        m
    }

    #[test]
    fn coreform_classifies_prohibited_dynamics_let_and_bools() {
        let src = r#"
            (set! x 10)
            (call/cc (lambda (k) (k 1)))
            (let ((a 1) (b 2)) (and a b))
            (let loop ((i 0)) (or (> i 5) (loop (+ i 1))))
        "#;
        let sm = SchemeSemanticModel::new(src, test_manifest());
        assert_eq!(sm.program().forms.len(), 4);

        assert!(matches!(
            sm.program().forms[0].kind,
            CoreFormKind::Door {
                category: DoorCategory::ProhibitedDynamics,
                ..
            }
        ));
        assert!(matches!(
            sm.program().forms[1].kind,
            CoreFormKind::Door {
                category: DoorCategory::ProhibitedDynamics,
                ..
            }
        ));
        assert!(matches!(
            &sm.program().forms[2].kind,
            CoreFormKind::Let {
                let_kind: LetKind::Let,
                bindings,
                body,
            } if bindings.len() == 2 && matches!(body[0].kind, CoreFormKind::And { .. })
        ));
        assert!(matches!(
            &sm.program().forms[3].kind,
            CoreFormKind::NamedLet {
                name,
                bindings,
                body,
            } if name == "loop" && bindings.len() == 1 && matches!(body[0].kind, CoreFormKind::Or { .. })
        ));
    }

    #[test]
    fn incremental_red_green_cache_hits_on_single_define_edit() {
        let src_v1 = r#"
            (define a (+ 1 2))
            (define b (+ 3 4))
            (define c (+ 5 6))
            (define d (+ 7 8))
            (define e (+ 9 10))
        "#;
        let mut sm = SchemeSemanticModel::new(src_v1, test_manifest());
        assert_eq!(sm.revision(), Revision(1));

        // First read populates all 5 entries (5 misses, 0 hits).
        for i in 0..5 {
            let _ = sm.form_refs(i);
            let _ = sm.form_is_effectful(i);
        }
        let s1 = sm.view_stats();
        assert_eq!(s1.misses, 10);
        assert_eq!(s1.hits, 0);

        // Edit only `(define c ...)` — shift offsets for `d` and `e` too!
        sm.reset_view_stats();
        let src_v2 = r#"
            (define a (+ 1 2))
            (define b (+ 3 4))
            (define c (+ 500 600 700))
            (define d (+ 7 8))
            (define e (+ 9 10))
        "#;
        sm.set_source(src_v2);
        assert_eq!(sm.revision(), Revision(2));
        assert_eq!(sm.changed_form_indices(), &[2]);

        for i in 0..5 {
            let _ = sm.form_refs(i);
            let _ = sm.form_is_effectful(i);
        }
        let s2 = sm.view_stats();
        // 4 unchanged defines hit cache for BOTH queries (8 hits); only `c` misses (2 misses).
        assert_eq!(s2.hits, 8);
        assert_eq!(s2.misses, 2);
        // `c`'s refs (`+`) and effectfulness (`false`) did not change -> early cutoff!
        assert_eq!(s2.early_cutoffs, 2);
    }

    #[test]
    fn wireframe_collapses_pure_mux_partitions_prelude_and_checks_locality() {
        let src = r#"
            (define (double x) (* x 2))
            (define (load-and-scale id)
                (let ((u (fetch-user id)))
                    (double u)))
            (if (> 10 5) (double 3) (double 4))
            (if (read-flag) (load-and-scale 1) 0)
        "#;
        let sm = SchemeSemanticModel::new(src, test_manifest());
        let wf = sm.wireframe_program();

        assert!(wf.prelude.prelude_names.contains("double"));
        assert!(wf.prelude.port_reaching_names.contains("load-and-scale"));
        assert!(wf.templates.contains_key("load-and-scale"));

        // Main expression is `(if (read-flag) (load-and-scale 1) 0)` -> port-coupled Mux node.
        assert!(
            wf.main
                .nodes
                .iter()
                .any(|n| matches!(n, WireframeNode::Mux { op, arms: 2, .. } if op == "if"))
        );
        assert!(wf.locality_errors.is_empty(), "errors: {:?}", wf.locality_errors);

        // Pure-selector mux alone produces zero Mux nodes (collapses into wire).
        let pure_src = "(if (> 10 5) (+ 1 2) (+ 3 4))";
        let pure_sm = SchemeSemanticModel::new(pure_src, test_manifest());
        let pure_wf = pure_sm.wireframe_program();
        assert!(
            !pure_wf
                .main
                .nodes
                .iter()
                .any(|n| matches!(n, WireframeNode::Mux { .. }))
        );
        assert_eq!(pure_wf.main.wires.len(), 1);
        assert!(pure_wf.locality_errors.is_empty());

        // Fact-tag check on `(lambda (xs) (length xs))`.
        let fact_sm = SchemeSemanticModel::new("(length xs)", test_manifest());
        let fact_wf = fact_sm.wireframe_program();
        assert_eq!(
            fact_wf.main.wires[0].emitted.fact.as_ref().map(|f| f.verb),
            Some(FactVerb::Length)
        );
    }

    #[test]
    fn static_validator_suggests_typos_excludes_doors_and_oracle_sigma_tracks_scope() {
        let src = r#"
            (define (helper x) (+ x 1))
            (fliter helper (list 1 2))
            (legacy-eval 1)
            (read-secret "k")
            (set! x 2)
            (car (list 1 2))
        "#;
        let sm = SchemeSemanticModel::new(src, test_manifest());
        let diags = sm.validate_program();

        let unbound = diags
            .iter()
            .find(|d| d.code == DiagnosticCode::UnboundSymbol)
            .expect("expected unbound-symbol diagnostic for fliter");
        assert!(unbound.suggestions.contains(&"filter".to_string()));
        assert!(unbound.message.contains("did you mean"));
        assert!(!unbound.suggestions.contains(&"legacy-eval".to_string()));

        assert!(diags.iter().any(|d| d.code == DiagnosticCode::BoundToDoor));
        assert!(
            diags
                .iter()
                .any(|d| d.code == DiagnosticCode::MissingConfiguration)
        );
        assert!(
            diags
                .iter()
                .any(|d| d.code == DiagnosticCode::ProhibitedDynamics)
        );

        // Layer S/Σ oracle over truncated prefix with lexical binding.
        let prefix = "(let ((my-local 42)) (";
        let oracle = sm.scan_oracle_prefix(prefix);
        assert_eq!(oracle.depth, 2);
        assert_eq!(oracle.position, CursorPosition::Operator);
        assert_eq!(oracle.close_suffix, "))");
        assert!(oracle.scope_locals.contains("my-local"));
        let sigma = oracle.valid_symbols.expect("manifest present => Σ active");
        assert!(sigma.contains("my-local"));
        assert!(sigma.contains("map"));

        // Conservative degradation when no manifest is supplied.
        let no_env = scan_oracle_prefix(prefix, None);
        assert!(no_env.valid_symbols.is_none());

        // Truncated string must not crash.
        let str_oracle = sm.scan_oracle_prefix("(display \"hello");
        assert!(str_oracle.in_string);
        assert!(!str_oracle.closeable);
    }

    #[test]
    fn mercury_views_decide_shake_async_lowering_guards_and_names() {
        let src = r#"
            (define (dead-helper x) (+ x 1))
            (define (live-helper x) (+ x 1))
            (define (fetch-and-log id)
                (let ((class (fetch-user id))
                      (user-name (live-helper id)))
                    (emit-log class user-name)))
            (define (class) 99)
            (if (null? xs) (fold + 0 xs) (map car xs))
            (fetch-and-log 1)
        "#;
        let mut sm = SchemeSemanticModel::new(src, test_manifest());

        // Shake: dead-helper pruned; live-helper and fetch-and-log kept.
        let shake = sm.shake_of();
        assert_eq!(
            shake.decisions.get("dead-helper"),
            Some(&ShakeDecision::Prune)
        );
        assert!(matches!(
            shake.decisions.get("live-helper"),
            Some(ShakeDecision::Keep(KeepReason::ReferencedByLive))
        ));
        assert!(matches!(
            shake.decisions.get("fetch-and-log"),
            Some(ShakeDecision::Keep(KeepReason::EffectfulTopLevel))
        ));
        assert_eq!(shake.decisions.get("class"), Some(&ShakeDecision::Prune));

        // Asyncness: fetch-and-log is Async; live-helper is Sync; program is Async.
        let asyncness = sm.asyncness_of();
        assert_eq!(
            asyncness.by_define.get("fetch-and-log"),
            Some(&Asyncness::Async)
        );
        assert_eq!(
            asyncness.by_define.get("live-helper"),
            Some(&Asyncness::Sync)
        );
        assert_eq!(asyncness.program, Asyncness::Async);

        // Find `(if (null? xs) ...)` and `car` value ref in `(map car xs)`.
        let mut if_cond_id = None;
        let mut car_ref_id = None;
        let mut fold_app_id = None;
        sm.program().visit(|n| match &n.kind {
            CoreFormKind::If { cond, .. } => if_cond_id = Some(cond.id),
            CoreFormKind::Ref { name } if name == "car" => car_ref_id = Some(n.id),
            CoreFormKind::App { callee, .. } => {
                if let CoreFormKind::Ref { name } = &callee.kind
                    && name == "fold"
                {
                    fold_app_id = Some(n.id);
                }
            }
            _ => {}
        });
        let if_cond_id = if_cond_id.expect("if cond");
        let car_ref_id = car_ref_id.expect("car ref");
        let fold_app_id = fold_app_id.expect("fold app");

        // Law F: without TypeFacts, guard is conservative and `car` in value pos degrades to shim.
        assert_eq!(sm.guard_form_of(if_cond_id), GuardForm::SchemeTruthGuard);
        assert_eq!(
            sm.lowering_decision_at(car_ref_id),
            Some(LoweringDecision::RuntimeShim {
                symbol: "car".to_string()
            })
        );
        assert_eq!(
            sm.lowering_decision_at(fold_app_id),
            Some(LoweringDecision::RuntimeShim {
                symbol: "fold".to_string()
            })
        );
        let imports_conservative = sm.imports_of();
        assert!(imports_conservative.runtime_shims.contains(&"fold".to_string()));
        assert!(imports_conservative.runtime_shims.contains(&"car".to_string()));

        // With TypeFacts: guard becomes Bare, `car` with callable arity becomes Eta!
        sm.insert_type_fact(if_cond_id, TypeFacts::proven_boolean());
        sm.insert_type_fact(
            car_ref_id,
            TypeFacts {
                callable: Some(CallableTypeFacts {
                    arity: Some(1),
                    param_facts: vec![TypeFacts::proven_non_empty_list()],
                }),
                ..TypeFacts::default()
            },
        );
        assert_eq!(sm.guard_form_of(if_cond_id), GuardForm::Bare);
        assert_eq!(
            sm.lowering_decision_at(car_ref_id),
            Some(LoweringDecision::Eta {
                symbol: "car".to_string(),
                arity: 1,
            })
        );

        // Global lookahead naming avoids JS reserved word `class` using `$1`.
        let names = sm.allocate_names();
        let allocated_values: BTreeSet<&str> =
            names.by_node.values().map(String::as_str).collect();
        assert!(allocated_values.contains("class$1"));
        assert!(allocated_values.contains("userName"));
        assert!(allocated_values.contains("fetchAndLog"));

        // Imports derived strictly from shaken tree: `car` is now eta-expanded, so no shim import!
        let imports = sm.imports_of();
        assert!(imports.runtime_shims.contains(&"fold".to_string()));
        assert!(!imports.runtime_shims.contains(&"car".to_string()));

        // Verify JSON contract serialization (camelCase keys matching TS consumers).
        let stats_json = serde_json::to_value(sm.view_stats()).expect("serialize stats");
        assert!(stats_json.get("hits").is_some());
        assert!(stats_json.get("misses").is_some());
        assert!(stats_json.get("earlyCutoffs").is_some());

        let tf_json = serde_json::to_value(TypeFacts::proven_non_empty_list()).expect("serialize TypeFacts");
        assert_eq!(tf_json.get("nonEmptyList").and_then(|v| v.as_bool()), Some(true));
        assert_eq!(tf_json.get("lengthAtLeast").and_then(|v| v.as_u64()), Some(1));
    }

    #[test]
    fn oracle_prefix_and_validator_handle_edge_cases_and_special_forms() {
        // Mismatched closer => over_closed && !closeable
        let mismatch = scan_oracle_prefix("(]", None);
        assert!(mismatch.over_closed);
        assert!(!mismatch.closeable);

        // EOF line comment => in_comment && !closeable
        let line_cmt = scan_oracle_prefix("(+ 1 2) ; trailing", None);
        assert!(line_cmt.in_comment);
        assert!(!line_cmt.closeable);

        // Unterminated bar-quoted symbol => !closeable
        let bar = scan_oracle_prefix("|open", None);
        assert!(!bar.closeable);

        // Quote / lazy-arm / lambda-list classification
        let q = scan_oracle_prefix("'(a ", None);
        assert_eq!(q.form_kind, FormKind::Quote);
        assert!(!q.strict);

        let lazy = scan_oracle_prefix("(if cond ", None);
        assert_eq!(lazy.form_kind, FormKind::LazyArm);
        assert!(!lazy.strict);

        let ll = scan_oracle_prefix("(lambda ", None);
        assert_eq!(ll.form_kind, FormKind::LambdaList);
        assert!(!ll.strict);
        assert_eq!(ll.position, CursorPosition::Argument);

        let ll_inner = scan_oracle_prefix("(lambda (", None);
        assert_eq!(ll_inner.form_kind, FormKind::Application);
        assert_eq!(ll_inner.position, CursorPosition::Operator);

        // define/overridable unarmed: reports define/overridable, NOT threshold
        let ov_src = "(define/overridable threshold (s/number) 10) (+ threshold 1)";
        let mut unarmed = CapabilityManifest::default_arrival_core();
        unarmed.insert(SymbolContractManifest::pure_fn("s/number", false));
        let sm_unarmed = SchemeSemanticModel::new(ov_src, unarmed.clone());
        let diags_unarmed = sm_unarmed.validate_program();
        assert!(diags_unarmed.iter().any(|d| d.sites.iter().any(|s| s.symbol == "define/overridable")));
        assert!(!diags_unarmed.iter().any(|d| d.sites.iter().any(|s| s.symbol == "threshold")));

        // define/overridable armed: clean
        let mut armed = unarmed;
        armed.insert_keyword("define/overridable");
        let sm_armed = SchemeSemanticModel::new(ov_src, armed);
        assert!(sm_armed.validate_program().is_empty());

        // try/catch binds catch variable; define-syntax & let-syntax firewall bodies
        let special_src = r#"
            (try (+ 1 2) (catch (e) e))
            (define-syntax my-id (syntax-rules () ((my-id x) x)))
            (my-id 5)
            (let-syntax ((local-id (syntax-rules () ((local-id z) z)))) (local-id 7))
        "#;
        let sm_special = SchemeSemanticModel::new(special_src, CapabilityManifest::default_arrival_core());
        let special_diags = sm_special.validate_program();
        assert!(special_diags.is_empty(), "unexpected diagnostics: {special_diags:?}");
    }

    #[test]
    fn comp02_literals_cond_quasiquote_guard_and_query_db_hygiene_reset() {
        // Scientific notation, radix prefixes, IEEE specials, and constant `#(a b)` vectors.
        let lit_src = "(+ 1e5 #xff +inf.0) #(alpha beta) #u8(1 2)";
        let sm_lit = SchemeSemanticModel::new(lit_src, test_manifest());
        let lit_diags = sm_lit.validate_program();
        assert!(
            lit_diags.is_empty(),
            "valid R7RS literals and constant vectors must not fail validation: {lit_diags:?}"
        );

        // `cond` with `=>` and 1-arm `(cond (expr))` single evaluation.
        let cond_src = r#"
            (define (f x)
              (cond ((fetch-user x) => (lambda (u) u))
                    ((read-flag))
                    (else 0)))
            (f 1)
        "#;
        let sm_cond = SchemeSemanticModel::new(cond_src, test_manifest());
        let cond_diags = sm_cond.validate_program();
        assert!(
            cond_diags.is_empty(),
            "cond => and 1-arm cond must validate cleanly: {cond_diags:?}"
        );
        // `read-flag` in 1-arm `(cond ((read-flag)))` must appear only ONCE (no double eval).
        let rendered_f = render_core_form(&sm_cond.program().forms[0]);
        assert_eq!(
            rendered_f.matches("read-flag").count(),
            1,
            "1-arm cond must not double-evaluate test: {rendered_f}"
        );

        // `quasiquote` keeps `unquote` and `unquote-splicing` visible to free_vars, shake, and asyncness.
        let qq_src = r#"
            (define (helper x) (+ x 1))
            (define (build id)
              `(tag ,(helper id) ,@(fetch-user id)))
            (build 1)
        "#;
        let sm_qq = SchemeSemanticModel::new(qq_src, test_manifest());
        let shake = sm_qq.shake_of();
        assert!(
            !shake.pruned_names.iter().any(|n| n == "helper"),
            "helper referenced inside unquote must stay live: {:?}",
            shake.pruned_names
        );
        let asyncness = sm_qq.asyncness_of();
        assert_eq!(
            asyncness.by_define.get("build"),
            Some(&Asyncness::Async),
            "async call inside unquote-splicing must mark build Async"
        );

        // `guard` binds its exception variable cleanly.
        let guard_src = r#"(guard (exn ((string? exn) exn) (else #f)) (+ 1 2))"#;
        let sm_guard = SchemeSemanticModel::new(guard_src, test_manifest());
        let guard_diags = sm_guard.validate_program();
        assert!(guard_diags.is_empty(), "guard validation failed: {guard_diags:?}");

        // Resetting synthetic hygiene counter per top-level form preserves QueryDb cache hits
        // on form `b` when form `a` adds/removes `cond =>` clauses.
        let src_v1 = r#"
            (define (a x) (cond (x => (lambda (v) v)) (else 0)))
            (define (b y) (cond (y => (lambda (w) w)) (else 1)))
        "#;
        let mut sm = SchemeSemanticModel::new(src_v1, test_manifest());
        let _ = sm.form_refs(0);
        let _ = sm.form_refs(1);
        let hits_before = sm.view_stats().hits;

        let src_v2 = r#"
            (define (a x)
              (cond (x => (lambda (v) v))
                    ((+ x 1) => (lambda (u) u))
                    (else 0)))
            (define (b y) (cond (y => (lambda (w) w)) (else 1)))
        "#;
        sm.set_source(src_v2);
        let _ = sm.form_refs(1);
        let hits_after = sm.view_stats().hits;
        assert!(
            hits_after > hits_before,
            "editing `a` with extra `cond =>` must preserve QueryDb cache hit on `b` (before={hits_before}, after={hits_after})"
        );
    }
}
