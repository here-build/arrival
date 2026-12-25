use crate::manifest::DoorCategory;
use arrival_syntax::{
    ListNode, ListOpen, Node, NormalizePolyglotOptions, Span, normalize_polyglot_scheme,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::hash::{Hash, Hasher};

/// Stable node identifier within a `CoreProgram`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct NodeId(pub u32);

/// Self-evaluating literal values preserved in `CoreForm`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "kebab-case")]
pub enum Literal {
    Bool(bool),
    Number(String),
    String(String),
    Char(String),
    Keyword(String),
    Nil,
}

/// Formal parameter list for `define` functions and `lambda`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParamList {
    pub params: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rest: Option<String>,
}

impl ParamList {
    pub fn empty() -> Self {
        Self {
            params: Vec::new(),
            rest: None,
        }
    }

    pub fn contains(&self, name: &str) -> bool {
        self.params.iter().any(|p| p == name) || self.rest.as_deref() == Some(name)
    }

    pub fn iter_names(&self) -> impl Iterator<Item = &str> {
        self.params
            .iter()
            .map(String::as_str)
            .chain(self.rest.as_deref())
    }
}

/// Let binding variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LetKind {
    Let,
    LetStar,
    LetRec,
    LetRecStar,
}

/// Single `(name value)` binding entry inside `let` or `named-let`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    pub name: String,
    pub value: CoreForm,
    pub span: Span,
}

impl Hash for Binding {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // Span-insensitive so editing earlier top-level forms preserves QueryDb cache hits.
        self.name.hash(state);
        self.value.hash(state);
    }
}

/// Single key/value pair inside a `dict` literal expression.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DictEntry {
    pub key: CoreForm,
    pub value: CoreForm,
}

/// Classified CoreForm node kind (no mutation node; prohibited dynamics classify as `Door`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum CoreFormKind {
    Define {
        name: String,
        value: Box<CoreForm>,
    },
    DefineFn {
        name: String,
        params: ParamList,
        body: Vec<CoreForm>,
    },
    Lambda {
        params: ParamList,
        body: Vec<CoreForm>,
    },
    If {
        cond: Box<CoreForm>,
        then_branch: Box<CoreForm>,
        #[serde(skip_serializing_if = "Option::is_none")]
        else_branch: Option<Box<CoreForm>>,
    },
    And {
        args: Vec<CoreForm>,
    },
    Or {
        args: Vec<CoreForm>,
    },
    Let {
        let_kind: LetKind,
        bindings: Vec<Binding>,
        body: Vec<CoreForm>,
    },
    NamedLet {
        name: String,
        bindings: Vec<Binding>,
        body: Vec<CoreForm>,
    },
    Begin {
        body: Vec<CoreForm>,
    },
    Quote {
        datum: String,
        is_quasiquote: bool,
    },
    App {
        callee: Box<CoreForm>,
        args: Vec<CoreForm>,
    },
    Ref {
        name: String,
    },
    Lit {
        value: Literal,
    },
    Dict {
        entries: Vec<DictEntry>,
    },
    Vector {
        items: Vec<CoreForm>,
    },
    Require {
        spec: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
    },
    Door {
        category: DoorCategory,
        reason: String,
    },
}

/// Immutable CoreForm IR node carrying stable `NodeId` and UTF-16 `Span`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreForm {
    pub id: NodeId,
    pub span: Span,
    #[serde(flatten)]
    pub kind: CoreFormKind,
}

/// Span-insensitive, ID-insensitive structural hash so editing an earlier top-level
/// form does not invalidate unchanged later forms whose source offsets shifted.
impl Hash for CoreForm {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.kind.hash(state);
    }
}

impl CoreForm {
    /// Returns the top-level defined identifier if this form is `Define` or `DefineFn`.
    pub fn define_name(&self) -> Option<&str> {
        match &self.kind {
            CoreFormKind::Define { name, .. } | CoreFormKind::DefineFn { name, .. } => {
                Some(name.as_str())
            }
            _ => None,
        }
    }

