use crate::coreform::{CoreForm, CoreFormKind, LetKind};
use crate::manifest::{CapabilityManifest, DoorCategory, DoorMeta, is_cxr_name};
use arrival_syntax::{
    LexOptions, Span, TokenFlags, TokenKind, UnterminatedKind, lex_scheme,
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
}

/// Structural kind of the innermost enclosing form (Layer S).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FormKind {
    Top,
    Application,
    LambdaList,
    Quote,
    LazyArm,
}

/// Pure prefix scan result unifying Layer S (structure) and Layer Σ (legal bound symbols).
///
/// Obeys the conservative never-drop law (`docs/static-plane.md §2.2`): when `manifest`
/// is absent, or at top/quote/binder positions, `valid_symbols` is `None` (unconstrained).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OraclePrefixResult {
    pub depth: isize,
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
    LetBracketBindings,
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
const LAMBDA_HEADS: &[&str] = &["lambda", "define", "named-lambda"];
const QUOTE_HEADS: &[&str] = &["quote"];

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

fn closer_str(kind: TokenKind) -> Option<&'static str> {
    match kind {
        TokenKind::RParen => Some(")"),
        TokenKind::RBracket => Some("]"),
        TokenKind::RBrace => Some("}"),
        _ => None,
    }
}

fn is_prefix_kind(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Quote
            | TokenKind::Quasiquote
            | TokenKind::Unquote
            | TokenKind::UnquoteSplicing
            | TokenKind::DatumComment
            | TokenKind::DatumLabelDef
    )
}

