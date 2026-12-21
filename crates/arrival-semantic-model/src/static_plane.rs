use crate::coreform::{CoreForm, CoreFormKind, LetKind};
use crate::manifest::{CapabilityManifest, DoorCategory, DoorMeta, is_cxr_name};
use arrival_syntax::{
    LexOptions, Span, TokenKind, UnterminatedKind, lex_scheme,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Structural cursor position inside a scanned Scheme prefix (Layer S).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CursorPosition {
    Top,
    Operator,
    Argument,
    Quote,
    Binder,
}

/// Structural kind of the innermost enclosing form (Layer S).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FormKind {
    Top,
    Application,
    Special,
    Quote,
}

/// Pure prefix scan result unifying Layer S (structure) and Layer Σ (legal bound symbols).
///
/// Obeys the conservative never-drop law (`docs/static-plane.md §2.2`): when `manifest`
/// is absent, or at top/quote/binder positions, `valid_symbols` is `None` (unconstrained).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OraclePrefixResult {
    pub depth: usize,
    pub open_delims: Vec<String>,
    pub close_suffix: String,
    pub in_string: bool,
    pub in_comment: bool,
    pub mid_token: bool,
    pub closeable: bool,
    pub over_closed: bool,
    pub position: CursorPosition,
    pub form_kind: FormKind,
    pub strict: bool,
    pub scope_locals: BTreeSet<String>,
    /// `None` means unconstrained (no manifest, top-level, quote, or binder position).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub valid_symbols: Option<BTreeSet<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FrameRole {
    Plain,
    LambdaForm,
    LambdaList,
    DefineForm,
    DefineSig,
    LetForm,
    LetBindings,
    LetPair,
}

#[derive(Debug, Clone)]
struct OracleFrame {
    open: &'static str,
    close: &'static str,
    elems: usize,
    head: Option<String>,
    quoted: bool,
    named_let: bool,
    role: FrameRole,
    locals: Vec<String>,
}

const LAZY_HEADS: &[&str] = &["if", "and", "or", "when", "unless", "cond", "case"];
const SPECIAL_HEADS: &[&str] = &[
    "define",
    "lambda",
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
    "begin",
    "quote",
    "quasiquote",
    "do",
    "while",
    "require",
];

fn opener_pair(kind: TokenKind) -> Option<(&'static str, &'static str)> {
    match kind {
        TokenKind::LParen => Some(("(", ")")),
        TokenKind::LBracket => Some(("[", "]")),
        TokenKind::LBrace => Some(("{", "}")),
        TokenKind::VectorOpen => Some(("#(", ")")),
        TokenKind::BytevectorOpen => Some(("#u8(", ")")),
        _ => None,
    }
}

fn is_closer(kind: TokenKind) -> bool {
    matches!(kind, TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace)
}