    /// Walks this form and every descendant in pre-order.
    pub fn visit(&self, f: &mut impl FnMut(&CoreForm)) {
        f(self);
        match &self.kind {
            CoreFormKind::Define { value, .. } => value.visit(f),
            CoreFormKind::DefineFn { body, .. }
            | CoreFormKind::Lambda { body, .. }
            | CoreFormKind::Begin { body } => {
                for expr in body {
                    expr.visit(f);
                }
            }
            CoreFormKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                cond.visit(f);
                then_branch.visit(f);
                if let Some(el) = else_branch {
                    el.visit(f);
                }
            }
            CoreFormKind::And { args } | CoreFormKind::Or { args } => {
                for arg in args {
                    arg.visit(f);
                }
            }
            CoreFormKind::Let { bindings, body, .. }
            | CoreFormKind::NamedLet { bindings, body, .. } => {
                for b in bindings {
                    b.value.visit(f);
                }
                for expr in body {
                    expr.visit(f);
                }
            }
            CoreFormKind::App { callee, args } => {
                callee.visit(f);
                for arg in args {
                    arg.visit(f);
                }
            }
            CoreFormKind::Dict { entries } => {
                for entry in entries {
                    entry.key.visit(f);
                    entry.value.visit(f);
                }
            }
            CoreFormKind::Vector { items } => {
                for item in items {
                    item.visit(f);
                }
            }
            CoreFormKind::Quote { .. }
            | CoreFormKind::Ref { .. }
            | CoreFormKind::Lit { .. }
            | CoreFormKind::Require { .. }
            | CoreFormKind::Door { .. } => {}
        }
    }

    /// Finds a descendant node by `NodeId`.
    pub fn find(&self, target: NodeId) -> Option<&CoreForm> {
        if self.id == target {
            return Some(self);
        }
        match &self.kind {
            CoreFormKind::Define { value, .. } => value.find(target),
            CoreFormKind::DefineFn { body, .. }
            | CoreFormKind::Lambda { body, .. }
            | CoreFormKind::Begin { body } => body.iter().find_map(|e| e.find(target)),
            CoreFormKind::If {
                cond,
                then_branch,
                else_branch,
            } => cond
                .find(target)
                .or_else(|| then_branch.find(target))
                .or_else(|| else_branch.as_deref().and_then(|e| e.find(target))),
            CoreFormKind::And { args } | CoreFormKind::Or { args } => {
                args.iter().find_map(|e| e.find(target))
            }
            CoreFormKind::Let { bindings, body, .. }
            | CoreFormKind::NamedLet { bindings, body, .. } => bindings
                .iter()
                .find_map(|b| b.value.find(target))
                .or_else(|| body.iter().find_map(|e| e.find(target))),
            CoreFormKind::App { callee, args } => callee
                .find(target)
                .or_else(|| args.iter().find_map(|e| e.find(target))),
            CoreFormKind::Dict { entries } => entries
                .iter()
                .find_map(|e| e.key.find(target).or_else(|| e.value.find(target))),
            CoreFormKind::Vector { items } => items.iter().find_map(|e| e.find(target)),
            CoreFormKind::Quote { .. }
            | CoreFormKind::Ref { .. }
            | CoreFormKind::Lit { .. }
            | CoreFormKind::Require { .. }
            | CoreFormKind::Door { .. } => None,
        }
    }
}

/// Complete classified top-level program.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreProgram {
    pub forms: Vec<CoreForm>,
    pub node_count: u32,
}

impl CoreProgram {
    pub fn find(&self, target: NodeId) -> Option<&CoreForm> {
        self.forms.iter().find_map(|f| f.find(target))
    }

    pub fn visit(&self, mut f: impl FnMut(&CoreForm)) {
        for form in &self.forms {
            form.visit(&mut f);
        }
    }
}

struct Classifier {
    next_id: u32,
    synth_counter: u32,
}

impl Classifier {
    fn new() -> Self {
        Self {
            next_id: 0,
            synth_counter: 0,
        }
    }

    fn fresh_synth(&mut self, prefix: &str) -> String {
        let n = self.synth_counter;
        self.synth_counter = self.synth_counter.wrapping_add(1);
        format!("__{prefix}${n}")
    }

    fn alloc(&mut self, span: Span, kind: CoreFormKind) -> CoreForm {
        let id = NodeId(self.next_id);
        self.next_id = self.next_id.wrapping_add(1);
        CoreForm { id, span, kind }
    }

    fn classify_node(&mut self, node: &Node) -> CoreForm {
        let span = node.span().unwrap_or([0, 0]);
        match node {
            Node::Atom(atom) => {
                if atom.is_str.unwrap_or(false) {
                    let s = atom.decoded.clone().unwrap_or_else(|| atom.atom.clone());
                    return self.alloc(span, CoreFormKind::Lit { value: Literal::String(s) });
                }
                let text = atom.atom.as_str();
                if let Some(lit) = classify_atom_literal(text) {
                    self.alloc(span, CoreFormKind::Lit { value: lit })
                } else {
                    self.alloc(
                        span,
                        CoreFormKind::Ref {
                            name: text.to_string(),
                        },
                    )
                }
            }
            Node::List(list) => self.classify_list(list, span),
        }
    }

    fn classify_list(&mut self, list: &ListNode, span: Span) -> CoreForm {
        if list.open == Some(ListOpen::Vector) || list.open == Some(ListOpen::Bytevector) {
            let datum = render_node(&Node::List(list.clone()));
            return self.alloc(
                span,
                CoreFormKind::Quote {
                    datum,
                    is_quasiquote: false,
                },
            );
        }

        if list.list.is_empty() {
            return self.alloc(span, CoreFormKind::Lit { value: Literal::Nil });
        }

        let head_sym = non_str_atom(&list.list[0]);
        let rest = &list.list[1..];

        if let Some(head) = head_sym {
            if let Some(reason) = prohibited_dynamics_reason(head) {
                return self.alloc(
                    span,
                    CoreFormKind::Door {
                        category: DoorCategory::ProhibitedDynamics,
                        reason: reason.to_string(),
                    },
                );
            }

            match head {
                "define" => return self.classify_define(rest, span),
                "lambda" => return self.classify_lambda(rest, span),
                "named-lambda" => return self.classify_named_lambda(rest, span),
                "if" => return self.classify_if(rest, span),
                "when" => return self.classify_when(rest, span, false),
                "unless" => return self.classify_when(rest, span, true),
                "cond" => return self.classify_cond(rest, span),
                "and" => {
                    let args = rest.iter().map(|n| self.classify_node(n)).collect();
                    return self.alloc(span, CoreFormKind::And { args });
                }
                "or" => {
                    let args = rest.iter().map(|n| self.classify_node(n)).collect();
                    return self.alloc(span, CoreFormKind::Or { args });
                }
                "let" => return self.classify_let(LetKind::Let, rest, span, true),
                "let*" => return self.classify_let(LetKind::LetStar, rest, span, false),
                "letrec" => return self.classify_let(LetKind::LetRec, rest, span, false),
                "letrec*" => return self.classify_let(LetKind::LetRecStar, rest, span, false),
                "begin" => {
                    let body = rest.iter().map(|n| self.classify_node(n)).collect();
                    return self.alloc(span, CoreFormKind::Begin { body });
                }
                "quote" => {
                    let datum = rest.first().map(render_node).unwrap_or_default();
                    return self.alloc(
                        span,
                        CoreFormKind::Quote {
                            datum,
                            is_quasiquote: false,
                        },
                    );
                }
                "quasiquote" => {
                    return match rest.first() {
                        Some(template) => self.classify_quasiquote(template, 1, span),
                        None => self.alloc(
                            span,
                            CoreFormKind::Quote {
                                datum: String::new(),
                                is_quasiquote: true,
                            },
                        ),
                    };
                }
                "dict" => return self.classify_dict(rest, span),
                "vector" => {
                    let items = rest.iter().map(|n| self.classify_node(n)).collect();
                    return self.alloc(span, CoreFormKind::Vector { items });
                }
                "require" => return self.classify_require(rest, span),
                _ => {}
            }
        }

        let callee = self.classify_node(&list.list[0]);
        let args = rest.iter().map(|n| self.classify_node(n)).collect();
        self.alloc(
            span,
            CoreFormKind::App {
                callee: Box::new(callee),
                args,
            },
        )
    }

