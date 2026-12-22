//! Bake-time static analysis for `symbol.define` / `symbol.defineSyntax`.
//!
//! Direct Rust port of `packages/arrival/src/common/symbols/define-bake.ts` plus its
//! AST-level helpers from `free-vars.ts`, `slice.ts` (`referencedSymbols`),
//! `prelude.ts` (`classifyProgramPrelude` / `reachesPort`), and `lineage.ts`
//! (`classify`, `isCallableEffectful`, `isEffectfulExpr`, `validateCallbackEffects`).

#![forbid(unsafe_code)]

use crate::manifest::is_cxr_name;
use arrival_core::{ValueArena, ValueFlags, ValueId, ValuePayload, read_program};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Core keyword-bound forms always in scope for `symbol.define` bodies.
pub const KEYWORD_SYNTAX_BASELINE: &[&str] = &[
    "lambda",
    "define",
    "let",
    "let*",
    "letrec",
    "letrec*",
    "and",
    "or",
    "if",
    "begin",
    "quote",
    "quasiquote",
    "cond",
    "case",
    "when",
    "unless",
    "do",
    "while",
    "try",
];

const MAX_PURITY_DEPTH: usize = 8;

const PURE_DISCARD_PROCS: &[&str] = &[
    "void",
    "not",
    "null?",
    "boolean?",
    "number?",
    "integer?",
    "real?",
    "string?",
    "symbol?",
    "keyword?",
    "pair?",
    "list?",
    "vector?",
    "dict?",
    "procedure?",
    "char?",
    "eof-object?",
    "zero?",
    "positive?",
    "negative?",
    "odd?",
    "even?",
    "exact?",
    "inexact?",
    "length",
    "vector-length",
    "string-length",
];

fn is_pure_discard_name(name: &str) -> bool {
    PURE_DISCARD_PROCS.contains(&name)
}

fn default_all_pipe() -> String {
    "all-pipe".to_string()
}

// ---------------------------------------------------------------------------
// Wire JSON types (camelCase, matching TS `define-bake.ts` / `_bake.ts`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefineCallableSlotMeta {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_position: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default)]
    pub parallelizing: bool,
    #[serde(default)]
    pub out_of_time: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effectful: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DefineExistingMeta {
    #[serde(default)]
    pub effectful: bool,
    #[serde(default = "default_all_pipe")]
    pub output_origin: String,
    #[serde(default)]
    pub sink: bool,
    #[serde(default)]
    pub callables: Vec<DefineCallableSlotMeta>,
    #[serde(default)]
    pub parallelizing: bool,
    #[serde(default)]
    pub out_of_time: bool,
}

impl DefineExistingMeta {
    fn is_port_bearing(&self) -> bool {
        self.sink
            || self.output_origin == "all-source"
            || self.output_origin == "mixed"
            || self.effectful
    }

