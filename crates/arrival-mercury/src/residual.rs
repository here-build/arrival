use arrival_semantic_model::NodeId;
use arrival_syntax::Span;
use serde::{Deserialize, Serialize};

/// Bidirectional mapping between a source Scheme node and its emitted UTF-16 span.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WitnessEntry {
    pub node_id: NodeId,
    pub source_span: Span,
    pub emitted_span: Span,
}

/// Source identity carried by an emitted residual node for single-pass witness recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceOrigin {
    pub node_id: NodeId,
    pub source_span: Span,
}

/// Pure-data literal values supported by the TypeScript residual printer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum ResidualLit {
    Bool(bool),
    Number(String),
    String(String),
    Null,
    Undefined,
}

/// Destructuring/binding pattern for declarations, arrows, and TCO reassignment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Pattern {
    Binding(String),
    ArrayPattern(Vec<Pattern>),
    RestBinding(String),
}

/// One segment inside a JavaScript template literal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum TemplatePart {
    Text(String),
    Expr(Box<ResidualExpr>),
}

/// One property entry inside an object literal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectEntry {
    pub key: ObjectKey,
    pub value: ResidualExpr,
}

/// Property key shape inside an object literal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum ObjectKey {
    Ident(String),
    String(String),
    Computed(Box<ResidualExpr>),
}

/// Residual expression/statement node paired with its optional Scheme source origin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResidualExpr {
    pub kind: Residual,
    #[serde(skip)]
    pub origin: Option<SourceOrigin>,
}

impl ResidualExpr {
    pub fn plain(kind: Residual) -> Self {
        Self { kind, origin: None }
    }

    pub fn with_origin(kind: Residual, node_id: NodeId, source_span: Span) -> Self {
        Self {
            kind,
            origin: Some(SourceOrigin {
                node_id,
                source_span,
            }),
        }
    }

    pub fn ref_name(name: impl Into<String>) -> Self {
        Self::plain(Residual::Ref(name.into()))
    }

    pub fn runtime_ref(symbol: impl Into<String>) -> Self {
        Self::plain(Residual::RuntimeRef(symbol.into()))
    }

    pub fn lit_num(n: impl Into<String>) -> Self {
        Self::plain(Residual::Lit(ResidualLit::Number(n.into())))
    }

    pub fn lit_str(s: impl Into<String>) -> Self {
        Self::plain(Residual::Lit(ResidualLit::String(s.into())))
    }

    pub fn lit_bool(b: bool) -> Self {
        Self::plain(Residual::Lit(ResidualLit::Bool(b)))
    }

    pub fn lit_undefined() -> Self {
        Self::plain(Residual::Lit(ResidualLit::Undefined))
    }

    pub fn is_stmt(&self) -> bool {
        self.kind.is_stmt()
    }
}

impl From<Residual> for ResidualExpr {
    fn from(kind: Residual) -> Self {
        Self::plain(kind)
    }
}