    fn classify_define(&mut self, rest: &[Node], span: Span) -> CoreForm {
        if rest.len() < 2 {
            return self.alloc(
                span,
                CoreFormKind::Door {
                    category: DoorCategory::UnsupportedForm,
                    reason: "define requires a target and value or body".to_string(),
                },
            );
        }
        match &rest[0] {
            Node::Atom(a) if !a.is_str.unwrap_or(false) => {
                let value = self.classify_node(&rest[1]);
                self.alloc(
                    span,
                    CoreFormKind::Define {
                        name: a.atom.clone(),
                        value: Box::new(value),
                    },
                )
            }
            Node::List(sig) if !sig.list.is_empty() => {
                let Some(fn_name) = non_str_atom(&sig.list[0]) else {
                    return self.alloc(
                        span,
                        CoreFormKind::Door {
                            category: DoorCategory::UnsupportedForm,
                            reason: "define function signature must start with a symbol"
                                .to_string(),
                        },
                    );
                };
                let params = parse_params_slice(&sig.list[1..]);
                let body = rest[1..].iter().map(|n| self.classify_node(n)).collect();
                self.alloc(
                    span,
                    CoreFormKind::DefineFn {
                        name: fn_name.to_string(),
                        params,
                        body,
                    },
                )
            }
            _ => self.alloc(
                span,
                CoreFormKind::Door {
                    category: DoorCategory::UnsupportedForm,
                    reason: "invalid define target".to_string(),
                },
            ),
        }
    }

    fn classify_lambda(&mut self, rest: &[Node], span: Span) -> CoreForm {
        if rest.len() < 2 {
            return self.alloc(
                span,
                CoreFormKind::Door {
                    category: DoorCategory::UnsupportedForm,
                    reason: "lambda requires a parameter list and body".to_string(),
                },
            );
        }
        let params = parse_param_node(&rest[0]);
        let body = rest[1..].iter().map(|n| self.classify_node(n)).collect();
        self.alloc(span, CoreFormKind::Lambda { params, body })
    }

    fn classify_named_lambda(&mut self, rest: &[Node], span: Span) -> CoreForm {
        if rest.len() < 2 {
            return self.alloc(
                span,
                CoreFormKind::Door {
                    category: DoorCategory::UnsupportedForm,
                    reason: "named-lambda requires a signature and body".to_string(),
                },
            );
        }
        let params = match &rest[0] {
            Node::List(sig) if !sig.list.is_empty() => parse_params_slice(&sig.list[1..]),
            other => parse_param_node(other),
        };
        let body = rest[1..].iter().map(|n| self.classify_node(n)).collect();
        self.alloc(span, CoreFormKind::Lambda { params, body })
    }

    fn classify_if(&mut self, rest: &[Node], span: Span) -> CoreForm {
        if rest.len() < 2 || rest.len() > 3 {
            return self.alloc(
                span,
                CoreFormKind::Door {
                    category: DoorCategory::UnsupportedForm,
                    reason: "if expects 2 or 3 operands".to_string(),
                },
            );
        }
        let cond = self.classify_node(&rest[0]);
        let then_branch = self.classify_node(&rest[1]);
        let else_branch = rest.get(2).map(|n| Box::new(self.classify_node(n)));
        self.alloc(
            span,
            CoreFormKind::If {
                cond: Box::new(cond),
                then_branch: Box::new(then_branch),
                else_branch,
            },
        )
    }