/// Scans an accepted (possibly truncated) Scheme prefix in a single pass without throwing.
pub fn scan_oracle_prefix(
    prefix: &str,
    manifest: Option<&CapabilityManifest>,
) -> OraclePrefixResult {
    let lexed = lex_scheme(
        prefix,
        &LexOptions {
            tolerant: true,
            attach_trivia: false,
            flat_stream: true,
            ..Default::default()
        },
    );

    let in_string = lexed.unterminated_kind == Some(UnterminatedKind::String);
    let in_comment = lexed.unterminated_kind == Some(UnterminatedKind::BlockComment)
        || lexed.unclosed_block_comment_depth > 0;

    let mut stack: Vec<OracleFrame> = Vec::new();
    let mut over_closed = false;
    let mut pending_quote = false;
    let mut mid_token = false;

    for tok in &lexed.tokens {
        match tok.kind {
            TokenKind::Whitespace | TokenKind::LineComment | TokenKind::BlockComment => {
                mid_token = false;
                continue;
            }
            TokenKind::Quote | TokenKind::Quasiquote => {
                pending_quote = true;
                mid_token = false;
                continue;
            }
            TokenKind::Unquote | TokenKind::UnquoteSplicing => {
                pending_quote = false;
                mid_token = false;
                continue;
            }
            _ => {}
        }

        if let Some((open, close)) = opener_pair(tok.kind) {
            let parent_quoted = pending_quote || stack.last().is_some_and(|f| f.quoted);
            let role = if parent_quoted {
                FrameRole::Plain
            } else {
                match stack.last() {
                    Some(parent) => match parent.role {
                        FrameRole::LambdaForm if parent.elems == 1 => FrameRole::LambdaList,
                        FrameRole::DefineForm if parent.elems == 1 => FrameRole::DefineSig,
                        FrameRole::LetForm
                            if (parent.elems == 1 && !parent.named_let)
                                || (parent.elems == 2 && parent.named_let) =>
                        {
                            FrameRole::LetBindings
                        }
                        FrameRole::LetBindings => FrameRole::LetPair,
                        _ => FrameRole::Plain,
                    },
                    None => FrameRole::Plain,
                }
            };

            if let Some(parent) = stack.last_mut() {
                parent.elems += 1;
            }

            stack.push(OracleFrame {
                open,
                close,
                elems: 0,
                head: None,
                quoted: parent_quoted,
                named_let: false,
                role,
                locals: Vec::new(),
            });
            pending_quote = false;
            mid_token = false;
            continue;
        }

        if is_closer(tok.kind) {
            if let Some(popped) = stack.pop() {
                // Propagate binders introduced in parameter lists / binding pairs into parent frame.
                if let Some(parent) = stack.last_mut() {
                    match popped.role {
                        FrameRole::LambdaList | FrameRole::DefineSig | FrameRole::LetPair => {
                            parent.locals.extend(popped.locals);
                        }
                        FrameRole::LetBindings => {
                            parent.locals.extend(popped.locals);
                        }
                        _ => {}
                    }
                }
            } else {
                over_closed = true;
            }
            pending_quote = false;
            mid_token = false;
            continue;
        }

        // Ordinary atom / symbol / literal token.
        let is_atom = matches!(tok.kind, TokenKind::Symbol | TokenKind::Keyword);
        mid_token = matches!(
            tok.kind,
            TokenKind::Symbol | TokenKind::Keyword | TokenKind::Bool | TokenKind::SpecialLit
        ) && tok.span[1] as usize == prefix.encode_utf16().count();

        if let Some(frame) = stack.last_mut() {
            let elem_idx = frame.elems;
            frame.elems += 1;

            if !frame.quoted && is_atom {
                let name = tok.raw.as_str();
                if elem_idx == 0 && frame.role == FrameRole::Plain {
                    frame.head = Some(name.to_string());
                    match name {
                        "lambda" | "named-lambda" => frame.role = FrameRole::LambdaForm,
                        "define" => frame.role = FrameRole::DefineForm,
                        "let" | "let*" | "letrec" | "letrec*" => frame.role = FrameRole::LetForm,
                        "quote" | "quasiquote" => frame.quoted = true,
                        _ => {}
                    }
                } else {
                    match frame.role {
                        FrameRole::LambdaList | FrameRole::DefineSig => {
                            if name != "." {
                                frame.locals.push(name.to_string());
                            }
                        }
                        FrameRole::LetPair if elem_idx == 0 => {
                            frame.locals.push(name.to_string());
                        }
                        FrameRole::LetForm
                            if elem_idx == 1 && frame.head.as_deref() == Some("let") =>
                        {
                            frame.named_let = true;
                            frame.locals.push(name.to_string());
                        }
                        FrameRole::DefineForm if elem_idx == 1 => {
                            frame.locals.push(name.to_string());
                        }
                        _ => {}
                    }
                }
            }
        }
        pending_quote = false;
    }

    let mut scope_locals = BTreeSet::new();
    for frame in &stack {
        for local in &frame.locals {
            scope_locals.insert(local.clone());
        }
    }

    let open_delims: Vec<String> = stack.iter().map(|f| f.open.to_string()).collect();
    let close_suffix: String = stack.iter().rev().map(|f| f.close).collect();
    let depth = stack.len();

    let (position, form_kind, strict) = match stack.last() {
        None => {
            if pending_quote {
                (CursorPosition::Quote, FormKind::Quote, false)
            } else {
                (CursorPosition::Top, FormKind::Top, true)
            }
        }
        Some(top) => {
            if top.quoted || pending_quote {
                (CursorPosition::Quote, FormKind::Quote, false)
            } else if matches!(
                top.role,
                FrameRole::LambdaList | FrameRole::DefineSig | FrameRole::LetBindings
            ) || (top.role == FrameRole::LetPair && top.elems == 0)
            {
                (CursorPosition::Binder, FormKind::Special, false)
            } else if top.elems == 0 {
                (CursorPosition::Operator, FormKind::Application, true)
            } else {
                let head = top.head.as_deref().unwrap_or("");
                let fk = if SPECIAL_HEADS.contains(&head) {
                    FormKind::Special
                } else {
                    FormKind::Application
                };
                let is_strict = !LAZY_HEADS.contains(&head);
                (CursorPosition::Argument, fk, is_strict)
            }
        }
    };

    let closeable = !in_string && !in_comment && !over_closed && !pending_quote;

    // Layer Σ: position-filtered legal bound symbol set, strictly conservative.
    let valid_symbols = manifest.and_then(|m| match position {
        CursorPosition::Top | CursorPosition::Quote | CursorPosition::Binder => None,
        CursorPosition::Operator => {
            let mut set = BTreeSet::new();
            for (name, sym) in &m.symbols {
                if sym.callable {
                    set.insert(name.clone());
                }
            }
            for kw in &m.keywords {
                set.insert(kw.clone());
            }
            for local in &scope_locals {
                set.insert(local.clone());
            }
            Some(set)
        }
        CursorPosition::Argument => {
            let mut set = BTreeSet::new();
            for name in m.symbols.keys() {
                set.insert(name.clone());
            }
            for local in &scope_locals {
                set.insert(local.clone());
            }
            Some(set)
        }
    });

    OraclePrefixResult {
        depth,
        open_delims,
        close_suffix,
        in_string,
        in_comment,
        mid_token,
        closeable,
        over_closed,
        position,
        form_kind,
        strict,
        scope_locals,
        valid_symbols,
    }
}