/// Mercury Residual expression/statement algebra (constitution §3.4).
///
/// Contains no raw-text escape hatch; every identifier is a `Ref` or `RuntimeRef`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Residual {
    Ref(String),
    RuntimeRef(String),
    Lit(ResidualLit),
    Template(Vec<TemplatePart>),
    Call {
        callee: Box<ResidualExpr>,
        args: Vec<ResidualExpr>,
    },
    New {
        callee: Box<ResidualExpr>,
        args: Vec<ResidualExpr>,
    },
    Method {
        receiver: Box<ResidualExpr>,
        name: String,
        args: Vec<ResidualExpr>,
    },
    Index {
        target: Box<ResidualExpr>,
        index: Box<ResidualExpr>,
    },
    Member {
        target: Box<ResidualExpr>,
        name: String,
    },
    Bin {
        op: String,
        left: Box<ResidualExpr>,
        right: Box<ResidualExpr>,
    },
    Un {
        op: String,
        operand: Box<ResidualExpr>,
    },
    Cond {
        test: Box<ResidualExpr>,
        consequent: Box<ResidualExpr>,
        alternate: Box<ResidualExpr>,
    },
    Arrow {
        params: Vec<Pattern>,
        body: Box<ResidualExpr>,
        is_async: bool,
    },
    ArrayLit(Vec<ResidualExpr>),
    ObjectLit(Vec<ObjectEntry>),
    Spread(Box<ResidualExpr>),
    Await(Box<ResidualExpr>),
    Block(Vec<ResidualExpr>),
    Const {
        pattern: Pattern,
        init: Box<ResidualExpr>,
    },
    Let {
        pattern: Pattern,
        init: Box<ResidualExpr>,
    },
    Assign {
        pattern: Pattern,
        value: Box<ResidualExpr>,
    },
    Return(Box<ResidualExpr>),
    IfStmt {
        test: Box<ResidualExpr>,
        consequent: Vec<ResidualExpr>,
        alternate: Option<Vec<ResidualExpr>>,
    },
    While {
        test: Box<ResidualExpr>,
        body: Vec<ResidualExpr>,
    },
    ForOf {
        pattern: Pattern,
        iterable: Box<ResidualExpr>,
        body: Vec<ResidualExpr>,
    },
    Continue,
    Throw(Box<ResidualExpr>),
    Comment {
        text: String,
        inner: Box<ResidualExpr>,
    },
    Annotated {
        expr: Box<ResidualExpr>,
        ts_type: String,
    },
}

impl Residual {
    pub fn is_stmt(&self) -> bool {
        matches!(
            self,
            Self::Const { .. }
                | Self::Let { .. }
                | Self::Assign { .. }
                | Self::Return(_)
                | Self::IfStmt { .. }
                | Self::While { .. }
                | Self::ForOf { .. }
                | Self::Continue
                | Self::Throw(_)
                | Self::Block(_)
        )
    }
}

/// Module-level declaration framing a `CompilationUnit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Decl {
    Import {
        specifier: String,
        named: Vec<String>,
        namespace: Option<String>,
    },
    ConstDecl {
        name: String,
        init: ResidualExpr,
        ts_type: Option<String>,
        #[serde(skip)]
        origin: Option<SourceOrigin>,
    },
    FnDecl {
        name: String,
        params: Vec<Pattern>,
        body: Vec<ResidualExpr>,
        is_async: bool,
        return_type: Option<String>,
        #[serde(skip)]
        origin: Option<SourceOrigin>,
    },
    Export {
        decl: Box<Decl>,
    },
    ExprStmt {
        expr: ResidualExpr,
        #[serde(skip)]
        origin: Option<SourceOrigin>,
    },
}

/// Complete module artifact handed to the deterministic TypeScript printer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompilationUnit {
    pub decls: Vec<Decl>,
}

/// Deterministic, human-grade TypeScript pretty-printer (single top-down pass).
pub fn render_unit(unit: &CompilationUnit) -> String {
    render_unit_with_witness(unit).0
}

/// Prints `unit` while recording exact emitted UTF-16 spans for every originated node.
pub fn render_unit_with_witness(unit: &CompilationUnit) -> (String, Vec<WitnessEntry>) {
    let mut p = Printer::new();
    let mut prev_was_import = false;
    for (idx, decl) in unit.decls.iter().enumerate() {
        let is_import = matches!(decl, Decl::Import { .. });
        if idx > 0 {
            if is_import && prev_was_import {
                p.push_newline();
            } else {
                p.push_newline();
                p.push_newline();
            }
        }
        p.write_decl(decl);
        prev_was_import = is_import;
    }
    if !unit.decls.is_empty() {
        p.push_newline();
    }
    (p.out, p.witness_map)
}

/// Formats a single import declaration identically to the unit printer.
pub fn format_import_decl(specifier: &str, named: &[String], namespace: Option<&str>) -> String {
    let mut p = Printer::new();
    p.write_import(specifier, named, namespace);
    p.out
}