    fn classify_when(&mut self, rest: &[Node], span: Span, invert: bool) -> CoreForm {
        if rest.is_empty() {
            return self.alloc(
                span,
                CoreFormKind::Door {
                    category: DoorCategory::UnsupportedForm,
                    reason: "when/unless expects a test expression".to_string(),
                },
            );
        }
        let cond = self.classify_node(&rest[0]);
        let body_forms: Vec<CoreForm> = rest[1..].iter().map(|n| self.classify_node(n)).collect();
        let body = if body_forms.len() == 1 {
            body_forms.into_iter().next().unwrap_or_else(|| {
                self.alloc(span, CoreFormKind::Lit { value: Literal::Nil })
            })
        } else {
            self.alloc(span, CoreFormKind::Begin { body: body_forms })
        };
        let nil_lit = self.alloc(span, CoreFormKind::Lit { value: Literal::Nil });
        if invert {
            self.alloc(
                span,
                CoreFormKind::If {
                    cond: Box::new(cond),
                    then_branch: Box::new(nil_lit),
                    else_branch: Some(Box::new(body)),
                },
            )
        } else {
            self.alloc(
                span,
                CoreFormKind::If {
                    cond: Box::new(cond),
                    then_branch: Box::new(body),
                    else_branch: Some(Box::new(nil_lit)),
                },
            )
        }
    }

    fn classify_quasiquote(&mut self, node: &Node, depth: usize, span: Span) -> CoreForm {
        if !has_active_unquote(node, depth) {
            return self.alloc(
                span,
                CoreFormKind::Quote {
                    datum: render_node(node),
                    is_quasiquote: false,
                },
            );
        }
        let nspan = node.span().unwrap_or(span);
        let Node::List(list) = node else {
            return self.alloc(
                nspan,
                CoreFormKind::Quote {
                    datum: render_node(node),
                    is_quasiquote: false,
                },
            );
        };
        let is_plain_list = list.open.is_none() || list.open == Some(ListOpen::Paren);
        if is_plain_list && let Some(head) = list.list.first().and_then(non_str_atom) {
            if head == "unquote" && depth == 1 && list.list.len() == 2 {
                return self.classify_node(&list.list[1]);
            }
            if head == "quasiquote" && list.list.len() == 2 {
                let tag = self.alloc(
                    nspan,
                    CoreFormKind::Quote {
                        datum: "quasiquote".to_string(),
                        is_quasiquote: false,
                    },
                );
                let inner = self.classify_quasiquote(&list.list[1], depth + 1, nspan);
                let callee = self.alloc(
                    nspan,
                    CoreFormKind::Ref {
                        name: "list".to_string(),
                    },
                );
                return self.alloc(
                    nspan,
                    CoreFormKind::App {
                        callee: Box::new(callee),
                        args: vec![tag, inner],
                    },
                );
            }
            if (head == "unquote" || head == "unquote-splicing")
                && depth > 1
                && list.list.len() == 2
            {
                let tag = self.alloc(
                    nspan,
                    CoreFormKind::Quote {
                        datum: head.to_string(),
                        is_quasiquote: false,
                    },
                );
                let inner = self.classify_quasiquote(&list.list[1], depth - 1, nspan);
                let callee = self.alloc(
                    nspan,
                    CoreFormKind::Ref {
                        name: "list".to_string(),
                    },
                );
                return self.alloc(
                    nspan,
                    CoreFormKind::App {
                        callee: Box::new(callee),
                        args: vec![tag, inner],
                    },
                );
            }
        }

        let is_vector =
            list.open == Some(ListOpen::Vector) || list.open == Some(ListOpen::Bracket);
        let has_splice = depth == 1 && list.list.iter().any(is_unquote_splicing_node);

        if !has_splice {
            let items: Vec<CoreForm> = list
                .list
                .iter()
                .map(|el| self.classify_quasiquote(el, depth, el.span().unwrap_or(nspan)))
                .collect();
            if is_vector {
                return self.alloc(nspan, CoreFormKind::Vector { items });
            }
            let callee = self.alloc(
                nspan,
                CoreFormKind::Ref {
                    name: "list".to_string(),
                },
            );
            return self.alloc(
                nspan,
                CoreFormKind::App {
                    callee: Box::new(callee),
                    args: items,
                },
            );
        }

        // Build `(append ...)` segments grouping consecutive non-spliced items into `(list ...)`.
        let mut segments: Vec<CoreForm> = Vec::new();
        let mut pending: Vec<CoreForm> = Vec::new();
        for el in &list.list {
            let el_span = el.span().unwrap_or(nspan);
            if let Some(splice_arg) = unwrap_unquote_splicing_node(el) {
                if !pending.is_empty() {
                    let list_callee = self.alloc(
                        nspan,
                        CoreFormKind::Ref {
                            name: "list".to_string(),
                        },
                    );
                    segments.push(self.alloc(
                        nspan,
                        CoreFormKind::App {
                            callee: Box::new(list_callee),
                            args: std::mem::take(&mut pending),
                        },
                    ));
                }
                segments.push(self.classify_node(splice_arg));
            } else {
                pending.push(self.classify_quasiquote(el, depth, el_span));
            }
        }
        if !pending.is_empty() {
            let list_callee = self.alloc(
                nspan,
                CoreFormKind::Ref {
                    name: "list".to_string(),
                },
            );
            segments.push(self.alloc(
                nspan,
                CoreFormKind::App {
                    callee: Box::new(list_callee),
                    args: pending,
                },
            ));
        }

        let list_expr = if segments.len() == 1 {
            segments.pop().unwrap()
        } else {
            let append_callee = self.alloc(
                nspan,
                CoreFormKind::Ref {
                    name: "append".to_string(),
                },
            );
            self.alloc(
                nspan,
                CoreFormKind::App {
                    callee: Box::new(append_callee),
                    args: segments,
                },
            )
        };
        if is_vector {
            let l2v = self.alloc(
                nspan,
                CoreFormKind::Ref {
                    name: "list->vector".to_string(),
                },
            );
            self.alloc(
                nspan,
                CoreFormKind::App {
                    callee: Box::new(l2v),
                    args: vec![list_expr],
                },
            )
        } else {
            list_expr
        }
    }