fn is_shadowed(stack: &[OracleFrame], name: &str) -> bool {
    stack.iter().any(|f| f.locals.iter().any(|l| l == name))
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
            attach_trivia: true,
            flat_stream: true,
            ..Default::default()
        },
    );

    let prefix_utf16_len = prefix.encode_utf16().count();

    let mut stack: Vec<OracleFrame> = Vec::new();
    let mut depth: isize = 0;
    let mut min_depth: isize = 0;
    let mut mismatched = false;
    let mut in_string_tok = false;
    let mut in_comment_tok = false;
    let mut in_bar_tok = false;
    let mut pending_quote = false;
    let mut pending_prefix = false;
    let mut mid_token = false;
    let mut cur_token: &str = "";

    for tok in &lexed.tokens {
        let at_end = tok.span[1] as usize == prefix_utf16_len;

        match tok.kind {
            TokenKind::Whitespace => {
                mid_token = false;
                cur_token = "";
                continue;
            }
            TokenKind::LineComment => {
                if at_end {
                    in_comment_tok = true;
                }
                mid_token = false;
                cur_token = "";
                continue;
            }
            TokenKind::BlockComment => {
                if (tok.flags & TokenFlags::UNTERMINATED) != 0 {
                    in_comment_tok = true;
                }
                mid_token = false;
                cur_token = "";
                continue;
            }
            TokenKind::String => {
                pending_quote = false;
                pending_prefix = false;
                if (tok.flags & TokenFlags::UNTERMINATED) == 0 {
                    if let Some(top) = stack.last_mut() {
                        top.elems += 1;
                    }
                } else {
                    in_string_tok = true;
                }
                mid_token = false;
                cur_token = "";
                continue;
            }
            _ => {}
        }

        if let Some((open, close)) = opener_pair(tok.kind) {
            let quote_shadowed = is_shadowed(&stack, "quote");
            let parent_quoted = pending_quote
                || stack.last().is_some_and(|p| {
                    p.quoted
                        || (p
                            .head
                            .as_deref()
                            .is_some_and(|h| QUOTE_HEADS.contains(&h))
                            && !quote_shadowed)
                });
            let role = if parent_quoted {
                FrameRole::Plain
            } else {
                match stack.last() {
                    Some(parent) => {
                        let head_shadowed = parent
                            .head
                            .as_deref()
                            .is_some_and(|h| is_shadowed(&stack, h));
                        if head_shadowed {
                            FrameRole::Plain
                        } else {
                            match parent.role {
                                FrameRole::LambdaForm if parent.elems == 1 => FrameRole::LambdaList,
                                FrameRole::DefineForm if parent.elems == 1 => FrameRole::DefineSig,
                                FrameRole::LetForm
                                    if (parent.elems == 1 && !parent.named_let)
                                        || (parent.elems == 2 && parent.named_let) =>
                                {
                                    if open == "[" {
                                        FrameRole::LetBracketBindings
                                    } else if open == "(" {
                                        FrameRole::LetBindings
                                    } else {
                                        FrameRole::Plain
                                    }
                                }
                                FrameRole::LetBindings if open == "(" || open == "[" => {
                                    FrameRole::LetPair
                                }
                                _ => FrameRole::Plain,
                            }
                        }
                    }
                    None => FrameRole::Plain,
                }
            };

            pending_quote = false;
            pending_prefix = false;
            depth += 1;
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
            mid_token = false;
            cur_token = "";
            continue;
        }

        if let Some(closer) = closer_str(tok.kind) {
            pending_quote = false;
            pending_prefix = false;
            if let Some(popped) = stack.pop() {
                if popped.close != closer {
                    mismatched = true;
                }
                // Propagate binders introduced in parameter lists / binding pairs into parent frame.
                if let Some(parent) = stack.last_mut() {
                    match popped.role {
                        FrameRole::LambdaList
                        | FrameRole::DefineSig
                        | FrameRole::LetPair
                        | FrameRole::LetBindings
                        | FrameRole::LetBracketBindings => {
                            parent.locals.extend(popped.locals);
                        }
                        _ => {}
                    }
                    parent.elems += 1;
                }
            }
            depth -= 1;
            if depth < min_depth {
                min_depth = depth;
            }
            mid_token = false;
            cur_token = "";
            continue;
        }

        if is_prefix_kind(tok.kind) {
            pending_prefix = true;
            if matches!(tok.kind, TokenKind::Quote | TokenKind::Quasiquote) {
                pending_quote = true;
            }
            let is_short_quote_abbrev = matches!(
                tok.kind,
                TokenKind::Quote
                    | TokenKind::Quasiquote
                    | TokenKind::Unquote
                    | TokenKind::UnquoteSplicing
            );
            if at_end && is_short_quote_abbrev {
                mid_token = true;
                cur_token = tok.raw.as_str();
            } else {
                mid_token = false;
                cur_token = "";
            }
            continue;
        }

        if tok.kind == TokenKind::Directive {
            mid_token = at_end;
            cur_token = if at_end { tok.raw.as_str() } else { "" };
            continue;
        }

        if tok.kind == TokenKind::Invalid
            && (tok.flags & TokenFlags::UNTERMINATED) != 0
            && tok
                .error_message
                .as_deref()
                .is_some_and(|m| m.contains("bar-quoted"))
        {
            in_bar_tok = true;
        }

        pending_quote = false;
        pending_prefix = false;
        if at_end {
            mid_token = true;
            cur_token = tok.raw.as_str();
        } else {
            let let_shadowed = is_shadowed(&stack, "let");
            if let Some(frame) = stack.last_mut() {
                let elem_idx = frame.elems;
                let is_symbol = tok.kind == TokenKind::Symbol;
                if is_symbol {
                    let name = tok.raw.as_str();
                    if elem_idx == 0 {
                        frame.head = Some(name.to_string());
                        if !frame.quoted {
                            match frame.role {
                                FrameRole::Plain => match name {
                                    "lambda" | "named-lambda" => {
                                        frame.role = FrameRole::LambdaForm
                                    }
                                    "define" => frame.role = FrameRole::DefineForm,
                                    "let" | "let*" | "letrec" | "letrec*" => {
                                        frame.role = FrameRole::LetForm
                                    }
                                    _ => {}
                                },
                                FrameRole::LambdaList | FrameRole::DefineSig => {
                                    if name != "." {
                                        frame.locals.push(name.to_string());
                                    }
                                }
                                FrameRole::LetPair | FrameRole::LetBracketBindings => {
                                    frame.locals.push(name.to_string());
                                }
                                _ => {}
                            }
                        }
                    } else if !frame.quoted {
                        match frame.role {
                            FrameRole::LambdaList | FrameRole::DefineSig => {
                                if name != "." {
                                    frame.locals.push(name.to_string());
                                }
                            }
                            FrameRole::LetBracketBindings if elem_idx % 2 == 0 => {
                                frame.locals.push(name.to_string());
                            }
                            FrameRole::LetForm
                                if elem_idx == 1
                                    && frame.head.as_deref() == Some("let")
                                    && !let_shadowed =>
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
                frame.elems += 1;
            }
            mid_token = false;
            cur_token = "";
        }
    }

    let in_string = in_string_tok || lexed.unterminated_kind == Some(UnterminatedKind::String);
    let in_comment = in_comment_tok
        || lexed.unterminated_kind == Some(UnterminatedKind::BlockComment)
        || lexed.unclosed_block_comment_depth > 0;
    let in_bar_symbol = in_bar_tok || lexed.unterminated_kind == Some(UnterminatedKind::BarSymbol);
    let in_text = in_string || in_comment || in_bar_symbol;
    let over_closed = min_depth < 0 || mismatched;

    let mut scope_locals = BTreeSet::new();
    for frame in &stack {
        for local in &frame.locals {
            scope_locals.insert(local.clone());
        }
    }

    let open_delims: Vec<String> = stack.iter().map(|f| f.open.to_string()).collect();
    let close_suffix: String = if depth > 0 {
        stack.iter().rev().map(|f| f.close).collect()
    } else {
        String::new()
    };

    let position = if depth == 0 {
        CursorPosition::Top
    } else if stack.last().is_some_and(|f| f.elems == 0) {
        CursorPosition::Operator
    } else {
        CursorPosition::Argument
    };

    let is_quote_prefix = pending_quote || matches!(cur_token, "'" | "`");
    let (form_kind, strict) = match stack.last() {
        None => {
            if is_quote_prefix {
                (FormKind::Quote, false)
            } else {
                (FormKind::Top, true)
            }
        }
        Some(top) => {
            let head = top.head.as_deref();
            let head_shadowed = head.is_some_and(|h| is_shadowed(&stack, h));
            if top.quoted
                || (head.is_some_and(|h| QUOTE_HEADS.contains(&h)) && !head_shadowed)
            {
                (FormKind::Quote, false)
            } else if head.is_some_and(|h| LAMBDA_HEADS.contains(&h))
                && !head_shadowed
                && top.elems >= 1
            {
                if top.elems == 1 && position == CursorPosition::Argument {
                    (FormKind::LambdaList, false)
                } else {
                    (FormKind::LazyArm, false)
                }
            } else if head.is_some_and(|h| LAZY_HEADS.contains(&h))
                && !head_shadowed
                && position == CursorPosition::Argument
            {
                (FormKind::LazyArm, false)
            } else if is_quote_prefix {
                (FormKind::Quote, false)
            } else {
                (FormKind::Application, true)
            }
        }
    };

    let closeable = depth == 0 && !in_text && !pending_prefix && !over_closed;

    let in_binder_pos = stack.last().is_some_and(|top| {
        matches!(
            top.role,
            FrameRole::LambdaList
                | FrameRole::DefineSig
                | FrameRole::LetBindings
                | FrameRole::LetBracketBindings
        ) || (top.role == FrameRole::LetPair && top.elems == 0)
    });

    // Layer Σ: position-filtered legal bound symbol set, strictly conservative.
    let valid_symbols = if form_kind == FormKind::Quote || in_binder_pos {
        None
    } else {
        manifest.and_then(|m| match position {
            CursorPosition::Top => None,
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
        })
    };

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
    let mut opaque_macros = BTreeSet::new();
    let mut keyword_aliases = BTreeMap::new();
    collect_top_level_defines(forms, &mut top_level_defs, &mut opaque_macros);
    collect_keyword_aliases(forms, &mut keyword_aliases);

    let mut unbound_sites: BTreeMap<String, Vec<SiteRef>> = BTreeMap::new();
    let mut door_sites: BTreeMap<String, (DoorMeta, Vec<SiteRef>)> = BTreeMap::new();
    let mut config_sites: BTreeMap<String, (DoorMeta, Vec<SiteRef>)> = BTreeMap::new();
    let mut prohibited_sites: Vec<(String, Span)> = Vec::new();

    for form in forms {
        walk_references(
            form,
            &top_level_defs,
            &opaque_macros,
            &keyword_aliases,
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

fn collect_top_level_defines(
    forms: &[CoreForm],
    out: &mut BTreeSet<String>,
    macros: &mut BTreeSet<String>,
) {
    for form in forms {
        match &form.kind {
            CoreFormKind::Define { name, .. } | CoreFormKind::DefineFn { name, .. }
                if !out.contains("define") =>
            {
                out.insert(name.clone());
            }
            CoreFormKind::Begin { body } => collect_top_level_defines(body, out, macros),
            CoreFormKind::App { callee, args } => {
                if let CoreFormKind::Ref { name: head } = &callee.kind {
                    match head.as_str() {
                        "define/overridable" => {
                            if let Some(first) = args.first()
                                && let CoreFormKind::Ref { name } = &first.kind
                            {
                                out.insert(name.clone());
                            }
                        }
                        "define-syntax" | "define-syntax-rule" | "define-macro" => {
                            if let Some(first) = args.first() {
                                let macro_name = match &first.kind {
                                    CoreFormKind::Ref { name } => Some(name.as_str()),
                                    CoreFormKind::App { callee: sig_head, .. } => {
                                        if let CoreFormKind::Ref { name } = &sig_head.kind {
                                            Some(name.as_str())
                                        } else {
                                            None
                                        }
                                    }
                                    _ => None,
                                };
                                if let Some(mname) = macro_name {
                                    out.insert(mname.to_string());
                                    macros.insert(mname.to_string());
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

fn extract_let_syntax_names(node: &CoreForm, out: &mut BTreeSet<String>) {
    let extract_binding = |b: &CoreForm, dst: &mut BTreeSet<String>| {
        if let CoreFormKind::App { callee, .. } = &b.kind
            && let CoreFormKind::Ref { name } = &callee.kind
        {
            dst.insert(name.clone());
        }
    };
    if let CoreFormKind::App { callee, args } = &node.kind {
        match &callee.kind {
            CoreFormKind::App { .. } => {
                extract_binding(callee, out);
                for arg in args {
                    extract_binding(arg, out);
                }
            }
            CoreFormKind::Ref { name } if args.len() == 1 => {
                out.insert(name.clone());
            }
            _ => {}
        }
    }
}

fn is_special_keyword(name: &str) -> bool {
    matches!(
        name,
        "lambda"
            | "case-lambda"
            | "define-syntax"
            | "define-syntax-rule"
            | "define-macro"
            | "let-syntax"
            | "letrec-syntax"
            | "try"
            | "guard"
            | "case"
            | "do"
            | "and-let*"
            | "cut"
            | "cute"
    )
}

fn collect_keyword_aliases(forms: &[CoreForm], aliases: &mut BTreeMap<String, String>) {
    let mut pending: Vec<(&str, &str)> = Vec::new();
    for form in forms {
        match &form.kind {
            CoreFormKind::Define { name, value } => {
                if let CoreFormKind::Ref { name: rhs } = &value.kind {
                    pending.push((name.as_str(), rhs.as_str()));
                }
            }
            CoreFormKind::Begin { body } => collect_keyword_aliases(body, aliases),
            _ => {}
        }
    }
    let mut changed = true;
    while changed {
        changed = false;
        for &(name, rhs) in &pending {
            if aliases.contains_key(name) {
                continue;
            }
            if is_special_keyword(rhs) {
                aliases.insert(name.to_string(), rhs.to_string());
                changed = true;
            } else if let Some(target) = aliases.get(rhs).cloned() {
                aliases.insert(name.to_string(), target);
                changed = true;
            }
        }
    }
}

fn without_shadowed(
    aliases: &BTreeMap<String, String>,
    name: &str,
) -> Option<BTreeMap<String, String>> {
    if aliases.contains_key(name) {
        let mut next = aliases.clone();
        next.remove(name);
        Some(next)
    } else {
        None
    }
}

fn extract_lambda_params<'a>(node: &'a CoreForm, out: &mut Vec<&'a str>) {
    match &node.kind {
        CoreFormKind::Ref { name } => out.push(name.as_str()),
        CoreFormKind::Vector { items } => {
            for item in items {
                if let CoreFormKind::Ref { name } = &item.kind {
                    if name != "." {
                        out.push(name.as_str());
                    }
                }
            }
        }
        CoreFormKind::App { callee, args } => {
            if let CoreFormKind::Ref { name } = &callee.kind {
                if name != "." {
                    out.push(name.as_str());
                }
            }
            for arg in args {
                if let CoreFormKind::Ref { name } = &arg.kind {
                    if name != "." {
                        out.push(name.as_str());
                    }
                }
            }
        }
        _ => {}
    }
}

fn extract_do_specs<'a>(
    node: &'a CoreForm,
) -> Vec<(&'a str, Option<&'a CoreForm>, Option<&'a CoreForm>)> {
    let mut out = Vec::new();
    let push_spec = |spec: &'a CoreForm, dst: &mut Vec<(&'a str, Option<&'a CoreForm>, Option<&'a CoreForm>)>| {
        if let CoreFormKind::App { callee, args } = &spec.kind
            && let CoreFormKind::Ref { name } = &callee.kind
        {
            dst.push((name.as_str(), args.first(), args.get(1)));
        }
    };
    if let CoreFormKind::App { callee, args } = &node.kind {
        match &callee.kind {
            CoreFormKind::App { .. } => {
                push_spec(callee, &mut out);
                for arg in args {
                    push_spec(arg, &mut out);
                }
            }
            CoreFormKind::Ref { name } => {
                out.push((name.as_str(), args.first(), args.get(1)));
            }
            _ => {}
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn walk_references(
    form: &CoreForm,
    scope: &BTreeSet<String>,
    opaque_macros: &BTreeSet<String>,
    aliases: &BTreeMap<String, String>,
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
            if scope.contains("define") {
                walk_references(
                    &CoreForm {
                        id: form.id,
                        span: form.span,
                        kind: CoreFormKind::Ref { name: name.clone() },
                    },
                    scope,
                    opaque_macros,
                    aliases,
                    manifest,
                    unbound,
                    doors,
                    missing_config,
                    prohibited,
                );
                walk_references(
                    value,
                    scope,
                    opaque_macros,
                    aliases,
                    manifest,
                    unbound,
                    doors,
                    missing_config,
                    prohibited,
                );
                return;
            }
            let mut inner = scope.clone();
            inner.insert(name.clone());
            let next_aliases = without_shadowed(aliases, name);
            let active_aliases = next_aliases.as_ref().unwrap_or(aliases);
            walk_references(
                value,
                &inner,
                opaque_macros,
                active_aliases,
                manifest,
                unbound,
                doors,
                missing_config,
                prohibited,
            );
        }
        CoreFormKind::DefineFn { name, params, body } => {
            let mut inner = scope.clone();
            let mut inner_macros = opaque_macros.clone();
            let mut owned_aliases: Option<BTreeMap<String, String>> = None;
            inner.insert(name.clone());
            if aliases.contains_key(name.as_str()) {
                owned_aliases
                    .get_or_insert_with(|| aliases.clone())
                    .remove(name.as_str());
            }
            for p in params.iter_names() {
                inner.insert(p.to_string());
                if aliases.contains_key(p) {
                    owned_aliases
                        .get_or_insert_with(|| aliases.clone())
                        .remove(p);
                }
            }
            collect_top_level_defines(body, &mut inner, &mut inner_macros);
            let active_aliases = owned_aliases.as_ref().unwrap_or(aliases);
            for expr in body {
                walk_references(
                    expr,
                    &inner,
                    &inner_macros,
                    active_aliases,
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
            let mut inner_macros = opaque_macros.clone();
            let mut owned_aliases: Option<BTreeMap<String, String>> = None;
            for p in params.iter_names() {
                inner.insert(p.to_string());
                if aliases.contains_key(p) {
                    owned_aliases
                        .get_or_insert_with(|| aliases.clone())
                        .remove(p);
                }
            }
            collect_top_level_defines(body, &mut inner, &mut inner_macros);
            let active_aliases = owned_aliases.as_ref().unwrap_or(aliases);
            for expr in body {
                walk_references(
                    expr,
                    &inner,
                    &inner_macros,
                    active_aliases,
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
            let mut inner_macros = opaque_macros.clone();
            let mut owned_aliases: Option<BTreeMap<String, String>> = None;
            match let_kind {
                LetKind::Let => {
                    for b in bindings {
                        walk_references(
                            &b.value,
                            scope,
                            opaque_macros,
                            aliases,
                            manifest,
                            unbound,
                            doors,
                            missing_config,
                            prohibited,
                        );
                    }
                    for b in bindings {
                        inner.insert(b.name.clone());
                        if aliases.contains_key(b.name.as_str()) {
                            owned_aliases
                                .get_or_insert_with(|| aliases.clone())
                                .remove(b.name.as_str());
                        }
                    }
                }
                LetKind::LetStar => {
                    for b in bindings {
                        let active_aliases = owned_aliases.as_ref().unwrap_or(aliases);
                        walk_references(
                            &b.value,
                            &inner,
                            opaque_macros,
                            active_aliases,
                            manifest,
                            unbound,
                            doors,
                            missing_config,
                            prohibited,
                        );
                        inner.insert(b.name.clone());
                        if aliases.contains_key(b.name.as_str()) {
                            owned_aliases
                                .get_or_insert_with(|| aliases.clone())
                                .remove(b.name.as_str());
                        }
                    }
                }
                LetKind::LetRec | LetKind::LetRecStar => {
                    for b in bindings {
                        inner.insert(b.name.clone());
                        if aliases.contains_key(b.name.as_str()) {
                            owned_aliases
                                .get_or_insert_with(|| aliases.clone())
                                .remove(b.name.as_str());
                        }
                    }
                    let active_aliases = owned_aliases.as_ref().unwrap_or(aliases);
                    for b in bindings {
                        walk_references(
                            &b.value,
                            &inner,
                            opaque_macros,
                            active_aliases,
                            manifest,
                            unbound,
                            doors,
                            missing_config,
                            prohibited,
                        );
                    }
                }
            }
            collect_top_level_defines(body, &mut inner, &mut inner_macros);
            let active_aliases = owned_aliases.as_ref().unwrap_or(aliases);
            for expr in body {
                walk_references(
                    expr,
                    &inner,
                    &inner_macros,
                    active_aliases,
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
                    opaque_macros,
                    aliases,
                    manifest,
                    unbound,
                    doors,
                    missing_config,
                    prohibited,
                );
            }
            let mut inner = scope.clone();
            let mut inner_macros = opaque_macros.clone();
            let mut owned_aliases: Option<BTreeMap<String, String>> = None;
            inner.insert(name.clone());
            if aliases.contains_key(name.as_str()) {
                owned_aliases
                    .get_or_insert_with(|| aliases.clone())
                    .remove(name.as_str());
            }
            for b in bindings {
                inner.insert(b.name.clone());
                if aliases.contains_key(b.name.as_str()) {
                    owned_aliases
                        .get_or_insert_with(|| aliases.clone())
                        .remove(b.name.as_str());
                }
            }
            collect_top_level_defines(body, &mut inner, &mut inner_macros);
            let active_aliases = owned_aliases.as_ref().unwrap_or(aliases);
            for expr in body {
                walk_references(
                    expr,
                    &inner,
                    &inner_macros,
                    active_aliases,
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
                opaque_macros,
                aliases,
                manifest,
                unbound,
                doors,
                missing_config,
                prohibited,
            );
            walk_references(
                then_branch,
                scope,
                opaque_macros,
                aliases,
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
                    opaque_macros,
                    aliases,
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
                    opaque_macros,
                    aliases,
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
            let mut inner_macros = opaque_macros.clone();
            collect_top_level_defines(body, &mut inner, &mut inner_macros);
            for expr in body {
                walk_references(
                    expr,
                    &inner,
                    &inner_macros,
                    aliases,
                    manifest,
                    unbound,
                    doors,
                    missing_config,
                    prohibited,
                );
            }
        }
        CoreFormKind::App { callee, args } => {
            if let CoreFormKind::Ref { name: head } = &callee.kind {
                let aliased = aliases.get(head.as_str()).map(String::as_str);
                let effective = aliased.unwrap_or(head.as_str());
                let unshadowed = aliased.is_some() || !scope.contains(head.as_str());
                match effective {
                    "lambda" if aliased.is_some() && !args.is_empty() => {
                        let mut inner = scope.clone();
                        let mut inner_macros = opaque_macros.clone();
                        let mut owned_aliases: Option<BTreeMap<String, String>> = None;
                        let mut params = Vec::new();
                        extract_lambda_params(&args[0], &mut params);
                        for p in params {
                            inner.insert(p.to_string());
                            if aliases.contains_key(p) {
                                owned_aliases
                                    .get_or_insert_with(|| aliases.clone())
                                    .remove(p);
                            }
                        }
                        let body = &args[1..];
                        collect_top_level_defines(body, &mut inner, &mut inner_macros);
                        let active_aliases = owned_aliases.as_ref().unwrap_or(aliases);
                        for expr in body {
                            walk_references(
                                expr,
                                &inner,
                                &inner_macros,
                                active_aliases,
                                manifest,
                                unbound,
                                doors,
                                missing_config,
                                prohibited,
                            );
                        }
                        return;
                    }
                    "case-lambda" if unshadowed => {
                        for clause in args {
                            if let CoreFormKind::App {
                                callee: formals,
                                args: body,
                            } = &clause.kind
                            {
                                let mut inner = scope.clone();
                                let mut inner_macros = opaque_macros.clone();
                                let mut owned_aliases: Option<BTreeMap<String, String>> = None;
                                let mut params = Vec::new();
                                extract_lambda_params(formals, &mut params);
                                for p in params {
                                    inner.insert(p.to_string());
                                    if aliases.contains_key(p) {
                                        owned_aliases
                                            .get_or_insert_with(|| aliases.clone())
                                            .remove(p);
                                    }
                                }
                                collect_top_level_defines(body, &mut inner, &mut inner_macros);
                                let active_aliases = owned_aliases.as_ref().unwrap_or(aliases);
                                for expr in body {
                                    walk_references(
                                        expr,
                                        &inner,
                                        &inner_macros,
                                        active_aliases,
                                        manifest,
                                        unbound,
                                        doors,
                                        missing_config,
                                        prohibited,
                                    );
                                }
                            }
                        }
                        return;
                    }
                    "do" if unshadowed && args.len() >= 2 => {
                        let specs = extract_do_specs(&args[0]);
                        for &(_, init, _) in &specs {
                            if let Some(init_form) = init {
                                walk_references(
                                    init_form,
                                    scope,
                                    opaque_macros,
                                    aliases,
                                    manifest,
                                    unbound,
                                    doors,
                                    missing_config,
                                    prohibited,
                                );
                            }
                        }
                        let mut inner = scope.clone();
                        let mut inner_macros = opaque_macros.clone();
                        let mut owned_aliases: Option<BTreeMap<String, String>> = None;
                        for &(var, _, _) in &specs {
                            inner.insert(var.to_string());
                            if aliases.contains_key(var) {
                                owned_aliases
                                    .get_or_insert_with(|| aliases.clone())
                                    .remove(var);
                            }
                        }
                        let active_aliases = owned_aliases.as_ref().unwrap_or(aliases);
                        for &(_, _, step) in &specs {
                            if let Some(step_form) = step {
                                walk_references(
                                    step_form,
                                    &inner,
                                    &inner_macros,
                                    active_aliases,
                                    manifest,
                                    unbound,
                                    doors,
                                    missing_config,
                                    prohibited,
                                );
                            }
                        }
                        if let CoreFormKind::App {
                            callee: test_callee,
                            args: test_args,
                        } = &args[1].kind
                        {
                            walk_references(
                                test_callee,
                                &inner,
                                &inner_macros,
                                active_aliases,
                                manifest,
                                unbound,
                                doors,
                                missing_config,
                                prohibited,
                            );
                            for t_arg in test_args {
                                walk_references(
                                    t_arg,
                                    &inner,
                                    &inner_macros,
                                    active_aliases,
                                    manifest,
                                    unbound,
                                    doors,
                                    missing_config,
                                    prohibited,
                                );
                            }
                        }
                        let body = &args[2..];
                        collect_top_level_defines(body, &mut inner, &mut inner_macros);
                        for expr in body {
                            walk_references(
                                expr,
                                &inner,
                                &inner_macros,
                                active_aliases,
                                manifest,
                                unbound,
                                doors,
                                missing_config,
                                prohibited,
                            );
                        }
                        return;
                    }
                    "case" if unshadowed && !args.is_empty() => {
                        walk_references(
                            &args[0],
                            scope,
                            opaque_macros,
                            aliases,
                            manifest,
                            unbound,
                            doors,
                            missing_config,
                            prohibited,
                        );
                        for clause in args.iter().skip(1) {
                            if let CoreFormKind::App {
                                callee: _,
                                args: c_body,
                            } = &clause.kind
                            {
                                if matches!(
                                    c_body.first().map(|f| &f.kind),
                                    Some(CoreFormKind::Ref { name }) if name == "=>"
                                ) {
                                    for recv in c_body.iter().skip(1) {
                                        walk_references(
                                            recv,
                                            scope,
                                            opaque_macros,
                                            aliases,
                                            manifest,
                                            unbound,
                                            doors,
                                            missing_config,
                                            prohibited,
                                        );
                                    }
                                } else {
                                    let mut inner = scope.clone();
                                    let mut inner_macros = opaque_macros.clone();
                                    collect_top_level_defines(c_body, &mut inner, &mut inner_macros);
                                    for expr in c_body {
                                        walk_references(
                                            expr,
                                            &inner,
                                            &inner_macros,
                                            aliases,
                                            manifest,
                                            unbound,
                                            doors,
                                            missing_config,
                                            prohibited,
                                        );
                                    }
                                }
                            }
                        }
                        return;
                    }
                    "and-let*" | "cut" | "cute" if unshadowed => {
                        walk_references(
                            callee,
                            scope,
                            opaque_macros,
                            aliases,
                            manifest,
                            unbound,
                            doors,
                            missing_config,
                            prohibited,
                        );
                        return;
                    }
                    "define/overridable" if !scope.contains("define/overridable") => {
                        walk_references(
                            callee,
                            scope,
                            opaque_macros,
                            aliases,
                            manifest,
                            unbound,
                            doors,
                            missing_config,
                            prohibited,
                        );
                        // Skip args[0] (binding target name); walk schema & default expressions.
                        for arg in args.iter().skip(1) {
                            walk_references(
                                arg,
                                scope,
                                opaque_macros,
                                aliases,
                                manifest,
                                unbound,
                                doors,
                                missing_config,
                                prohibited,
                            );
                        }
                        return;
                    }
                    "define-syntax" | "define-syntax-rule" | "define-macro" if unshadowed => {
                        walk_references(
                            callee,
                            scope,
                            opaque_macros,
                            aliases,
                            manifest,
                            unbound,
                            doors,
                            missing_config,
                            prohibited,
                        );
                        // Firewall macro rule bodies so pattern variables don't false-positive.
                        return;
                    }
                    "let-syntax" | "letrec-syntax" if unshadowed => {
                        walk_references(
                            callee,
                            scope,
                            opaque_macros,
                            aliases,
                            manifest,
                            unbound,
                            doors,
                            missing_config,
                            prohibited,
                        );
                        let mut inner_macros = opaque_macros.clone();
                        let mut inner_scope = scope.clone();
                        if let Some(bind_list) = args.first() {
                            let mut local_names = BTreeSet::new();
                            extract_let_syntax_names(bind_list, &mut local_names);
                            for mname in local_names {
                                inner_scope.insert(mname.clone());
                                inner_macros.insert(mname);
                            }
                        }
                        let body = if args.len() > 1 { &args[1..] } else { &[] };
                        collect_top_level_defines(body, &mut inner_scope, &mut inner_macros);
                        for expr in body {
                            walk_references(
                                expr,
                                &inner_scope,
                                &inner_macros,
                                aliases,
                                manifest,
                                unbound,
                                doors,
                                missing_config,
                                prohibited,
                            );
                        }
                        return;
                    }
                    "guard" if unshadowed && args.len() >= 2 => {
                        let mut inner = scope.clone();
                        let mut owned_aliases: Option<BTreeMap<String, String>> = None;
                        if let CoreFormKind::App {
                            callee: var_form,
                            args: clauses,
                        } = &args[0].kind
                        {
                            if let CoreFormKind::Ref { name: var_name } = &var_form.kind {
                                inner.insert(var_name.clone());
                                if aliases.contains_key(var_name.as_str()) {
                                    owned_aliases
                                        .get_or_insert_with(|| aliases.clone())
                                        .remove(var_name.as_str());
                                }
                            }
                            let active_aliases = owned_aliases.as_ref().unwrap_or(aliases);
                            for clause in clauses {
                                if let CoreFormKind::App {
                                    callee: test_form,
                                    args: c_body,
                                } = &clause.kind
                                {
                                    let is_else = matches!(
                                        &test_form.kind,
                                        CoreFormKind::Ref { name }
                                            if name == "else" && !inner.contains("else")
                                    );
                                    if !is_else {
                                        walk_references(
                                            test_form,
                                            &inner,
                                            opaque_macros,
                                            active_aliases,
                                            manifest,
                                            unbound,
                                            doors,
                                            missing_config,
                                            prohibited,
                                        );
                                    }
                                    for (idx, expr) in c_body.iter().enumerate() {
                                        let is_arrow = idx == 0
                                            && matches!(
                                                &expr.kind,
                                                CoreFormKind::Ref { name }
                                                    if name == "=>" && !inner.contains("=>")
                                            );
                                        if !is_arrow {
                                            walk_references(
                                                expr,
                                                &inner,
                                                opaque_macros,
                                                active_aliases,
                                                manifest,
                                                unbound,
                                                doors,
                                                missing_config,
                                                prohibited,
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        for body_expr in args.iter().skip(1) {
                            walk_references(
                                body_expr,
                                scope,
                                opaque_macros,
                                aliases,
                                manifest,
                                unbound,
                                doors,
                                missing_config,
                                prohibited,
                            );
                        }
                        return;
                    }
                    "try" if unshadowed => {
                        walk_references(
                            callee,
                            scope,
                            opaque_macros,
                            aliases,
                            manifest,
                            unbound,
                            doors,
                            missing_config,
                            prohibited,
                        );
                        if let Some(body_form) = args.first() {
                            walk_references(
                                body_form,
                                scope,
                                opaque_macros,
                                aliases,
                                manifest,
                                unbound,
                                doors,
                                missing_config,
                                prohibited,
                            );
                        }
                        for clause in args.iter().skip(1) {
                            if let CoreFormKind::App {
                                callee: c_callee,
                                args: c_args,
                            } = &clause.kind
                                && let CoreFormKind::Ref { name: marker } = &c_callee.kind
                                && !scope.contains(marker.as_str())
                            {
                                if marker == "catch" {
                                    let mut inner = scope.clone();
                                    let mut inner_macros = opaque_macros.clone();
                                    let mut owned_aliases: Option<BTreeMap<String, String>> = None;
                                    if let Some(var_spec) = c_args.first() {
                                        let var_name = match &var_spec.kind {
                                            CoreFormKind::Ref { name } => Some(name.as_str()),
                                            CoreFormKind::App {
                                                callee: inner_callee,
                                                args: inner_args,
                                            } if inner_args.is_empty() => {
                                                if let CoreFormKind::Ref { name } =
                                                    &inner_callee.kind
                                                {
                                                    Some(name.as_str())
                                                } else {
                                                    None
                                                }
                                            }
                                            _ => None,
                                        };
                                        if let Some(v) = var_name {
                                            inner.insert(v.to_string());
                                            if aliases.contains_key(v) {
                                                owned_aliases
                                                    .get_or_insert_with(|| aliases.clone())
                                                    .remove(v);
                                            }
                                        }
                                    }
                                    let handlers = if c_args.len() > 1 {
                                        &c_args[1..]
                                    } else {
                                        &[]
                                    };
                                    collect_top_level_defines(
                                        handlers,
                                        &mut inner,
                                        &mut inner_macros,
                                    );
                                    let active_aliases = owned_aliases.as_ref().unwrap_or(aliases);
                                    for h in handlers {
                                        walk_references(
                                            h,
                                            &inner,
                                            &inner_macros,
                                            active_aliases,
                                            manifest,
                                            unbound,
                                            doors,
                                            missing_config,
                                            prohibited,
                                        );
                                    }
                                    continue;
                                } else if marker == "finally" {
                                    let mut inner = scope.clone();
                                    let mut inner_macros = opaque_macros.clone();
                                    collect_top_level_defines(
                                        c_args,
                                        &mut inner,
                                        &mut inner_macros,
                                    );
                                    for f in c_args {
                                        walk_references(
                                            f,
                                            &inner,
                                            &inner_macros,
                                            aliases,
                                            manifest,
                                            unbound,
                                            doors,
                                            missing_config,
                                            prohibited,
                                        );
                                    }
                                    continue;
                                }
                            }
                            walk_references(
                                clause,
                                scope,
                                opaque_macros,
                                aliases,
                                manifest,
                                unbound,
                                doors,
                                missing_config,
                                prohibited,
                            );
                        }
                        return;
                    }
                    _ if opaque_macros.contains(head.as_str()) => {
                        walk_references(
                            callee,
                            scope,
                            opaque_macros,
                            aliases,
                            manifest,
                            unbound,
                            doors,
                            missing_config,
                            prohibited,
                        );
                        return;
                    }
                    _ => {}
                }
            }
            walk_references(
                callee,
                scope,
                opaque_macros,
                aliases,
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
                    opaque_macros,
                    aliases,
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
                    opaque_macros,
                    aliases,
                    manifest,
                    unbound,
                    doors,
                    missing_config,
                    prohibited,
                );
                walk_references(
                    &e.value,
                    scope,
                    opaque_macros,
                    aliases,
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
                    opaque_macros,
                    aliases,
                    manifest,
                    unbound,
                    doors,
                    missing_config,
                    prohibited,
                );
            }
        }
        CoreFormKind::Require { .. } => {
            if !scope.contains("require")
                && let Some(sym) = manifest.lookup("require")
                && let Some(door) = &sym.door
            {
                let site = SiteRef {
                    symbol: "require".to_string(),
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
                        .entry("require".to_string())
                        .or_insert_with(|| (door.clone(), Vec::new()))
                        .1
                        .push(site);
                }
            }
        }
        CoreFormKind::Quote { .. } | CoreFormKind::Lit { .. } => {}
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