const PREC_LOWEST: u8 = 0;
const PREC_ASSIGN: u8 = 1;
const PREC_COND: u8 = 2;
const PREC_OR: u8 = 3;
const PREC_AND: u8 = 4;
const PREC_EQ: u8 = 5;
const PREC_REL: u8 = 6;
const PREC_ADD: u8 = 7;
const PREC_MUL: u8 = 8;
const PREC_UNARY: u8 = 9;
const PREC_CALL: u8 = 10;
const PREC_ATOM: u8 = 11;

struct Printer {
    out: String,
    utf16_len: u32,
    indent: usize,
    witness_map: Vec<WitnessEntry>,
}

impl Printer {
    fn new() -> Self {
        Self {
            out: String::new(),
            utf16_len: 0,
            indent: 0,
            witness_map: Vec::new(),
        }
    }

    fn push_str(&mut self, s: &str) {
        self.out.push_str(s);
        for ch in s.chars() {
            self.utf16_len = self.utf16_len.saturating_add(ch.len_utf16() as u32);
        }
    }

    fn push_char(&mut self, ch: char) {
        self.out.push(ch);
        self.utf16_len = self.utf16_len.saturating_add(ch.len_utf16() as u32);
    }

    fn push_newline(&mut self) {
        self.push_char('\n');
    }

    fn push_indent(&mut self) {
        for _ in 0..self.indent {
            self.push_str("  ");
        }
    }

    fn record_origin(&mut self, origin: Option<SourceOrigin>, start: u32) {
        if let Some(o) = origin {
            self.witness_map.push(WitnessEntry {
                node_id: o.node_id,
                source_span: o.source_span,
                emitted_span: [start, self.utf16_len],
            });
        }
    }

    fn write_decl(&mut self, decl: &Decl) {
        match decl {
            Decl::Import {
                specifier,
                named,
                namespace,
            } => self.write_import(specifier, named, namespace.as_deref()),
            Decl::ConstDecl {
                name,
                init,
                ts_type,
                origin,
            } => {
                let start = self.utf16_len;
                self.push_str("const ");
                self.push_str(name);
                if let Some(ty) = ts_type {
                    self.push_str(": ");
                    self.push_str(ty);
                }
                self.push_str(" = ");
                self.write_expr(init, PREC_LOWEST);
                self.push_char(';');
                self.record_origin(*origin, start);
            }
            Decl::FnDecl {
                name,
                params,
                body,
                is_async,
                return_type,
                origin,
            } => {
                let start = self.utf16_len;
                if *is_async {
                    self.push_str("async ");
                }
                self.push_str("function ");
                self.push_str(name);
                self.push_char('(');
                self.write_params(params);
                self.push_char(')');
                if let Some(ret) = return_type {
                    self.push_str(": ");
                    self.push_str(ret);
                }
                self.push_str(" {");
                if body.is_empty() {
                    self.push_char('}');
                } else {
                    self.push_newline();
                    self.indent += 1;
                    self.write_stmts(body);
                    self.indent -= 1;
                    self.push_indent();
                    self.push_char('}');
                }
                self.record_origin(*origin, start);
            }
            Decl::Export { decl } => {
                self.push_str("export ");
                self.write_decl(decl);
            }
            Decl::ExprStmt { expr, origin } => {
                let start = self.utf16_len;
                self.write_stmt(expr);
                self.record_origin(*origin, start);
            }
        }
    }

    fn write_import(&mut self, specifier: &str, named: &[String], namespace: Option<&str>) {
        self.push_str("import ");
        if let Some(ns) = namespace {
            self.push_str("* as ");
            self.push_str(ns);
            self.push_str(" from ");
        } else if !named.is_empty() {
            self.push_str("{ ");
            for (i, name) in named.iter().enumerate() {
                if i > 0 {
                    self.push_str(", ");
                }
                self.push_str(name);
            }
            self.push_str(" } from ");
        }
        self.write_js_string(specifier);
        self.push_char(';');
    }

    fn write_params(&mut self, params: &[Pattern]) {
        for (i, param) in params.iter().enumerate() {
            if i > 0 {
                self.push_str(", ");
            }
            self.write_pattern(param);
        }
    }