    fn classify_cond(&mut self, clauses: &[Node], span: Span) -> CoreForm {
        let mut acc: Option<CoreForm> = None;
        for clause in clauses.iter().rev() {
            let cspan = clause.span().unwrap_or(span);
            let Node::List(cl) = clause else {
                let expr = self.classify_node(clause);
                let nil_lit = self.alloc(cspan, CoreFormKind::Lit { value: Literal::Nil });
                acc = Some(self.alloc(
                    cspan,
                    CoreFormKind::If {
                        cond: Box::new(expr),
                        then_branch: Box::new(nil_lit),
                        else_branch: acc.map(Box::new),
                    },
                ));
                continue;
            };
            if cl.list.is_empty() {
                continue;
            }
            if non_str_atom(&cl.list[0]) == Some("else") {
                let body_forms: Vec<CoreForm> =
                    cl.list[1..].iter().map(|n| self.classify_node(n)).collect();
                let branch = if body_forms.is_empty() {
                    self.alloc(cspan, CoreFormKind::Lit { value: Literal::Nil })
                } else if body_forms.len() == 1 {
                    body_forms[0].clone()
                } else {
                    self.alloc(cspan, CoreFormKind::Begin { body: body_forms })
                };
                acc = Some(branch);
                continue;
            }
            // 1-arm `(cond (test) ...)` evaluates `test` ONCE via `or`.
            if cl.list.len() == 1 {
                let test = self.classify_node(&cl.list[0]);
                let args = match acc.take() {
                    Some(else_form) => vec![test, else_form],
                    None => vec![test],
                };
                acc = Some(self.alloc(cspan, CoreFormKind::Or { args }));
                continue;
            }
            // Arrow clause `(cond (test => proc) ...)`: bind `test` once and call `(proc tmp)`.
            if cl.list.len() == 3 && non_str_atom(&cl.list[1]) == Some("=>") {
                let tmp = self.fresh_synth("cond");
                let test_form = self.classify_node(&cl.list[0]);
                let proc_form = self.classify_node(&cl.list[2]);
                let ref_cond = self.alloc(cspan, CoreFormKind::Ref { name: tmp.clone() });
                let ref_arg = self.alloc(cspan, CoreFormKind::Ref { name: tmp.clone() });
                let call = self.alloc(
                    cspan,
                    CoreFormKind::App {
                        callee: Box::new(proc_form),
                        args: vec![ref_arg],
                    },
                );
                let if_form = self.alloc(
                    cspan,
                    CoreFormKind::If {
                        cond: Box::new(ref_cond),
                        then_branch: Box::new(call),
                        else_branch: acc.map(Box::new),
                    },
                );
                acc = Some(self.alloc(
                    cspan,
                    CoreFormKind::Let {
                        let_kind: LetKind::Let,
                        bindings: vec![Binding {
                            name: tmp,
                            value: test_form,
                            span: cspan,
                        }],
                        body: vec![if_form],
                    },
                ));
                continue;
            }
            let cond = self.classify_node(&cl.list[0]);
            let body_forms: Vec<CoreForm> =
                cl.list[1..].iter().map(|n| self.classify_node(n)).collect();
            let branch = if body_forms.len() == 1 {
                body_forms[0].clone()
            } else {
                self.alloc(cspan, CoreFormKind::Begin { body: body_forms })
            };
            acc = Some(self.alloc(
                cspan,
                CoreFormKind::If {
                    cond: Box::new(cond),
                    then_branch: Box::new(branch),
                    else_branch: acc.map(Box::new),
                },
            ));
        }
        acc.unwrap_or_else(|| self.alloc(span, CoreFormKind::Lit { value: Literal::Nil }))
    }

    fn classify_let(
        &mut self,
        let_kind: LetKind,
        rest: &[Node],
        span: Span,
        allow_named: bool,
    ) -> CoreForm {
        let (named, bind_idx) = if allow_named
            && rest.len() >= 2
            && let Some(name) = non_str_atom(&rest[0])
        {
            (Some(name.to_string()), 1)
        } else {
            (None, 0)
        };

        if rest.len() <= bind_idx {
            return self.alloc(
                span,
                CoreFormKind::Door {
                    category: DoorCategory::UnsupportedForm,
                    reason: "let requires a bindings list and body".to_string(),
                },
            );
        }

        let bindings = self.parse_bindings(&rest[bind_idx]);
        let body = rest[bind_idx + 1..]
            .iter()
            .map(|n| self.classify_node(n))
            .collect();

        if let Some(name) = named {
            self.alloc(span, CoreFormKind::NamedLet { name, bindings, body })
        } else {
            self.alloc(
                span,
                CoreFormKind::Let {
                    let_kind,
                    bindings,
                    body,
                },
            )
        }
    }

    fn parse_bindings(&mut self, node: &Node) -> Vec<Binding> {
        let Node::List(list) = node else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(list.list.len());
        for entry in &list.list {
            if let Node::List(pair) = entry
                && pair.list.len() == 2
                && let Some(name) = non_str_atom(&pair.list[0])
            {
                let value = self.classify_node(&pair.list[1]);
                out.push(Binding {
                    name: name.to_string(),
                    value,
                    span: entry.span().unwrap_or([0, 0]),
                });
            }
        }
        out
    }