/// Severity of a static-validation diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiagnosticSeverity {
    Error,
    Warning,
}

/// Closed static-validation diagnostic code taxonomy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiagnosticCode {
    UnboundSymbol,
    BoundToDoor,
    MissingConfiguration,
    ProhibitedDynamics,
    SyntaxError,
}

/// One source reference site explained by a diagnostic (cascade fusion).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteRef {
    pub symbol: String,
    pub span: Span,
}

/// Eslint-style cascade-fused diagnostic returned by `validate_program`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidationDiagnostic {
    pub severity: DiagnosticSeverity,
    pub code: DiagnosticCode,
    pub sites: Vec<SiteRef>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub door: Option<DoorMeta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suggestions: Vec<String>,
}

/// Performs a complete, non-throwing static validation pass over `forms` × `manifest`.
///
/// Obeys the static-validator conservative-narrowing law (`docs/static-plane.md §2.3`):
/// - Forward top-level references and internal defines never produce false positives.
/// - `c[ad]+r` synthesized accessors and keywords are accepted unconditionally.
/// - Impure resolvers downgrade `unbound-symbol` from `Error` to `Warning`.
/// - Typo suggestions (`"did you mean ...?"`) never suggest a door symbol.
pub fn validate_program(
    forms: &[CoreForm],
    manifest: &CapabilityManifest,
) -> Vec<ValidationDiagnostic> {
    let mut top_level_defs = BTreeSet::new();
    collect_top_level_defines(forms, &mut top_level_defs);

    let mut unbound_sites: BTreeMap<String, Vec<SiteRef>> = BTreeMap::new();
    let mut door_sites: BTreeMap<String, (DoorMeta, Vec<SiteRef>)> = BTreeMap::new();
    let mut config_sites: BTreeMap<String, (DoorMeta, Vec<SiteRef>)> = BTreeMap::new();
    let mut prohibited_sites: Vec<(String, Span)> = Vec::new();

    for form in forms {
        walk_references(
            form,
            &top_level_defs,
            manifest,
            &mut unbound_sites,
            &mut door_sites,
            &mut config_sites,
            &mut prohibited_sites,
        );
    }

    // Build suggestion candidate pool strictly from SOUND (non-door) bindings.
    let mut candidate_pool = BTreeSet::new();
    for (name, sym) in &manifest.symbols {
        if sym.door.is_none() {
            candidate_pool.insert(name.clone());
        }
    }
    candidate_pool.insert("car".to_string());
    candidate_pool.insert("cdr".to_string());
    for def in &top_level_defs {
        candidate_pool.insert(def.clone());
    }

    let mut diagnostics = Vec::new();

    for (name, sites) in unbound_sites {
        let suggestions = suggest_from_vocabulary(&name, &candidate_pool);
        let severity = if manifest.has_impure_resolver {
            DiagnosticSeverity::Warning
        } else {
            DiagnosticSeverity::Error
        };
        let message = if suggestions.is_empty() {
            format!("Unbound symbol `{name}` ({} site(s))", sites.len())
        } else {
            format!(
                "Unbound symbol `{name}` ({} site(s)) — did you mean {}?",
                sites.len(),
                suggestions.join(", ")
            )
        };
        diagnostics.push(ValidationDiagnostic {
            severity,
            code: DiagnosticCode::UnboundSymbol,
            sites,
            message,
            door: None,
            suggestions,
        });
    }

    for (config_key, (door, sites)) in config_sites {
        let message = format!(
            "Missing configuration `{config_key}`: {} ({} site(s))",
            door.reason,
            sites.len()
        );
        diagnostics.push(ValidationDiagnostic {
            severity: DiagnosticSeverity::Error,
            code: DiagnosticCode::MissingConfiguration,
            sites,
            message,
            door: Some(door),
            suggestions: Vec::new(),
        });
    }

    for (name, (door, sites)) in door_sites {
        let message = format!(
            "Symbol `{name}` is bound to a door: {} ({} site(s))",
            door.reason,
            sites.len()
        );
        diagnostics.push(ValidationDiagnostic {
            severity: DiagnosticSeverity::Error,
            code: DiagnosticCode::BoundToDoor,
            sites,
            message,
            door: Some(door),
            suggestions: Vec::new(),
        });
    }

    for (reason, span) in prohibited_sites {
        diagnostics.push(ValidationDiagnostic {
            severity: DiagnosticSeverity::Error,
            code: DiagnosticCode::ProhibitedDynamics,
            sites: vec![SiteRef {
                symbol: "prohibited-dynamics".to_string(),
                span,
            }],
            message: format!("Prohibited dynamics: {reason}"),
            door: Some(DoorMeta {
                category: DoorCategory::ProhibitedDynamics,
                reason,
                owner: None,
                needs_config: None,
            }),
            suggestions: Vec::new(),
        });
    }

    diagnostics
}