    fn write_pattern(&mut self, pat: &Pattern) {
        match pat {
            Pattern::Binding(name) => self.push_str(name),
            Pattern::ArrayPattern(items) => {
                self.push_char('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        self.push_str(", ");
                    }
                    self.write_pattern(item);
                }
                self.push_char(']');
            }
            Pattern::RestBinding(name) => {
                self.push_str("...");
                self.push_str(name);
            }
        }
    }

    fn write_stmts(&mut self, stmts: &[ResidualExpr]) {
        for stmt in stmts {
            self.push_indent();
            self.write_stmt(stmt);
            self.push_newline();
        }
    }

    fn write_stmt(&mut self, expr: &ResidualExpr) {
        let start = self.utf16_len;
        match &expr.kind {
            Residual::Const { pattern, init } => {
                self.push_str("const ");
                self.write_pattern(pattern);
                self.push_str(" = ");
                self.write_expr(init, PREC_LOWEST);
                self.push_char(';');
            }
            Residual::Let { pattern, init } => {
                self.push_str("let ");
                self.write_pattern(pattern);
                self.push_str(" = ");
                self.write_expr(init, PREC_LOWEST);
                self.push_char(';');
            }
            Residual::Assign { pattern, value } => {
                self.write_pattern(pattern);
                self.push_str(" = ");
                self.write_expr(value, PREC_LOWEST);
                self.push_char(';');
            }
            Residual::Return(value) => {
                self.push_str("return ");
                self.write_expr(value, PREC_LOWEST);
                self.push_char(';');
            }
            Residual::IfStmt {
                test,
                consequent,
                alternate,
            } => {
                self.push_str("if (");
                self.write_expr(test, PREC_LOWEST);
                self.push_str(") {");
                if consequent.is_empty() {
                    self.push_char('}');
                } else {
                    self.push_newline();
                    self.indent += 1;
                    self.write_stmts(consequent);
                    self.indent -= 1;
                    self.push_indent();
                    self.push_char('}');
                }
                if let Some(alt) = alternate {
                    self.push_str(" else {");
                    if alt.is_empty() {
                        self.push_char('}');
                    } else {
                        self.push_newline();
                        self.indent += 1;
                        self.write_stmts(alt);
                        self.indent -= 1;
                        self.push_indent();
                        self.push_char('}');
                    }
                }
            }
            Residual::While { test, body } => {
                self.push_str("while (");
                self.write_expr(test, PREC_LOWEST);
                self.push_str(") {");
                if body.is_empty() {
                    self.push_char('}');
                } else {
                    self.push_newline();
                    self.indent += 1;
                    self.write_stmts(body);
                    self.indent -= 1;
                    self.push_indent();
                    self.push_char('}');
                }
            }
            Residual::ForOf {
                pattern,
                iterable,
                body,
            } => {
                self.push_str("for (const ");
                self.write_pattern(pattern);
                self.push_str(" of ");
                self.write_expr(iterable, PREC_LOWEST);
                self.push_str(") {");
                if body.is_empty() {
                    self.push_char('}');
                } else {
                    self.push_newline();
                    self.indent += 1;
                    self.write_stmts(body);
                    self.indent -= 1;
                    self.push_indent();
                    self.push_char('}');
                }
            }
            Residual::Continue => self.push_str("continue;"),
            Residual::Throw(value) => {
                self.push_str("throw ");
                self.write_expr(value, PREC_LOWEST);
                self.push_char(';');
            }
            Residual::Block(stmts) => {
                self.push_char('{');
                if !stmts.is_empty() {
                    self.push_newline();
                    self.indent += 1;
                    self.write_stmts(stmts);
                    self.indent -= 1;
                    self.push_indent();
                }
                self.push_char('}');
            }
            Residual::Comment { text, inner } => {
                self.push_str("/* ");
                self.push_str(&text.replace("*/", "* /"));
                self.push_str(" */ ");
                self.write_stmt(inner);
            }
            _ => {
                let needs_parens = matches!(expr.kind, Residual::ObjectLit(_));
                if needs_parens {
                    self.push_char('(');
                }
                self.write_expr(expr, PREC_LOWEST);
                if needs_parens {
                    self.push_char(')');
                }
                self.push_char(';');
            }
        }
        self.record_origin(expr.origin, start);
    }

    fn write_expr(&mut self, expr: &ResidualExpr, parent_prec: u8) {
        let start = self.utf16_len;
        let my_prec = expr_prec(&expr.kind);
        let wrap = my_prec < parent_prec;
        if wrap {
            self.push_char('(');
        }
        match &expr.kind {
            Residual::Ref(name) | Residual::RuntimeRef(name) => self.push_str(name),
            Residual::Lit(lit) => self.write_lit(lit),
            Residual::Template(parts) => {
                self.push_char('`');
                for part in parts {
                    match part {
                        TemplatePart::Text(text) => self.write_template_text(text),
                        TemplatePart::Expr(inner) => {
                            self.push_str("${");
                            self.write_expr(inner, PREC_LOWEST);
                            self.push_char('}');
                        }
                    }
                }
                self.push_char('`');
            }
            Residual::Call { callee, args } => {
                let callee_wrap = matches!(callee.kind, Residual::Arrow { .. });
                if callee_wrap {
                    self.push_char('(');
                }
                self.write_expr(callee, PREC_CALL);
                if callee_wrap {
                    self.push_char(')');
                }
                self.push_char('(');
                self.write_expr_list(args);
                self.push_char(')');
            }
            Residual::New { callee, args } => {
                self.push_str("new ");
                self.write_expr(callee, PREC_CALL);
                self.push_char('(');
                self.write_expr_list(args);
                self.push_char(')');
            }
            Residual::Method {
                receiver,
                name,
                args,
            } => {
                self.write_receiver(receiver);
                self.push_char('.');
                self.push_str(name);
                self.push_char('(');
                self.write_expr_list(args);
                self.push_char(')');
            }
            Residual::Index { target, index } => {
                self.write_receiver(target);
                self.push_char('[');
                self.write_expr(index, PREC_LOWEST);
                self.push_char(']');
            }
            Residual::Member { target, name } => {
                self.write_receiver(target);
                self.push_char('.');
                self.push_str(name);
            }
            Residual::Bin { op, left, right } => {
                let prec = bin_prec(op);
                // ECMAScript forbids mixing `??` with `||`/`&&` without parentheses.
                let wrap_left_coalesce = matches!(
                    (op.as_str(), &left.kind),
                    ("??", Residual::Bin { op: c, .. }) if c == "||" || c == "&&"
                ) || matches!(
                    (op.as_str(), &left.kind),
                    ("||" | "&&", Residual::Bin { op: c, .. }) if c == "??"
                );
                let wrap_right_coalesce = matches!(
                    (op.as_str(), &right.kind),
                    ("??", Residual::Bin { op: c, .. }) if c == "||" || c == "&&"
                ) || matches!(
                    (op.as_str(), &right.kind),
                    ("||" | "&&", Residual::Bin { op: c, .. }) if c == "??"
                );
                if wrap_left_coalesce {
                    self.push_char('(');
                    self.write_expr(left, PREC_LOWEST);
                    self.push_char(')');
                } else {
                    self.write_expr(left, prec);
                }
                self.push_char(' ');
                self.push_str(op);
                self.push_char(' ');
                if wrap_right_coalesce {
                    self.push_char('(');
                    self.write_expr(right, PREC_LOWEST);
                    self.push_char(')');
                } else {
                    // Right-child bumps precedence by 1 so `(a - (b - c))` stays parenthesized.
                    self.write_expr(right, prec.saturating_add(1));
                }
            }
            Residual::Un { op, operand } => {
                self.push_str(op);
                if op.chars().all(|c| c.is_ascii_alphabetic()) {
                    self.push_char(' ');
                }
                // Prevent `--5` / `--x` / `++x` prefix operator ambiguity or JS SyntaxError.
                let needs_sign_wrap = match (op.as_str(), &operand.kind) {
                    ("-", Residual::Un { op: inner, .. }) if inner == "-" => true,
                    ("+", Residual::Un { op: inner, .. }) if inner == "+" => true,
                    ("-", Residual::Lit(ResidualLit::Number(n))) if n.starts_with('-') => true,
                    ("+", Residual::Lit(ResidualLit::Number(n))) if n.starts_with('+') => true,
                    _ => false,
                };
                if needs_sign_wrap {
                    self.push_char('(');
                    self.write_expr(operand, PREC_LOWEST);
                    self.push_char(')');
                } else {
                    self.write_expr(operand, PREC_UNARY);
                }
            }
            Residual::Cond {
                test,
                consequent,
                alternate,
            } => {
                self.write_expr(test, PREC_COND.saturating_add(1));
                self.push_str(" ? ");
                self.write_expr(consequent, PREC_COND);
                self.push_str(" : ");
                self.write_expr(alternate, PREC_COND);
            }
            Residual::Arrow {
                params,
                body,
                is_async,
            } => {
                if *is_async {
                    self.push_str("async ");
                }
                self.push_char('(');
                self.write_params(params);
                self.push_str(") => ");
                match &body.kind {
                    Residual::Block(stmts) => {
                        self.push_char('{');
                        if !stmts.is_empty() {
                            self.push_newline();
                            self.indent += 1;
                            self.write_stmts(stmts);
                            self.indent -= 1;
                            self.push_indent();
                        }
                        self.push_char('}');
                    }
                    Residual::ObjectLit(_) => {
                        self.push_char('(');
                        self.write_expr(body, PREC_LOWEST);
                        self.push_char(')');
                    }
                    _ => self.write_expr(body, PREC_ASSIGN),
                }
            }
            Residual::ArrayLit(items) => {
                self.push_char('[');
                self.write_expr_list(items);
                self.push_char(']');
            }
            Residual::ObjectLit(entries) => {
                if entries.is_empty() {
                    self.push_str("{}");
                } else {
                    self.push_str("{ ");
                    for (i, entry) in entries.iter().enumerate() {
                        if i > 0 {
                            self.push_str(", ");
                        }
                        match &entry.key {
                            ObjectKey::Ident(k) => self.push_str(k),
                            ObjectKey::String(s) => self.write_js_string(s),
                            ObjectKey::Computed(e) => {
                                self.push_char('[');
                                self.write_expr(e, PREC_LOWEST);
                                self.push_char(']');
                            }
                        }
                        self.push_str(": ");
                        self.write_expr(&entry.value, PREC_LOWEST);
                    }
                    self.push_str(" }");
                }
            }
            Residual::Spread(inner) => {
                self.push_str("...");
                self.write_expr(inner, PREC_ASSIGN);
            }
            Residual::Await(inner) => {
                self.push_str("await ");
                self.write_expr(inner, PREC_UNARY);
            }
            Residual::Block(stmts) => {
                self.push_str("(() => {");
                if !stmts.is_empty() {
                    self.push_newline();
                    self.indent += 1;
                    self.write_stmts(stmts);
                    self.indent -= 1;
                    self.push_indent();
                }
                self.push_str("})()");
            }
            Residual::Throw(value) => {
                self.push_str("(() => { throw ");
                self.write_expr(value, PREC_LOWEST);
                self.push_str("; })()");
            }
            Residual::Comment { text, inner } => {
                self.push_str("/* ");
                self.push_str(&text.replace("*/", "* /"));
                self.push_str(" */ ");
                self.write_expr(inner, parent_prec);
            }
            Residual::Annotated { expr, ts_type } => {
                self.write_expr(expr, PREC_LOWEST);
                self.push_str(" as ");
                self.push_str(ts_type);
            }
            Residual::Const { .. }
            | Residual::Let { .. }
            | Residual::Assign { .. }
            | Residual::Return(_)
            | Residual::IfStmt { .. }
            | Residual::While { .. }
            | Residual::ForOf { .. }
            | Residual::Continue => {
                self.push_str("(() => { ");
                self.write_stmt(expr);
                self.push_str(" })()");
            }
        }
        if wrap {
            self.push_char(')');
        }
        self.record_origin(expr.origin, start);
    }

    fn write_receiver(&mut self, expr: &ResidualExpr) {
        let wrap = matches!(
            expr.kind,
            Residual::Arrow { .. }
                | Residual::Await(_)
                | Residual::Bin { .. }
                | Residual::Un { .. }
                | Residual::Cond { .. }
                | Residual::Annotated { .. }
                | Residual::Lit(ResidualLit::Number(_))
        );
        if wrap {
            self.push_char('(');
            self.write_expr(expr, PREC_LOWEST);
            self.push_char(')');
        } else {
            self.write_expr(expr, PREC_CALL);
        }
    }

    fn write_expr_list(&mut self, items: &[ResidualExpr]) {
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                self.push_str(", ");
            }
            self.write_expr(item, PREC_LOWEST);
        }
    }

    fn write_lit(&mut self, lit: &ResidualLit) {
        match lit {
            ResidualLit::Bool(true) => self.push_str("true"),
            ResidualLit::Bool(false) => self.push_str("false"),
            ResidualLit::Number(n) => self.push_str(n),
            ResidualLit::String(s) => self.write_js_string(s),
            ResidualLit::Null => self.push_str("null"),
            ResidualLit::Undefined => self.push_str("undefined"),
        }
    }

    fn write_js_string(&mut self, s: &str) {
        self.push_char('"');
        for ch in s.chars() {
            match ch {
                '\\' => self.push_str("\\\\"),
                '"' => self.push_str("\\\""),
                '\n' => self.push_str("\\n"),
                '\r' => self.push_str("\\r"),
                '\t' => self.push_str("\\t"),
                '\0' => self.push_str("\\0"),
                c if (c as u32) < 0x20 => {
                    self.push_str(&format!("\\u{:04x}", c as u32));
                }
                c => self.push_char(c),
            }
        }
        self.push_char('"');
    }

    fn write_template_text(&mut self, s: &str) {
        for ch in s.chars() {
            match ch {
                '\\' => self.push_str("\\\\"),
                '`' => self.push_str("\\`"),
                '$' => self.push_str("\\$"),
                c => self.push_char(c),
            }
        }
    }
}