    fn classify_dict(&mut self, rest: &[Node], span: Span) -> CoreForm {
        let mut entries = Vec::with_capacity(rest.len() / 2);
        let mut iter = rest.iter();
        while let Some(k) = iter.next() {
            if let Some(v) = iter.next() {
                entries.push(DictEntry {
                    key: self.classify_node(k),
                    value: self.classify_node(v),
                });
            }
        }
        self.alloc(span, CoreFormKind::Dict { entries })
    }

    fn classify_require(&mut self, rest: &[Node], span: Span) -> CoreForm {
        let Some(first) = rest.first() else {
            return self.alloc(
                span,
                CoreFormKind::Door {
                    category: DoorCategory::UnsupportedForm,
                    reason: "require expects a module specifier".to_string(),
                },
            );
        };
        let spec = match first {
            Node::Atom(a) => a.decoded.clone().unwrap_or_else(|| a.atom.clone()),
            other => render_node(other),
        };
        let alias = if rest.len() >= 3 && non_str_atom(&rest[1]) == Some("as") {
            non_str_atom(&rest[2]).map(ToOwned::to_owned)
        } else if rest.len() == 2 {
            non_str_atom(&rest[1]).map(ToOwned::to_owned)
        } else {
            None
        };
        self.alloc(span, CoreFormKind::Require { spec, alias })
    }
}

fn prohibited_dynamics_reason(head: &str) -> Option<&'static str> {
    match head {
        "set!" | "set-car!" | "set-cdr!" | "vector-set!" | "string-set!" => Some(
            "mutation is prohibited in arrival-scheme to preserve acyclic, non-exponential provenance",
        ),
        "call/cc" | "call-with-current-continuation" => Some(
            "first-class continuations (call/cc) are prohibited because re-entrant control flow makes provenance DAGs unbounded",
        ),
        "dynamic-wind" => Some(
            "dynamic-wind is prohibited because dynamic extent hooks violate arrival's no-dynamics immutability law",
        ),
        _ => None,
    }
}

fn non_str_atom(node: &Node) -> Option<&str> {
    match node {
        Node::Atom(a) if !a.is_str.unwrap_or(false) => Some(a.atom.as_str()),
        _ => None,
    }
}

fn parse_param_node(node: &Node) -> ParamList {
    match node {
        Node::Atom(a) if !a.is_str.unwrap_or(false) => ParamList {
            params: Vec::new(),
            rest: Some(a.atom.clone()),
        },
        Node::List(list) => parse_params_slice(&list.list),
        _ => ParamList::empty(),
    }
}

fn parse_params_slice(nodes: &[Node]) -> ParamList {
    let mut params = Vec::new();
    let mut rest = None;
    let mut i = 0;
    while i < nodes.len() {
        if let Some(sym) = non_str_atom(&nodes[i]) {
            if sym == "." {
                if let Some(next) = nodes.get(i + 1).and_then(non_str_atom) {
                    rest = Some(next.to_string());
                }
                break;
            }
            params.push(sym.to_string());
        }
        i += 1;
    }
    ParamList { params, rest }
}

fn classify_atom_literal(text: &str) -> Option<Literal> {
    match text {
        "#t" | "#true" => return Some(Literal::Bool(true)),
        "#f" | "#false" => return Some(Literal::Bool(false)),
        _ => {}
    }
    if let Some(rest) = text.strip_prefix("#\\") {
        return Some(Literal::Char(rest.to_string()));
    }
    if text.len() > 1 && text.starts_with(':') {
        return Some(Literal::Keyword(text.to_string()));
    }
    if is_number_literal(text) {
        return Some(Literal::Number(text.to_string()));
    }
    None
}

fn is_number_literal(text: &str) -> bool {
    arrival_core::looks_like_number(text) && arrival_core::parse_scheme_number(text).is_ok()
}

fn is_unquote_splicing_node(node: &Node) -> bool {
    unwrap_unquote_splicing_node(node).is_some()
}

fn unwrap_unquote_splicing_node(node: &Node) -> Option<&Node> {
    let Node::List(list) = node else {
        return None;
    };
    let is_plain_list = list.open.is_none() || list.open == Some(ListOpen::Paren);
    if is_plain_list
        && list.list.len() == 2
        && non_str_atom(&list.list[0]) == Some("unquote-splicing")
    {
        Some(&list.list[1])
    } else {
        None
    }
}

fn has_active_unquote(node: &Node, depth: usize) -> bool {
    let Node::List(list) = node else {
        return false;
    };
    let is_plain_list = list.open.is_none() || list.open == Some(ListOpen::Paren);
    if is_plain_list && let Some(head) = list.list.first().and_then(non_str_atom) {
        if head == "unquote" || head == "unquote-splicing" {
            if depth == 1 {
                return true;
            }
            return list.list[1..]
                .iter()
                .any(|el| has_active_unquote(el, depth - 1));
        }
        if head == "quasiquote" {
            return list.list[1..]
                .iter()
                .any(|el| has_active_unquote(el, depth + 1));
        }
    }
    list.list.iter().any(|el| has_active_unquote(el, depth))
}