fn collect_top_level_defines(forms: &[CoreForm], out: &mut BTreeSet<String>) {
    for form in forms {
        match &form.kind {
            CoreFormKind::Define { name, .. } | CoreFormKind::DefineFn { name, .. } => {
                out.insert(name.clone());
            }
            CoreFormKind::Begin { body } => collect_top_level_defines(body, out),
            _ => {}
        }
    }
}

fn walk_references(
    form: &CoreForm,
    scope: &BTreeSet<String>,
    manifest: &CapabilityManifest,
    unbound: &mut BTreeMap<String, Vec<SiteRef>>,
    doors: &mut BTreeMap<String, (DoorMeta, Vec<SiteRef>)>,
    missing_config: &mut BTreeMap<String, (DoorMeta, Vec<SiteRef>)>,
    prohibited: &mut Vec<(String, Span)>,
) {
    match &form.kind {
        CoreFormKind::Ref { name } => {
            if scope.contains(name) || manifest.is_keyword(name) || is_cxr_name(name) {
                return;
            }
            if let Some(sym) = manifest.lookup(name) {
                if let Some(door) = &sym.door {
                    let site = SiteRef {
                        symbol: name.clone(),
                        span: form.span,
                    };
                    if let Some(cfg_key) = &door.needs_config {
                        missing_config
                            .entry(cfg_key.clone())
                            .or_insert_with(|| (door.clone(), Vec::new()))
                            .1
                            .push(site);
                    } else {
                        doors
                            .entry(name.clone())
                            .or_insert_with(|| (door.clone(), Vec::new()))
                            .1
                            .push(site);
                    }
                }
                return;
            }
            unbound.entry(name.clone()).or_default().push(SiteRef {
                symbol: name.clone(),
                span: form.span,
            });
        }
        CoreFormKind::Door { category, reason } => {
            if *category == DoorCategory::ProhibitedDynamics {
                prohibited.push((reason.clone(), form.span));
            }
        }
        CoreFormKind::Define { name, value } => {
            let mut inner = scope.clone();
            inner.insert(name.clone());
            walk_references(
                value,
                &inner,
                manifest,
                unbound,
                doors,
                missing_config,
                prohibited,
            );
        }
        CoreFormKind::DefineFn { name, params, body } => {
            let mut inner = scope.clone();
            inner.insert(name.clone());
            for p in params.iter_names() {
                inner.insert(p.to_string());
            }
            collect_top_level_defines(body, &mut inner);
            for expr in body {
                walk_references(
                    expr,
                    &inner,
                    manifest,
                    unbound,
                    doors,
                    missing_config,
                    prohibited,
                );
            }
        }
        CoreFormKind::Lambda { params, body } => {
            let mut inner = scope.clone();
            for p in params.iter_names() {
                inner.insert(p.to_string());
            }
            collect_top_level_defines(body, &mut inner);
            for expr in body {
                walk_references(
                    expr,
                    &inner,
                    manifest,
                    unbound,
                    doors,
                    missing_config,
                    prohibited,
                );
            }
        }
        CoreFormKind::Let {
            let_kind,
            bindings,
            body,
        } => {
            let mut inner = scope.clone();
            match let_kind {
                LetKind::Let => {
                    for b in bindings {
                        walk_references(
                            &b.value,
                            scope,
                            manifest,
                            unbound,
                            doors,
                            missing_config,
                            prohibited,
                        );
                    }
                    for b in bindings {
                        inner.insert(b.name.clone());
                    }
                }
                LetKind::LetStar => {
                    for b in bindings {
                        walk_references(
                            &b.value,
                            &inner,
                            manifest,
                            unbound,
                            doors,
                            missing_config,
                            prohibited,
                        );
                        inner.insert(b.name.clone());
                    }
                }
                LetKind::LetRec | LetKind::LetRecStar => {
                    for b in bindings {
                        inner.insert(b.name.clone());
                    }
                    for b in bindings {
                        walk_references(
                            &b.value,
                            &inner,
                            manifest,
                            unbound,
                            doors,
                            missing_config,
                            prohibited,
                        );
                    }
                }
            }
            collect_top_level_defines(body, &mut inner);
            for expr in body {
                walk_references(
                    expr,
                    &inner,
                    manifest,
                    unbound,
                    doors,
                    missing_config,
                    prohibited,
                );
            }
        }
        CoreFormKind::NamedLet {
            name,
            bindings,
            body,
        } => {
            for b in bindings {
                walk_references(
                    &b.value,
                    scope,
                    manifest,
                    unbound,
                    doors,
                    missing_config,
                    prohibited,
                );
            }
            let mut inner = scope.clone();
            inner.insert(name.clone());
            for b in bindings {
                inner.insert(b.name.clone());
            }
            collect_top_level_defines(body, &mut inner);
            for expr in body {
                walk_references(
                    expr,
                    &inner,
                    manifest,
                    unbound,
                    doors,
                    missing_config,
                    prohibited,
                );
            }
        }
        CoreFormKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            walk_references(
                cond,
                scope,
                manifest,
                unbound,
                doors,
                missing_config,
                prohibited,
            );
            walk_references(
                then_branch,
                scope,
                manifest,
                unbound,
                doors,
                missing_config,
                prohibited,
            );
            if let Some(el) = else_branch {
                walk_references(
                    el,
                    scope,
                    manifest,
                    unbound,
                    doors,
                    missing_config,
                    prohibited,
                );
            }
        }
        CoreFormKind::And { args } | CoreFormKind::Or { args } => {
            for arg in args {
                walk_references(
                    arg,
                    scope,
                    manifest,
                    unbound,
                    doors,
                    missing_config,
                    prohibited,
                );
            }
        }
        CoreFormKind::Begin { body } => {
            let mut inner = scope.clone();
            collect_top_level_defines(body, &mut inner);
            for expr in body {
                walk_references(
                    expr,
                    &inner,
                    manifest,
                    unbound,
                    doors,
                    missing_config,
                    prohibited,
                );
            }
        }
        CoreFormKind::App { callee, args } => {
            walk_references(
                callee,
                scope,
                manifest,
                unbound,
                doors,
                missing_config,
                prohibited,
            );
            for arg in args {
                walk_references(
                    arg,
                    scope,
                    manifest,
                    unbound,
                    doors,
                    missing_config,
                    prohibited,
                );
            }
        }
        CoreFormKind::Dict { entries } => {
            for e in entries {
                walk_references(
                    &e.key,
                    scope,
                    manifest,
                    unbound,
                    doors,
                    missing_config,
                    prohibited,
                );
                walk_references(
                    &e.value,
                    scope,
                    manifest,
                    unbound,
                    doors,
                    missing_config,
                    prohibited,
                );
            }
        }
        CoreFormKind::Vector { items } => {
            for item in items {
                walk_references(
                    item,
                    scope,
                    manifest,
                    unbound,
                    doors,
                    missing_config,
                    prohibited,
                );
            }
        }
        CoreFormKind::Quote { .. } | CoreFormKind::Lit { .. } | CoreFormKind::Require { .. } => {}
    }
}