fn expr_prec(r: &Residual) -> u8 {
    match r {
        Residual::Assign { .. }
        | Residual::Arrow { .. }
        | Residual::Annotated { .. } => PREC_ASSIGN,
        Residual::Cond { .. } => PREC_COND,
        Residual::Bin { op, .. } => bin_prec(op),
        Residual::Un { .. } | Residual::Await(_) => PREC_UNARY,
        Residual::Call { .. }
        | Residual::New { .. }
        | Residual::Method { .. }
        | Residual::Index { .. }
        | Residual::Member { .. } => PREC_CALL,
        Residual::Ref(_)
        | Residual::RuntimeRef(_)
        | Residual::Lit(_)
        | Residual::Template(_)
        | Residual::ArrayLit(_)
        | Residual::ObjectLit(_)
        | Residual::Block(_)
        | Residual::Throw(_)
        | Residual::Comment { .. }
        | Residual::Spread(_)
        | Residual::Const { .. }
        | Residual::Let { .. }
        | Residual::Return(_)
        | Residual::IfStmt { .. }
        | Residual::While { .. }
        | Residual::ForOf { .. }
        | Residual::Continue => PREC_ATOM,
    }
}

fn bin_prec(op: &str) -> u8 {
    match op {
        "||" | "??" => PREC_OR,
        "&&" => PREC_AND,
        "===" | "!==" | "==" | "!=" => PREC_EQ,
        "<" | ">" | "<=" | ">=" | "in" | "instanceof" => PREC_REL,
        "+" | "-" => PREC_ADD,
        "*" | "/" | "%" | "**" => PREC_MUL,
        _ => PREC_REL,
    }
}