fn render_node(node: &Node) -> String {
    match node {
        Node::Atom(a) => {
            if a.is_str.unwrap_or(false) {
                a.raw.clone().unwrap_or_else(|| format!("{:?}", a.atom))
            } else {
                a.atom.clone()
            }
        }
        Node::List(l) => {
            let (open, close) = match l.open {
                Some(ListOpen::Bracket) => ("[", "]"),
                Some(ListOpen::Brace) => ("{", "}"),
                Some(ListOpen::Vector) => ("#(", ")"),
                Some(ListOpen::Bytevector) => ("#u8(", ")"),
                _ => ("(", ")"),
            };
            let parts: Vec<String> = l.list.iter().map(render_node).collect();
            format!("{open}{}{close}", parts.join(" "))
        }
    }
}

/// Normalizes polyglot syntax and classifies parsed `arrival-syntax` nodes into `CoreProgram`.
pub fn classify_forms(nodes: &[Node]) -> CoreProgram {
    let normalized = normalize_polyglot_scheme(nodes, &NormalizePolyglotOptions::default());
    let mut classifier = Classifier::new();
    let forms: Vec<CoreForm> = normalized
        .iter()
        .map(|node| {
            // Reset per-top-level-form synthetic hygiene counter so editing one
            // top-level form does not shift synthetic names in sibling forms and
            // invalidate `QueryDb` content-hash cache hits.
            classifier.synth_counter = 0;
            classifier.classify_node(node)
        })
        .collect();
    CoreProgram {
        forms,
        node_count: classifier.next_id,
    }
}

/// Deterministic FNV-1a 64-bit hash used for span-insensitive content fingerprints.
pub fn content_hash_form(form: &CoreForm) -> u64 {
    let mut hasher = Fnv1aHasher::default();
    form.hash(&mut hasher);
    hasher.finish()
}

/// Deterministic FNV-1a 64-bit hash for any `Hash` value.
pub fn hash_value<T: Hash + ?Sized>(value: &T) -> u64 {
    let mut hasher = Fnv1aHasher::default();
    value.hash(&mut hasher);
    hasher.finish()
}

struct Fnv1aHasher(u64);

impl Default for Fnv1aHasher {
    fn default() -> Self {
        Self(0xcbf29ce484222325)
    }
}

impl Hasher for Fnv1aHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x100000001b3);
        }
    }
}

/// Collects all free variable references inside `form` given an initial bound set.
pub fn free_vars(form: &CoreForm, bound: &BTreeSet<String>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    collect_free_vars(form, bound, &mut out);
    out
}

fn collect_free_vars(form: &CoreForm, bound: &BTreeSet<String>, out: &mut BTreeSet<String>) {
    match &form.kind {
        CoreFormKind::Ref { name } => {
            if !bound.contains(name) {
                out.insert(name.clone());
            }
        }
        CoreFormKind::Define { name, value } => {
            let mut inner = bound.clone();
            inner.insert(name.clone());
            collect_free_vars(value, &inner, out);
        }
        CoreFormKind::DefineFn { name, params, body } => {
            let mut inner = bound.clone();
            inner.insert(name.clone());
            for p in params.iter_names() {
                inner.insert(p.to_string());
            }
            collect_body_free_vars(body, &inner, out);
        }
        CoreFormKind::Lambda { params, body } => {
            let mut inner = bound.clone();
            for p in params.iter_names() {
                inner.insert(p.to_string());
            }
            collect_body_free_vars(body, &inner, out);
        }
        CoreFormKind::Let {
            let_kind,
            bindings,
            body,
        } => match let_kind {
            LetKind::Let => {
                for b in bindings {
                    collect_free_vars(&b.value, bound, out);
                }
                let mut inner = bound.clone();
                for b in bindings {
                    inner.insert(b.name.clone());
                }
                collect_body_free_vars(body, &inner, out);
            }
            LetKind::LetStar => {
                let mut inner = bound.clone();
                for b in bindings {
                    collect_free_vars(&b.value, &inner, out);
                    inner.insert(b.name.clone());
                }
                collect_body_free_vars(body, &inner, out);
            }
            LetKind::LetRec | LetKind::LetRecStar => {
                let mut inner = bound.clone();
                for b in bindings {
                    inner.insert(b.name.clone());
                }
                for b in bindings {
                    collect_free_vars(&b.value, &inner, out);
                }
                collect_body_free_vars(body, &inner, out);
            }
        },
        CoreFormKind::NamedLet {
            name,
            bindings,
            body,
        } => {
            for b in bindings {
                collect_free_vars(&b.value, bound, out);
            }
            let mut inner = bound.clone();
            inner.insert(name.clone());
            for b in bindings {
                inner.insert(b.name.clone());
            }
            collect_body_free_vars(body, &inner, out);
        }
        CoreFormKind::If {
            cond,
            then_branch,
            else_branch,
        } => {
            collect_free_vars(cond, bound, out);
            collect_free_vars(then_branch, bound, out);
            if let Some(el) = else_branch {
                collect_free_vars(el, bound, out);
            }
        }
        CoreFormKind::And { args } | CoreFormKind::Or { args } => {
            for arg in args {
                collect_free_vars(arg, bound, out);
            }
        }
        CoreFormKind::Begin { body } => collect_body_free_vars(body, bound, out),
        CoreFormKind::App { callee, args } => {
            collect_free_vars(callee, bound, out);
            for arg in args {
                collect_free_vars(arg, bound, out);
            }
        }
        CoreFormKind::Dict { entries } => {
            for e in entries {
                collect_free_vars(&e.key, bound, out);
                collect_free_vars(&e.value, bound, out);
            }
        }
        CoreFormKind::Vector { items } => {
            for item in items {
                collect_free_vars(item, bound, out);
            }
        }
        CoreFormKind::Quote { .. }
        | CoreFormKind::Lit { .. }
        | CoreFormKind::Require { .. }
        | CoreFormKind::Door { .. } => {}
    }
}