    fn is_port_or_effect(&self) -> bool {
        self.sink
            || self.effectful
            || self.output_origin == "all-source"
            || self.output_origin == "mixed"
            || self.out_of_time
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DefineEntryInput {
    pub verb: String,
    #[serde(default)]
    pub name: Option<String>,
    pub kind: String,
    pub body: String,
    #[serde(default)]
    pub callable: bool,
    #[serde(default)]
    pub declared_effectful: Option<bool>,
    #[serde(default)]
    pub declared_output_origin: Option<String>,
    #[serde(default)]
    pub hygienic: Vec<String>,
    #[serde(default)]
    pub is_constant_value: bool,
}

impl DefineEntryInput {
    fn display_name(&self) -> &str {
        self.name.as_deref().unwrap_or(self.verb.as_str())
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalyzeCapabilityDefinesInput {
    pub capability_name: String,
    pub own_names: Vec<String>,
    #[serde(default)]
    pub dep_exports: Vec<String>,
    #[serde(default)]
    pub existing_meta: HashMap<String, DefineExistingMeta>,
    pub entries: Vec<DefineEntryInput>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DefineBakeErrorJson {
    #[serde(rename_all = "camelCase")]
    Locality {
        variable: String,
        define: String,
        owner: String,
    },
    #[serde(rename_all = "camelCase")]
    ForwardRef {
        define: String,
        reference: String,
        owner: String,
    },
    #[serde(rename_all = "camelCase")]
    ContractPurity { op: String, rule: String },
    #[serde(rename_all = "camelCase")]
    CallbackPurity { op: String, rule: String },
    #[serde(rename_all = "camelCase")]
    Parse { message: String },
    #[serde(rename_all = "camelCase")]
    Generic { message: String },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalyzeCapabilityDefinesOk {
    pub ok: bool,
    pub provenance_meta_by_verb: BTreeMap<String, DefineExistingMeta>,
    pub wireframe_verbs: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalyzeCapabilityDefinesErr {
    pub ok: bool,
    pub error: DefineBakeErrorJson,
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum AnalyzeCapabilityDefinesOutput {
    Ok(AnalyzeCapabilityDefinesOk),
    Err(AnalyzeCapabilityDefinesErr),
}

impl AnalyzeCapabilityDefinesOutput {
    fn ok(
        provenance_meta_by_verb: BTreeMap<String, DefineExistingMeta>,
        wireframe_verbs: Vec<String>,
    ) -> Self {
        Self::Ok(AnalyzeCapabilityDefinesOk {
            ok: true,
            provenance_meta_by_verb,
            wireframe_verbs,
        })
    }

    fn err(error: DefineBakeErrorJson) -> Self {
        Self::Err(AnalyzeCapabilityDefinesErr { ok: false, error })
    }
}

// ---------------------------------------------------------------------------
// Public entry point
// ---------------------------------------------------------------------------

/// Runs bake-time static analysis for a capability's `symbol.define` /
/// `symbol.defineSyntax` declarations.
pub fn analyze_capability_defines(
    input: &AnalyzeCapabilityDefinesInput,
) -> AnalyzeCapabilityDefinesOutput {
    if input.entries.is_empty() {
        return AnalyzeCapabilityDefinesOutput::ok(BTreeMap::new(), Vec::new());
    }

    let mut arena = ValueArena::new();
    let mut parsed_bodies: Vec<ValueId> = Vec::with_capacity(input.entries.len());

    // 1. Parse each body; must yield exactly one top-level expression.
    for entry in &input.entries {
        let forms = match read_program(&entry.body, &mut arena) {
            Ok(forms) => forms,
            Err(err) => {
                return AnalyzeCapabilityDefinesOutput::err(DefineBakeErrorJson::Parse {
                    message: format!(
                        "{}#{} — {}",
                        input.capability_name,
                        entry.display_name(),
                        err.message()
                    ),
                });
            }
        };
        if forms.len() != 1 {
            return AnalyzeCapabilityDefinesOutput::err(DefineBakeErrorJson::Generic {
                message: format!(
                    "symbol.{} \"{}\" @ {}: body must parse to exactly ONE expression (the RHS), got {}",
                    entry.kind,
                    entry.display_name(),
                    input.capability_name,
                    forms.len()
                ),
            });
        }
        parsed_bodies.push(forms[0]);
    }

    // 2. Build allowlist: KEYWORD_SYNTAX_BASELINE ∪ own_names ∪ dep_exports.
    let mut allowlist: HashSet<&str> = HashSet::new();
    for &kw in KEYWORD_SYNTAX_BASELINE {
        allowlist.insert(kw);
    }
    for n in &input.own_names {
        allowlist.insert(n.as_str());
    }
    for n in &input.dep_exports {
        allowlist.insert(n.as_str());
    }

    // 3. FV locality + eager forward-reference check (define entries only).
    let mut remaining: HashSet<&str> = input.entries.iter().map(|e| e.verb.as_str()).collect();
    for (idx, entry) in input.entries.iter().enumerate() {
        remaining.remove(entry.verb.as_str());
        if entry.kind != "define" {
            continue;
        }
        let body = parsed_bodies[idx];
        let free = free_vars_datum(&arena, body);
        for name in &free {
            if allowlist.contains(name.as_str()) || is_cxr_name(name) {
                continue;
            }
            return AnalyzeCapabilityDefinesOutput::err(DefineBakeErrorJson::Locality {
                variable: name.clone(),
                define: entry.display_name().to_string(),
                owner: input.capability_name.clone(),
            });
        }
        if !is_lambda_form(&arena, body) {
            for name in &free {
                if remaining.contains(name.as_str()) {
                    return AnalyzeCapabilityDefinesOutput::err(DefineBakeErrorJson::ForwardRef {
                        define: entry.display_name().to_string(),
                        reference: name.clone(),
                        owner: input.capability_name.clone(),
                    });
                }
            }
        }
    }

    // 4. Synthesize top-level `(define …)` forms for `define` entries.
    let mut define_indices: Vec<usize> = Vec::new();
    let mut synthetic_forms: Vec<ValueId> = Vec::new();
    for (idx, entry) in input.entries.iter().enumerate() {
        if entry.kind == "define" {
            define_indices.push(idx);
            let form = synthesize_define(&mut arena, &entry.verb, parsed_bodies[idx]);
            synthetic_forms.push(form);
        }
    }

    // 5. Prelude / wireframe membership fixpoint (`classifyProgramPrelude`).
    let mut refs_by_verb: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut bodies_by_verb: HashMap<String, Vec<ValueId>> = HashMap::new();
    let mut verb_order: Vec<String> = Vec::new();
    for (slot, &entry_idx) in define_indices.iter().enumerate() {
        let verb = &input.entries[entry_idx].verb;
        let form = synthetic_forms[slot];
        if !bodies_by_verb.contains_key(verb) {
            verb_order.push(verb.clone());
        }
        let refs_entry = refs_by_verb.entry(verb.clone()).or_default();
        for r in referenced_symbols(&arena, form) {
            refs_entry.insert(r);
        }
        let bodies_entry = bodies_by_verb.entry(verb.clone()).or_default();
        bodies_entry.extend(define_bodies_of(&arena, form));
    }

    let meta_map = &input.existing_meta;
    let mut wireframe: HashSet<String> = HashSet::new();
    let mut reasons: HashMap<String, String> = HashMap::new();

    // Pass 0 — direct port/effect reach.
    for verb in &verb_order {
        let mut direct = false;
        if let Some(bodies) = bodies_by_verb.get(verb) {
            for &b in bodies {
                let tree = classify_lineage(&arena, b, meta_map);
                if reaches_port(&tree) || is_effectful_expr(&arena, b, meta_map) {
                    wireframe.insert(verb.clone());
                    reasons.insert(
                        verb.clone(),
                        "its own body crosses a port or invokes an effectful symbol directly — non-pure defines are wireframe material, never prelude".to_string(),
                    );
                    direct = true;
                    break;
                }
            }
        }
        if direct {
            continue;
        }
        if let Some(refs) = refs_by_verb.get(verb) {
            for r in refs {
                if r == verb {
                    continue;
                }
                if let Some(meta) = meta_map.get(r)
                    && meta.is_port_or_effect()
                {
                    wireframe.insert(verb.clone());
                    reasons.insert(
                        verb.clone(),
                        format!(
                            "it names \"{r}\" (a non-pure / port-reaching symbol) somewhere in its form — inside a lambda, a non-final body position, or a higher-order argument, where the structural classifier cannot see; port-reaching defines are wireframe material, never prelude"
                        ),
                    );
                    break;
                }
            }
        }
    }

    // Pass 1..N — transitive wireframe closure.
    loop {
        let mut changed = false;
        for verb in &verb_order {
            if wireframe.contains(verb) {
                continue;
            }
            if let Some(refs) = refs_by_verb.get(verb) {
                for r in refs {
                    if r != verb
                        && let Some(r_reason) = reasons.get(r).cloned()
                    {
                        wireframe.insert(verb.clone());
                        reasons.insert(
                            verb.clone(),
                            format!(
                                "it references \"{r}\", which is wireframe material ({r_reason}) — a define referencing a port-reaching define is itself port-reaching (transitive closure)"
                            ),
                        );
                        changed = true;
                        break;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }

    // 6. Separate transitive effectfulness fixpoint (allows pure read-only source wrappers).
    let mut effectful_defines: HashSet<String> = HashSet::new();
    for &entry_idx in &define_indices {
        let verb = &input.entries[entry_idx].verb;
        let body = parsed_bodies[entry_idx];
        if is_callable_effectful(&arena, body, meta_map) {
            effectful_defines.insert(verb.clone());
            continue;
        }
        if let Some(refs) = refs_by_verb.get(verb) {
            for r in refs {
                if r != verb && meta_map.get(r).is_some_and(|m| m.effectful) {
                    effectful_defines.insert(verb.clone());
                    break;
                }
            }
        }
    }
    loop {
        let mut changed = false;
        for &entry_idx in &define_indices {
            let verb = &input.entries[entry_idx].verb;
            if effectful_defines.contains(verb) {
                continue;
            }
            if let Some(refs) = refs_by_verb.get(verb) {
                for r in refs {
                    if r != verb && effectful_defines.contains(r) {
                        effectful_defines.insert(verb.clone());
                        changed = true;
                        break;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }

    // 7. ContractPurityError checks.
    for &entry_idx in &define_indices {
        let entry = &input.entries[entry_idx];
        let declared_eff = entry
            .declared_effectful
            .unwrap_or(!entry.is_constant_value && entry.callable);
        if !declared_eff && effectful_defines.contains(&entry.verb) {
            return AnalyzeCapabilityDefinesOutput::err(DefineBakeErrorJson::ContractPurity {
                op: entry.display_name().to_string(),
                rule: "declared effectful: false, but its body reaches an effectful symbol"
                    .to_string(),
            });
        }
        if entry.declared_output_origin.as_deref() == Some("all-pipe")
            && wireframe.contains(&entry.verb)
        {
            let reason = reasons
                .get(&entry.verb)
                .map(String::as_str)
                .unwrap_or("its body reaches a port or effectful symbol");
            return AnalyzeCapabilityDefinesOutput::err(DefineBakeErrorJson::ContractPurity {
                op: entry.display_name().to_string(),
                rule: format!("declared all-pipe output (z.pipe), but {reason}"),
            });
        }
    }

    // 8. Callback slot purity validation (`validateCallbackEffects`).
    if let Err((op, rule)) = validate_callback_effects(&arena, &synthetic_forms, meta_map) {
        return AnalyzeCapabilityDefinesOutput::err(DefineBakeErrorJson::CallbackPurity {
            op,
            rule,
        });
    }

    // 9. Build output provenance metadata and wireframe verb list.
    let mut provenance_meta_by_verb: BTreeMap<String, DefineExistingMeta> = BTreeMap::new();
    let mut wireframe_verbs: Vec<String> = Vec::new();
    for &entry_idx in &define_indices {
        let entry = &input.entries[entry_idx];
        let declared_eff = entry
            .declared_effectful
            .unwrap_or(!entry.is_constant_value && entry.callable);
        let derived_eff = declared_eff || effectful_defines.contains(&entry.verb);
        let output_origin = entry
            .declared_output_origin
            .clone()
            .unwrap_or_else(default_all_pipe);
        provenance_meta_by_verb.insert(
            entry.verb.clone(),
            DefineExistingMeta {
                effectful: derived_eff,
                output_origin,
                sink: false,
                callables: Vec::new(),
                parallelizing: false,
                out_of_time: false,
            },
        );
        if wireframe.contains(&entry.verb) && !wireframe_verbs.contains(&entry.verb) {
            wireframe_verbs.push(entry.verb.clone());
        }
    }

    AnalyzeCapabilityDefinesOutput::ok(provenance_meta_by_verb, wireframe_verbs)
}

// ---------------------------------------------------------------------------
// Datum helpers
// ---------------------------------------------------------------------------

fn sym_name(arena: &ValueArena, id: ValueId) -> Option<&str> {
    arena.as_symbol(id).map(|s| arena.symbol_name(s))
}

fn sym_or_kw_name(arena: &ValueArena, id: ValueId) -> Option<String> {
    if let Some(s) = arena.as_symbol(id) {
        Some(arena.symbol_name(s).to_string())
    } else {
        arena
            .as_keyword(id)
            .map(|k| format!(":{}", arena.symbol_name(k)))
    }
}

fn is_sym_named(arena: &ValueArena, id: ValueId, name: &str) -> bool {
    sym_name(arena, id) == Some(name)
}

fn is_kw_named(arena: &ValueArena, id: ValueId, name: &str) -> bool {
    arena
        .as_keyword(id)
        .is_some_and(|k| arena.symbol_name(k) == name)
}

fn is_lambda_form(arena: &ValueArena, id: ValueId) -> bool {
    arena
        .as_pair(id)
        .is_some_and(|(car, _)| is_sym_named(arena, car, "lambda"))
}

fn is_eval_vector(arena: &ValueArena, id: ValueId) -> bool {
    arena.as_vector(id).is_some() && (arena.flags(id) & ValueFlags::EVAL_ELEMENTS) != 0
}

fn is_dict_literal(arena: &ValueArena, id: ValueId) -> bool {
    arena.as_dict(id).is_some() && (arena.flags(id) & ValueFlags::DICT_LITERAL) != 0
}

/// Proper-list elements of a pair chain (ignoring improper tail). Cycle-guarded.
fn chain(arena: &ValueArena, mut cur: ValueId) -> Vec<ValueId> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    while let Some((car, cdr)) = arena.as_pair(cur) {
        if !seen.insert(cur) {
            break;
        }
        out.push(car);
        cur = cdr;
    }
    out
}

/// Proper-list elements plus improper tail (if non-nil). Cycle-guarded.
fn chain_with_tail(arena: &ValueArena, mut cur: ValueId) -> Vec<ValueId> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    while let Some((car, cdr)) = arena.as_pair(cur) {
        if !seen.insert(cur) {
            return out;
        }
        out.push(car);
        cur = cdr;
    }
    if !matches!(arena.slot(cur).payload, ValuePayload::Nil) {
        out.push(cur);
    }
    out
}

fn literal_elements(arena: &ValueArena, id: ValueId) -> Option<Vec<ValueId>> {
    if is_eval_vector(arena, id) {
        return arena.as_vector(id).map(<[ValueId]>::to_vec);
    }
    if is_dict_literal(arena, id) {
        let entries = arena.as_dict(id)?;
        let mut out = Vec::with_capacity(entries.len() * 2);
        for &(k, v) in entries {
            out.push(k);
            out.push(v);
        }
        return Some(out);
    }
    None
}

fn clause_elements(arena: &ValueArena, id: ValueId) -> Option<Vec<ValueId>> {
    if arena.as_pair(id).is_some() {
        Some(chain(arena, id))
    } else if is_eval_vector(arena, id) {
        arena.as_vector(id).map(<[ValueId]>::to_vec)
    } else {
        None
    }
}

struct BindingEntry {
    name: String,
    rest: Vec<ValueId>,
}

fn binding_entries(arena: &ValueArena, bindings: ValueId, allow_whole_list: bool) -> Vec<BindingEntry> {
    let mut out = Vec::new();
    if arena.as_vector(bindings).is_some() {
        if !is_eval_vector(arena, bindings) || !allow_whole_list {
            return out;
        }
        let els = arena.as_vector(bindings).unwrap_or(&[]);
        let mut i = 0;
        while i + 1 < els.len() {
            if let Some(name) = sym_name(arena, els[i]) {
                out.push(BindingEntry {
                    name: name.to_string(),
                    rest: vec![els[i + 1]],
                });
            }
            i += 2;
        }
        return out;
    }
    for b in chain(arena, bindings) {
        if is_eval_vector(arena, b) {
            let els = arena.as_vector(b).unwrap_or(&[]);
            if let Some(&first) = els.first()
                && let Some(name) = sym_name(arena, first)
            {
                out.push(BindingEntry {
                    name: name.to_string(),
                    rest: els[1..].to_vec(),
                });
            }
        } else if let Some((car, cdr)) = arena.as_pair(b)
            && let Some(name) = sym_name(arena, car)
        {
            out.push(BindingEntry {
                name: name.to_string(),
                rest: chain(arena, cdr),
            });
        }
    }
    out
}

fn formal_names(arena: &ValueArena, formals: ValueId) -> Vec<String> {
    if let Some(name) = sym_name(arena, formals) {
        return vec![name.to_string()];
    }
    if is_eval_vector(arena, formals) {
        return arena
            .as_vector(formals)
            .unwrap_or(&[])
            .iter()
            .filter_map(|&el| sym_name(arena, el).map(str::to_string))
            .collect();
    }
    let mut out = Vec::new();
    let mut cur = formals;
    let mut seen = HashSet::new();
    while let Some((car, cdr)) = arena.as_pair(cur) {
        if !seen.insert(cur) {
            break;
        }
        if let Some(name) = sym_name(arena, car) {
            out.push(name.to_string());
        }
        cur = cdr;
    }
    if let Some(rest) = sym_name(arena, cur) {
        out.push(rest.to_string());
    }
    out
}

fn parse_formals(arena: &ValueArena, formals: ValueId) -> (Vec<String>, Option<String>) {
    if is_eval_vector(arena, formals) {
        let params = arena
            .as_vector(formals)
            .unwrap_or(&[])
            .iter()
            .filter_map(|&el| sym_name(arena, el).map(str::to_string))
            .collect();
        return (params, None);
    }
    let mut params = Vec::new();
    let mut cur = formals;
    let mut seen = HashSet::new();
    while let Some((car, cdr)) = arena.as_pair(cur) {
        if !seen.insert(cur) {
            break;
        }
        if let Some(name) = sym_name(arena, car) {
            params.push(name.to_string());
        }
        cur = cdr;
    }
    let rest = sym_name(arena, cur).map(str::to_string);
    (params, rest)
}

fn synthesize_define(arena: &mut ValueArena, name: &str, body: ValueId) -> ValueId {
    let define_sym = arena.alloc_symbol("define");
    let name_sym = arena.alloc_symbol(name);
    if let Some((car, cdr)) = arena.as_pair(body)
        && is_sym_named(arena, car, "lambda")
        && let Some((formals, body_forms)) = arena.as_pair(cdr)
    {
        let sig = arena.cons(name_sym, formals);
        let tail = arena.cons(sig, body_forms);
        return arena.cons(define_sym, tail);
    }
    let body_list = arena.cons(body, ValueArena::NIL_ID);
    let tail = arena.cons(name_sym, body_list);
    arena.cons(define_sym, tail)
}

fn define_bodies_of(arena: &ValueArena, form: ValueId) -> Vec<ValueId> {
    let Some((car, cdr1)) = arena.as_pair(form) else {
        return Vec::new();
    };
    if !is_sym_named(arena, car, "define") {
        return Vec::new();
    }
    let Some((head, tail)) = arena.as_pair(cdr1) else {
        return Vec::new();
    };
    if let Some((hcar, _)) = arena.as_pair(head)
        && arena.as_symbol(hcar).is_some()
    {
        return chain(arena, tail);
    }
    if arena.as_symbol(head).is_some() {
        return arena
            .as_pair(tail)
            .map(|(tcar, _)| vec![tcar])
            .unwrap_or_default();
    }
    Vec::new()
}

fn walk_quasi(
    arena: &ValueArena,
    node: ValueId,
    depth: usize,
    seen: &mut HashSet<ValueId>,
    on_unquote: &mut impl FnMut(ValueId),
) {
    if !seen.insert(node) {
        return;
    }
    if let Some((car, cdr)) = arena.as_pair(node) {
        if let Some(hn) = sym_name(arena, car) {
            if (hn == "unquote" || hn == "unquote-splicing")
                && let Some((ucar, _)) = arena.as_pair(cdr)
            {
                if depth == 1 {
                    on_unquote(ucar);
                } else {
                    walk_quasi(arena, ucar, depth - 1, seen, on_unquote);
                }
                seen.remove(&node);
                return;
            }
            if hn == "quasiquote"
                && let Some((qcar, _)) = arena.as_pair(cdr)
            {
                walk_quasi(arena, qcar, depth + 1, seen, on_unquote);
                seen.remove(&node);
                return;
            }
        }
        walk_quasi(arena, car, depth, seen, on_unquote);
        let mut spine = Vec::new();
        let mut cur = cdr;
        while let Some((ccar, ccdr)) = arena.as_pair(cur) {
            if seen.contains(&cur) {
                cur = ValueArena::NIL_ID;
                break;
            }
            if is_sym_named(arena, ccar, "unquote")
                && let Some((ucar, ucdr)) = arena.as_pair(ccdr)
                && matches!(arena.slot(ucdr).payload, ValuePayload::Nil)
            {
                seen.insert(cur);
                spine.push(cur);
                if depth == 1 {
                    on_unquote(ucar);
                } else {
                    walk_quasi(arena, ucar, depth - 1, seen, on_unquote);
                }
                cur = ValueArena::NIL_ID;
                break;
            }
            seen.insert(cur);
            spine.push(cur);
            walk_quasi(arena, ccar, depth, seen, on_unquote);
            cur = ccdr;
        }
        if !matches!(arena.slot(cur).payload, ValuePayload::Nil) {
            walk_quasi(arena, cur, depth, seen, on_unquote);
        }
        for cell in spine {
            seen.remove(&cell);
        }
        seen.remove(&node);
        return;
    }
    if let Some(elems) = arena.as_vector(node) {
        let elems: Vec<ValueId> = elems.to_vec();
        for el in elems {
            walk_quasi(arena, el, depth, seen, on_unquote);
        }
    } else if let Some(entries) = arena.as_dict(node)
        && is_dict_literal(arena, node)
    {
        let entries: Vec<(ValueId, ValueId)> = entries.to_vec();
        for (k, v) in entries {
            walk_quasi(arena, k, depth, seen, on_unquote);
            walk_quasi(arena, v, depth, seen, on_unquote);
        }
    }
    seen.remove(&node);
}

// ---------------------------------------------------------------------------
// Free variables (exact port of `provenance/wireframe/free-vars.ts`)
// ---------------------------------------------------------------------------

fn free_vars_datum(arena: &ValueArena, form: ValueId) -> Vec<String> {
    let mut out = Vec::new();
    let mut out_set = HashSet::new();
    let mut seen = HashSet::new();
    let bound = HashSet::new();
    fv_walk(arena, form, &bound, &mut seen, &mut out, &mut out_set);
    out
}

fn fv_push(name: &str, out: &mut Vec<String>, out_set: &mut HashSet<String>) {
    if out_set.insert(name.to_string()) {
        out.push(name.to_string());
    }
}

fn fv_walk_body(
    arena: &ValueArena,
    body: ValueId,
    bound: &HashSet<String>,
    seen: &mut HashSet<ValueId>,
    out: &mut Vec<String>,
    out_set: &mut HashSet<String>,
) {
    let mut owned;
    let body_bound = if !bound.contains("define") {
        let mut defined = Vec::new();
        for stmt in chain_with_tail(arena, body) {
            if let Some((car, cdr)) = arena.as_pair(stmt)
                && is_sym_named(arena, car, "define")
                && let Some((target, _)) = arena.as_pair(cdr)
            {
                let dn = if let Some((tcar, _)) = arena.as_pair(target) {
                    sym_name(arena, tcar)
                } else {
                    sym_name(arena, target)
                };
                if let Some(n) = dn {
                    defined.push(n.to_string());
                }
            }
        }
        if defined.is_empty() {
            bound
        } else {
            owned = bound.clone();
            for n in defined {
                owned.insert(n);
            }
            &owned
        }
    } else {
        bound
    };
    fv_walk_cells(arena, body, body_bound, seen, out, out_set);
}

fn fv_walk_cells(
    arena: &ValueArena,
    mut cur: ValueId,
    bound: &HashSet<String>,
    seen: &mut HashSet<ValueId>,
    out: &mut Vec<String>,
    out_set: &mut HashSet<String>,
) {
    let mut spine = HashSet::new();
    while let Some((car, cdr)) = arena.as_pair(cur) {
        if !spine.insert(cur) {
            return;
        }
        fv_walk(arena, car, bound, seen, out, out_set);
        cur = cdr;
    }
    if !matches!(arena.slot(cur).payload, ValuePayload::Nil) {
        fv_walk(arena, cur, bound, seen, out, out_set);
    }
}

fn fv_walk_cond_clauses(
    arena: &ValueArena,
    clauses: ValueId,
    bound: &HashSet<String>,
    seen: &mut HashSet<ValueId>,
    out: &mut Vec<String>,
    out_set: &mut HashSet<String>,
) {
    for clause in chain_with_tail(arena, clauses) {
        let Some(parts) = clause_elements(arena, clause) else {
            continue;
        };
        if parts.is_empty() {
            continue;
        }
        let test = parts[0];
        let is_else = (!bound.contains("else") && is_sym_named(arena, test, "else"))
            || is_kw_named(arena, test, "else");
        if !is_else {
            fv_walk(arena, test, bound, seen, out, out_set);
        }
        let has_arrow = !is_else
            && parts.len() >= 3
            && !bound.contains("=>")
            && is_sym_named(arena, parts[1], "=>");
        for (i, &body_form) in parts.iter().enumerate() {
            if i == 0 || (has_arrow && i == 1) {
                continue;
            }
            fv_walk(arena, body_form, bound, seen, out, out_set);
        }
    }
}

fn fv_walk(
    arena: &ValueArena,
    n: ValueId,
    bound: &HashSet<String>,
    seen: &mut HashSet<ValueId>,
    out: &mut Vec<String>,
    out_set: &mut HashSet<String>,
) {
    if let Some(name) = sym_name(arena, n) {
        if name.len() > 1 && name.starts_with(':') {
            return;
        }
        if !bound.contains(name) {
            fv_push(name, out, out_set);
        }
        return;
    }
    let Some((head, rest)) = arena.as_pair(n) else {
        if let Some(els) = literal_elements(arena, n)
            && seen.insert(n)
        {
            for el in els {
                fv_walk(arena, el, bound, seen, out, out_set);
            }
            seen.remove(&n);
        }
        return;
    };
    if !seen.insert(n) {
        return;
    }
    if let Some(form_name) = sym_name(arena, head)
        && !bound.contains(form_name)
    {
        match form_name {
            "quote" | "define-syntax" | "define-syntax-rule" => {
                seen.remove(&n);
                return;
            }
            "quasiquote" => {
                if let Some((arg, _)) = arena.as_pair(rest) {
                    let mut qseen = HashSet::new();
                    walk_quasi(arena, arg, 1, &mut qseen, &mut |u| {
                        fv_walk(arena, u, bound, seen, out, out_set);
                    });
                }
                seen.remove(&n);
                return;
            }
            "lambda" => {
                if let Some((formals, body)) = arena.as_pair(rest) {
                    let mut inner = bound.clone();
                    for p in formal_names(arena, formals) {
                        inner.insert(p);
                    }
                    fv_walk_body(arena, body, &inner, seen, out, out_set);
                }
                seen.remove(&n);
                return;
            }
            "let" => {
                if let Some((first, after_first)) = arena.as_pair(rest) {
                    if let Some(loop_name) = sym_name(arena, first) {
                        if let Some((binds, body)) = arena.as_pair(after_first) {
                            let mut inner = bound.clone();
                            inner.insert(loop_name.to_string());
                            for b in binding_entries(arena, binds, true) {
                                inner.insert(b.name);
                                if let Some(&init) = b.rest.first() {
                                    fv_walk(arena, init, bound, seen, out, out_set);
                                }
                            }
                            fv_walk_body(arena, body, &inner, seen, out, out_set);
                        }
                    } else {
                        let mut inner = bound.clone();
                        for b in binding_entries(arena, first, true) {
                            inner.insert(b.name);
                            if let Some(&init) = b.rest.first() {
                                fv_walk(arena, init, bound, seen, out, out_set);
                            }
                        }
                        fv_walk_body(arena, after_first, &inner, seen, out, out_set);
                    }
                }
                seen.remove(&n);
                return;
            }
            "let*" => {
                if let Some((binds, body)) = arena.as_pair(rest) {
                    let mut cur = bound.clone();
                    for b in binding_entries(arena, binds, true) {
                        if let Some(&init) = b.rest.first() {
                            fv_walk(arena, init, &cur, seen, out, out_set);
                        }
                        cur.insert(b.name);
                    }
                    fv_walk_body(arena, body, &cur, seen, out, out_set);
                }
                seen.remove(&n);
                return;
            }
            "letrec" | "letrec*" => {
                if let Some((binds, body)) = arena.as_pair(rest) {
                    let entries = binding_entries(arena, binds, true);
                    let mut all = bound.clone();
                    for b in &entries {
                        all.insert(b.name.clone());
                    }
                    for b in &entries {
                        if let Some(&init) = b.rest.first() {
                            fv_walk(arena, init, &all, seen, out, out_set);
                        }
                    }
                    fv_walk_body(arena, body, &all, seen, out, out_set);
                }
                seen.remove(&n);
                return;
            }
            "do" => {
                if let Some((binds, after_binds)) = arena.as_pair(rest) {
                    let entries = binding_entries(arena, binds, false);
                    let mut inner = bound.clone();
                    let mut steps = Vec::new();
                    for b in entries {
                        inner.insert(b.name);
                        if let Some(&init) = b.rest.first() {
                            fv_walk(arena, init, bound, seen, out, out_set);
                        }
                        if b.rest.len() > 1 {
                            steps.extend_from_slice(&b.rest[1..]);
                        }
                    }
                    for step in steps {
                        fv_walk(arena, step, &inner, seen, out, out_set);
                    }
                    if let Some((exit_clause, body)) = arena.as_pair(after_binds) {
                        for el in clause_elements(arena, exit_clause).unwrap_or_default() {
                            fv_walk(arena, el, &inner, seen, out, out_set);
                        }
                        fv_walk_body(arena, body, &inner, seen, out, out_set);
                    }
                }
                seen.remove(&n);
                return;
            }
            "define" => {
                if let Some((target, body)) = arena.as_pair(rest) {
                    if let Some((tcar, tcdr)) = arena.as_pair(target) {
                        let mut inner = bound.clone();
                        if let Some(fn_name) = sym_name(arena, tcar) {
                            inner.insert(fn_name.to_string());
                        }
                        for p in formal_names(arena, tcdr) {
                            inner.insert(p);
                        }
                        fv_walk_body(arena, body, &inner, seen, out, out_set);
                        seen.remove(&n);
                        return;
                    }
                    if let Some(dn) = sym_name(arena, target) {
                        let mut inner = bound.clone();
                        inner.insert(dn.to_string());
                        fv_walk_body(arena, body, &inner, seen, out, out_set);
                        seen.remove(&n);
                        return;
                    }
                }
            }
            "try" => {
                for clause in chain(arena, rest) {
                    if let Some((ccar, ccdr)) = arena.as_pair(clause)
                        && let Some(marker) = sym_name(arena, ccar)
                        && !bound.contains(marker)
                    {
                        if marker == "catch" {
                            if let Some((var_spec, cbody)) = arena.as_pair(ccdr) {
                                let mut inner = bound.clone();
                                if let Some((vcar, _)) = arena.as_pair(var_spec)
                                    && let Some(vname) = sym_name(arena, vcar)
                                {
                                    inner.insert(vname.to_string());
                                }
                                fv_walk_body(arena, cbody, &inner, seen, out, out_set);
                            }
                            continue;
                        }
                        if marker == "finally" {
                            fv_walk_body(arena, ccdr, bound, seen, out, out_set);
                            continue;
                        }
                    }
                    fv_walk(arena, clause, bound, seen, out, out_set);
                }
                seen.remove(&n);
                return;
            }
            "guard" => {
                if let Some((spec, body)) = arena.as_pair(rest) {
                    if let Some((vnode, clauses)) = arena.as_pair(spec) {
                        let mut inner = bound.clone();
                        if let Some(vname) = sym_name(arena, vnode) {
                            inner.insert(vname.to_string());
                        }
                        fv_walk_cond_clauses(arena, clauses, &inner, seen, out, out_set);
                    }
                    fv_walk_body(arena, body, bound, seen, out, out_set);
                }
                seen.remove(&n);
                return;
            }
            "cond" => {
                fv_walk_cond_clauses(arena, rest, bound, seen, out, out_set);
                seen.remove(&n);
                return;
            }
            "let-syntax" | "letrec-syntax" => {
                if let Some((binds, body)) = arena.as_pair(rest) {
                    let mut inner = bound.clone();
                    for b in binding_entries(arena, binds, false) {
                        inner.insert(b.name);
                    }
                    fv_walk_body(arena, body, &inner, seen, out, out_set);
                }
                seen.remove(&n);
                return;
            }
            "case" => {
                let parts = chain_with_tail(arena, rest);
                if let Some(&key) = parts.first() {
                    fv_walk(arena, key, bound, seen, out, out_set);
                }
                for &clause in parts.iter().skip(1) {
                    let Some(els) = clause_elements(arena, clause) else {
                        continue;
                    };
                    let has_arrow = els.len() >= 3
                        && !bound.contains("=>")
                        && is_sym_named(arena, els[1], "=>");
                    for (i, &body_form) in els.iter().enumerate() {
                        if i == 0 || (has_arrow && i == 1) {
                            continue;
                        }
                        fv_walk(arena, body_form, bound, seen, out, out_set);
                    }
                }
                seen.remove(&n);
                return;
            }
            "begin" | "if" | "when" | "unless" | "and" | "or" | "set!" | "while" => {
                fv_walk_cells(arena, rest, bound, seen, out, out_set);
                seen.remove(&n);
                return;
            }
            _ => {}
        }
    }
    fv_walk_cells(arena, n, bound, seen, out, out_set);
    seen.remove(&n);
}

// ---------------------------------------------------------------------------
// referencedSymbols (exact port of `provenance/slice.ts`)
// ---------------------------------------------------------------------------

fn referenced_symbols(arena: &ValueArena, form: ValueId) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut seen_eval = HashSet::new();
    let mut seen_quasi = HashSet::new();
    ref_walk(arena, form, &mut seen_eval, &mut seen_quasi, &mut out);
    out
}

fn ref_walk(
    arena: &ValueArena,
    n: ValueId,
    seen_eval: &mut HashSet<ValueId>,
    seen_quasi: &mut HashSet<ValueId>,
    out: &mut BTreeSet<String>,
) {
    if !seen_eval.insert(n) {
        return;
    }
    if let Some(name) = sym_or_kw_name(arena, n) {
        out.insert(name);
        return;
    }
    if let Some((car, cdr)) = arena.as_pair(n) {
        if let Some(head) = sym_name(arena, car)
            && let Some((arg, rest_clauses)) = arena.as_pair(cdr)
        {
            if head == "quote" {
                return;
            }
            if head == "quasiquote" {
                out.insert("quasiquote".to_string());
                let mut unquotes = Vec::new();
                walk_quasi(arena, arg, 1, seen_quasi, &mut |u| {
                    unquotes.push(u);
                });
                for u in unquotes {
                    ref_walk(arena, u, seen_eval, seen_quasi, out);
                }
                return;
            }
            if head == "case" {
                out.insert("case".to_string());
                ref_walk(arena, arg, seen_eval, seen_quasi, out);
                for clause in chain(arena, rest_clauses) {
                    let Some(els) = clause_elements(arena, clause) else {
                        continue;
                    };
                    if els.is_empty() {
                        continue;
                    }
                    let first = els[0];
                    if is_sym_named(arena, first, "else") || is_kw_named(arena, first, "else") {
                        for &e in &els[1..] {
                            ref_walk(arena, e, seen_eval, seen_quasi, out);
                        }
                    } else {
                        let has_arrow = els.len() >= 3 && is_sym_named(arena, els[1], "=>");
                        let start = if has_arrow { 2 } else { 1 };
                        for &e in &els[start..] {
                            ref_walk(arena, e, seen_eval, seen_quasi, out);
                        }
                    }
                }
                return;
            }
        }
        ref_walk(arena, car, seen_eval, seen_quasi, out);
        ref_walk(arena, cdr, seen_eval, seen_quasi, out);
        return;
    }
    if is_eval_vector(arena, n) {
        let elems: Vec<ValueId> = arena.as_vector(n).unwrap_or(&[]).to_vec();
        for el in elems {
            ref_walk(arena, el, seen_eval, seen_quasi, out);
        }
    } else if is_dict_literal(arena, n) {
        let entries: Vec<(ValueId, ValueId)> = arena.as_dict(n).unwrap_or(&[]).to_vec();
        for (k, v) in entries {
            ref_walk(arena, k, seen_eval, seen_quasi, out);
            ref_walk(arena, v, seen_eval, seen_quasi, out);
        }
    }
}

// ---------------------------------------------------------------------------
// Lineage tree classifier + reachesPort (exact port of `lineage.ts` / `prelude.ts`)
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum LineageNode {
    Literal,
    Leaf(String),
    Closure {
        params: Vec<String>,
        body: Box<LineageNode>,
    },
    Source {
        children: Vec<LineageNode>,
    },
    Pipe {
        child: Box<LineageNode>,
    },
    Merge {
        children: Vec<LineageNode>,
    },
    Field {
        step_is_keyword: bool,
        child: Box<LineageNode>,
    },
    Fan {
        introduces: bool,
        source: Box<LineageNode>,
        template: Option<Box<LineageNode>>,
    },
    Mux {
        selector: Box<LineageNode>,
        arms: Vec<LineageNode>,
    },
    Sink {
        children: Vec<LineageNode>,
    },
    Binder {
        children: Vec<LineageNode>,
    },
}

fn is_prov_bearing(n: &LineageNode) -> bool {
    !matches!(n, LineageNode::Literal)
}

fn reaches_port(n: &LineageNode) -> bool {
    match n {
        LineageNode::Literal | LineageNode::Leaf(_) => false,
        LineageNode::Source { .. } | LineageNode::Sink { .. } => true,
        LineageNode::Closure { body, .. }
        | LineageNode::Pipe { child: body, .. }
        | LineageNode::Field { child: body, .. } => reaches_port(body),
        LineageNode::Merge { children } | LineageNode::Binder { children } => {
            children.iter().any(reaches_port)
        }
        LineageNode::Mux { selector, arms } => {
            reaches_port(selector) || arms.iter().any(reaches_port)
        }
        LineageNode::Fan {
            introduces,
            source,
            template,
        } => {
            *introduces
                || reaches_port(source)
                || template.as_deref().is_some_and(reaches_port)
        }
    }
}

fn combine_lineage(nodes: Vec<LineageNode>) -> LineageNode {
    let mut bearing: Vec<LineageNode> = nodes.into_iter().filter(is_prov_bearing).collect();
    match bearing.len() {
        0 => LineageNode::Literal,
        1 => LineageNode::Pipe {
            child: Box::new(bearing.remove(0)),
        },
        _ => LineageNode::Merge { children: bearing },
    }
}

fn inline_lineage(node: LineageNode, bindings: &HashMap<String, LineageNode>) -> LineageNode {
    if bindings.is_empty() {
        return node;
    }
    match node {
        LineageNode::Literal => LineageNode::Literal,
        LineageNode::Leaf(slot) => bindings
            .get(&slot)
            .cloned()
            .unwrap_or(LineageNode::Leaf(slot)),
        LineageNode::Closure { params, body } => {
            let mut inner = bindings.clone();
            for p in &params {
                inner.remove(p);
            }
            if inner.is_empty() {
                LineageNode::Closure { params, body }
            } else {
                LineageNode::Closure {
                    params,
                    body: Box::new(inline_lineage(*body, &inner)),
                }
            }
        }
        LineageNode::Source { children } => LineageNode::Source {
            children: children
                .into_iter()
                .map(|c| inline_lineage(c, bindings))
                .collect(),
        },
        LineageNode::Pipe { child } => LineageNode::Pipe {
            child: Box::new(inline_lineage(*child, bindings)),
        },
        LineageNode::Field {
            step_is_keyword,
            child,
        } => LineageNode::Field {
            step_is_keyword,
            child: Box::new(inline_lineage(*child, bindings)),
        },
        LineageNode::Fan {
            introduces,
            source,
            template,
        } => LineageNode::Fan {
            introduces,
            source: Box::new(inline_lineage(*source, bindings)),
            template: template.map(|t| Box::new(inline_lineage(*t, bindings))),
        },
        LineageNode::Mux { selector, arms } => LineageNode::Mux {
            selector: Box::new(inline_lineage(*selector, bindings)),
            arms: arms
                .into_iter()
                .map(|a| inline_lineage(a, bindings))
                .collect(),
        },
        LineageNode::Merge { children } => LineageNode::Merge {
            children: children
                .into_iter()
                .map(|c| inline_lineage(c, bindings))
                .collect(),
        },
        LineageNode::Sink { children } => LineageNode::Sink {
            children: children
                .into_iter()
                .map(|c| inline_lineage(c, bindings))
                .collect(),
        },
        LineageNode::Binder { children } => LineageNode::Binder {
            children: children
                .into_iter()
                .map(|c| inline_lineage(c, bindings))
                .collect(),
        },
    }
}

fn apply_lineage(callee: LineageNode, args: Vec<LineageNode>) -> LineageNode {
    if let LineageNode::Closure { params, body } = callee {
        let mut bindings = HashMap::new();
        let count = params.len();
        for (i, p) in params.into_iter().enumerate() {
            if i + 1 == count && args.len() > count {
                bindings.insert(p, combine_lineage(args[i..].to_vec()));
            } else {
                bindings.insert(p, args.get(i).cloned().unwrap_or(LineageNode::Literal));
            }
        }
        return inline_lineage(*body, &bindings);
    }
    let mut all = Vec::with_capacity(1 + args.len());
    all.push(callee);
    all.extend(args);
    combine_lineage(all)
}

fn is_literal_int(arena: &ValueArena, id: ValueId) -> bool {
    arena.as_exact(id).is_some_and(|e| e.denom() == 1)
        || arena
            .as_inexact(id)
            .is_some_and(|i| i.0.is_finite() && i.0.fract() == 0.0)
}

fn member_read(arena: &ValueArena, head: ValueId, args: &[ValueId]) -> Option<(bool, ValueId)> {
    if let Some(kw) = arena.as_keyword(head)
        && !arena.symbol_name(kw).is_empty()
        && let Some(&arg0) = args.first()
    {
        return Some((true, arg0));
    }
    let name = sym_name(arena, head)?;
    if name.len() > 1 && name.starts_with(':') && !args.is_empty() {
        return Some((true, args[0]));
    }
    if name == "@" && args.len() >= 2 {
        let key = args[1];
        if let Some(kw) = arena.as_keyword(key)
            && !arena.symbol_name(kw).is_empty()
        {
            return Some((true, args[0]));
        }
        if let Some(ks) = sym_name(arena, key)
            && ks.len() > 1
            && ks.starts_with(':')
        {
            return Some((true, args[0]));
        }
        if arena.as_string(key).is_some() || is_literal_int(arena, key) {
            return Some((arena.as_string(key).is_some(), args[0]));
        }
        return None;
    }
    if name == "car" && !args.is_empty() {
        return Some((false, args[0]));
    }
    if (name == "vector-ref" || name == "list-ref") && args.len() >= 2 && is_literal_int(arena, args[1]) {
        return Some((false, args[0]));
    }
    None
}

fn classify_lineage(
    arena: &ValueArena,
    ast: ValueId,
    metas: &HashMap<String, DefineExistingMeta>,
) -> LineageNode {
    classify_with_subst(arena, ast, metas, &HashMap::new())
}

fn classify_with_subst(
    arena: &ValueArena,
    ast: ValueId,
    metas: &HashMap<String, DefineExistingMeta>,
    subst: &HashMap<String, LineageNode>,
) -> LineageNode {
    if let Some(els) = literal_elements(arena, ast) {
        let nodes = els
            .into_iter()
            .filter(|&el| arena.as_keyword(el).is_none() && !sym_name(arena, el).is_some_and(|s| s.starts_with(':')))
            .map(|el| classify_with_subst(arena, el, metas, subst))
            .collect();
        return combine_lineage(nodes);
    }
    if let Some(slot) = sym_or_kw_name(arena, ast) {
        return subst
            .get(&slot)
            .cloned()
            .unwrap_or(LineageNode::Leaf(slot));
    }
    let Some((head, rest)) = arena.as_pair(ast) else {
        return LineageNode::Literal;
    };
    if let Some(form) = sym_name(arena, head)
        && !subst.contains_key(form)
        && let Some(special) = classify_special_form(arena, form, rest, metas, subst)
    {
        return special;
    }
    let args = chain(arena, rest);
    if arena.as_symbol(head).is_none() && arena.as_keyword(head).is_none() {
        let callee = classify_with_subst(arena, head, metas, subst);
        let arg_nodes = args
            .into_iter()
            .map(|a| classify_with_subst(arena, a, metas, subst))
            .collect();
        return apply_lineage(callee, arg_nodes);
    }
    let op = sym_or_kw_name(arena, head).unwrap_or_default();
    if let Some(bound) = subst.get(&op) {
        let arg_nodes = args
            .into_iter()
            .map(|a| classify_with_subst(arena, a, metas, subst))
            .collect();
        return apply_lineage(bound.clone(), arg_nodes);
    }
    if let Some((outer_is_kw, arg_expr)) = member_read(arena, head, &args) {
        let child = classify_with_subst(arena, arg_expr, metas, subst);
        if let LineageNode::Field {
            step_is_keyword: inner_is_kw,
            ..
        } = &child
        {
            if *inner_is_kw {
                return child;
            }
            if outer_is_kw {
                return LineageNode::Field {
                    step_is_keyword: true,
                    child: Box::new(child),
                };
            }
            return child;
        }
        return LineageNode::Field {
            step_is_keyword: outer_is_kw,
            child: Box::new(child),
        };
    }

    if let Some(meta) = metas.get(&op) {
        if meta.parallelizing {
            let fn_node = args.first().copied();
            let introduces = fn_node
                .and_then(|f| sym_name(arena, f))
                .and_then(|n| metas.get(n))
                .is_some_and(DefineExistingMeta::is_port_bearing);
            let template = fn_node.and_then(|f| classify_fan_template(arena, f, metas, subst));
            let source_nodes: Vec<LineageNode> = args
                .iter()
                .skip(1)
                .map(|&a| classify_with_subst(arena, a, metas, subst))
                .collect();
            let source = if source_nodes.len() == 1 {
                source_nodes.into_iter().next().unwrap()
            } else {
                combine_lineage(source_nodes)
            };
            return LineageNode::Fan {
                introduces,
                source: Box::new(source),
                template: template.map(Box::new),
            };
        }
        if meta.sink || (meta.effectful && meta.output_origin == "void") {
            let children = args
                .into_iter()
                .map(|a| classify_with_subst(arena, a, metas, subst))
                .filter(is_prov_bearing)
                .collect();
            return LineageNode::Sink { children };
        }
        if meta.output_origin == "all-source" {
            return LineageNode::Source {
                children: Vec::new(),
            };
        }
        if meta.output_origin == "mixed" {
            let children = args
                .into_iter()
                .map(|a| classify_with_subst(arena, a, metas, subst))
                .filter(is_prov_bearing)
                .collect();
            return LineageNode::Source { children };
        }
    }

    let arg_nodes = args
        .into_iter()
        .map(|a| classify_with_subst(arena, a, metas, subst))
        .collect();
    combine_lineage(arg_nodes)
}

fn classify_fan_template(
    arena: &ValueArena,
    fn_id: ValueId,
    metas: &HashMap<String, DefineExistingMeta>,
    subst: &HashMap<String, LineageNode>,
) -> Option<LineageNode> {
    if let Some(name) = sym_name(arena, fn_id) {
        if let Some(LineageNode::Closure { body, .. }) = subst.get(name) {
            return Some((**body).clone());
        }
        return None;
    }
    let (car, cdr) = arena.as_pair(fn_id)?;
    if !is_sym_named(arena, car, "lambda") {
        return None;
    }
    let (formals, body_forms) = arena.as_pair(cdr)?;
    let mut extended = subst.clone();
    for p in formal_names(arena, formals) {
        extended.insert(p.clone(), LineageNode::Leaf(p));
    }
    Some(classify_begin(arena, body_forms, metas, &extended))
}

fn classify_special_form(
    arena: &ValueArena,
    form: &str,
    rest: ValueId,
    metas: &HashMap<String, DefineExistingMeta>,
    subst: &HashMap<String, LineageNode>,
) -> Option<LineageNode> {
    match form {
        "if" => {
            let Some((test, after_test)) = arena.as_pair(rest) else {
                return Some(LineageNode::Literal);
            };
            let mut arms = Vec::new();
            if let Some((then_id, after_then)) = arena.as_pair(after_test) {
                arms.push(classify_with_subst(arena, then_id, metas, subst));
                if let Some((else_id, _)) = arena.as_pair(after_then) {
                    arms.push(classify_with_subst(arena, else_id, metas, subst));
                }
            }
            Some(LineageNode::Mux {
                selector: Box::new(classify_with_subst(arena, test, metas, subst)),
                arms,
            })
        }
        "cond" => Some(classify_cond(arena, rest, metas, subst)),
        "case" => {
            let Some((key, clauses)) = arena.as_pair(rest) else {
                return Some(LineageNode::Literal);
            };
            let key_node = classify_with_subst(arena, key, metas, subst);
            let mut arms = Vec::new();
            for clause in chain(arena, clauses) {
                let Some(parts) = clause_elements(arena, clause) else {
                    continue;
                };
                if parts.len() <= 1 {
                    continue;
                }
                let body = &parts[1..];
                if !subst.contains_key("=>") && is_sym_named(arena, body[0], "=>") {
                    let proc_node = body
                        .get(1)
                        .map(|&p| classify_with_subst(arena, p, metas, subst))
                        .unwrap_or(LineageNode::Literal);
                    arms.push(apply_lineage(proc_node, vec![key_node.clone()]));
                } else {
                    arms.push(classify_body(arena, body, metas, subst));
                }
            }
            Some(LineageNode::Mux {
                selector: Box::new(key_node),
                arms,
            })
        }
        "let" | "let*" | "letrec" | "letrec*" => Some(classify_let(arena, rest, metas, subst, form)),
        "begin" => Some(classify_begin(arena, rest, metas, subst)),
        "when" | "unless" => {
            let Some((test, body)) = arena.as_pair(rest) else {
                return Some(LineageNode::Literal);
            };
            Some(LineageNode::Mux {
                selector: Box::new(classify_with_subst(arena, test, metas, subst)),
                arms: vec![classify_begin(arena, body, metas, subst)],
            })
        }
        "and" | "or" => {
            let nodes = chain(arena, rest)
                .into_iter()
                .map(|a| classify_with_subst(arena, a, metas, subst))
                .collect();
            Some(combine_lineage(nodes))
        }
        "lambda" => {
            let Some((formals, body)) = arena.as_pair(rest) else {
                return Some(LineageNode::Literal);
            };
            let params = formal_names(arena, formals);
            let mut extended = subst.clone();
            for p in &params {
                extended.insert(p.clone(), LineageNode::Leaf(p.clone()));
            }
            Some(LineageNode::Closure {
                params,
                body: Box::new(classify_begin(arena, body, metas, &extended)),
            })
        }
        "quote" => Some(LineageNode::Literal),
        "quasiquote" => {
            let Some((arg, _)) = arena.as_pair(rest) else {
                return Some(LineageNode::Literal);
            };
            let mut holes = Vec::new();
            let mut qseen = HashSet::new();
            walk_quasi(arena, arg, 1, &mut qseen, &mut |expr| {
                holes.push(classify_with_subst(arena, expr, metas, subst));
            });
            Some(combine_lineage(holes))
        }
        "try" => {
            let mut body_forms = Vec::new();
            let mut arms = Vec::new();
            for item in chain(arena, rest) {
                if let Some((icar, icdr)) = arena.as_pair(item)
                    && is_sym_named(arena, icar, "catch")
                    && !subst.contains_key("catch")
                    && let Some((var_spec, cbody)) = arena.as_pair(icdr)
                {
                    let mut catch_subst = subst.clone();
                    if let Some((vcar, _)) = arena.as_pair(var_spec)
                        && let Some(vname) = sym_name(arena, vcar)
                    {
                        catch_subst.insert(vname.to_string(), LineageNode::Leaf(vname.to_string()));
                    }
                    arms.push(classify_begin(arena, cbody, metas, &catch_subst));
                } else if let Some((icar, icdr)) = arena.as_pair(item)
                    && is_sym_named(arena, icar, "finally")
                    && !subst.contains_key("finally")
                {
                    for f in chain(arena, icdr) {
                        arms.push(classify_with_subst(arena, f, metas, subst));
                    }
                } else {
                    body_forms.push(item);
                }
            }
            Some(LineageNode::Mux {
                selector: Box::new(classify_body(arena, &body_forms, metas, subst)),
                arms,
            })
        }
        "guard" => {
            let Some((spec, body)) = arena.as_pair(rest) else {
                return Some(LineageNode::Literal);
            };
            let cond_node = if let Some((vnode, clauses)) = arena.as_pair(spec) {
                let mut clause_subst = subst.clone();
                if let Some(vname) = sym_name(arena, vnode) {
                    clause_subst.insert(vname.to_string(), LineageNode::Leaf(vname.to_string()));
                }
                classify_cond(arena, clauses, metas, &clause_subst)
            } else {
                LineageNode::Literal
            };
            let body_node = classify_begin(arena, body, metas, subst);
            let (selector, mut arms) = match cond_node {
                LineageNode::Mux { selector, arms } => (*selector, arms),
                other => (other, Vec::new()),
            };
            arms.insert(0, body_node);
            Some(LineageNode::Mux {
                selector: Box::new(selector),
                arms,
            })
        }
        "do" => {
            let Some((binds, after_binds)) = arena.as_pair(rest) else {
                return Some(LineageNode::Literal);
            };
            let entries = binding_entries(arena, binds, false);
            let mut loop_subst = subst.clone();
            let mut children = Vec::new();
            for e in &entries {
                loop_subst.insert(e.name.clone(), LineageNode::Leaf(e.name.clone()));
                if let Some(&init) = e.rest.first() {
                    children.push(classify_with_subst(arena, init, metas, subst));
                }
            }
            for e in &entries {
                for &step in e.rest.iter().skip(1) {
                    children.push(classify_with_subst(arena, step, metas, &loop_subst));
                }
            }
            if let Some((exit_clause, body)) = arena.as_pair(after_binds) {
                for form in clause_elements(arena, exit_clause).unwrap_or_default() {
                    children.push(classify_with_subst(arena, form, metas, &loop_subst));
                }
                for form in chain(arena, body) {
                    children.push(classify_with_subst(arena, form, metas, &loop_subst));
                }
            }
            Some(LineageNode::Binder {
                children: children.into_iter().filter(is_prov_bearing).collect(),
            })
        }
        "while" => {
            let children = chain(arena, rest)
                .into_iter()
                .map(|f| classify_with_subst(arena, f, metas, subst))
                .filter(is_prov_bearing)
                .collect();
            Some(LineageNode::Binder { children })
        }
        _ => None,
    }
}

fn classify_cond(
    arena: &ValueArena,
    rest: ValueId,
    metas: &HashMap<String, DefineExistingMeta>,
    subst: &HashMap<String, LineageNode>,
) -> LineageNode {
    let mut tests = Vec::new();
    let mut arms = Vec::new();
    for clause in chain(arena, rest) {
        let Some(parts) = clause_elements(arena, clause) else {
            continue;
        };
        if parts.is_empty() {
            continue;
        }
        let test = parts[0];
        let body = &parts[1..];
        if (!subst.contains_key("else") && is_sym_named(arena, test, "else"))
            || is_kw_named(arena, test, "else")
        {
            arms.push(classify_body(arena, body, metas, subst));
            continue;
        }
        let test_node = classify_with_subst(arena, test, metas, subst);
        tests.push(test_node.clone());
        if !body.is_empty() && !subst.contains_key("=>") && is_sym_named(arena, body[0], "=>") {
            let proc_node = body
                .get(1)
                .map(|&p| classify_with_subst(arena, p, metas, subst))
                .unwrap_or(LineageNode::Literal);
            arms.push(apply_lineage(proc_node, vec![test_node]));
        } else if !body.is_empty() {
            arms.push(classify_body(arena, body, metas, subst));
        } else {
            arms.push(test_node);
        }
    }
    LineageNode::Mux {
        selector: Box::new(combine_lineage(tests)),
        arms,
    }
}

fn classify_let(
    arena: &ValueArena,
    rest: ValueId,
    metas: &HashMap<String, DefineExistingMeta>,
    subst: &HashMap<String, LineageNode>,
    form: &str,
) -> LineageNode {
    let Some((first, after_first)) = arena.as_pair(rest) else {
        return LineageNode::Literal;
    };
    if form == "let"
        && let Some(loop_name) = sym_name(arena, first)
    {
        let Some((binds, body)) = arena.as_pair(after_first) else {
            return LineageNode::Literal;
        };
        let entries = binding_entries(arena, binds, true);
        let mut children = Vec::new();
        let mut body_subst = subst.clone();
        body_subst.insert(loop_name.to_string(), LineageNode::Leaf(loop_name.to_string()));
        for e in &entries {
            if let Some(&init) = e.rest.first() {
                children.push(classify_with_subst(arena, init, metas, subst));
            }
            body_subst.insert(e.name.clone(), LineageNode::Leaf(e.name.clone()));
        }
        children.push(classify_begin(arena, body, metas, &body_subst));
        return LineageNode::Binder {
            children: children.into_iter().filter(is_prov_bearing).collect(),
        };
    }

    let entries = binding_entries(arena, first, true);
    let sequential = form != "let";
    let is_rec = form == "letrec" || form == "letrec*";
    let mut working = subst.clone();
    if is_rec {
        for e in &entries {
            working.insert(e.name.clone(), LineageNode::Leaf(e.name.clone()));
        }
    }
    for e in &entries {
        let rhs_node = match e.rest.first() {
            None => LineageNode::Literal,
            Some(&rhs) => {
                let rhs_subst = if sequential { &working } else { subst };
                classify_with_subst(arena, rhs, metas, rhs_subst)
            }
        };
        working.insert(e.name.clone(), rhs_node);
    }
    classify_begin(arena, after_first, metas, &working)
}

fn classify_begin(
    arena: &ValueArena,
    body: ValueId,
    metas: &HashMap<String, DefineExistingMeta>,
    subst: &HashMap<String, LineageNode>,
) -> LineageNode {
    let list = chain(arena, body);
    classify_body(arena, &list, metas, subst)
}

fn classify_body(
    arena: &ValueArena,
    body: &[ValueId],
    metas: &HashMap<String, DefineExistingMeta>,
    subst: &HashMap<String, LineageNode>,
) -> LineageNode {
    if body.is_empty() {
        return LineageNode::Literal;
    }
    let mut cur = subst.clone();
    for &form in &body[..body.len() - 1] {
        extend_subst_with_define(arena, form, metas, &mut cur);
    }
    classify_with_subst(arena, body[body.len() - 1], metas, &cur)
}

fn extend_subst_with_define(
    arena: &ValueArena,
    form: ValueId,
    metas: &HashMap<String, DefineExistingMeta>,
    subst: &mut HashMap<String, LineageNode>,
) {
    let Some((car, cdr)) = arena.as_pair(form) else {
        return;
    };
    if !is_sym_named(arena, car, "define") || subst.contains_key("define") {
        return;
    }
    let Some((target, body)) = arena.as_pair(cdr) else {
        return;
    };
    if let Some(name) = sym_name(arena, target) {
        let rhs_list = chain(arena, body);
        let rhs_node = classify_body(arena, &rhs_list, metas, subst);
        subst.insert(name.to_string(), rhs_node);
    } else if let Some((tcar, tcdr)) = arena.as_pair(target)
        && let Some(name) = sym_name(arena, tcar)
    {
        let params = formal_names(arena, tcdr);
        let mut body_env = subst.clone();
        body_env.insert(name.to_string(), LineageNode::Leaf(name.to_string()));
        for p in &params {
            body_env.insert(p.clone(), LineageNode::Leaf(p.clone()));
        }
        let closure = LineageNode::Closure {
            params,
            body: Box::new(classify_begin(arena, body, metas, &body_env)),
        };
        subst.insert(name.to_string(), closure);
    }
}

// ---------------------------------------------------------------------------
// Effectfulness & callback purity analysis (exact port of `lineage.ts`)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct LocalFnDef {
    id: usize,
    params: Vec<String>,
    rest: Option<String>,
    body: Vec<ValueId>,
    closure_env: Option<Box<PurityEnv>>,
}

#[derive(Clone)]
struct PurityEnv {
    shadowed: HashSet<String>,
    callable_eff: HashMap<String, bool>,
    fn_defs: HashMap<String, LocalFnDef>,
    op_aliases: HashMap<String, String>,
}

impl PurityEnv {
    fn empty() -> Self {
        Self {
            shadowed: HashSet::new(),
            callable_eff: HashMap::new(),
            fn_defs: HashMap::new(),
            op_aliases: HashMap::new(),
        }
    }

    fn shadow_params(&self, names: &[String]) -> Self {
        let mut next = self.clone();
        for p in names {
            next.shadowed.insert(p.clone());
            next.callable_eff.remove(p);
            next.fn_defs.remove(p);
            next.op_aliases.remove(p);
        }
        next
    }
}

struct PurityCtx {
    next_fn_id: usize,
    active_calls: HashMap<usize, HashSet<String>>,
    depth: usize,
}

impl PurityCtx {
    fn new() -> Self {
        Self {
            next_fn_id: 1,
            active_calls: HashMap::new(),
            depth: 0,
        }
    }

    fn alloc_fn_id(&mut self) -> usize {
        let id = self.next_fn_id;
        self.next_fn_id += 1;
        id
    }
}

struct ParsedDefineForm {
    name: String,
    params: Vec<String>,
    rest: Option<String>,
    body: Vec<ValueId>,
    rhs: Option<ValueId>,
}

fn parse_define_form(arena: &ValueArena, expr: ValueId) -> Option<ParsedDefineForm> {
    let (car, cdr) = arena.as_pair(expr)?;
    if !is_sym_named(arena, car, "define") {
        return None;
    }
    let (target, tail) = arena.as_pair(cdr)?;
    if let Some((tcar, tcdr)) = arena.as_pair(target)
        && let Some(name) = sym_name(arena, tcar)
    {
        let (params, rest) = parse_formals(arena, tcdr);
        return Some(ParsedDefineForm {
            name: name.to_string(),
            params,
            rest,
            body: chain(arena, tail),
            rhs: None,
        });
    }
    if let Some(name) = sym_name(arena, target) {
        let rhs_list = chain(arena, tail);
        let rhs = rhs_list.first().copied();
        return Some(ParsedDefineForm {
            name: name.to_string(),
            params: Vec::new(),
            rest: None,
            body: rhs_list,
            rhs,
        });
    }
    None
}

fn collect_defines(arena: &ValueArena, seq: &[ValueId], shadowed: &HashSet<String>) -> Vec<ParsedDefineForm> {
    let mut out = Vec::new();
    for &form in seq {
        if let Some((car, cdr)) = arena.as_pair(form)
            && let Some(head) = sym_name(arena, car)
            && !shadowed.contains(head)
        {
            if head == "define" {
                if let Some(def) = parse_define_form(arena, form) {
                    out.push(def);
                }
                continue;
            }
            if head == "begin" {
                out.extend(collect_defines(arena, &chain(arena, cdr), shadowed));
            }
        }
    }
    out
}

fn extract_slot_args(arena: &ValueArena, cb: &DefineCallableSlotMeta, args: &[ValueId]) -> Vec<ValueId> {
    match cb.kind.as_str() {
        "positional" => cb
            .position
            .and_then(|pos| args.get(pos).copied())
            .into_iter()
            .collect(),
        "rest" => cb
            .start_position
            .map(|start| {
                if start >= args.len() {
                    Vec::new()
                } else {
                    args[start..].to_vec()
                }
            })
            .unwrap_or_default(),
        "keyword" => {
            let Some(key) = cb.key.as_deref() else {
                return Vec::new();
            };
            let mut out = Vec::new();
            let mut i = 0;
            while i + 1 < args.len() {
                let a = args[i];
                let matched = arena.as_keyword(a).is_some_and(|k| arena.symbol_name(k) == key)
                    || sym_name(arena, a).is_some_and(|s| s == format!(":{key}") || s == format!("#:{key}"));
                if matched {
                    out.push(args[i + 1]);
                }
                i += 2;
            }
            out
        }
        _ => Vec::new(),
    }
}

fn describe_callable_slot(cb: &DefineCallableSlotMeta) -> String {
    match cb.kind.as_str() {
        "positional" => format!("position {}", cb.position.unwrap_or(0)),
        "rest" => format!("rest position >= {}", cb.start_position.unwrap_or(0)),
        _ => format!("keyword :{}", cb.key.as_deref().unwrap_or("")),
    }
}

fn is_unshadowed_sym(arena: &ValueArena, id: ValueId, name: &str, env: &PurityEnv) -> bool {
    sym_name(arena, id) == Some(name) && !env.shadowed.contains(name)
}

fn resolve_op_alias(
    arena: &ValueArena,
    expr: ValueId,
    env: &PurityEnv,
    metas: &HashMap<String, DefineExistingMeta>,
) -> Option<String> {
    if let Some((car, cdr)) = arena.as_pair(expr)
        && is_unshadowed_sym(arena, car, "begin", env)
    {
        let forms = chain(arena, cdr);
        let &last = forms.last()?;
        return resolve_op_alias(arena, last, env, metas);
    }
    let name = sym_name(arena, expr)?;
    if let Some(aliased) = env.op_aliases.get(name) {
        return Some(aliased.clone());
    }
    if env.shadowed.contains(name) {
        return None;
    }
    if metas.contains_key(name) {
        Some(name.to_string())
    } else {
        None
    }
}

fn extract_apply_flattened_args(arena: &ValueArena, args: &[ValueId], env: &PurityEnv) -> Option<Vec<ValueId>> {
    if args.len() < 2 {
        return None;
    }
    let mut flat = args[1..args.len() - 1].to_vec();
    let tail = args[args.len() - 1];
    if let Some((car, cdr)) = arena.as_pair(tail) {
        if is_unshadowed_sym(arena, car, "list", env) {
            flat.extend(chain(arena, cdr));
            return Some(flat);
        }
        if is_unshadowed_sym(arena, car, "quote", env)
            && let Some((qcar, _)) = arena.as_pair(cdr)
        {
            flat.extend(chain(arena, qcar));
            return Some(flat);
        }
    }
    Some(flat)
}

fn formal_names_of(fn_def: &LocalFnDef) -> Vec<String> {
    let mut names = fn_def.params.clone();
    if let Some(r) = &fn_def.rest {
        names.push(r.clone());
    }
    names
}

fn bind_call_args(
    arena: &ValueArena,
    fn_def: &LocalFnDef,
    mode: &str,
    args: &[ValueId],
    metas: &HashMap<String, DefineExistingMeta>,
    call_env: &PurityEnv,
    target_base_env: &PurityEnv,
    ctx: &mut PurityCtx,
) -> Option<(PurityEnv, String)> {
    let mut scoped = target_base_env.shadow_params(&formal_names_of(fn_def));
    let mut sig_parts = vec![mode.to_string()];

    for (i, param) in fn_def.params.iter().enumerate() {
        if i >= args.len() {
            scoped.callable_eff.insert(param.clone(), false);
            sig_parts.push("u".to_string());
            continue;
        }
        let arg = args[i];
        if arena.as_pair(arg).is_none() && arena.as_symbol(arg).is_none() {
            scoped.callable_eff.insert(param.clone(), false);
            sig_parts.push("0".to_string());
            continue;
        }
        let eff = is_callable_effectful_in(arena, arg, metas, call_env, ctx);
        scoped.callable_eff.insert(param.clone(), eff);
        let arg_lambdas = resolve_lambda_values(arena, arg, metas, call_env, ctx);
        let lam_tag = if arg_lambdas.len() == 1 {
            let tag = format!("L{}", arg_lambdas[0].id);
            scoped.fn_defs.insert(param.clone(), arg_lambdas.into_iter().next().unwrap());
            tag
        } else {
            String::new()
        };
        let arg_alias = resolve_op_alias(arena, arg, call_env, metas);
        if let Some(ref alias) = arg_alias {
            scoped.op_aliases.insert(param.clone(), alias.clone());
        }
        sig_parts.push(format!("{}:{lam_tag}:{}", if eff { "1" } else { "0" }, arg_alias.unwrap_or_default()));
    }

    if let Some(ref rest_param) = fn_def.rest {
        let rest_eff = if fn_def.params.len() < args.len() {
            args[fn_def.params.len()..]
                .iter()
                .any(|&a| is_callable_effectful_in(arena, a, metas, call_env, ctx))
        } else {
            false
        };
        scoped.callable_eff.insert(rest_param.clone(), rest_eff);
        sig_parts.push(if rest_eff { "r1" } else { "r0" }.to_string());
    }

    let sig = sig_parts.join("|");
    if ctx
        .active_calls
        .get(&fn_def.id)
        .is_some_and(|s| s.contains(&sig))
    {
        return None;
    }
    ctx.active_calls
        .entry(fn_def.id)
        .or_default()
        .insert(sig.clone());
    ctx.depth += 1;
    Some((scoped, sig))
}

fn pop_call_guard(fn_id: usize, sig: &str, ctx: &mut PurityCtx) {
    ctx.depth -= 1;
    if let Some(set) = ctx.active_calls.get_mut(&fn_id) {
        set.remove(sig);
        if set.is_empty() {
            ctx.active_calls.remove(&fn_id);
        }
    }
}

fn resolve_lambda_values(
    arena: &ValueArena,
    expr: ValueId,
    metas: &HashMap<String, DefineExistingMeta>,
    env: &PurityEnv,
    ctx: &mut PurityCtx,
) -> Vec<LocalFnDef> {
    if ctx.depth >= MAX_PURITY_DEPTH {
        return Vec::new();
    }
    if let Some(name) = sym_name(arena, expr) {
        return env.fn_defs.get(name).cloned().into_iter().collect();
    }
    let Some((head, rest)) = arena.as_pair(expr) else {
        return Vec::new();
    };
    if let Some(form) = sym_name(arena, head)
        && !env.shadowed.contains(form)
    {
        match form {
            "quote" => return Vec::new(),
            "lambda" => {
                if let Some((formals, body)) = arena.as_pair(rest) {
                    let (params, rest_param) = parse_formals(arena, formals);
                    return vec![LocalFnDef {
                        id: ctx.alloc_fn_id(),
                        params,
                        rest: rest_param,
                        body: chain(arena, body),
                        closure_env: Some(Box::new(env.clone())),
                    }];
                }
            }
            "begin" => {
                let seq = chain(arena, rest);
                let Some(&last) = seq.last() else {
                    return Vec::new();
                };
                let solved = solve_sequence_defines(arena, &seq, metas, env, ctx);
                return resolve_lambda_values(arena, last, metas, &solved, ctx);
            }
            "if" => {
                let parts = chain(arena, rest);
                let mut out = Vec::new();
                if let Some(&t) = parts.get(1) {
                    out.extend(resolve_lambda_values(arena, t, metas, env, ctx));
                }
                if let Some(&e) = parts.get(2) {
                    out.extend(resolve_lambda_values(arena, e, metas, env, ctx));
                }
                return out;
            }
            "when" | "unless" => {
                if let Some((_, body)) = arena.as_pair(rest) {
                    let seq = chain(arena, body);
                    let Some(&last) = seq.last() else {
                        return Vec::new();
                    };
                    let solved = solve_sequence_defines(arena, &seq, metas, env, ctx);
                    return resolve_lambda_values(arena, last, metas, &solved, ctx);
                }
            }
            "and" => {
                let els = chain(arena, rest);
                return els
                    .last()
                    .map(|&l| resolve_lambda_values(arena, l, metas, env, ctx))
                    .unwrap_or_default();
            }
            "or" => {
                return chain(arena, rest)
                    .into_iter()
                    .flat_map(|el| resolve_lambda_values(arena, el, metas, env, ctx))
                    .collect();
            }
            "let" | "let*" | "letrec" | "letrec*" => {
                if let LetResolveResult::Resolved { env: lenv, body } =
                    resolve_let_form(arena, form, rest, metas, env, ctx, &mut |_, _, _| false)
                    && let Some(&last) = body.last()
                {
                    let solved = solve_sequence_defines(arena, &body, metas, &lenv, ctx);
                    return resolve_lambda_values(arena, last, metas, &solved, ctx);
                }
                return Vec::new();
            }
            _ => {}
        }
    }
    let callees = resolve_lambda_values(arena, head, metas, env, ctx);
    if callees.is_empty() {
        return Vec::new();
    }
    let args = chain(arena, rest);
    let mut out = Vec::new();
    for fn_def in callees {
        if fn_def.body.is_empty() {
            continue;
        }
        let target_base = fn_def.closure_env.as_deref().unwrap_or(env);
        let Some((bound_env, sig)) = bind_call_args(arena, &fn_def, "lam", &args, metas, env, target_base, ctx) else {
            continue;
        };
        let solved = solve_sequence_defines(arena, &fn_def.body, metas, &bound_env, ctx);
        let last = *fn_def.body.last().unwrap();
        out.extend(resolve_lambda_values(arena, last, metas, &solved, ctx));
        pop_call_guard(fn_def.id, &sig, ctx);
    }
    out
}

fn apply_fn_for_callable(
    arena: &ValueArena,
    fn_def: &LocalFnDef,
    args: &[ValueId],
    metas: &HashMap<String, DefineExistingMeta>,
    call_env: &PurityEnv,
    ctx: &mut PurityCtx,
) -> bool {
    if ctx.depth >= MAX_PURITY_DEPTH {
        return false;
    }
    let target_base = fn_def.closure_env.as_deref().unwrap_or(call_env);
    let Some((bound_env, sig)) =
        bind_call_args(arena, fn_def, "call", args, metas, call_env, target_base, ctx)
    else {
        return false;
    };
    let result = is_callable_effectful_seq(arena, &fn_def.body, metas, &bound_env, ctx);
    pop_call_guard(fn_def.id, &sig, ctx);
    result
}

fn apply_fn_for_effectful(
    arena: &ValueArena,
    fn_def: &LocalFnDef,
    args: &[ValueId],
    metas: &HashMap<String, DefineExistingMeta>,
    call_env: &PurityEnv,
    ctx: &mut PurityCtx,
) -> bool {
    if ctx.depth >= MAX_PURITY_DEPTH {
        return false;
    }
    let target_base = fn_def.closure_env.as_deref().unwrap_or(call_env);
    let Some((bound_env, sig)) =
        bind_call_args(arena, fn_def, "eff", args, metas, call_env, target_base, ctx)
    else {
        return false;
    };
    let result = is_effectful_seq(arena, &fn_def.body, metas, &bound_env, ctx);
    pop_call_guard(fn_def.id, &sig, ctx);
    result
}

fn solve_sequence_defines(
    arena: &ValueArena,
    seq: &[ValueId],
    metas: &HashMap<String, DefineExistingMeta>,
    base_env: &PurityEnv,
    ctx: &mut PurityCtx,
) -> PurityEnv {
    let defs = collect_defines(arena, seq, &base_env.shadowed);
    if defs.is_empty() {
        return base_env.clone();
    }
    let mut latest_idx: HashMap<String, usize> = HashMap::new();
    let mut next = base_env.clone();
    for (i, def) in defs.iter().enumerate() {
        latest_idx.insert(def.name.clone(), i);
        next.shadowed.insert(def.name.clone());
        next.callable_eff.remove(&def.name);
        next.fn_defs.remove(&def.name);
        next.op_aliases.remove(&def.name);
    }

    let mut created_fn_names: Vec<String> = Vec::new();
    for (i, def) in defs.iter().enumerate() {
        if latest_idx.get(&def.name) != Some(&i) {
            continue;
        }
        if def.rhs.is_none() {
            let fn_def = LocalFnDef {
                id: ctx.alloc_fn_id(),
                params: def.params.clone(),
                rest: def.rest.clone(),
                body: def.body.clone(),
                closure_env: None,
            };
            next.fn_defs.insert(def.name.clone(), fn_def);
            created_fn_names.push(def.name.clone());
        }
    }
    for (i, def) in defs.iter().enumerate() {
        let Some(rhs) = def.rhs else {
            continue;
        };
        if latest_idx.get(&def.name) != Some(&i) {
            continue;
        }
        let direct_lambda = arena
            .as_pair(rhs)
            .is_some_and(|(car, cdr)| is_unshadowed_sym(arena, car, "lambda", &next) && arena.as_pair(cdr).is_some());
        let lambdas = resolve_lambda_values(arena, rhs, metas, &next, ctx);
        if lambdas.len() == 1 {
            let l = lambdas.into_iter().next().unwrap();
            next.fn_defs.insert(def.name.clone(), l);
            if direct_lambda {
                created_fn_names.push(def.name.clone());
            }
            continue;
        }
        if let Some(alias) = resolve_op_alias(arena, rhs, &next, metas) {
            next.op_aliases.insert(def.name.clone(), alias);
        }
    }

    loop {
        let mut changed = false;
        for (i, def) in defs.iter().enumerate() {
            if latest_idx.get(&def.name) != Some(&i) {
                continue;
            }
            if next.callable_eff.get(&def.name) == Some(&true) {
                continue;
            }
            let is_eff = match def.rhs {
                None => {
                    let mut names = def.params.clone();
                    if let Some(r) = &def.rest {
                        names.push(r.clone());
                    }
                    let body_env = next.shadow_params(&names);
                    is_effectful_seq(arena, &def.body, metas, &body_env, ctx)
                }
                Some(rhs) => is_callable_effectful_in(arena, rhs, metas, &next, ctx),
            };
            if is_eff {
                next.callable_eff.insert(def.name.clone(), true);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let snapshot = next.clone();
    for name in created_fn_names {
        if let Some(fn_def) = next.fn_defs.get_mut(&name) {
            fn_def.closure_env = Some(Box::new(snapshot.clone()));
        }
    }
    next
}

fn is_effectful_seq(
    arena: &ValueArena,
    seq: &[ValueId],
    metas: &HashMap<String, DefineExistingMeta>,
    env: &PurityEnv,
    ctx: &mut PurityCtx,
) -> bool {
    let solved = solve_sequence_defines(arena, seq, metas, env, ctx);
    seq.iter()
        .any(|&f| is_effectful_expr_in(arena, f, metas, &solved, ctx))
}

fn is_callable_effectful_seq(
    arena: &ValueArena,
    seq: &[ValueId],
    metas: &HashMap<String, DefineExistingMeta>,
    env: &PurityEnv,
    ctx: &mut PurityCtx,
) -> bool {
    if seq.is_empty() {
        return false;
    }
    let solved = solve_sequence_defines(arena, seq, metas, env, ctx);
    for &f in &seq[..seq.len() - 1] {
        if is_effectful_expr_in(arena, f, metas, &solved, ctx) {
            return true;
        }
    }
    is_callable_effectful_in(arena, seq[seq.len() - 1], metas, &solved, ctx)
}

enum LetResolveResult {
    None,
    Aborted,
    Resolved { env: PurityEnv, body: Vec<ValueId> },
}

fn resolve_let_form(
    arena: &ValueArena,
    form: &str,
    rest: ValueId,
    metas: &HashMap<String, DefineExistingMeta>,
    env: &PurityEnv,
    ctx: &mut PurityCtx,
    inspect_rhs: &mut impl FnMut(ValueId, &PurityEnv, &mut PurityCtx) -> bool,
) -> LetResolveResult {
    let Some((first, after_first)) = arena.as_pair(rest) else {
        return LetResolveResult::None;
    };
    let is_named = form == "let" && arena.as_symbol(first).is_some();
    let (loop_name, after_name) = if is_named {
        (sym_name(arena, first).map(str::to_string), after_first)
    } else {
        (None, rest)
    };
    let Some((binds, body)) = arena.as_pair(after_name) else {
        return LetResolveResult::None;
    };
    let entries = binding_entries(arena, binds, true);
    let mut next = env.clone();
    if let Some(ln) = loop_name {
        next.shadowed.insert(ln.clone());
        next.callable_eff.remove(&ln);
        next.fn_defs.remove(&ln);
        next.op_aliases.remove(&ln);
    }

    let is_rec = form == "letrec" || form == "letrec*";
    if is_rec {
        for e in &entries {
            next.shadowed.insert(e.name.clone());
            next.callable_eff.remove(&e.name);
            next.fn_defs.remove(&e.name);
            next.op_aliases.remove(&e.name);
        }
        let mut created_fn_names = Vec::new();
        for e in &entries {
            let Some(&rhs) = e.rest.first() else {
                continue;
            };
            let direct_lambda = arena.as_pair(rhs).is_some_and(|(car, cdr)| {
                is_unshadowed_sym(arena, car, "lambda", &next) && arena.as_pair(cdr).is_some()
            });
            let lambdas = resolve_lambda_values(arena, rhs, metas, &next, ctx);
            if lambdas.len() == 1 {
                next.fn_defs
                    .insert(e.name.clone(), lambdas.into_iter().next().unwrap());
                if direct_lambda {
                    created_fn_names.push(e.name.clone());
                }
                continue;
            }
            if let Some(alias) = resolve_op_alias(arena, rhs, &next, metas) {
                next.op_aliases.insert(e.name.clone(), alias);
            }
        }
        loop {
            let mut changed = false;
            for e in &entries {
                let Some(&rhs) = e.rest.first() else {
                    continue;
                };
                if next.callable_eff.get(&e.name) == Some(&true) {
                    continue;
                }
                if is_callable_effectful_in(arena, rhs, metas, &next, ctx) {
                    next.callable_eff.insert(e.name.clone(), true);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let snapshot = next.clone();
        for name in created_fn_names {
            if let Some(fn_def) = next.fn_defs.get_mut(&name) {
                fn_def.closure_env = Some(Box::new(snapshot.clone()));
            }
        }
        for e in &entries {
            if let Some(&rhs) = e.rest.first()
                && inspect_rhs(rhs, &next, ctx)
            {
                return LetResolveResult::Aborted;
            }
        }
        return LetResolveResult::Resolved {
            env: next,
            body: chain(arena, body),
        };
    }

    for e in &entries {
        match e.rest.first() {
            None => {
                next.callable_eff.remove(&e.name);
                next.fn_defs.remove(&e.name);
                next.op_aliases.remove(&e.name);
            }
            Some(&rhs) => {
                let (aborted, eff, lambdas, alias) = {
                    let rhs_env = if form == "let" { env } else { &next };
                    if inspect_rhs(rhs, rhs_env, ctx) {
                        (true, false, Vec::new(), None)
                    } else {
                        let eff = is_callable_effectful_in(arena, rhs, metas, rhs_env, ctx);
                        let lambdas = resolve_lambda_values(arena, rhs, metas, rhs_env, ctx);
                        let alias = resolve_op_alias(arena, rhs, rhs_env, metas);
                        (false, eff, lambdas, alias)
                    }
                };
                if aborted {
                    return LetResolveResult::Aborted;
                }
                next.callable_eff.insert(e.name.clone(), eff);
                if lambdas.len() == 1 {
                    next.fn_defs
                        .insert(e.name.clone(), lambdas.into_iter().next().unwrap());
                } else {
                    next.fn_defs.remove(&e.name);
                }
                if let Some(alias) = alias {
                    next.op_aliases.insert(e.name.clone(), alias);
                } else {
                    next.op_aliases.remove(&e.name);
                }
            }
        }
        next.shadowed.insert(e.name.clone());
    }
    LetResolveResult::Resolved {
        env: next,
        body: chain(arena, body),
    }
}

fn is_pure_discard_proc(
    arena: &ValueArena,
    proc_id: ValueId,
    env: &PurityEnv,
    metas: &HashMap<String, DefineExistingMeta>,
) -> bool {
    let Some(name) = sym_name(arena, proc_id) else {
        return false;
    };
    if env.fn_defs.contains_key(name) || env.callable_eff.contains_key(name) {
        return false;
    }
    if let Some(target_op) = resolve_op_alias(arena, proc_id, env, metas) {
        if let Some(meta) = metas.get(&target_op)
            && (meta.sink || meta.output_origin == "void")
        {
            return true;
        }
        return is_pure_discard_name(&target_op);
    }
    !env.shadowed.contains(name) && is_pure_discard_name(name)
}

fn is_arrow_clause_callable_effectful(
    arena: &ValueArena,
    arrow_arg: Option<ValueId>,
    proc_id: ValueId,
    metas: &HashMap<String, DefineExistingMeta>,
    env: &PurityEnv,
    ctx: &mut PurityCtx,
) -> bool {
    let proc_lambdas = resolve_lambda_values(arena, proc_id, metas, env, ctx);
    if !proc_lambdas.is_empty() {
        let call_args: Vec<ValueId> = arrow_arg.into_iter().collect();
        return proc_lambdas
            .iter()
            .any(|fn_def| apply_fn_for_callable(arena, fn_def, &call_args, metas, env, ctx));
    }
    if is_callable_effectful_in(arena, proc_id, metas, env, ctx) {
        return true;
    }
    if let Some(arg) = arrow_arg
        && is_callable_effectful_in(arena, arg, metas, env, ctx)
    {
        return !is_pure_discard_proc(arena, proc_id, env, metas);
    }
    false
}

fn is_clause_list_callable_effectful(
    arena: &ValueArena,
    clauses: &[ValueId],
    metas: &HashMap<String, DefineExistingMeta>,
    env: &PurityEnv,
    ctx: &mut PurityCtx,
    has_test: bool,
    case_key: Option<ValueId>,
) -> bool {
    for &clause in clauses {
        let Some(els) = clause_elements(arena, clause) else {
            if is_effectful_expr_in(arena, clause, metas, env, ctx) {
                return true;
            }
            continue;
        };
        if els.is_empty() {
            continue;
        }
        let test = els[0];
        let body = &els[1..];
        let is_else = has_test && (is_unshadowed_sym(arena, test, "else", env) || is_kw_named(arena, test, "else"));
        if body.is_empty() {
            if has_test && !is_else && is_callable_effectful_in(arena, test, metas, env, ctx) {
                return true;
            }
            continue;
        }
        if has_test && !is_else && is_effectful_expr_in(arena, test, metas, env, ctx) {
            return true;
        }
        if body.len() >= 2 && is_unshadowed_sym(arena, body[0], "=>", env) {
            let arrow_arg = if has_test { Some(test) } else { case_key };
            if is_arrow_clause_callable_effectful(arena, arrow_arg, body[1], metas, env, ctx) {
                return true;
            }
        } else if is_callable_effectful_seq(arena, body, metas, env, ctx) {
            return true;
        }
    }
    false
}

fn is_clause_list_effectful(
    arena: &ValueArena,
    clauses: &[ValueId],
    metas: &HashMap<String, DefineExistingMeta>,
    env: &PurityEnv,
    ctx: &mut PurityCtx,
    has_test: bool,
    case_key: Option<ValueId>,
) -> bool {
    for &clause in clauses {
        let Some(els) = clause_elements(arena, clause) else {
            if is_effectful_expr_in(arena, clause, metas, env, ctx) {
                return true;
            }
            continue;
        };
        if els.is_empty() {
            continue;
        }
        let test = els[0];
        let body = &els[1..];
        let is_else = has_test && (is_unshadowed_sym(arena, test, "else", env) || is_kw_named(arena, test, "else"));
        if has_test && !is_else && is_effectful_expr_in(arena, test, metas, env, ctx) {
            return true;
        }
        if body.len() >= 2 && is_unshadowed_sym(arena, body[0], "=>", env) {
            let proc_id = body[1];
            let arrow_arg = if has_test { Some(test) } else { case_key };
            if is_effectful_expr_in(arena, proc_id, metas, env, ctx)
                || is_callable_effectful_in(arena, proc_id, metas, env, ctx)
            {
                return true;
            }
            if let Some(arg) = arrow_arg {
                let proc_lambdas = resolve_lambda_values(arena, proc_id, metas, env, ctx);
                if proc_lambdas
                    .iter()
                    .any(|fn_def| apply_fn_for_effectful(arena, fn_def, &[arg], metas, env, ctx))
                {
                    return true;
                }
            }
            continue;
        }
        if body
            .iter()
            .any(|&e| is_effectful_expr_in(arena, e, metas, env, ctx))
        {
            return true;
        }
    }
    false
}

fn is_do_form_effectful(
    arena: &ValueArena,
    rest: ValueId,
    metas: &HashMap<String, DefineExistingMeta>,
    env: &PurityEnv,
    ctx: &mut PurityCtx,
    callable_result: bool,
) -> bool {
    let Some((binds, after_binds)) = arena.as_pair(rest) else {
        return false;
    };
    let entries = binding_entries(arena, binds, false);
    for e in &entries {
        if let Some(&init) = e.rest.first()
            && is_effectful_expr_in(arena, init, metas, env, ctx)
        {
            return true;
        }
    }
    let var_names: Vec<String> = entries.iter().map(|e| e.name.clone()).collect();
    let mut do_env = env.shadow_params(&var_names);
    for e in &entries {
        let Some(&init) = e.rest.first() else {
            continue;
        };
        if arena.as_pair(init).is_some() || arena.as_symbol(init).is_some() {
            if is_callable_effectful_in(arena, init, metas, env, ctx) {
                do_env.callable_eff.insert(e.name.clone(), true);
            }
            if e.rest.len() <= 1 {
                let lambdas = resolve_lambda_values(arena, init, metas, env, ctx);
                if lambdas.len() == 1 {
                    do_env
                        .fn_defs
                        .insert(e.name.clone(), lambdas.into_iter().next().unwrap());
                }
            }
        }
    }
    loop {
        let mut changed = false;
        for e in &entries {
            if do_env.callable_eff.get(&e.name) == Some(&true) {
                continue;
            }
            if e.rest
                .iter()
                .skip(1)
                .any(|&s| is_callable_effectful_in(arena, s, metas, &do_env, ctx))
            {
                do_env.callable_eff.insert(e.name.clone(), true);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    for e in &entries {
        if e.rest
            .iter()
            .skip(1)
            .any(|&s| is_effectful_expr_in(arena, s, metas, &do_env, ctx))
        {
            return true;
        }
    }
    let Some((exit_clause, body)) = arena.as_pair(after_binds) else {
        return false;
    };
    if is_effectful_seq(arena, &chain(arena, body), metas, &do_env, ctx) {
        return true;
    }
    let exit_els = clause_elements(arena, exit_clause).unwrap_or_default();
    if exit_els.is_empty() {
        return false;
    }
    if !callable_result {
        return exit_els
            .iter()
            .any(|&e| is_effectful_expr_in(arena, e, metas, &do_env, ctx));
    }
    if is_effectful_expr_in(arena, exit_els[0], metas, &do_env, ctx) {
        return true;
    }
    exit_els.len() > 1 && is_callable_effectful_seq(arena, &exit_els[1..], metas, &do_env, ctx)
}

fn is_guard_form_effectful(
    arena: &ValueArena,
    rest: ValueId,
    metas: &HashMap<String, DefineExistingMeta>,
    env: &PurityEnv,
    ctx: &mut PurityCtx,
    callable_result: bool,
) -> bool {
    let Some((spec, body)) = arena.as_pair(rest) else {
        return false;
    };
    let body_forms = chain(arena, body);
    let body_hit = if callable_result {
        is_callable_effectful_seq(arena, &body_forms, metas, env, ctx)
    } else {
        is_effectful_seq(arena, &body_forms, metas, env, ctx)
    };
    if body_hit {
        return true;
    }
    let Some((var_node, clauses_node)) = arena.as_pair(spec) else {
        return false;
    };
    let owned_clause_env;
    let clause_env = if let Some(vname) = sym_name(arena, var_node) {
        owned_clause_env = env.shadow_params(&[vname.to_string()]);
        &owned_clause_env
    } else {
        env
    };
    let clauses = chain(arena, clauses_node);
    if callable_result {
        is_clause_list_callable_effectful(arena, &clauses, metas, clause_env, ctx, true, None)
    } else {
        is_clause_list_effectful(arena, &clauses, metas, clause_env, ctx, true, None)
    }
}

fn is_op_call_effectful(
    arena: &ValueArena,
    target_op: &str,
    args: &[ValueId],
    metas: &HashMap<String, DefineExistingMeta>,
    env: &PurityEnv,
    ctx: &mut PurityCtx,
) -> bool {
    if let Some(meta) = metas.get(target_op) {
        if meta.effectful {
            return true;
        }
        for cb in &meta.callables {
            for arg in extract_slot_args(arena, cb, args) {
                if is_callable_effectful_in(arena, arg, metas, env, ctx)
                    && cb.effectful.unwrap_or(true)
                {
                    return true;
                }
            }
        }
    }
    args.iter()
        .any(|&a| is_effectful_expr_in(arena, a, metas, env, ctx))
}

fn is_callable_effectful(
    arena: &ValueArena,
    expr: ValueId,
    metas: &HashMap<String, DefineExistingMeta>,
) -> bool {
    let env = PurityEnv::empty();
    let mut ctx = PurityCtx::new();
    is_callable_effectful_in(arena, expr, metas, &env, &mut ctx)
}

fn is_callable_effectful_in(
    arena: &ValueArena,
    expr: ValueId,
    metas: &HashMap<String, DefineExistingMeta>,
    env: &PurityEnv,
    ctx: &mut PurityCtx,
) -> bool {
    if let Some(name) = sym_name(arena, expr) {
        if let Some(&seen) = env.callable_eff.get(name) {
            return seen;
        }
        if let Some(aliased) = env.op_aliases.get(name) {
            return metas.get(aliased).is_some_and(|m| m.effectful);
        }
        if env.shadowed.contains(name) {
            return false;
        }
        return metas.get(name).is_some_and(|m| m.effectful);
    }
    let Some((head, rest)) = arena.as_pair(expr) else {
        return is_effectful_expr_in(arena, expr, metas, env, ctx);
    };
    if let Some(form) = sym_name(arena, head)
        && !env.shadowed.contains(form)
    {
        match form {
            "quote" => return false,
            "lambda" => {
                if let Some((formals, body)) = arena.as_pair(rest) {
                    let body_env = env.shadow_params(&formal_names(arena, formals));
                    return is_effectful_seq(arena, &chain(arena, body), metas, &body_env, ctx);
                }
            }
            "if" => {
                let parts = chain(arena, rest);
                if parts.is_empty() {
                    return false;
                }
                if is_effectful_expr_in(arena, parts[0], metas, env, ctx) {
                    return true;
                }
                if parts.len() >= 2 && is_callable_effectful_in(arena, parts[1], metas, env, ctx) {
                    return true;
                }
                return parts.len() >= 3
                    && is_callable_effectful_in(arena, parts[2], metas, env, ctx);
            }
            "begin" => {
                return is_callable_effectful_seq(arena, &chain(arena, rest), metas, env, ctx);
            }
            "when" | "unless" => {
                if let Some((cond, body)) = arena.as_pair(rest) {
                    if is_effectful_expr_in(arena, cond, metas, env, ctx) {
                        return true;
                    }
                    return is_callable_effectful_seq(arena, &chain(arena, body), metas, env, ctx);
                }
            }
            "and" => {
                let els = chain(arena, rest);
                if els.is_empty() {
                    return false;
                }
                for &el in &els[..els.len() - 1] {
                    if is_effectful_expr_in(arena, el, metas, env, ctx) {
                        return true;
                    }
                }
                return is_callable_effectful_in(arena, *els.last().unwrap(), metas, env, ctx);
            }
            "or" => {
                return chain(arena, rest)
                    .into_iter()
                    .any(|el| is_callable_effectful_in(arena, el, metas, env, ctx));
            }
            "cond" => {
                return is_clause_list_callable_effectful(
                    arena,
                    &chain(arena, rest),
                    metas,
                    env,
                    ctx,
                    true,
                    None,
                );
            }
            "case" => {
                if let Some((key, clauses)) = arena.as_pair(rest) {
                    if is_effectful_expr_in(arena, key, metas, env, ctx) {
                        return true;
                    }
                    return is_clause_list_callable_effectful(
                        arena,
                        &chain(arena, clauses),
                        metas,
                        env,
                        ctx,
                        false,
                        Some(key),
                    );
                }
            }
            "do" => return is_do_form_effectful(arena, rest, metas, env, ctx, true),
            "guard" => return is_guard_form_effectful(arena, rest, metas, env, ctx, true),
            "let" | "let*" | "letrec" | "letrec*" => {
                return match resolve_let_form(
                    arena,
                    form,
                    rest,
                    metas,
                    env,
                    ctx,
                    &mut |rhs, renv, rctx| is_effectful_expr_in(arena, rhs, metas, renv, rctx),
                ) {
                    LetResolveResult::None => false,
                    LetResolveResult::Aborted => true,
                    LetResolveResult::Resolved { env: lenv, body } => {
                        is_callable_effectful_seq(arena, &body, metas, &lenv, ctx)
                    }
                };
            }
            "apply" => {
                let args = chain(arena, rest);
                if args.len() >= 2 {
                    if args
                        .iter()
                        .any(|&a| is_effectful_expr_in(arena, a, metas, env, ctx))
                    {
                        return true;
                    }
                    let flat = extract_apply_flattened_args(arena, &args, env).unwrap_or_default();
                    if let Some(target_op) = resolve_op_alias(arena, args[0], env, metas)
                        && metas.get(&target_op).is_some_and(|m| m.effectful)
                    {
                        return true;
                    }
                    let callees = resolve_lambda_values(arena, args[0], metas, env, ctx);
                    if callees
                        .iter()
                        .any(|fn_def| apply_fn_for_callable(arena, fn_def, &flat, metas, env, ctx))
                    {
                        return true;
                    }
                    return is_callable_effectful_in(arena, args[0], metas, env, ctx);
                }
            }
            _ => {}
        }
    }

    let args = chain(arena, rest);
    if args
        .iter()
        .any(|&a| is_effectful_expr_in(arena, a, metas, env, ctx))
    {
        return true;
    }
    if let Some(target_op) = resolve_op_alias(arena, head, env, metas)
        && metas.get(&target_op).is_some_and(|m| m.effectful)
    {
        return true;
    }
    let callees = resolve_lambda_values(arena, head, metas, env, ctx);
    if callees
        .iter()
        .any(|fn_def| apply_fn_for_callable(arena, fn_def, &args, metas, env, ctx))
    {
        return true;
    }
    is_effectful_expr_in(arena, expr, metas, env, ctx)
}

fn is_effectful_expr(
    arena: &ValueArena,
    expr: ValueId,
    metas: &HashMap<String, DefineExistingMeta>,
) -> bool {
    let env = PurityEnv::empty();
    let mut ctx = PurityCtx::new();
    is_effectful_expr_in(arena, expr, metas, &env, &mut ctx)
}

fn is_effectful_expr_in(
    arena: &ValueArena,
    expr: ValueId,
    metas: &HashMap<String, DefineExistingMeta>,
    env: &PurityEnv,
    ctx: &mut PurityCtx,
) -> bool {
    if let Some(els) = literal_elements(arena, expr) {
        return els
            .into_iter()
            .any(|el| is_effectful_expr_in(arena, el, metas, env, ctx));
    }
    let Some((head, rest)) = arena.as_pair(expr) else {
        return false;
    };
    if let Some(form) = sym_name(arena, head)
        && !env.shadowed.contains(form)
    {
        match form {
            "quote" | "lambda" => return false,
            "quasiquote" => {
                if let Some((arg, _)) = arena.as_pair(rest) {
                    let mut hit = false;
                    let mut qseen = HashSet::new();
                    walk_quasi(arena, arg, 1, &mut qseen, &mut |hole| {
                        if is_effectful_expr_in(arena, hole, metas, env, ctx) {
                            hit = true;
                        }
                    });
                    return hit;
                }
                return false;
            }
            "let" | "let*" | "letrec" | "letrec*" => {
                return match resolve_let_form(
                    arena,
                    form,
                    rest,
                    metas,
                    env,
                    ctx,
                    &mut |rhs, renv, rctx| is_effectful_expr_in(arena, rhs, metas, renv, rctx),
                ) {
                    LetResolveResult::None => false,
                    LetResolveResult::Aborted => true,
                    LetResolveResult::Resolved { env: lenv, body } => {
                        is_effectful_seq(arena, &body, metas, &lenv, ctx)
                    }
                };
            }
            "define" => {
                let Some(def) = parse_define_form(arena, expr) else {
                    return false;
                };
                let Some(rhs) = def.rhs else {
                    return false;
                };
                return is_effectful_expr_in(arena, rhs, metas, env, ctx);
            }
            "begin" => {
                return is_effectful_seq(arena, &chain(arena, rest), metas, env, ctx);
            }
            "and" | "or" | "when" | "unless" | "if" | "while" => {
                return chain(arena, rest)
                    .into_iter()
                    .any(|f| is_effectful_expr_in(arena, f, metas, env, ctx));
            }
            "cond" => {
                return is_clause_list_effectful(
                    arena,
                    &chain(arena, rest),
                    metas,
                    env,
                    ctx,
                    true,
                    None,
                );
            }
            "case" => {
                let Some((key, clauses)) = arena.as_pair(rest) else {
                    return false;
                };
                if is_effectful_expr_in(arena, key, metas, env, ctx) {
                    return true;
                }
                return is_clause_list_effectful(
                    arena,
                    &chain(arena, clauses),
                    metas,
                    env,
                    ctx,
                    false,
                    Some(key),
                );
            }
            "do" => return is_do_form_effectful(arena, rest, metas, env, ctx, false),
            "guard" => return is_guard_form_effectful(arena, rest, metas, env, ctx, false),
            "apply" => {
                let args = chain(arena, rest);
                if args.len() >= 2 {
                    if args
                        .iter()
                        .any(|&a| is_effectful_expr_in(arena, a, metas, env, ctx))
                    {
                        return true;
                    }
                    let flat = extract_apply_flattened_args(arena, &args, env).unwrap_or_default();
                    if let Some(target_op) = resolve_op_alias(arena, args[0], env, metas)
                        && is_op_call_effectful(arena, &target_op, &flat, metas, env, ctx)
                    {
                        return true;
                    }
                    let callees = resolve_lambda_values(arena, args[0], metas, env, ctx);
                    if callees
                        .iter()
                        .any(|fn_def| apply_fn_for_effectful(arena, fn_def, &flat, metas, env, ctx))
                    {
                        return true;
                    }
                    return is_callable_effectful_in(arena, args[0], metas, env, ctx);
                }
            }
            _ => {}
        }
    }

    let args = chain(arena, rest);
    if let Some(target_op) = resolve_op_alias(arena, head, env, metas) {
        return is_op_call_effectful(arena, &target_op, &args, metas, env, ctx);
    }
    if is_effectful_expr_in(arena, head, metas, env, ctx) {
        return true;
    }
    if sym_name(arena, head).is_some_and(|n| env.callable_eff.get(n) == Some(&true)) {
        return true;
    }
    if args
        .iter()
        .any(|&a| is_effectful_expr_in(arena, a, metas, env, ctx))
    {
        return true;
    }
    let callees = resolve_lambda_values(arena, head, metas, env, ctx);
    callees
        .iter()
        .any(|fn_def| apply_fn_for_effectful(arena, fn_def, &args, metas, env, ctx))
}

fn validate_call_slot_constraints(
    arena: &ValueArena,
    target_op: &str,
    args: &[ValueId],
    metas: &HashMap<String, DefineExistingMeta>,
    env: &PurityEnv,
    ctx: &mut PurityCtx,
) -> Result<(), (String, String)> {
    let Some(meta) = metas.get(target_op) else {
        return Ok(());
    };
    for cb in &meta.callables {
        let Some(expected_eff) = cb.effectful else {
            continue;
        };
        for arg in extract_slot_args(arena, cb, args) {
            let eff = is_callable_effectful_in(arena, arg, metas, env, ctx);
            if !expected_eff && eff {
                return Err((
                    target_op.to_string(),
                    format!(
                        "callback argument at {} is effectful, but this slot requires effectful: false",
                        describe_callable_slot(cb)
                    ),
                ));
            }
            if expected_eff && !eff {
                return Err((
                    target_op.to_string(),
                    format!(
                        "callback argument at {} is pure, but this slot requires effectful: true",
                        describe_callable_slot(cb)
                    ),
                ));
            }
        }
    }
    Ok(())
}

fn validate_callback_effects(
    arena: &ValueArena,
    forms: &[ValueId],
    metas: &HashMap<String, DefineExistingMeta>,
) -> Result<(), (String, String)> {
    let env = PurityEnv::empty();
    let mut ctx = PurityCtx::new();
    visit_callback_seq(arena, forms, metas, &env, &mut ctx)
}

fn visit_callback_seq(
    arena: &ValueArena,
    seq: &[ValueId],
    metas: &HashMap<String, DefineExistingMeta>,
    env: &PurityEnv,
    ctx: &mut PurityCtx,
) -> Result<(), (String, String)> {
    let solved = solve_sequence_defines(arena, seq, metas, env, ctx);
    for &f in seq {
        visit_callback_expr(arena, f, metas, &solved, ctx)?;
    }
    Ok(())
}

fn visit_callback_expr(
    arena: &ValueArena,
    expr: ValueId,
    metas: &HashMap<String, DefineExistingMeta>,
    env: &PurityEnv,
    ctx: &mut PurityCtx,
) -> Result<(), (String, String)> {
    if let Some(els) = literal_elements(arena, expr) {
        for el in els {
            visit_callback_expr(arena, el, metas, env, ctx)?;
        }
        return Ok(());
    }
    let Some((head, rest)) = arena.as_pair(expr) else {
        return Ok(());
    };
    if let Some(form) = sym_name(arena, head)
        && !env.shadowed.contains(form)
    {
        match form {
            "quote" => return Ok(()),
            "quasiquote" => {
                if let Some((arg, _)) = arena.as_pair(rest) {
                    let mut err: Option<(String, String)> = None;
                    let mut qseen = HashSet::new();
                    walk_quasi(arena, arg, 1, &mut qseen, &mut |hole| {
                        if err.is_none()
                            && let Err(e) = visit_callback_expr(arena, hole, metas, env, ctx)
                        {
                            err = Some(e);
                        }
                    });
                    if let Some(e) = err {
                        return Err(e);
                    }
                }
                return Ok(());
            }
            "begin" => {
                return visit_callback_seq(arena, &chain(arena, rest), metas, env, ctx);
            }
            "lambda" => {
                if let Some((formals, body)) = arena.as_pair(rest) {
                    let body_env = env.shadow_params(&formal_names(arena, formals));
                    return visit_callback_seq(arena, &chain(arena, body), metas, &body_env, ctx);
                }
                return Ok(());
            }
            "define" => {
                let Some(def) = parse_define_form(arena, expr) else {
                    return Ok(());
                };
                let mut names = def.params;
                if let Some(r) = def.rest {
                    names.push(r);
                }
                let body_env = env.shadow_params(&names);
                return visit_callback_seq(arena, &def.body, metas, &body_env, ctx);
            }
            "do" => {
                if let Some((binds, after_binds)) = arena.as_pair(rest) {
                    let entries = binding_entries(arena, binds, false);
                    let mut var_names = Vec::with_capacity(entries.len());
                    for e in &entries {
                        if let Some(&init) = e.rest.first() {
                            visit_callback_expr(arena, init, metas, env, ctx)?;
                        }
                        var_names.push(e.name.clone());
                    }
                    let do_env = env.shadow_params(&var_names);
                    for e in &entries {
                        for &s in e.rest.iter().skip(1) {
                            visit_callback_expr(arena, s, metas, &do_env, ctx)?;
                        }
                    }
                    if let Some((exit_clause, body)) = arena.as_pair(after_binds) {
                        for el in clause_elements(arena, exit_clause).unwrap_or_default() {
                            visit_callback_expr(arena, el, metas, &do_env, ctx)?;
                        }
                        visit_callback_seq(arena, &chain(arena, body), metas, &do_env, ctx)?;
                    }
                }
                return Ok(());
            }
            "guard" => {
                if let Some((spec, body)) = arena.as_pair(rest) {
                    if let Some((vnode, clauses)) = arena.as_pair(spec) {
                        let owned;
                        let clause_env = if let Some(vname) = sym_name(arena, vnode) {
                            owned = env.shadow_params(&[vname.to_string()]);
                            &owned
                        } else {
                            env
                        };
                        for clause in chain(arena, clauses) {
                            match clause_elements(arena, clause) {
                                None => visit_callback_expr(arena, clause, metas, clause_env, ctx)?,
                                Some(els) => {
                                    for el in els {
                                        visit_callback_expr(arena, el, metas, clause_env, ctx)?;
                                    }
                                }
                            }
                        }
                    }
                    visit_callback_seq(arena, &chain(arena, body), metas, env, ctx)?;
                }
                return Ok(());
            }
            "let" | "let*" | "letrec" | "letrec*" => {
                let mut err: Option<(String, String)> = None;
                let resolved = resolve_let_form(
                    arena,
                    form,
                    rest,
                    metas,
                    env,
                    ctx,
                    &mut |rhs, renv, rctx| {
                        if let Err(e) = visit_callback_expr(arena, rhs, metas, renv, rctx) {
                            err = Some(e);
                            true
                        } else {
                            false
                        }
                    },
                );
                if let Some(e) = err {
                    return Err(e);
                }
                if let LetResolveResult::Resolved { env: lenv, body } = resolved {
                    visit_callback_seq(arena, &body, metas, &lenv, ctx)?;
                }
                return Ok(());
            }
            "apply" => {
                let args = chain(arena, rest);
                if args.len() >= 2
                    && let Some(target_op) = resolve_op_alias(arena, args[0], env, metas)
                    && let Some(flat) = extract_apply_flattened_args(arena, &args, env)
                {
                    validate_call_slot_constraints(arena, &target_op, &flat, metas, env, ctx)?;
                }
                for a in args {
                    visit_callback_expr(arena, a, metas, env, ctx)?;
                }
                return Ok(());
            }
            _ => {}
        }
    }

    let args = chain(arena, rest);
    if let Some(target_op) = resolve_op_alias(arena, head, env, metas) {
        validate_call_slot_constraints(arena, &target_op, &args, metas, env, ctx)?;
    }
    if arena.as_symbol(head).is_none() {
        visit_callback_expr(arena, head, metas, env, ctx)?;
    }
    for a in args {
        visit_callback_expr(arena, a, metas, env, ctx)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn source_meta() -> DefineExistingMeta {
        DefineExistingMeta {
            effectful: true,
            output_origin: "all-source".to_string(),
            sink: false,
            callables: Vec::new(),
            parallelizing: false,
            out_of_time: false,
        }
    }

    fn readonly_source_meta() -> DefineExistingMeta {
        DefineExistingMeta {
            effectful: false,
            output_origin: "all-source".to_string(),
            sink: false,
            callables: Vec::new(),
            parallelizing: false,
            out_of_time: false,
        }
    }

    fn def_entry(
        verb: &str,
        body: &str,
        declared_effectful: Option<bool>,
        declared_output_origin: Option<&str>,
        is_constant_value: bool,
    ) -> DefineEntryInput {
        DefineEntryInput {
            verb: verb.to_string(),
            name: None,
            kind: "define".to_string(),
            body: body.to_string(),
            callable: !is_constant_value,
            declared_effectful,
            declared_output_origin: declared_output_origin.map(str::to_string),
            hygienic: Vec::new(),
            is_constant_value,
        }
    }

    #[test]
    fn fv_locality_rejects_unbound_and_allows_keywords_cxr_and_deps() {
        let bad = AnalyzeCapabilityDefinesInput {
            capability_name: "test/cap".to_string(),
            own_names: vec!["bad-ref".to_string()],
            dep_exports: Vec::new(),
            existing_meta: HashMap::new(),
            entries: vec![def_entry("bad-ref", "undeclared-free-name", None, None, true)],
        };
        match analyze_capability_defines(&bad) {
            AnalyzeCapabilityDefinesOutput::Err(e) => match e.error {
                DefineBakeErrorJson::Locality {
                    variable,
                    define,
                    owner,
                } => {
                    assert_eq!(variable, "undeclared-free-name");
                    assert_eq!(define, "bad-ref");
                    assert_eq!(owner, "test/cap");
                }
                other => panic!("expected Locality error, got {other:?}"),
            },
            _ => panic!("expected error"),
        }

        let ok = AnalyzeCapabilityDefinesInput {
            capability_name: "test/ok".to_string(),
            own_names: vec!["good".to_string()],
            dep_exports: vec!["dep-fn".to_string()],
            existing_meta: HashMap::new(),
            entries: vec![def_entry(
                "good",
                "(lambda (p) (if #t (let ((x (cadr p))) (dep-fn x)) (car p)))",
                Some(false),
                Some("all-pipe"),
                false,
            )],
        };
        assert!(matches!(
            analyze_capability_defines(&ok),
            AnalyzeCapabilityDefinesOutput::Ok(_)
        ));
    }

    #[test]
    fn eager_forward_ref_rejects_constant_but_allows_lambda() {
        let eager = AnalyzeCapabilityDefinesInput {
            capability_name: "test/fwd".to_string(),
            own_names: vec!["early".to_string(), "later".to_string()],
            dep_exports: Vec::new(),
            existing_meta: HashMap::new(),
            entries: vec![
                def_entry("early", "later", None, None, true),
                def_entry("later", "5", None, None, true),
            ],
        };
        match analyze_capability_defines(&eager) {
            AnalyzeCapabilityDefinesOutput::Err(e) => match e.error {
                DefineBakeErrorJson::ForwardRef {
                    define,
                    reference,
                    owner,
                } => {
                    assert_eq!(define, "early");
                    assert_eq!(reference, "later");
                    assert_eq!(owner, "test/fwd");
                }
                other => panic!("expected ForwardRef error, got {other:?}"),
            },
            _ => panic!("expected error"),
        }

        let lazy = AnalyzeCapabilityDefinesInput {
            capability_name: "test/lazy".to_string(),
            own_names: vec!["early".to_string(), "later".to_string()],
            dep_exports: Vec::new(),
            existing_meta: HashMap::new(),
            entries: vec![
                def_entry("early", "(lambda () later)", Some(false), Some("all-pipe"), false),
                def_entry("later", "5", None, None, true),
            ],
        };
        assert!(matches!(
            analyze_capability_defines(&lazy),
            AnalyzeCapabilityDefinesOutput::Ok(_)
        ));
    }

    #[test]
    fn transitive_effectfulness_and_wireframe_membership() {
        let mut existing_meta = HashMap::new();
        existing_meta.insert("mint-source".to_string(), source_meta());

        let input = AnalyzeCapabilityDefinesInput {
            capability_name: "test/eff".to_string(),
            own_names: vec![
                "mint-source".to_string(),
                "helper".to_string(),
                "caller".to_string(),
                "pure-fn".to_string(),
            ],
            dep_exports: Vec::new(),
            existing_meta: existing_meta.clone(),
            entries: vec![
                def_entry("helper", "(lambda () (mint-source))", Some(true), Some("all-source"), false),
                def_entry("caller", "(lambda () (helper))", Some(true), Some("all-source"), false),
                def_entry("pure-fn", "(lambda (x) x)", Some(false), Some("all-pipe"), false),
            ],
        };
        match analyze_capability_defines(&input) {
            AnalyzeCapabilityDefinesOutput::Ok(ok) => {
                assert!(ok.wireframe_verbs.contains(&"helper".to_string()));
                assert!(ok.wireframe_verbs.contains(&"caller".to_string()));
                assert!(!ok.wireframe_verbs.contains(&"pure-fn".to_string()));
                assert!(ok.provenance_meta_by_verb["caller"].effectful);
                assert!(!ok.provenance_meta_by_verb["pure-fn"].effectful);
            }
            AnalyzeCapabilityDefinesOutput::Err(e) => panic!("unexpected error: {:?}", e.error),
        }

        // ContractPurityError when declaring effectful: false on transitive effectful chain.
        let liar = AnalyzeCapabilityDefinesInput {
            capability_name: "test/liar".to_string(),
            own_names: vec![
                "mint-source".to_string(),
                "helper".to_string(),
                "caller".to_string(),
            ],
            dep_exports: Vec::new(),
            existing_meta,
            entries: vec![
                def_entry("helper", "(lambda () (mint-source))", Some(true), Some("all-source"), false),
                def_entry("caller", "(lambda () (helper))", Some(false), Some("all-source"), false),
            ],
        };
        match analyze_capability_defines(&liar) {
            AnalyzeCapabilityDefinesOutput::Err(e) => {
                assert!(matches!(e.error, DefineBakeErrorJson::ContractPurity { .. }));
            }
            _ => panic!("expected ContractPurity error"),
        }
    }

    #[test]
    fn readonly_source_allows_effectful_false_but_rejects_all_pipe() {
        let mut existing_meta = HashMap::new();
        existing_meta.insert("read-src".to_string(), readonly_source_meta());

        let allowed = AnalyzeCapabilityDefinesInput {
            capability_name: "test/ro".to_string(),
            own_names: vec!["read-src".to_string(), "wrap".to_string()],
            dep_exports: Vec::new(),
            existing_meta: existing_meta.clone(),
            entries: vec![def_entry(
                "wrap",
                "(lambda () (read-src))",
                Some(false),
                Some("all-source"),
                false,
            )],
        };
        match analyze_capability_defines(&allowed) {
            AnalyzeCapabilityDefinesOutput::Ok(ok) => {
                assert!(ok.wireframe_verbs.contains(&"wrap".to_string()));
                assert!(!ok.provenance_meta_by_verb["wrap"].effectful);
            }
            AnalyzeCapabilityDefinesOutput::Err(e) => panic!("unexpected error: {:?}", e.error),
        }

        let bad_pipe = AnalyzeCapabilityDefinesInput {
            capability_name: "test/ro-pipe".to_string(),
            own_names: vec!["read-src".to_string(), "wrap".to_string()],
            dep_exports: Vec::new(),
            existing_meta,
            entries: vec![def_entry(
                "wrap",
                "(lambda () (read-src))",
                Some(false),
                Some("all-pipe"),
                false,
            )],
        };
        assert!(matches!(
            analyze_capability_defines(&bad_pipe),
            AnalyzeCapabilityDefinesOutput::Err(AnalyzeCapabilityDefinesErr {
                error: DefineBakeErrorJson::ContractPurity { .. },
                ..
            })
        ));
    }

    #[test]
    fn callback_purity_rejects_effectful_callback_in_pure_slot() {
        let mut existing_meta = HashMap::new();
        existing_meta.insert("eff-fn".to_string(), source_meta());
        existing_meta.insert(
            "pure-hof".to_string(),
            DefineExistingMeta {
                effectful: false,
                output_origin: "all-pipe".to_string(),
                sink: false,
                callables: vec![DefineCallableSlotMeta {
                    kind: "positional".to_string(),
                    position: Some(0),
                    start_position: None,
                    key: None,
                    parallelizing: false,
                    out_of_time: false,
                    effectful: Some(false),
                }],
                parallelizing: false,
                out_of_time: false,
            },
        );
        let input = AnalyzeCapabilityDefinesInput {
            capability_name: "test/cb".to_string(),
            own_names: vec!["eff-fn".to_string(), "pure-hof".to_string(), "bad".to_string()],
            dep_exports: Vec::new(),
            existing_meta,
            entries: vec![def_entry(
                "bad",
                "(lambda () (pure-hof (lambda () (eff-fn))))",
                Some(true),
                Some("all-source"),
                false,
            )],
        };
        assert!(matches!(
            analyze_capability_defines(&input),
            AnalyzeCapabilityDefinesOutput::Err(AnalyzeCapabilityDefinesErr {
                error: DefineBakeErrorJson::CallbackPurity { .. },
                ..
            })
        ));
    }

    #[test]
    fn parse_error_and_arity_mismatch_report_structured_errors() {
        let syntax_err = AnalyzeCapabilityDefinesInput {
            capability_name: "test/parse".to_string(),
            own_names: vec!["broken".to_string()],
            dep_exports: Vec::new(),
            existing_meta: HashMap::new(),
            entries: vec![def_entry("broken", "(lambda (x", None, None, false)],
        };
        assert!(matches!(
            analyze_capability_defines(&syntax_err),
            AnalyzeCapabilityDefinesOutput::Err(AnalyzeCapabilityDefinesErr {
                error: DefineBakeErrorJson::Parse { .. },
                ..
            })
        ));

        let multi = AnalyzeCapabilityDefinesInput {
            capability_name: "test/multi".to_string(),
            own_names: vec!["two".to_string()],
            dep_exports: Vec::new(),
            existing_meta: HashMap::new(),
            entries: vec![def_entry("two", "1 2", None, None, true)],
        };
        assert!(matches!(
            analyze_capability_defines(&multi),
            AnalyzeCapabilityDefinesOutput::Err(AnalyzeCapabilityDefinesErr {
                error: DefineBakeErrorJson::Generic { .. },
                ..
            })
        ));
    }
}