/// Returns up to 3 deterministic typo suggestions using canonicalized Damerau-Levenshtein
/// (Optimal String Alignment) distance, matching `unbound-variable.ts`.
pub fn suggest_from_vocabulary(target: &str, vocabulary: &BTreeSet<String>) -> Vec<String> {
    let target_canon = canonicalize_ident(target);
    if target_canon.is_empty() {
        return Vec::new();
    }
    let max_dist = match target_canon.chars().count() {
        0..=3 => 1,
        4..=7 => 2,
        _ => 3,
    };

    let mut ranked: Vec<(usize, &str)> = Vec::new();
    for cand in vocabulary {
        if cand == target {
            continue;
        }
        let cand_canon = canonicalize_ident(cand);
        let dist = osa_distance_at_most(&target_canon, &cand_canon, max_dist);
        if dist <= max_dist {
            ranked.push((dist, cand.as_str()));
        }
    }

    ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
    ranked.truncate(3);
    ranked.into_iter().map(|(_, s)| s.to_string()).collect()
}

fn canonicalize_ident(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '-' | '_') && !c.is_whitespace())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// Optimal String Alignment (Damerau-Levenshtein) distance, early-exiting past `max`.
fn osa_distance_at_most(a: &str, b: &str, max: usize) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let m = a_chars.len();
    let n = b_chars.len();
    if m.abs_diff(n) > max {
        return max + 1;
    }

    let mut prev_prev: Option<Vec<usize>> = None;
    let mut prev: Vec<usize> = (0..=n).collect();

    for i in 1..=m {
        let mut cur = vec![0usize; n + 1];
        cur[0] = i;
        let mut row_min = i;

        for j in 1..=n {
            let cost = usize::from(a_chars[i - 1] != b_chars[j - 1]);
            let mut val = (prev[j] + 1)
                .min(cur[j - 1] + 1)
                .min(prev[j - 1] + cost);

            if i > 1
                && j > 1
                && a_chars[i - 1] == b_chars[j - 2]
                && a_chars[i - 2] == b_chars[j - 1]
                && let Some(pp) = &prev_prev
            {
                val = val.min(pp[j - 2] + 1);
            }

            cur[j] = val;
            row_min = row_min.min(val);
        }

        if row_min > max {
            return max + 1;
        }
        prev_prev = Some(prev);
        prev = cur;
    }

    prev[n]
}