fn collect_body_free_vars(body: &[CoreForm], bound: &BTreeSet<String>, out: &mut BTreeSet<String>) {
    let mut inner = bound.clone();
    for expr in body {
        if let Some(def_name) = expr.define_name() {
            inner.insert(def_name.to_string());
        }
    }
    for expr in body {
        collect_free_vars(expr, &inner, out);
    }
}

/// Renders a `CoreForm` back into deterministic, re-parseable Scheme source.
pub fn render_core_form(form: &CoreForm) -> String {
    match &form.kind {
        CoreFormKind::Define { name, value } => {
            format!("(define {name} {})", render_core_form(value))
        }
        CoreFormKind::DefineFn { name, params, body } => {
            let sig = format_param_sig(Some(name), params);
            let body_s = render_list_exprs(body);
            format!("(define {sig} {body_s})")
        }
        CoreFormKind::Lambda { params, body } => {
            let sig = format_param_sig(None, params);
            let body_s = render_list_exprs(body);
            format!("(lambda {sig} {body_s})")
        }
        CoreFormKind::If {
            cond,
            then_branch,
            else_branch,
        } => match else_branch {
            Some(el) => format!(
                "(if {} {} {})",
                render_core_form(cond),
                render_core_form(then_branch),
                render_core_form(el)
            ),
            None => format!(
                "(if {} {})",
                render_core_form(cond),
                render_core_form(then_branch)
            ),
        },
        CoreFormKind::And { args } => {
            if args.is_empty() {
                "(and)".to_string()
            } else {
                format!("(and {})", render_list_exprs(args))
            }
        }
        CoreFormKind::Or { args } => {
            if args.is_empty() {
                "(or)".to_string()
            } else {
                format!("(or {})", render_list_exprs(args))
            }
        }
        CoreFormKind::Let {
            let_kind,
            bindings,
            body,
        } => {
            let kw = match let_kind {
                LetKind::Let => "let",
                LetKind::LetStar => "let*",
                LetKind::LetRec => "letrec",
                LetKind::LetRecStar => "letrec*",
            };
            let binds = bindings
                .iter()
                .map(|b| format!("({} {})", b.name, render_core_form(&b.value)))
                .collect::<Vec<_>>()
                .join(" ");
            format!("({kw} ({binds}) {})", render_list_exprs(body))
        }
        CoreFormKind::NamedLet {
            name,
            bindings,
            body,
        } => {
            let binds = bindings
                .iter()
                .map(|b| format!("({} {})", b.name, render_core_form(&b.value)))
                .collect::<Vec<_>>()
                .join(" ");
            format!("(let {name} ({binds}) {})", render_list_exprs(body))
        }
        CoreFormKind::Begin { body } => format!("(begin {})", render_list_exprs(body)),
        CoreFormKind::Quote {
            datum,
            is_quasiquote,
        } => {
            let kw = if *is_quasiquote { "quasiquote" } else { "quote" };
            format!("({kw} {datum})")
        }
        CoreFormKind::App { callee, args } => {
            if args.is_empty() {
                format!("({})", render_core_form(callee))
            } else {
                format!("({} {})", render_core_form(callee), render_list_exprs(args))
            }
        }
        CoreFormKind::Ref { name } => name.clone(),
        CoreFormKind::Lit { value } => match value {
            Literal::Bool(true) => "#t".to_string(),
            Literal::Bool(false) => "#f".to_string(),
            Literal::Number(n) => n.clone(),
            Literal::String(s) => arrival_syntax::encode_scheme_string(s),
            Literal::Char(c) => format!("#\\{c}"),
            Literal::Keyword(k) => k.clone(),
            Literal::Nil => "'()".to_string(),
        },
        CoreFormKind::Dict { entries } => {
            let parts: Vec<String> = entries
                .iter()
                .map(|e| format!("{} {}", render_core_form(&e.key), render_core_form(&e.value)))
                .collect();
            if parts.is_empty() {
                "(dict)".to_string()
            } else {
                format!("(dict {})", parts.join(" "))
            }
        }
        CoreFormKind::Vector { items } => {
            if items.is_empty() {
                "(vector)".to_string()
            } else {
                format!("(vector {})", render_list_exprs(items))
            }
        }
        CoreFormKind::Require { spec, alias } => match alias {
            Some(a) => format!("(require {spec:?} as {a})"),
            None => format!("(require {spec:?})"),
        },
        CoreFormKind::Door { reason, .. } => format!("(door {reason:?})"),
    }
}

fn format_param_sig(name: Option<&str>, params: &ParamList) -> String {
    let mut parts = Vec::new();
    if let Some(n) = name {
        parts.push(n.to_string());
    }
    for p in &params.params {
        parts.push(p.clone());
    }
    if let Some(r) = &params.rest {
        if name.is_none() && params.params.is_empty() {
            return r.clone();
        }
        parts.push(".".to_string());
        parts.push(r.clone());
    }
    format!("({})", parts.join(" "))
}

fn render_list_exprs(exprs: &[CoreForm]) -> String {
    exprs
        .iter()
        .map(render_core_form)
        .collect::<Vec<_>>()
        .join(" ")
}
