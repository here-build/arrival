//! Phase 1.5 hygienic macro expansion (`expand_program`).
//!
//! Supports `define-syntax`, `define-syntax-rule`, `let-syntax`, `letrec-syntax`,
//! and R7RS `syntax-rules` with:
//! - explicit literals and custom ellipsis (`(syntax-rules <ellipsis> (<lit> ...) ...)`)
//! - ellipsis repetition (`...`) including nested ellipsis in lists and vectors
//! - hygienic renaming of macro-introduced binding identifiers (`__hyg$<name>$<n>`)
//! - auxiliary keyword preservation (`else`, `=>`, `_`, `...`, transformer literals)
//! - data-position restoration inside `quote` / `quasiquote`
//! - deterministic structural `site_id: u32` assignment on every expanded AST node.

use crate::arena::ValueArena;
use crate::error::ArrivalError;
use crate::value::{SymbolId, ValueFlags, ValueId, ValuePayload};
use std::collections::{HashMap, HashSet, VecDeque};

const MAX_EXPANSION_DEPTH: usize = 1000;

/// Output of Phase 1.5 pre-execution hygienic expansion.
#[derive(Debug, Clone)]
pub struct ExpandedProgram {
    pub forms: Vec<ValueId>,
    /// Deterministic structural `site_id` stamped onto every expanded AST node.
    pub site_ids: HashMap<ValueId, u32>,
    /// Maps macro-introduced hygiene gensyms back to their canonical source symbol name.
    pub hygiene_bindings: HashMap<SymbolId, SymbolId>,
    /// Number of macro definitions registered during expansion.
    pub macro_count: usize,
}

#[derive(Debug, Clone)]
struct SyntaxRule {
    pattern: ValueId,
    template: ValueId,
}

#[derive(Debug, Clone)]
struct SyntaxRulesTransformer {
    ellipsis: Option<SymbolId>,
    underscore: SymbolId,
    /// Maps each literal symbol to whether it carried `ValueFlags::MACRO_MINTED` at definition.
    literals: HashMap<SymbolId, bool>,
    rules: Vec<SyntaxRule>,
    /// Free identifiers referenced in rule templates (used to avoid shadowing capture).
    free_vars: HashSet<SymbolId>,
    /// Active alpha-renames captured from the transformer's definition site.
    def_renames: HashMap<SymbolId, SymbolId>,
}

/// Matched binding value for a pattern variable.
#[derive(Debug, Clone)]
enum MatchVal {
    Single(ValueId),
    Seq(Vec<MatchVal>),
}

type Bindings = HashMap<SymbolId, MatchVal>;

#[derive(Debug, Clone)]
struct MacroEnv {
    macros: HashMap<SymbolId, SyntaxRulesTransformer>,
    shadows: HashSet<SymbolId>,
    renames: HashMap<SymbolId, SymbolId>,
}

impl MacroEnv {
    fn new() -> Self {
        Self {
            macros: HashMap::new(),
            shadows: HashSet::new(),
            renames: HashMap::new(),
        }
    }

    fn lookup_macro(&self, sym: SymbolId) -> Option<&SyntaxRulesTransformer> {
        if self.shadows.contains(&sym) || self.renames.contains_key(&sym) {
            return None;
        }
        self.macros.get(&sym)
    }
}

enum ExpandFrame {
    List {
        orig: ValueId,
        items: Vec<ValueId>,
        tail: ValueId,
        next: Vec<ValueId>,
        next_idx: usize,
        in_tail: bool,
        changed: bool,
        depth: usize,
    },
    Vector {
        orig: ValueId,
        elems: Vec<ValueId>,
        next: Vec<ValueId>,
        next_idx: usize,
        changed: bool,
        depth: usize,
    },
    Dict {
        orig: ValueId,
        entries: Vec<(ValueId, ValueId)>,
        next: Vec<(ValueId, ValueId)>,
        next_idx: usize,
        in_val: bool,
        pending_key: ValueId,
        changed: bool,
        depth: usize,
    },
    DefineValue {
        orig: ValueId,
        kw: ValueId,
        name: ValueId,
        orig_val: ValueId,
    },
}

struct Expander<'a> {
    arena: &'a mut ValueArena,
    hygiene_bindings: HashMap<SymbolId, SymbolId>,
    hyg_counter: u32,
    macro_count: usize,
    site_counter: u32,
    site_ids: HashMap<ValueId, u32>,

    // Cached well-known symbols.
    s_define_syntax: SymbolId,
    s_define_syntax_rule: SymbolId,
    s_syntax_rules: SymbolId,
    s_let_syntax: SymbolId,
    s_letrec_syntax: SymbolId,
    s_quote: SymbolId,
    s_quasiquote: SymbolId,
    s_unquote: SymbolId,
    s_unquote_splicing: SymbolId,
    s_lambda: SymbolId,
    s_case_lambda: SymbolId,
    s_let: SymbolId,
    s_let_star: SymbolId,
    s_letrec: SymbolId,
    s_letrec_star: SymbolId,
    s_define: SymbolId,
    s_begin: SymbolId,
    s_cond: SymbolId,
    s_case: SymbolId,
    s_else: SymbolId,
    s_arrow: SymbolId,
    s_guard: SymbolId,
    s_ellipsis: SymbolId,
    s_underscore: SymbolId,
}

/// Expand top-level forms with hygienic `syntax-rules` expansion and assign
/// deterministic structural `site_id: u32` coordinates to all expanded nodes.
pub fn expand_program(
    forms: &[ValueId],
    arena: &mut ValueArena,
) -> Result<ExpandedProgram, ArrivalError> {
    let mut exp = Expander {
        s_define_syntax: arena.intern_symbol("define-syntax"),
        s_define_syntax_rule: arena.intern_symbol("define-syntax-rule"),
        s_syntax_rules: arena.intern_symbol("syntax-rules"),
        s_let_syntax: arena.intern_symbol("let-syntax"),
        s_letrec_syntax: arena.intern_symbol("letrec-syntax"),
        s_quote: arena.intern_symbol("quote"),
        s_quasiquote: arena.intern_symbol("quasiquote"),
        s_unquote: arena.intern_symbol("unquote"),
        s_unquote_splicing: arena.intern_symbol("unquote-splicing"),
        s_lambda: arena.intern_symbol("lambda"),
        s_case_lambda: arena.intern_symbol("case-lambda"),
        s_let: arena.intern_symbol("let"),
        s_let_star: arena.intern_symbol("let*"),
        s_letrec: arena.intern_symbol("letrec"),
        s_letrec_star: arena.intern_symbol("letrec*"),
        s_define: arena.intern_symbol("define"),
        s_begin: arena.intern_symbol("begin"),
        s_cond: arena.intern_symbol("cond"),
        s_case: arena.intern_symbol("case"),
        s_else: arena.intern_symbol("else"),
        s_arrow: arena.intern_symbol("=>"),
        s_guard: arena.intern_symbol("guard"),
        s_ellipsis: arena.intern_symbol("..."),
        s_underscore: arena.intern_symbol("_"),
        arena,
        hygiene_bindings: HashMap::new(),
        hyg_counter: 0,
        macro_count: 0,
        site_counter: 1,
        site_ids: HashMap::new(),
    };

    let mut env = MacroEnv::new();
    let mut out = Vec::with_capacity(forms.len());
    for &form in forms {
        let expanded = exp.expand_top_form(form, &mut env, 0)?;
        if let Some(id) = expanded {
            out.push(id);
        }
    }

    let mut seen = HashSet::new();
    for &form in &out {
        exp.stamp_site_ids(form, &mut seen);
    }

    Ok(ExpandedProgram {
        forms: out,
        site_ids: exp.site_ids,
        hygiene_bindings: exp.hygiene_bindings,
        macro_count: exp.macro_count,
    })
}

impl<'a> Expander<'a> {
    fn fresh_hyg_sym(&mut self, orig: SymbolId) -> SymbolId {
        let base = self.arena.symbol_name(orig).to_owned();
        let name = format!("__hyg${base}${}", self.hyg_counter);
        self.hyg_counter += 1;
        let hyg = self.arena.intern_symbol(&name);
        self.hygiene_bindings.insert(hyg, orig);
        hyg
    }

    fn alloc_hyg_sym_node(&mut self, hyg: SymbolId, span: Option<[u32; 2]>) -> ValueId {
        let id = self.arena.alloc_symbol_id(hyg);
        self.arena
            .add_flags(id, ValueFlags::MACRO_MINTED | ValueFlags::HYGIENE_GENSYM);
        if let Some(sp) = span {
            self.arena.set_span(id, sp);
        }
        id
    }

    fn is_auxiliary_keyword(&self, sym: SymbolId) -> bool {
        sym == self.s_else
            || sym == self.s_arrow
            || sym == self.s_underscore
            || sym == self.s_ellipsis
    }

    fn is_core_form(&self, head: ValueId, hsym: SymbolId, env: &MacroEnv) -> bool {
        (self.arena.flags(head) & ValueFlags::MACRO_MINTED) != 0
            || (!env.shadows.contains(&hsym) && !env.renames.contains_key(&hsym))
    }

    fn is_literal_node(&self, node: ValueId, sym: SymbolId, tr: &SyntaxRulesTransformer) -> bool {
        match tr.literals.get(&sym) {
            Some(&lit_minted) => {
                let node_minted = (self.arena.flags(node) & ValueFlags::MACRO_MINTED) != 0;
                node_minted == lit_minted
            }
            None => false,
        }
    }

    fn needs_alpha_rename(&self, sym: SymbolId, env: &MacroEnv) -> bool {
        env.macros.values().any(|tr| tr.free_vars.contains(&sym))
    }

    fn rename_user_symbols(&mut self, node: ValueId, renames: &HashMap<SymbolId, SymbolId>) -> ValueId {
        if renames.is_empty() {
            return node;
        }
        let mut spine: Vec<(ValueId, ValueId, ValueId)> = Vec::new();
        let mut cur = node;
        let tail_result = loop {
            match self.arena.slot(cur).payload {
                ValuePayload::Symbol(s) => {
                    if (self.arena.flags(cur) & ValueFlags::MACRO_MINTED) != 0 {
                        break cur;
                    }
                    if let Some(&hyg) = renames.get(&s) {
                        let id = self.arena.alloc_symbol_id(hyg);
                        if let Some(sp) = self.arena.span(cur) {
                            self.arena.set_span(id, sp);
                        }
                        break id;
                    }
                    break cur;
                }
                ValuePayload::Pair { car, cdr } => {
                    if self.arena.as_symbol(car) == Some(self.s_quote)
                        && (self.arena.flags(car) & ValueFlags::MACRO_MINTED) == 0
                    {
                        break cur;
                    }
                    let nc = self.rename_user_symbols(car, renames);
                    spine.push((cur, car, nc));
                    cur = cdr;
                }
                ValuePayload::Vector { .. }
                    if (self.arena.flags(cur) & ValueFlags::EVAL_ELEMENTS) != 0 =>
                {
                    let orig = self.arena.as_vector(cur).unwrap_or(&[]).to_vec();
                    let mut next = Vec::with_capacity(orig.len());
                    let mut changed = false;
                    for el in orig {
                        let e = self.rename_user_symbols(el, renames);
                        if e != el {
                            changed = true;
                        }
                        next.push(e);
                    }
                    if !changed {
                        break cur;
                    }
                    let id = self.arena.alloc_vector(&next, self.arena.flags(cur));
                    if let Some(sp) = self.arena.span(cur) {
                        self.arena.set_span(id, sp);
                    }
                    break id;
                }
                _ => break cur,
            }
        };
        let mut acc = tail_result;
        let mut changed_cdr = tail_result != cur;
        for (pair_node, orig_car, new_car) in spine.into_iter().rev() {
            if !changed_cdr && new_car == orig_car {
                acc = pair_node;
            } else {
                let id = self.arena.cons(new_car, acc);
                self.arena.set_flags(id, self.arena.flags(pair_node));
                if let Some(sp) = self.arena.span(pair_node) {
                    self.arena.set_span(id, sp);
                }
                acc = id;
                changed_cdr = true;
            }
        }
        acc
    }

    fn expand_top_form(
        &mut self,
        mut form: ValueId,
        env: &mut MacroEnv,
        mut depth: usize,
    ) -> Result<Option<ValueId>, ArrivalError> {
        loop {
            if depth > MAX_EXPANSION_DEPTH {
                return Err(ArrivalError::budget_exceeded(format!(
                    "maximum macro expansion depth ({MAX_EXPANSION_DEPTH}) exceeded"
                )));
            }
            if let Some((head, _)) = self.arena.as_pair(form)
                && let Some(hsym) = self.arena.as_symbol(head)
            {
                // Expand macro invocations first so macros generating define-syntax / begin work.
                if let Some(transformer) = env.lookup_macro(hsym).cloned() {
                    let renamed_input = self.rename_macro_args(form, &env.renames);
                    form = self.apply_transformer(&transformer, renamed_input, env)?;
                    depth += 1;
                    continue;
                }
                if hsym == self.s_define_syntax && self.is_core_form(head, hsym, env) {
                    self.register_define_syntax(form, env)?;
                    return Ok(None);
                }
                if hsym == self.s_define_syntax_rule && self.is_core_form(head, hsym, env) {
                    self.register_define_syntax_rule(form, env)?;
                    return Ok(None);
                }
                if hsym == self.s_begin && self.is_core_form(head, hsym, env) {
                    let (items, tail) = self.arena.split_list(form);
                    if matches!(self.arena.slot(tail).payload, ValuePayload::Nil) {
                        let mut expanded_body = Vec::new();
                        for &sub in &items[1..] {
                            if let Some(e) = self.expand_top_form(sub, env, depth)? {
                                expanded_body.push(e);
                            }
                        }
                        if expanded_body.is_empty() {
                            return Ok(None);
                        }
                        if expanded_body.len() == 1 {
                            return Ok(Some(expanded_body[0]));
                        }
                        let begin_sym = self.arena.alloc_symbol_id(self.s_begin);
                        let mut list = Vec::with_capacity(1 + expanded_body.len());
                        list.push(begin_sym);
                        list.extend(expanded_body);
                        let id = self.arena.alloc_list(&list);
                        if let Some(sp) = self.arena.span(form) {
                            self.arena.set_span(id, sp);
                        }
                        return Ok(Some(id));
                    }
                }
            }
            let expanded = self.expand_expr(form, env, depth)?;
            return Ok(Some(expanded));
        }
    }

    fn rename_macro_args(&mut self, call: ValueId, renames: &HashMap<SymbolId, SymbolId>) -> ValueId {
        if renames.is_empty() {
            return call;
        }
        let Some((head, cdr)) = self.arena.as_pair(call) else {
            return call;
        };
        let new_cdr = self.rename_user_symbols(cdr, renames);
        if new_cdr == cdr {
            call
        } else {
            let id = self.arena.cons(head, new_cdr);
            self.arena.set_flags(id, self.arena.flags(call));
            if let Some(sp) = self.arena.span(call) {
                self.arena.set_span(id, sp);
            }
            id
        }
    }

    fn register_define_syntax(
        &mut self,
        form: ValueId,
        env: &mut MacroEnv,
    ) -> Result<(), ArrivalError> {
        let (items, tail) = self.arena.split_list(form);
        if !matches!(self.arena.slot(tail).payload, ValuePayload::Nil) || items.len() != 3 {
            return Err(ArrivalError::syntax(
                "define-syntax expects (define-syntax <name> (syntax-rules ...))",
            ));
        }
        let Some(name) = self.arena.as_symbol(items[1]) else {
            return Err(ArrivalError::syntax("define-syntax name must be a symbol"));
        };
        let transformer = self.compile_syntax_rules(items[2], &env.renames)?;
        env.macros.insert(name, transformer);
        env.shadows.remove(&name);
        env.renames.remove(&name);
        self.macro_count += 1;
        Ok(())
    }

    fn register_define_syntax_rule(
        &mut self,
        form: ValueId,
        env: &mut MacroEnv,
    ) -> Result<(), ArrivalError> {
        let (items, tail) = self.arena.split_list(form);
        if !matches!(self.arena.slot(tail).payload, ValuePayload::Nil) || items.len() != 3 {
            return Err(ArrivalError::syntax(
                "define-syntax-rule expects (define-syntax-rule (<name> <pat> ...) <template>)",
            ));
        }
        let (pat_items, _) = self.arena.split_list(items[1]);
        let Some(&head) = pat_items.first() else {
            return Err(ArrivalError::syntax("define-syntax-rule pattern must be a list"));
        };
        let Some(name) = self.arena.as_symbol(head) else {
            return Err(ArrivalError::syntax("define-syntax-rule name must be a symbol"));
        };
        let mut transformer = SyntaxRulesTransformer {
            ellipsis: Some(self.s_ellipsis),
            underscore: self.s_underscore,
            literals: HashMap::new(),
            rules: vec![SyntaxRule {
                pattern: items[1],
                template: items[2],
            }],
            free_vars: HashSet::new(),
            def_renames: env.renames.clone(),
        };
        if let Some((_, pat_cdr)) = self.arena.as_pair(items[1]) {
            self.check_linear_pattern(pat_cdr, &transformer)?;
        }
        transformer.free_vars = self.collect_transformer_free_vars(&transformer);
        env.macros.insert(name, transformer);
        env.shadows.remove(&name);
        env.renames.remove(&name);
        self.macro_count += 1;
        Ok(())
    }

    fn compile_syntax_rules(
        &self,
        spec: ValueId,
        def_renames: &HashMap<SymbolId, SymbolId>,
    ) -> Result<SyntaxRulesTransformer, ArrivalError> {
        let (items, tail) = self.arena.split_list(spec);
        if !matches!(self.arena.slot(tail).payload, ValuePayload::Nil) || items.len() < 2 {
            return Err(ArrivalError::syntax(
                "expected (syntax-rules (<literal> ...) <rule> ...)",
            ));
        }
        if self.arena.as_symbol(items[0]) != Some(self.s_syntax_rules) {
            return Err(ArrivalError::syntax("define-syntax transformer must be syntax-rules"));
        }

        let (ellipsis_sym, lit_idx, rules_start) =
            if let Some(custom_ell) = self.arena.as_symbol(items[1]) {
                if items.len() < 3 {
                    return Err(ArrivalError::syntax(
                        "syntax-rules with custom ellipsis requires (<literal> ...)",
                    ));
                }
                (custom_ell, 2, 3)
            } else {
                (self.s_ellipsis, 1, 2)
            };

        let (lit_items, lit_tail) = self.arena.split_list(items[lit_idx]);
        if !matches!(self.arena.slot(lit_tail).payload, ValuePayload::Nil) {
            return Err(ArrivalError::syntax(
                "syntax-rules: wrong identifier in literal list (expected a proper list of symbols)",
            ));
        }
        let mut literals = HashMap::new();
        for &lit in &lit_items {
            let Some(sym) = self.arena.as_symbol(lit) else {
                return Err(ArrivalError::syntax(
                    "syntax-rules: wrong identifier in literal list (expected a symbol)",
                ));
            };
            let minted = (self.arena.flags(lit) & ValueFlags::MACRO_MINTED) != 0;
            literals.insert(sym, minted);
        }

        // R7RS §4.3.2: if the ellipsis identifier appears in the literals list,
        // literal takes priority over ellipsis (ellipsis is disabled).
        let ellipsis = if literals.contains_key(&ellipsis_sym) {
            None
        } else {
            Some(ellipsis_sym)
        };

        let mut rules = Vec::new();
        for &rule_node in &items[rules_start..] {
            let (r_items, r_tail) = self.arena.split_list(rule_node);
            if !matches!(self.arena.slot(r_tail).payload, ValuePayload::Nil) || r_items.len() != 2 {
                return Err(ArrivalError::syntax("syntax-rules rule must be (<pattern> <template>)"));
            }
            rules.push(SyntaxRule {
                pattern: r_items[0],
                template: r_items[1],
            });
        }

        let mut tr = SyntaxRulesTransformer {
            ellipsis,
            underscore: self.s_underscore,
            literals,
            rules,
            free_vars: HashSet::new(),
            def_renames: def_renames.clone(),
        };
        for rule in &tr.rules {
            if let Some((_, pat_cdr)) = self.arena.as_pair(rule.pattern) {
                self.check_linear_pattern(pat_cdr, &tr)?;
            }
        }
        tr.free_vars = self.collect_transformer_free_vars(&tr);
        Ok(tr)
    }

    fn check_linear_pattern(
        &self,
        pat: ValueId,
        tr: &SyntaxRulesTransformer,
    ) -> Result<(), ArrivalError> {
        let mut seen: HashSet<SymbolId> = HashSet::new();
        let mut stack: Vec<ValueId> = vec![pat];
        while let Some(node) = stack.pop() {
            let mut cur = node;
            loop {
                match self.arena.slot(cur).payload {
                    ValuePayload::Symbol(s) => {
                        if !self.is_literal_node(cur, s, tr)
                            && s != tr.underscore
                            && tr.ellipsis != Some(s)
                            && !seen.insert(s)
                        {
                            return Err(ArrivalError::syntax(format!(
                                "syntax-rules: pattern variable `{}' occurs more than once in a pattern",
                                self.arena.symbol_name(s)
                            ))
                            .with_hint(
                                "bind each pattern variable once and compare the captured values in the template, e.g. (if (equal? a b) …)",
                            ));
                        }
                        break;
                    }
                    ValuePayload::Pair { car, cdr } => {
                        stack.push(car);
                        cur = cdr;
                    }
                    ValuePayload::Vector { .. } => {
                        if let Some(elems) = self.arena.as_vector(cur) {
                            stack.extend_from_slice(elems);
                        }
                        break;
                    }
                    _ => break,
                }
            }
        }
        Ok(())
    }

    fn collect_transformer_free_vars(&self, tr: &SyntaxRulesTransformer) -> HashSet<SymbolId> {
        let mut free = HashSet::new();
        for rule in &tr.rules {
            let Some((_, pat_cdr)) = self.arena.as_pair(rule.pattern) else {
                continue;
            };
            let mut pat_vars = HashSet::new();
            self.collect_pattern_vars(pat_cdr, tr, &mut pat_vars);
            let mut binders = HashSet::new();
            self.collect_template_binders(rule.template, tr, &pat_vars, &mut binders);
            self.collect_free_in_template(rule.template, tr, &pat_vars, &binders, &mut free);
        }
        free
    }

    fn collect_free_in_template(
        &self,
        node: ValueId,
        tr: &SyntaxRulesTransformer,
        pat_vars: &HashSet<SymbolId>,
        binders: &HashSet<SymbolId>,
        out: &mut HashSet<SymbolId>,
    ) {
        let mut stack = vec![node];
        while let Some(mut cur) = stack.pop() {
            loop {
                match self.arena.slot(cur).payload {
                    ValuePayload::Symbol(s) => {
                        if !pat_vars.contains(&s)
                            && !binders.contains(&s)
                            && tr.ellipsis != Some(s)
                            && s != tr.underscore
                            && !tr.literals.contains_key(&s)
                        {
                            out.insert(s);
                        }
                        break;
                    }
                    ValuePayload::Pair { car, cdr } => {
                        if self.arena.as_symbol(car) == Some(self.s_quote) {
                            break;
                        }
                        stack.push(car);
                        cur = cdr;
                    }
                    ValuePayload::Vector { .. } => {
                        if let Some(elems) = self.arena.as_vector(cur) {
                            stack.extend_from_slice(elems);
                        }
                        break;
                    }
                    _ => break,
                }
            }
        }
    }

    fn expand_expr(
        &mut self,
        root_expr: ValueId,
        env: &MacroEnv,
        root_depth: usize,
    ) -> Result<ValueId, ArrivalError> {
        let mut frames: Vec<ExpandFrame> = Vec::new();
        let mut cur_expr = root_expr;
        let mut cur_depth = root_depth;

        loop {
            if cur_depth > MAX_EXPANSION_DEPTH {
                return Err(ArrivalError::budget_exceeded(format!(
                    "maximum macro expansion depth ({MAX_EXPANSION_DEPTH}) exceeded"
                )));
            }

            let leaf_result: ValueId = match self.arena.slot(cur_expr).payload {
                ValuePayload::Symbol(s) => {
                    if (self.arena.flags(cur_expr) & ValueFlags::MACRO_MINTED) == 0
                        && let Some(&hyg) = env.renames.get(&s)
                    {
                        let id = self.arena.alloc_symbol_id(hyg);
                        if let Some(sp) = self.arena.span(cur_expr) {
                            self.arena.set_span(id, sp);
                        }
                        id
                    } else {
                        cur_expr
                    }
                }
                ValuePayload::Pair { .. } => {
                    let (items, tail) = self.arena.split_list(cur_expr);
                    let proper = matches!(self.arena.slot(tail).payload, ValuePayload::Nil);
                    let head = items[0];

                    let mut handled: Option<ValueId> = None;
                    let mut macro_rewritten: Option<ValueId> = None;
                    let mut pushed_child: Option<(ValueId, usize)> = None;

                    if let Some(hsym) = self.arena.as_symbol(head) {
                        // If the head is a non-minted alpha-renamed local variable, treat as a call.
                        let is_renamed_call = (self.arena.flags(head) & ValueFlags::MACRO_MINTED)
                            == 0
                            && env.renames.contains_key(&hsym);

                        if !is_renamed_call {
                            // Check macro invocation first (respecting local shadows).
                            if let Some(transformer) = env.lookup_macro(hsym).cloned() {
                                let renamed_input = self.rename_macro_args(cur_expr, &env.renames);
                                let rewritten =
                                    self.apply_transformer(&transformer, renamed_input, env)?;
                                macro_rewritten = Some(rewritten);
                            } else if self.is_core_form(head, hsym, env) {
                                if hsym == self.s_quote {
                                    handled = Some(cur_expr);
                                } else if hsym == self.s_quasiquote {
                                    handled =
                                        Some(self.expand_quasiquote(cur_expr, env, cur_depth)?);
                                } else if hsym == self.s_let_syntax && proper {
                                    handled = Some(self.expand_let_syntax(
                                        cur_expr, env, false, cur_depth,
                                    )?);
                                } else if hsym == self.s_letrec_syntax && proper {
                                    handled = Some(self.expand_let_syntax(
                                        cur_expr, env, true, cur_depth,
                                    )?);
                                } else if hsym == self.s_lambda && proper {
                                    handled = Some(self.expand_lambda(cur_expr, env, cur_depth)?);
                                } else if hsym == self.s_case_lambda && proper {
                                    handled =
                                        Some(self.expand_case_lambda(cur_expr, env, cur_depth)?);
                                } else if (hsym == self.s_let || hsym == self.s_let_star) && proper
                                {
                                    handled = Some(self.expand_let_like(
                                        cur_expr,
                                        env,
                                        hsym == self.s_let_star,
                                        cur_depth,
                                    )?);
                                } else if (hsym == self.s_letrec || hsym == self.s_letrec_star)
                                    && proper
                                {
                                    handled =
                                        Some(self.expand_letrec_like(cur_expr, env, cur_depth)?);
                                } else if hsym == self.s_define && proper {
                                    if items.len() >= 3
                                        && self.arena.as_pair(items[1]).is_none()
                                    {
                                        let orig_val = items[2];
                                        frames.push(ExpandFrame::DefineValue {
                                            orig: cur_expr,
                                            kw: items[0],
                                            name: items[1],
                                            orig_val,
                                        });
                                        pushed_child = Some((orig_val, cur_depth));
                                    } else {
                                        handled =
                                            Some(self.expand_define(cur_expr, env, cur_depth)?);
                                    }
                                } else if hsym == self.s_cond && proper {
                                    handled = Some(self.expand_cond(cur_expr, env, cur_depth)?);
                                } else if hsym == self.s_case && proper {
                                    handled = Some(self.expand_case(cur_expr, env, cur_depth)?);
                                } else if hsym == self.s_guard && proper {
                                    handled = Some(self.expand_guard(cur_expr, env, cur_depth)?);
                                }
                            }
                        }
                    }

                    if let Some(rewritten) = macro_rewritten {
                        cur_expr = rewritten;
                        cur_depth += 1;
                        continue;
                    }
                    if let Some((next_expr, next_depth)) = pushed_child {
                        cur_expr = next_expr;
                        cur_depth = next_depth;
                        continue;
                    }
                    if let Some(val) = handled {
                        val
                    } else {
                        let first = items[0];
                        let len = items.len();
                        frames.push(ExpandFrame::List {
                            orig: cur_expr,
                            items,
                            tail,
                            next: Vec::with_capacity(len),
                            next_idx: 0,
                            in_tail: false,
                            changed: false,
                            depth: cur_depth,
                        });
                        cur_expr = first;
                        continue;
                    }
                }
                ValuePayload::Vector { .. }
                    if (self.arena.flags(cur_expr) & ValueFlags::EVAL_ELEMENTS) != 0 =>
                {
                    let elems: Vec<ValueId> =
                        self.arena.as_vector(cur_expr).unwrap_or(&[]).to_vec();
                    if let Some(&first) = elems.first() {
                        let len = elems.len();
                        frames.push(ExpandFrame::Vector {
                            orig: cur_expr,
                            elems,
                            next: Vec::with_capacity(len),
                            next_idx: 0,
                            changed: false,
                            depth: cur_depth,
                        });
                        cur_expr = first;
                        continue;
                    }
                    cur_expr
                }
                ValuePayload::Dict { .. }
                    if (self.arena.flags(cur_expr) & ValueFlags::DICT_LITERAL) != 0 =>
                {
                    let entries: Vec<(ValueId, ValueId)> =
                        self.arena.as_dict(cur_expr).unwrap_or(&[]).to_vec();
                    if let Some(&(first_k, _)) = entries.first() {
                        let len = entries.len();
                        let pending_key = self.arena.nil();
                        frames.push(ExpandFrame::Dict {
                            orig: cur_expr,
                            entries,
                            next: Vec::with_capacity(len),
                            next_idx: 0,
                            in_val: false,
                            pending_key,
                            changed: false,
                            depth: cur_depth,
                        });
                        cur_expr = first_k;
                        continue;
                    }
                    cur_expr
                }
                _ => cur_expr,
            };

            let mut val = leaf_result;
            let mut next_dispatch: Option<(ValueId, usize)> = None;
            while let Some(frame) = frames.last_mut() {
                match frame {
                    ExpandFrame::List {
                        items,
                        tail,
                        next,
                        next_idx,
                        in_tail,
                        changed,
                        depth,
                        ..
                    } => {
                        if !*in_tail {
                            if val != items[*next_idx] {
                                *changed = true;
                            }
                            next.push(val);
                            *next_idx += 1;
                            if *next_idx < items.len() {
                                next_dispatch = Some((items[*next_idx], *depth));
                                break;
                            }
                            if !matches!(self.arena.slot(*tail).payload, ValuePayload::Nil) {
                                *in_tail = true;
                                next_dispatch = Some((*tail, *depth));
                                break;
                            }
                            let Some(ExpandFrame::List {
                                orig,
                                tail,
                                next,
                                changed,
                                ..
                            }) = frames.pop()
                            else {
                                unreachable!();
                            };
                            val = if !changed {
                                orig
                            } else {
                                let id = self.arena.alloc_improper_list(&next, tail);
                                if let Some(sp) = self.arena.span(orig) {
                                    self.arena.set_span(id, sp);
                                }
                                id
                            };
                        } else {
                            let Some(ExpandFrame::List {
                                orig,
                                tail,
                                next,
                                changed,
                                ..
                            }) = frames.pop()
                            else {
                                unreachable!();
                            };
                            let changed = changed || val != tail;
                            val = if !changed {
                                orig
                            } else {
                                let id = self.arena.alloc_improper_list(&next, val);
                                if let Some(sp) = self.arena.span(orig) {
                                    self.arena.set_span(id, sp);
                                }
                                id
                            };
                        }
                    }
                    ExpandFrame::Vector {
                        elems,
                        next,
                        next_idx,
                        changed,
                        depth,
                        ..
                    } => {
                        if val != elems[*next_idx] {
                            *changed = true;
                        }
                        next.push(val);
                        *next_idx += 1;
                        if *next_idx < elems.len() {
                            next_dispatch = Some((elems[*next_idx], *depth));
                            break;
                        }
                        let Some(ExpandFrame::Vector {
                            orig,
                            next,
                            changed,
                            ..
                        }) = frames.pop()
                        else {
                            unreachable!();
                        };
                        val = if !changed {
                            orig
                        } else {
                            let id = self.arena.alloc_vector(&next, self.arena.flags(orig));
                            if let Some(sp) = self.arena.span(orig) {
                                self.arena.set_span(id, sp);
                            }
                            id
                        };
                    }
                    ExpandFrame::Dict {
                        entries,
                        next,
                        next_idx,
                        in_val,
                        pending_key,
                        changed,
                        depth,
                        ..
                    } => {
                        if !*in_val {
                            *pending_key = val;
                            *in_val = true;
                            next_dispatch = Some((entries[*next_idx].1, *depth));
                            break;
                        }
                        let (ok, ov) = entries[*next_idx];
                        if *pending_key != ok || val != ov {
                            *changed = true;
                        }
                        next.push((*pending_key, val));
                        *next_idx += 1;
                        *in_val = false;
                        if *next_idx < entries.len() {
                            next_dispatch = Some((entries[*next_idx].0, *depth));
                            break;
                        }
                        let Some(ExpandFrame::Dict {
                            orig,
                            next,
                            changed,
                            ..
                        }) = frames.pop()
                        else {
                            unreachable!();
                        };
                        val = if !changed {
                            orig
                        } else {
                            let id = self.arena.alloc_dict(&next, self.arena.flags(orig));
                            if let Some(sp) = self.arena.span(orig) {
                                self.arena.set_span(id, sp);
                            }
                            id
                        };
                    }
                    ExpandFrame::DefineValue { .. } => {
                        let Some(ExpandFrame::DefineValue {
                            orig,
                            kw,
                            name,
                            orig_val,
                        }) = frames.pop()
                        else {
                            unreachable!();
                        };
                        val = if val == orig_val {
                            orig
                        } else {
                            let id = self.arena.alloc_list(&[kw, name, val]);
                            if let Some(sp) = self.arena.span(orig) {
                                self.arena.set_span(id, sp);
                            }
                            id
                        };
                    }
                }
            }

            if let Some((next_expr, next_depth)) = next_dispatch {
                cur_expr = next_expr;
                cur_depth = next_depth;
            } else {
                return Ok(val);
            }
        }
    }

    fn expand_body(
        &mut self,
        body: &[ValueId],
        env: &MacroEnv,
        depth: usize,
    ) -> Result<(Vec<ValueId>, bool, bool), ArrivalError> {
        let mut cur_env = env.clone();
        let mut queue: VecDeque<ValueId> = body.iter().copied().collect();
        let mut out = Vec::with_capacity(body.len());
        let mut changed = false;
        let mut has_define = false;

        while let Some(form) = queue.pop_front() {
            if let Some((head, _)) = self.arena.as_pair(form)
                && let Some(hsym) = self.arena.as_symbol(head)
            {
                let is_renamed_call = (self.arena.flags(head) & ValueFlags::MACRO_MINTED) == 0
                    && cur_env.renames.contains_key(&hsym);
                if !is_renamed_call {
                    if let Some(transformer) = cur_env.lookup_macro(hsym).cloned() {
                        let renamed_input = self.rename_macro_args(form, &cur_env.renames);
                        let rewritten =
                            self.apply_transformer(&transformer, renamed_input, &cur_env)?;
                        queue.push_front(rewritten);
                        changed = true;
                        continue;
                    }
                    if hsym == self.s_define_syntax && self.is_core_form(head, hsym, &cur_env) {
                        self.register_define_syntax(form, &mut cur_env)?;
                        changed = true;
                        continue;
                    }
                    if hsym == self.s_define_syntax_rule && self.is_core_form(head, hsym, &cur_env) {
                        self.register_define_syntax_rule(form, &mut cur_env)?;
                        changed = true;
                        continue;
                    }
                    if hsym == self.s_begin && self.is_core_form(head, hsym, &cur_env) {
                        let (items, tail) = self.arena.split_list(form);
                        if matches!(self.arena.slot(tail).payload, ValuePayload::Nil) {
                            let mut has_inner_syntax = false;
                            for &sub in &items[1..] {
                                if let Some((sh, _)) = self.arena.as_pair(sub)
                                    && let Some(ss) = self.arena.as_symbol(sh)
                                    && (ss == self.s_define_syntax
                                        || ss == self.s_define_syntax_rule)
                                {
                                    has_inner_syntax = true;
                                    break;
                                }
                            }
                            if has_inner_syntax {
                                for &sub in items[1..].iter().rev() {
                                    queue.push_front(sub);
                                }
                                changed = true;
                                continue;
                            }
                        }
                    }
                    if hsym == self.s_define && self.is_core_form(head, hsym, &cur_env) {
                        has_define = true;
                        let e = self.expand_define(form, &cur_env, depth)?;
                        if e != form {
                            changed = true;
                        }
                        out.push(e);
                        let (d_items, _) = self.arena.split_list(form);
                        if let Some(&target) = d_items.get(1) {
                            if let Some(sym) = self.arena.as_symbol(target) {
                                cur_env.shadows.insert(sym);
                                cur_env.renames.remove(&sym);
                            } else if let Some((fname, _)) = self.arena.as_pair(target)
                                && let Some(sym) = self.arena.as_symbol(fname)
                            {
                                cur_env.shadows.insert(sym);
                                cur_env.renames.remove(&sym);
                            }
                        }
                        continue;
                    }
                }
            }
            let e = self.expand_expr(form, &cur_env, depth)?;
            if e != form {
                changed = true;
            }
            out.push(e);
        }

        Ok((out, changed, has_define))
    }

    fn expand_let_syntax(
        &mut self,
        expr: ValueId,
        env: &MacroEnv,
        _recursive: bool,
        depth: usize,
    ) -> Result<ValueId, ArrivalError> {
        let (items, _) = self.arena.split_list(expr);
        if items.len() < 3 {
            return Err(ArrivalError::syntax("let-syntax expects (let-syntax (<binding> ...) <body> ...)"));
        }
        let (bindings, b_tail) = self.arena.split_list(items[1]);
        if !matches!(self.arena.slot(b_tail).payload, ValuePayload::Nil) {
            return Err(ArrivalError::syntax("let-syntax bindings must be a proper list"));
        }
        let mut local_env = env.clone();
        for &b in &bindings {
            let (pair, p_tail) = self.arena.split_list(b);
            if !matches!(self.arena.slot(p_tail).payload, ValuePayload::Nil) || pair.len() != 2 {
                return Err(ArrivalError::syntax("let-syntax binding must be (<name> (syntax-rules ...))"));
            }
            let Some(name) = self.arena.as_symbol(pair[0]) else {
                return Err(ArrivalError::syntax("let-syntax binding name must be a symbol"));
            };
            let tr = self.compile_syntax_rules(pair[1], &env.renames)?;
            local_env.macros.insert(name, tr);
            local_env.shadows.remove(&name);
            local_env.renames.remove(&name);
        }
        let (body_out, _, has_define) = self.expand_body(&items[2..], &local_env, depth)?;
        if has_define {
            // Wrap in `(let () ...)` so internal definitions inside `let-syntax`
            // do not collide with outer definitions in the enclosing scope (R7RS/Chibi L540).
            let let_sym = self.arena.alloc_symbol_id(self.s_let);
            let nil_val = self.arena.nil();
            let mut all = Vec::with_capacity(2 + body_out.len());
            all.push(let_sym);
            all.push(nil_val);
            all.extend(body_out);
            let id = self.arena.alloc_list(&all);
            if let Some(sp) = self.arena.span(expr) {
                self.arena.set_span(id, sp);
            }
            return Ok(id);
        }
        if body_out.is_empty() {
            let begin_sym = self.arena.alloc_symbol_id(self.s_begin);
            return Ok(self.arena.alloc_list(&[begin_sym]));
        }
        if body_out.len() == 1 {
            return Ok(body_out[0]);
        }
        let begin_sym = self.arena.alloc_symbol_id(self.s_begin);
        let mut all = Vec::with_capacity(1 + body_out.len());
        all.push(begin_sym);
        all.extend(body_out);
        let id = self.arena.alloc_list(&all);
        if let Some(sp) = self.arena.span(expr) {
            self.arena.set_span(id, sp);
        }
        Ok(id)
    }

    fn bind_formal_renames(
        &mut self,
        node: ValueId,
        base_env: &MacroEnv,
        target_env: &mut MacroEnv,
    ) -> (ValueId, bool) {
        let mut spine: Vec<(ValueId, ValueId, bool)> = Vec::new();
        let mut cur = node;
        let (tail_res, mut changed) = loop {
            match self.arena.slot(cur).payload {
                ValuePayload::Symbol(sym) => {
                    let is_minted = (self.arena.flags(cur) & ValueFlags::MACRO_MINTED) != 0;
                    if !is_minted && self.needs_alpha_rename(sym, base_env) {
                        let hyg = self.fresh_hyg_sym(sym);
                        let id = self.alloc_hyg_sym_node(hyg, self.arena.span(cur));
                        target_env.renames.insert(sym, hyg);
                        target_env.shadows.insert(hyg);
                        break (id, true);
                    } else {
                        target_env.shadows.insert(sym);
                        target_env.renames.remove(&sym);
                        break (cur, false);
                    }
                }
                ValuePayload::Pair { car, cdr } => {
                    let (nc, c1) = self.bind_formal_renames(car, base_env, target_env);
                    spine.push((cur, nc, c1));
                    cur = cdr;
                }
                _ => break (cur, false),
            }
        };
        let mut acc = tail_res;
        for (pair_node, new_car, c1) in spine.into_iter().rev() {
            if !c1 && !changed {
                acc = pair_node;
            } else {
                let id = self.arena.cons(new_car, acc);
                if let Some(sp) = self.arena.span(pair_node) {
                    self.arena.set_span(id, sp);
                }
                acc = id;
                changed = true;
            }
        }
        (acc, changed)
    }

    fn expand_lambda(
        &mut self,
        expr: ValueId,
        env: &MacroEnv,
        depth: usize,
    ) -> Result<ValueId, ArrivalError> {
        let (items, _) = self.arena.split_list(expr);
        if items.len() < 3 {
            return Ok(expr);
        }
        let mut body_env = env.clone();
        let (new_formals, mut changed) = self.bind_formal_renames(items[1], env, &mut body_env);
        let (next_body, body_changed, _) = self.expand_body(&items[2..], &body_env, depth)?;
        changed |= body_changed;
        if !changed {
            return Ok(expr);
        }
        let mut next = Vec::with_capacity(2 + next_body.len());
        next.push(items[0]);
        next.push(new_formals);
        next.extend(next_body);
        let id = self.arena.alloc_list(&next);
        if let Some(sp) = self.arena.span(expr) {
            self.arena.set_span(id, sp);
        }
        Ok(id)
    }

    fn expand_case_lambda(
        &mut self,
        expr: ValueId,
        env: &MacroEnv,
        depth: usize,
    ) -> Result<ValueId, ArrivalError> {
        let (items, _) = self.arena.split_list(expr);
        let mut out = vec![items[0]];
        let mut changed = false;
        for &clause in &items[1..] {
            let (c_items, c_tail) = self.arena.split_list(clause);
            if !matches!(self.arena.slot(c_tail).payload, ValuePayload::Nil) || c_items.len() < 2 {
                out.push(clause);
                continue;
            }
            let mut body_env = env.clone();
            let (new_formals, f_changed) =
                self.bind_formal_renames(c_items[0], env, &mut body_env);
            let (next_body, b_changed, _) = self.expand_body(&c_items[1..], &body_env, depth)?;
            if f_changed || b_changed {
                changed = true;
                let mut next_c = Vec::with_capacity(1 + next_body.len());
                next_c.push(new_formals);
                next_c.extend(next_body);
                out.push(self.arena.alloc_list(&next_c));
            } else {
                out.push(clause);
            }
        }
        if !changed {
            return Ok(expr);
        }
        let id = self.arena.alloc_list(&out);
        if let Some(sp) = self.arena.span(expr) {
            self.arena.set_span(id, sp);
        }
        Ok(id)
    }

    fn expand_let_like(
        &mut self,
        expr: ValueId,
        env: &MacroEnv,
        is_star: bool,
        depth: usize,
    ) -> Result<ValueId, ArrivalError> {
        let (items, _) = self.arena.split_list(expr);
        if items.len() < 3 {
            return Ok(expr);
        }
        // Named let: `(let name ((k v) ...) body ...)`
        let (named_opt, bind_idx, body_idx) = if let Some(name) = self.arena.as_symbol(items[1]) {
            if items.len() < 4 {
                return Ok(expr);
            }
            (Some(name), 2, 3)
        } else {
            (None, 1, 2)
        };

        let (bindings, _) = self.arena.split_list(items[bind_idx]);
        let mut cur_env = env.clone();
        let mut body_env = env.clone();
        let mut changed = false;
        let mut next_named_node = named_opt.map(|_| items[1]);
        if let Some(n) = named_opt {
            let is_minted = (self.arena.flags(items[1]) & ValueFlags::MACRO_MINTED) != 0;
            if !is_minted && self.needs_alpha_rename(n, env) {
                let hyg = self.fresh_hyg_sym(n);
                next_named_node = Some(self.alloc_hyg_sym_node(hyg, self.arena.span(items[1])));
                body_env.renames.insert(n, hyg);
                body_env.shadows.insert(hyg);
                changed = true;
            } else {
                body_env.shadows.insert(n);
                body_env.renames.remove(&n);
            }
        }

        let mut next_bindings = Vec::with_capacity(bindings.len());
        for &b in &bindings {
            let (pair, p_tail) = self.arena.split_list(b);
            if matches!(self.arena.slot(p_tail).payload, ValuePayload::Nil) && pair.len() == 2 {
                let init_env = if is_star { &cur_env } else { env };
                let e_init = self.expand_expr(pair[1], init_env, depth)?;
                let mut b_name_node = pair[0];
                let mut b_changed = e_init != pair[1];
                if let Some(sym) = self.arena.as_symbol(pair[0]) {
                    let check_env = if is_star { &cur_env } else { env };
                    let is_minted = (self.arena.flags(pair[0]) & ValueFlags::MACRO_MINTED) != 0;
                    if !is_minted && self.needs_alpha_rename(sym, check_env) {
                        let hyg = self.fresh_hyg_sym(sym);
                        b_name_node = self.alloc_hyg_sym_node(hyg, self.arena.span(pair[0]));
                        b_changed = true;
                        body_env.renames.insert(sym, hyg);
                        body_env.shadows.insert(hyg);
                        if is_star {
                            cur_env.renames.insert(sym, hyg);
                            cur_env.shadows.insert(hyg);
                        }
                    } else {
                        body_env.shadows.insert(sym);
                        body_env.renames.remove(&sym);
                        if is_star {
                            cur_env.shadows.insert(sym);
                            cur_env.renames.remove(&sym);
                        }
                    }
                }
                if b_changed {
                    changed = true;
                    next_bindings.push(self.arena.alloc_list(&[b_name_node, e_init]));
                } else {
                    next_bindings.push(b);
                }
            } else {
                next_bindings.push(b);
            }
        }

        let (next_body, body_changed, _) = self.expand_body(&items[body_idx..], &body_env, depth)?;
        changed |= body_changed;
        if !changed {
            return Ok(expr);
        }
        let mut out = Vec::with_capacity(2 + next_body.len() + usize::from(named_opt.is_some()));
        out.push(items[0]);
        if let Some(nn) = next_named_node {
            out.push(nn);
        }
        out.push(self.arena.alloc_list(&next_bindings));
        out.extend(next_body);
        let id = self.arena.alloc_list(&out);
        if let Some(sp) = self.arena.span(expr) {
            self.arena.set_span(id, sp);
        }
        Ok(id)
    }

    fn expand_letrec_like(
        &mut self,
        expr: ValueId,
        env: &MacroEnv,
        depth: usize,
    ) -> Result<ValueId, ArrivalError> {
        let (items, _) = self.arena.split_list(expr);
        if items.len() < 3 {
            return Ok(expr);
        }
        let (bindings, _) = self.arena.split_list(items[1]);
        let mut inner_env = env.clone();
        let mut changed = false;
        let mut renamed_binders: Vec<Option<ValueId>> = Vec::with_capacity(bindings.len());
        for &b in &bindings {
            let (pair, _) = self.arena.split_list(b);
            if let Some(&first) = pair.first()
                && let Some(sym) = self.arena.as_symbol(first)
            {
                let is_minted = (self.arena.flags(first) & ValueFlags::MACRO_MINTED) != 0;
                if !is_minted && self.needs_alpha_rename(sym, env) {
                    let hyg = self.fresh_hyg_sym(sym);
                    let node = self.alloc_hyg_sym_node(hyg, self.arena.span(first));
                    inner_env.renames.insert(sym, hyg);
                    inner_env.shadows.insert(hyg);
                    renamed_binders.push(Some(node));
                    changed = true;
                } else {
                    inner_env.shadows.insert(sym);
                    inner_env.renames.remove(&sym);
                    renamed_binders.push(None);
                }
            } else {
                renamed_binders.push(None);
            }
        }
        let mut next_bindings = Vec::with_capacity(bindings.len());
        for (idx, &b) in bindings.iter().enumerate() {
            let (pair, p_tail) = self.arena.split_list(b);
            if matches!(self.arena.slot(p_tail).payload, ValuePayload::Nil) && pair.len() == 2 {
                let e_init = self.expand_expr(pair[1], &inner_env, depth)?;
                let b_name = renamed_binders[idx].unwrap_or(pair[0]);
                if e_init != pair[1] || renamed_binders[idx].is_some() {
                    changed = true;
                    next_bindings.push(self.arena.alloc_list(&[b_name, e_init]));
                } else {
                    next_bindings.push(b);
                }
            } else {
                next_bindings.push(b);
            }
        }
        let (next_body, body_changed, _) = self.expand_body(&items[2..], &inner_env, depth)?;
        changed |= body_changed;
        if !changed {
            return Ok(expr);
        }
        let mut out = Vec::with_capacity(2 + next_body.len());
        out.push(items[0]);
        out.push(self.arena.alloc_list(&next_bindings));
        out.extend(next_body);
        let id = self.arena.alloc_list(&out);
        if let Some(sp) = self.arena.span(expr) {
            self.arena.set_span(id, sp);
        }
        Ok(id)
    }

    fn expand_define(
        &mut self,
        expr: ValueId,
        env: &MacroEnv,
        depth: usize,
    ) -> Result<ValueId, ArrivalError> {
        let (items, _) = self.arena.split_list(expr);
        if items.len() < 3 {
            return Ok(expr);
        }
        if let Some((fname, fparams)) = self.arena.as_pair(items[1]) {
            let mut body_env = env.clone();
            if let Some(fsym) = self.arena.as_symbol(fname) {
                body_env.shadows.insert(fsym);
                body_env.renames.remove(&fsym);
            }
            let (new_params, p_changed) = self.bind_formal_renames(fparams, env, &mut body_env);
            let (next_body, b_changed, _) = self.expand_body(&items[2..], &body_env, depth)?;
            if !p_changed && !b_changed {
                return Ok(expr);
            }
            let sig = if p_changed {
                self.arena.cons(fname, new_params)
            } else {
                items[1]
            };
            let mut out = Vec::with_capacity(2 + next_body.len());
            out.push(items[0]);
            out.push(sig);
            out.extend(next_body);
            let id = self.arena.alloc_list(&out);
            if let Some(sp) = self.arena.span(expr) {
                self.arena.set_span(id, sp);
            }
            Ok(id)
        } else {
            let e = self.expand_expr(items[2], env, depth)?;
            if e == items[2] {
                return Ok(expr);
            }
            let id = self.arena.alloc_list(&[items[0], items[1], e]);
            if let Some(sp) = self.arena.span(expr) {
                self.arena.set_span(id, sp);
            }
            Ok(id)
        }
    }

    fn expand_cond(
        &mut self,
        expr: ValueId,
        env: &MacroEnv,
        depth: usize,
    ) -> Result<ValueId, ArrivalError> {
        let (items, _) = self.arena.split_list(expr);
        let mut out = vec![items[0]];
        let mut changed = false;
        for &clause in &items[1..] {
            let (c_items, c_tail) = self.arena.split_list(clause);
            if !matches!(self.arena.slot(c_tail).payload, ValuePayload::Nil) || c_items.is_empty() {
                out.push(clause);
                continue;
            }
            let mut next_c = Vec::with_capacity(c_items.len());
            let mut c_changed = false;
            for (idx, &el) in c_items.iter().enumerate() {
                // Preserve auxiliary keywords `else` and `=>` in cond clauses.
                let is_aux = (idx == 0 && self.arena.as_symbol(el) == Some(self.s_else))
                    || (idx == 1 && self.arena.as_symbol(el) == Some(self.s_arrow));
                let next_el = if is_aux {
                    el
                } else {
                    self.expand_expr(el, env, depth)?
                };
                if next_el != el {
                    c_changed = true;
                }
                next_c.push(next_el);
            }
            if c_changed {
                changed = true;
                out.push(self.arena.alloc_list(&next_c));
            } else {
                out.push(clause);
            }
        }
        if !changed {
            return Ok(expr);
        }
        let id = self.arena.alloc_list(&out);
        if let Some(sp) = self.arena.span(expr) {
            self.arena.set_span(id, sp);
        }
        Ok(id)
    }

    fn expand_case(
        &mut self,
        expr: ValueId,
        env: &MacroEnv,
        depth: usize,
    ) -> Result<ValueId, ArrivalError> {
        let (items, _) = self.arena.split_list(expr);
        if items.len() < 2 {
            return Ok(expr);
        }
        let mut out = vec![items[0]];
        let mut changed = false;
        let key = self.expand_expr(items[1], env, depth)?;
        if key != items[1] {
            changed = true;
        }
        out.push(key);
        for &clause in &items[2..] {
            let (c_items, c_tail) = self.arena.split_list(clause);
            if !matches!(self.arena.slot(c_tail).payload, ValuePayload::Nil) || c_items.is_empty() {
                out.push(clause);
                continue;
            }
            let mut next_c = vec![c_items[0]]; // datum list or `else` preserved
            let mut c_changed = false;
            for (idx, &el) in c_items[1..].iter().enumerate() {
                let next_el = if idx == 0 && self.arena.as_symbol(el) == Some(self.s_arrow) {
                    el
                } else {
                    self.expand_expr(el, env, depth)?
                };
                if next_el != el {
                    c_changed = true;
                }
                next_c.push(next_el);
            }
            if c_changed {
                changed = true;
                out.push(self.arena.alloc_list(&next_c));
            } else {
                out.push(clause);
            }
        }
        if !changed {
            return Ok(expr);
        }
        let id = self.arena.alloc_list(&out);
        if let Some(sp) = self.arena.span(expr) {
            self.arena.set_span(id, sp);
        }
        Ok(id)
    }

    fn expand_guard(
        &mut self,
        expr: ValueId,
        env: &MacroEnv,
        depth: usize,
    ) -> Result<ValueId, ArrivalError> {
        let (items, _) = self.arena.split_list(expr);
        if items.len() < 3 {
            return Ok(expr);
        }
        let (spec, _) = self.arena.split_list(items[1]);
        let mut clause_env = env.clone();
        if let Some(&var_node) = spec.first()
            && let Some(sym) = self.arena.as_symbol(var_node)
        {
            clause_env.shadows.insert(sym);
        }
        let mut next_spec = Vec::with_capacity(spec.len());
        let mut changed = false;
        if let Some(&var_node) = spec.first() {
            next_spec.push(var_node);
            for &clause in &spec[1..] {
                let (c_items, _) = self.arena.split_list(clause);
                let mut next_c = Vec::with_capacity(c_items.len());
                let mut c_changed = false;
                for (idx, &el) in c_items.iter().enumerate() {
                    let is_aux = (idx == 0 && self.arena.as_symbol(el) == Some(self.s_else))
                        || (idx == 1 && self.arena.as_symbol(el) == Some(self.s_arrow));
                    let next_el = if is_aux {
                        el
                    } else {
                        self.expand_expr(el, &clause_env, depth)?
                    };
                    if next_el != el {
                        c_changed = true;
                    }
                    next_c.push(next_el);
                }
                if c_changed {
                    changed = true;
                    next_spec.push(self.arena.alloc_list(&next_c));
                } else {
                    next_spec.push(clause);
                }
            }
        }
        let mut out = vec![items[0], self.arena.alloc_list(&next_spec)];
        for &b in &items[2..] {
            let eb = self.expand_expr(b, env, depth)?;
            if eb != b {
                changed = true;
            }
            out.push(eb);
        }
        if !changed {
            return Ok(expr);
        }
        let id = self.arena.alloc_list(&out);
        if let Some(sp) = self.arena.span(expr) {
            self.arena.set_span(id, sp);
        }
        Ok(id)
    }

    fn expand_quasiquote(
        &mut self,
        expr: ValueId,
        env: &MacroEnv,
        depth: usize,
    ) -> Result<ValueId, ArrivalError> {
        let (items, tail) = self.arena.split_list(expr);
        if !matches!(self.arena.slot(tail).payload, ValuePayload::Nil) || items.len() != 2 {
            return Ok(expr);
        }
        let inner = self.expand_qq_inner(items[1], env, 1, depth)?;
        if inner == items[1] {
            return Ok(expr);
        }
        let id = self.arena.alloc_list(&[items[0], inner]);
        if let Some(sp) = self.arena.span(expr) {
            self.arena.set_span(id, sp);
        }
        Ok(id)
    }

    fn expand_qq_inner(
        &mut self,
        node: ValueId,
        env: &MacroEnv,
        qq_depth: usize,
        depth: usize,
    ) -> Result<ValueId, ArrivalError> {
        let mut spine: Vec<(ValueId, ValueId, ValueId)> = Vec::new();
        let mut cur = node;
        let tail_res = loop {
            match self.arena.slot(cur).payload {
                ValuePayload::Pair { car, cdr } => {
                    if let Some(hsym) = self.arena.as_symbol(car) {
                        if hsym == self.s_quasiquote {
                            let (items, tail) = self.arena.split_list(cur);
                            if matches!(self.arena.slot(tail).payload, ValuePayload::Nil)
                                && items.len() == 2
                            {
                                let inner =
                                    self.expand_qq_inner(items[1], env, qq_depth + 1, depth)?;
                                if inner == items[1] {
                                    break cur;
                                }
                                break self.arena.alloc_list(&[car, inner]);
                            }
                        } else if hsym == self.s_unquote || hsym == self.s_unquote_splicing {
                            let (items, tail) = self.arena.split_list(cur);
                            if matches!(self.arena.slot(tail).payload, ValuePayload::Nil)
                                && items.len() == 2
                            {
                                let inner = if qq_depth == 1 {
                                    self.expand_expr(items[1], env, depth)?
                                } else {
                                    self.expand_qq_inner(items[1], env, qq_depth - 1, depth)?
                                };
                                if inner == items[1] {
                                    break cur;
                                }
                                break self.arena.alloc_list(&[car, inner]);
                            }
                        }
                    }
                    let nc = self.expand_qq_inner(car, env, qq_depth, depth)?;
                    spine.push((cur, car, nc));
                    cur = cdr;
                }
                _ => break cur,
            }
        };
        let mut acc = tail_res;
        let mut changed = tail_res != cur;
        for (pair_node, orig_car, new_car) in spine.into_iter().rev() {
            if !changed && new_car == orig_car {
                acc = pair_node;
            } else {
                acc = self.arena.cons(new_car, acc);
                changed = true;
            }
        }
        Ok(acc)
    }

    // ── syntax-rules matching & hygienic transcription ──────────────────────

    fn apply_transformer(
        &mut self,
        tr: &SyntaxRulesTransformer,
        input: ValueId,
        _env: &MacroEnv,
    ) -> Result<ValueId, ArrivalError> {
        let (_, input_cdr) = self.arena.as_pair(input).ok_or_else(|| {
            ArrivalError::syntax("macro invocation must be a pair")
        })?;
        for rule in &tr.rules {
            let Some((_, pat_cdr)) = self.arena.as_pair(rule.pattern) else {
                continue;
            };
            let mut bindings = HashMap::new();
            if self.match_pattern(pat_cdr, input_cdr, tr, &mut bindings) {
                let mut pat_vars = HashSet::new();
                self.collect_pattern_vars(pat_cdr, tr, &mut pat_vars);

                // Collect macro-introduced binding names inside the template for hygiene renaming.
                let mut introduced_binders = HashSet::new();
                self.collect_template_binders(rule.template, tr, &pat_vars, &mut introduced_binders);

                let mut rename_map = HashMap::new();
                for sym in introduced_binders {
                    if !self.is_auxiliary_keyword(sym) && !tr.literals.contains_key(&sym) {
                        let hyg = self.fresh_hyg_sym(sym);
                        rename_map.insert(sym, hyg);
                    }
                }

                let use_span = self.arena.span(input);
                let mut indices = Vec::new();
                let transcribed = self.transcribe(
                    rule.template,
                    &bindings,
                    &mut indices,
                    tr,
                    &rename_map,
                    use_span,
                    true,
                )?;
                let restored = self.restore_data_gensyms(transcribed, &rename_map, false);
                return Ok(restored);
            }
        }
        let head_name = self
            .arena
            .as_pair(input)
            .and_then(|(h, _)| self.arena.as_symbol(h))
            .map(|s| self.arena.symbol_name(s).to_owned())
            .unwrap_or_else(|| "?".to_owned());
        let patterns: Vec<String> = tr
            .rules
            .iter()
            .map(|r| self.arena.format_datum(r.pattern))
            .collect();
        let mut err = ArrivalError::syntax(format!("no matching syntax in macro ({head_name})"));
        if !patterns.is_empty() {
            err = err.with_hint(format!("this macro accepts: {}", patterns.join(" | ")));
        }
        Err(err)
    }

    fn collect_pattern_vars(
        &self,
        pat: ValueId,
        tr: &SyntaxRulesTransformer,
        out: &mut HashSet<SymbolId>,
    ) {
        let mut stack = vec![pat];
        while let Some(mut cur) = stack.pop() {
            loop {
                match self.arena.slot(cur).payload {
                    ValuePayload::Symbol(s) => {
                        if !self.is_literal_node(cur, s, tr)
                            && s != tr.underscore
                            && tr.ellipsis != Some(s)
                        {
                            out.insert(s);
                        }
                        break;
                    }
                    ValuePayload::Pair { car, cdr } => {
                        stack.push(car);
                        cur = cdr;
                    }
                    ValuePayload::Vector { .. } => {
                        if let Some(elems) = self.arena.as_vector(cur) {
                            stack.extend_from_slice(elems);
                        }
                        break;
                    }
                    _ => break,
                }
            }
        }
    }

    fn collect_template_binders(
        &self,
        tmpl: ValueId,
        tr: &SyntaxRulesTransformer,
        pat_vars: &HashSet<SymbolId>,
        out: &mut HashSet<SymbolId>,
    ) {
        let Some((head, _)) = self.arena.as_pair(tmpl) else {
            return;
        };
        let hsym = self.arena.as_symbol(head);
        let (items, _) = self.arena.split_list(tmpl);

        if hsym == Some(self.s_quote) {
            return;
        }
        if hsym == Some(self.s_syntax_rules) && items.len() >= 2 {
            // Collect pattern variables of nested `syntax-rules` rules so they cannot
            // be captured by an outer macro's substituted identifier (R7RS / Chibi L547).
            let (inner_ell, lit_idx, rules_start) =
                if let Some(custom) = self.arena.as_symbol(items[1]) {
                    if items.len() < 3 {
                        return;
                    }
                    (custom, 2, 3)
                } else {
                    (self.s_ellipsis, 1, 2)
                };
            let (lit_items, _) = self.arena.split_list(items[lit_idx]);
            let mut inner_lits = HashSet::new();
            for &lit in &lit_items {
                if let Some(s) = self.arena.as_symbol(lit) {
                    inner_lits.insert(s);
                }
            }
            let inner_ell_opt = if inner_lits.contains(&inner_ell) {
                None
            } else {
                Some(inner_ell)
            };
            for &rule_node in &items[rules_start..] {
                let (r_items, _) = self.arena.split_list(rule_node);
                if r_items.len() == 2
                    && let Some((_, pat_cdr)) = self.arena.as_pair(r_items[0])
                {
                    self.collect_nested_pat_binders(
                        pat_cdr,
                        inner_ell_opt,
                        &inner_lits,
                        pat_vars,
                        out,
                    );
                }
            }
            return;
        }
        if hsym == Some(self.s_lambda) && items.len() >= 2 {
            self.collect_binder_syms(items[1], pat_vars, out);
            for &b in &items[2..] {
                self.collect_template_binders(b, tr, pat_vars, out);
            }
            return;
        }
        if (hsym == Some(self.s_let)
            || hsym == Some(self.s_let_star)
            || hsym == Some(self.s_letrec)
            || hsym == Some(self.s_letrec_star))
            && items.len() >= 3
        {
            let (bind_idx, body_idx) = if hsym == Some(self.s_let)
                && let Some(named) = self.arena.as_symbol(items[1])
            {
                if !pat_vars.contains(&named) {
                    out.insert(named);
                }
                (2, 3)
            } else {
                (1, 2)
            };
            if let Some(&bind_list) = items.get(bind_idx) {
                let (binds, _) = self.arena.split_list(bind_list);
                for &b in &binds {
                    let (pair, _) = self.arena.split_list(b);
                    if let Some(&name_node) = pair.first()
                        && let Some(sym) = self.arena.as_symbol(name_node)
                        && !pat_vars.contains(&sym)
                    {
                        out.insert(sym);
                    }
                    if let Some(&init_node) = pair.get(1) {
                        self.collect_template_binders(init_node, tr, pat_vars, out);
                    }
                }
            }
            for &sub in &items[body_idx..] {
                self.collect_template_binders(sub, tr, pat_vars, out);
            }
            return;
        }
        if hsym == Some(self.s_define) && items.len() >= 2 {
            if let Some(sym) = self.arena.as_symbol(items[1]) {
                if !pat_vars.contains(&sym) {
                    out.insert(sym);
                }
            } else if let Some((fname, fparams)) = self.arena.as_pair(items[1]) {
                if let Some(sym) = self.arena.as_symbol(fname)
                    && !pat_vars.contains(&sym)
                {
                    out.insert(sym);
                }
                self.collect_binder_syms(fparams, pat_vars, out);
            }
            for &sub in &items[2..] {
                self.collect_template_binders(sub, tr, pat_vars, out);
            }
            return;
        }
        for &el in &items {
            self.collect_template_binders(el, tr, pat_vars, out);
        }
    }

    fn collect_nested_pat_binders(
        &self,
        pat: ValueId,
        inner_ell: Option<SymbolId>,
        inner_lits: &HashSet<SymbolId>,
        outer_pat_vars: &HashSet<SymbolId>,
        out: &mut HashSet<SymbolId>,
    ) {
        let mut stack = vec![pat];
        while let Some(mut cur) = stack.pop() {
            loop {
                match self.arena.slot(cur).payload {
                    ValuePayload::Symbol(s) => {
                        if s != self.s_underscore
                            && inner_ell != Some(s)
                            && !inner_lits.contains(&s)
                            && !outer_pat_vars.contains(&s)
                        {
                            out.insert(s);
                        }
                        break;
                    }
                    ValuePayload::Pair { car, cdr } => {
                        stack.push(car);
                        cur = cdr;
                    }
                    ValuePayload::Vector { .. } => {
                        if let Some(elems) = self.arena.as_vector(cur) {
                            stack.extend_from_slice(elems);
                        }
                        break;
                    }
                    _ => break,
                }
            }
        }
    }

    fn collect_binder_syms(
        &self,
        node: ValueId,
        pat_vars: &HashSet<SymbolId>,
        out: &mut HashSet<SymbolId>,
    ) {
        let mut stack = vec![node];
        while let Some(mut cur) = stack.pop() {
            loop {
                match self.arena.slot(cur).payload {
                    ValuePayload::Symbol(s) => {
                        if !pat_vars.contains(&s) {
                            out.insert(s);
                        }
                        break;
                    }
                    ValuePayload::Pair { car, cdr } => {
                        stack.push(car);
                        cur = cdr;
                    }
                    _ => break,
                }
            }
        }
    }

    fn match_pattern(
        &self,
        pat: ValueId,
        input: ValueId,
        tr: &SyntaxRulesTransformer,
        bindings: &mut Bindings,
    ) -> bool {
        match self.arena.slot(pat).payload {
            ValuePayload::Symbol(s) => {
                // R7RS §4.3.2: literals have priority over underscore and ellipsis.
                if self.is_literal_node(pat, s, tr) {
                    return self.arena.as_symbol(input) == Some(s);
                }
                if s == tr.underscore {
                    return true;
                }
                bindings.insert(s, MatchVal::Single(input));
                true
            }
            ValuePayload::Nil => matches!(self.arena.slot(input).payload, ValuePayload::Nil),
            ValuePayload::Pair { .. } => {
                let (p_items, p_tail) = self.arena.split_list(pat);
                let (i_items, i_tail) = self.arena.split_list(input);

                // Check for ellipsis in `p_items`.
                if let Some(ell) = tr.ellipsis
                    && let Some(ell_idx) = p_items
                        .iter()
                        .position(|&p| self.arena.as_symbol(p) == Some(ell))
                {
                    if ell_idx == 0 {
                        return false;
                    }
                    let prefix = &p_items[..ell_idx - 1];
                    let rep_pat = p_items[ell_idx - 1];
                    let suffix = &p_items[ell_idx + 1..];

                    if i_items.len() < prefix.len() + suffix.len() {
                        return false;
                    }
                    for (p, i) in prefix.iter().zip(i_items.iter()) {
                        if !self.match_pattern(*p, *i, tr, bindings) {
                            return false;
                        }
                    }

                    let mid_start = prefix.len();
                    let mid_end = i_items.len() - suffix.len();
                    let mut rep_vars = HashSet::new();
                    self.collect_pattern_vars(rep_pat, tr, &mut rep_vars);
                    let mut seq_map: HashMap<SymbolId, Vec<MatchVal>> = rep_vars
                        .into_iter()
                        .map(|v| (v, Vec::new()))
                        .collect();

                    for &item in &i_items[mid_start..mid_end] {
                        let mut sub = HashMap::new();
                        if !self.match_pattern(rep_pat, item, tr, &mut sub) {
                            return false;
                        }
                        for (k, vec) in &mut seq_map {
                            let val = sub.remove(k).unwrap_or(MatchVal::Seq(Vec::new()));
                            vec.push(val);
                        }
                    }
                    for (k, vec) in seq_map {
                        bindings.insert(k, MatchVal::Seq(vec));
                    }

                    for (p, i) in suffix.iter().zip(i_items[mid_end..].iter()) {
                        if !self.match_pattern(*p, *i, tr, bindings) {
                            return false;
                        }
                    }
                    return self.match_pattern(p_tail, i_tail, tr, bindings);
                }

                if !matches!(self.arena.slot(p_tail).payload, ValuePayload::Nil) {
                    let mut p_cur = pat;
                    let mut i_cur = input;
                    while let ValuePayload::Pair {
                        car: p_car,
                        cdr: p_cdr,
                    } = self.arena.slot(p_cur).payload
                    {
                        let ValuePayload::Pair {
                            car: i_car,
                            cdr: i_cdr,
                        } = self.arena.slot(i_cur).payload
                        else {
                            return false;
                        };
                        if !self.match_pattern(p_car, i_car, tr, bindings) {
                            return false;
                        }
                        p_cur = p_cdr;
                        i_cur = i_cdr;
                    }
                    return self.match_pattern(p_cur, i_cur, tr, bindings);
                }

                if p_items.len() != i_items.len() {
                    return false;
                }
                for (p, i) in p_items.iter().zip(i_items.iter()) {
                    if !self.match_pattern(*p, *i, tr, bindings) {
                        return false;
                    }
                }
                self.match_pattern(p_tail, i_tail, tr, bindings)
            }
            ValuePayload::Vector { .. } => {
                let Some(p_elems) = self.arena.as_vector(pat) else {
                    return false;
                };
                let Some(i_elems) = self.arena.as_vector(input) else {
                    return false;
                };
                if let Some(ell) = tr.ellipsis
                    && let Some(ell_idx) = p_elems
                        .iter()
                        .position(|&p| self.arena.as_symbol(p) == Some(ell))
                {
                    if ell_idx == 0 {
                        return false;
                    }
                    let prefix = &p_elems[..ell_idx - 1];
                    let rep_pat = p_elems[ell_idx - 1];
                    let suffix = &p_elems[ell_idx + 1..];
                    if i_elems.len() < prefix.len() + suffix.len() {
                        return false;
                    }
                    for (p, i) in prefix.iter().zip(i_elems.iter()) {
                        if !self.match_pattern(*p, *i, tr, bindings) {
                            return false;
                        }
                    }
                    let mid_start = prefix.len();
                    let mid_end = i_elems.len() - suffix.len();
                    let mut rep_vars = HashSet::new();
                    self.collect_pattern_vars(rep_pat, tr, &mut rep_vars);
                    let mut seq_map: HashMap<SymbolId, Vec<MatchVal>> = rep_vars
                        .into_iter()
                        .map(|v| (v, Vec::new()))
                        .collect();
                    for &item in &i_elems[mid_start..mid_end] {
                        let mut sub = HashMap::new();
                        if !self.match_pattern(rep_pat, item, tr, &mut sub) {
                            return false;
                        }
                        for (k, vec) in &mut seq_map {
                            let val = sub.remove(k).unwrap_or(MatchVal::Seq(Vec::new()));
                            vec.push(val);
                        }
                    }
                    for (k, vec) in seq_map {
                        bindings.insert(k, MatchVal::Seq(vec));
                    }
                    for (p, i) in suffix.iter().zip(i_elems[mid_end..].iter()) {
                        if !self.match_pattern(*p, *i, tr, bindings) {
                            return false;
                        }
                    }
                    return true;
                }
                if p_elems.len() != i_elems.len() {
                    return false;
                }
                p_elems
                    .iter()
                    .zip(i_elems.iter())
                    .all(|(p, i)| self.match_pattern(*p, *i, tr, bindings))
            }
            _ => self.arena.equal(pat, input),
        }
    }

    fn collect_template_vars(
        &self,
        tmpl: ValueId,
        bindings: &Bindings,
        tr: &SyntaxRulesTransformer,
        out: &mut HashSet<SymbolId>,
    ) {
        let mut stack = vec![tmpl];
        while let Some(mut cur) = stack.pop() {
            loop {
                match self.arena.slot(cur).payload {
                    ValuePayload::Symbol(s) => {
                        if tr.ellipsis != Some(s) && bindings.contains_key(&s) {
                            out.insert(s);
                        }
                        break;
                    }
                    ValuePayload::Pair { car, cdr } => {
                        stack.push(car);
                        cur = cdr;
                    }
                    ValuePayload::Vector { .. } => {
                        if let Some(elems) = self.arena.as_vector(cur) {
                            stack.extend_from_slice(elems);
                        }
                        break;
                    }
                    _ => break,
                }
            }
        }
    }

    fn lookup_match_val<'b>(val: &'b MatchVal, indices: &[usize]) -> Option<&'b MatchVal> {
        let mut cur = val;
        for &idx in indices {
            match cur {
                MatchVal::Seq(items) => cur = items.get(idx)?,
                MatchVal::Single(_) => return Some(cur),
            }
        }
        Some(cur)
    }

    fn repetition_length(
        &self,
        rep_tmpl: ValueId,
        bindings: &Bindings,
        indices: &[usize],
        tr: &SyntaxRulesTransformer,
    ) -> Result<usize, ArrivalError> {
        let mut vars = HashSet::new();
        self.collect_template_vars(rep_tmpl, bindings, tr, &mut vars);
        let mut expected_len: Option<usize> = None;
        for v in vars {
            let Some(m) = bindings.get(&v) else {
                continue;
            };
            let Some(cur) = Self::lookup_match_val(m, indices) else {
                continue;
            };
            if let MatchVal::Seq(items) = cur {
                if let Some(prev) = expected_len {
                    if prev != items.len() {
                        return Err(ArrivalError::syntax(format!(
                            "syntax-rules: pattern variables are repeated different numbers of times ({prev} vs {}) under one `...`",
                            items.len()
                        ))
                        .with_hint("variables expanded together under one ellipsis must have matched the same number of repetitions"));
                    }
                } else {
                    expected_len = Some(items.len());
                }
            }
        }
        expected_len.ok_or_else(|| {
            ArrivalError::syntax("syntax-rules: no pattern variable to repeat under `...` in template")
                .with_hint("an ellipsis in a template must follow a sub-template containing a pattern variable that the pattern matched with `...`")
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn transcribe_repeated(
        &mut self,
        rep_tmpl: ValueId,
        runs: usize,
        bindings: &Bindings,
        indices: &mut Vec<usize>,
        tr: &SyntaxRulesTransformer,
        rename_map: &HashMap<SymbolId, SymbolId>,
        use_span: Option<[u32; 2]>,
        ellipsis_active: bool,
        out: &mut Vec<ValueId>,
    ) -> Result<(), ArrivalError> {
        let len = self.repetition_length(rep_tmpl, bindings, indices, tr)?;
        for k in 0..len {
            indices.push(k);
            let res = if runs > 1 {
                self.transcribe_repeated(
                    rep_tmpl,
                    runs - 1,
                    bindings,
                    indices,
                    tr,
                    rename_map,
                    use_span,
                    ellipsis_active,
                    out,
                )
            } else {
                self.transcribe(
                    rep_tmpl,
                    bindings,
                    indices,
                    tr,
                    rename_map,
                    use_span,
                    ellipsis_active,
                )
                .map(|v| out.push(v))
            };
            indices.pop();
            res?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn transcribe(
        &mut self,
        tmpl: ValueId,
        bindings: &Bindings,
        indices: &mut Vec<usize>,
        tr: &SyntaxRulesTransformer,
        rename_map: &HashMap<SymbolId, SymbolId>,
        use_span: Option<[u32; 2]>,
        ellipsis_active: bool,
    ) -> Result<ValueId, ArrivalError> {
        match self.arena.slot(tmpl).payload {
            ValuePayload::Symbol(s) => {
                if let Some(m) = bindings.get(&s) {
                    match Self::lookup_match_val(m, indices) {
                        Some(MatchVal::Single(v)) => return Ok(*v),
                        Some(MatchVal::Seq(_)) => {
                            return Err(ArrivalError::syntax(format!(
                                "syntax-rules pattern variable '{}' missing ellipsis",
                                self.arena.symbol_name(s)
                            ))
                            .with_hint(format!(
                                "pattern variable {} was matched with `...`; follow it with `...` in the template",
                                self.arena.symbol_name(s)
                            )));
                        }
                        None => {
                            return Err(ArrivalError::syntax(format!(
                                "syntax-rules pattern variable '{}' out of repetition bounds",
                                self.arena.symbol_name(s)
                            )));
                        }
                    }
                }
                if ellipsis_active && tr.ellipsis == Some(s) {
                    return Err(ArrivalError::syntax("syntax-rules: misplaced `...` in template")
                        .with_hint("`...` must follow a sub-template; to emit a literal `...` write (... ...)"));
                }
                if let Some(&hyg) = rename_map.get(&s) {
                    return Ok(self.alloc_hyg_sym_node(hyg, use_span));
                }
                let out_sym = tr.def_renames.get(&s).copied().unwrap_or(s);
                let id = self.arena.alloc_symbol_id(out_sym);
                self.arena.add_flags(id, ValueFlags::MACRO_MINTED);
                if let Some(sp) = use_span {
                    self.arena.set_span(id, sp);
                }
                Ok(id)
            }
            ValuePayload::Pair { .. } => {
                let (items, tail) = self.arena.split_list(tmpl);
                // R7RS §4.3.2 ellipsis escape: `(<ellipsis> <template>)` disables ellipsis inside `<template>`.
                if ellipsis_active
                    && let Some(ell) = tr.ellipsis
                    && items.len() == 2
                    && matches!(self.arena.slot(tail).payload, ValuePayload::Nil)
                    && self.arena.as_symbol(items[0]) == Some(ell)
                {
                    return self.transcribe(
                        items[1],
                        bindings,
                        indices,
                        tr,
                        rename_map,
                        use_span,
                        false,
                    );
                }
                let mut out_items = Vec::new();
                let mut i = 0;
                while i < items.len() {
                    if ellipsis_active
                        && let Some(ell) = tr.ellipsis
                        && i + 1 < items.len()
                        && self.arena.as_symbol(items[i + 1]) == Some(ell)
                    {
                        let rep_tmpl = items[i];
                        let mut ell_count = 0;
                        while i + 1 + ell_count < items.len()
                            && self.arena.as_symbol(items[i + 1 + ell_count]) == Some(ell)
                        {
                            ell_count += 1;
                        }
                        self.transcribe_repeated(
                            rep_tmpl,
                            ell_count,
                            bindings,
                            indices,
                            tr,
                            rename_map,
                            use_span,
                            ellipsis_active,
                            &mut out_items,
                        )?;
                        i += 1 + ell_count;
                    } else {
                        out_items.push(self.transcribe(
                            items[i],
                            bindings,
                            indices,
                            tr,
                            rename_map,
                            use_span,
                            ellipsis_active,
                        )?);
                        i += 1;
                    }
                }
                let out_tail = self.transcribe(
                    tail,
                    bindings,
                    indices,
                    tr,
                    rename_map,
                    use_span,
                    ellipsis_active,
                )?;
                let id = self.arena.alloc_improper_list(&out_items, out_tail);
                self.arena.add_flags(id, ValueFlags::MACRO_MINTED);
                if let Some(sp) = use_span {
                    self.arena.set_span(id, sp);
                }
                Ok(id)
            }
            ValuePayload::Vector { .. } => {
                let orig = self.arena.as_vector(tmpl).unwrap_or(&[]).to_vec();
                let mut out_elems = Vec::new();
                let mut i = 0;
                while i < orig.len() {
                    if ellipsis_active
                        && let Some(ell) = tr.ellipsis
                        && i + 1 < orig.len()
                        && self.arena.as_symbol(orig[i + 1]) == Some(ell)
                    {
                        let rep_tmpl = orig[i];
                        let mut ell_count = 0;
                        while i + 1 + ell_count < orig.len()
                            && self.arena.as_symbol(orig[i + 1 + ell_count]) == Some(ell)
                        {
                            ell_count += 1;
                        }
                        self.transcribe_repeated(
                            rep_tmpl,
                            ell_count,
                            bindings,
                            indices,
                            tr,
                            rename_map,
                            use_span,
                            ellipsis_active,
                            &mut out_elems,
                        )?;
                        i += 1 + ell_count;
                    } else {
                        out_elems.push(self.transcribe(
                            orig[i],
                            bindings,
                            indices,
                            tr,
                            rename_map,
                            use_span,
                            ellipsis_active,
                        )?);
                        i += 1;
                    }
                }
                let id = self
                    .arena
                    .alloc_vector(&out_elems, self.arena.flags(tmpl) | ValueFlags::MACRO_MINTED);
                if let Some(sp) = use_span {
                    self.arena.set_span(id, sp);
                }
                Ok(id)
            }
            _ => Ok(tmpl),
        }
    }

    fn restore_data_gensyms(
        &mut self,
        node: ValueId,
        rename_map: &HashMap<SymbolId, SymbolId>,
        in_quote: bool,
    ) -> ValueId {
        if rename_map.is_empty() {
            return node;
        }
        let mut reverse = HashMap::with_capacity(rename_map.len());
        for (&orig, &hyg) in rename_map {
            reverse.insert(hyg, orig);
        }
        self.restore_inner(node, &reverse, in_quote)
    }

    fn restore_inner(
        &mut self,
        node: ValueId,
        reverse: &HashMap<SymbolId, SymbolId>,
        in_quote: bool,
    ) -> ValueId {
        let mut spine: Vec<(ValueId, ValueId, ValueId)> = Vec::new();
        let mut cur = node;
        let mut cur_quote = in_quote;
        let tail_res = loop {
            match self.arena.slot(cur).payload {
                ValuePayload::Symbol(s) if cur_quote => {
                    if let Some(&orig) = reverse.get(&s) {
                        let id = self.arena.alloc_symbol_id(orig);
                        if let Some(sp) = self.arena.span(cur) {
                            self.arena.set_span(id, sp);
                        }
                        break id;
                    }
                    break cur;
                }
                ValuePayload::Pair { car, cdr }
                    if (self.arena.flags(cur) & ValueFlags::MACRO_MINTED) != 0 =>
                {
                    let child_quote = cur_quote || self.arena.as_symbol(car) == Some(self.s_quote);
                    let nc = self.restore_inner(car, reverse, cur_quote);
                    spine.push((cur, car, nc));
                    cur = cdr;
                    cur_quote = child_quote;
                }
                _ => break cur,
            }
        };
        let mut acc = tail_res;
        let mut changed = tail_res != cur;
        for (pair_node, orig_car, new_car) in spine.into_iter().rev() {
            if !changed && new_car == orig_car {
                acc = pair_node;
            } else {
                let id = self.arena.cons(new_car, acc);
                self.arena.set_flags(id, self.arena.flags(pair_node));
                if let Some(sp) = self.arena.span(pair_node) {
                    self.arena.set_span(id, sp);
                }
                acc = id;
                changed = true;
            }
        }
        acc
    }

    fn stamp_site_ids(&mut self, node: ValueId, seen: &mut HashSet<ValueId>) {
        let mut stack = vec![node];
        while let Some(mut cur) = stack.pop() {
            loop {
                if !seen.insert(cur) {
                    break;
                }
                match self.arena.slot(cur).payload {
                    ValuePayload::Pair { car, cdr } => {
                        let id = self.site_counter;
                        self.site_counter += 1;
                        self.arena.set_site_id(cur, id);
                        self.site_ids.insert(cur, id);
                        stack.push(car);
                        cur = cdr;
                    }
                    ValuePayload::Vector { .. }
                        if (self.arena.flags(cur) & ValueFlags::EVAL_ELEMENTS) != 0 =>
                    {
                        let id = self.site_counter;
                        self.site_counter += 1;
                        self.arena.set_site_id(cur, id);
                        self.site_ids.insert(cur, id);
                        let elems = self.arena.as_vector(cur).unwrap_or(&[]).to_vec();
                        stack.extend(elems.into_iter().rev());
                        break;
                    }
                    ValuePayload::Dict { .. }
                        if (self.arena.flags(cur) & ValueFlags::DICT_LITERAL) != 0 =>
                    {
                        let id = self.site_counter;
                        self.site_counter += 1;
                        self.arena.set_site_id(cur, id);
                        self.site_ids.insert(cur, id);
                        let entries = self.arena.as_dict(cur).unwrap_or(&[]).to_vec();
                        for (k, v) in entries.into_iter().rev() {
                            stack.push(v);
                            stack.push(k);
                        }
                        break;
                    }
                    _ => break,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::read_program;

    #[test]
    fn hygienic_swap_renames_temp_and_preserves_caller_vars() {
        let mut arena = ValueArena::new();
        let src = r#"
            (define-syntax swap!
              (syntax-rules ()
                ((swap! a b)
                 (let ((tmp a))
                   (set! a b)
                   (set! b tmp)))))
            (let ((tmp 1) (other 2))
              (swap! tmp other))
        "#;
        let forms = read_program(src, &mut arena).unwrap();
        let expanded = expand_program(&forms, &mut arena).unwrap();
        assert_eq!(expanded.macro_count, 1);
        assert_eq!(expanded.forms.len(), 1);
        let printed = arena.format_datum(expanded.forms[0]);
        assert!(printed.contains("__hyg$tmp$0"), "got: {printed}");
        assert!(printed.contains("(set! tmp other)"), "got: {printed}");
        assert!(printed.contains("(set! other __hyg$tmp$0)"), "got: {printed}");
        assert!(arena.site_id(expanded.forms[0]).is_some());
        assert!(!expanded.hygiene_bindings.is_empty());
    }

    #[test]
    fn syntax_rules_ellipsis_and_auxiliary_keyword_preservation() {
        let mut arena = ValueArena::new();
        let src = r#"
            (define-syntax my-cond
              (syntax-rules (else =>)
                ((my-cond (else result ...)) (begin result ...))
                ((my-cond (test => fn)) (let ((t test)) (if t (fn t) #f)))
                ((my-cond (test result ...)) (if test (begin result ...) #f))))
            (my-cond (else 1 2 3))
            (my-cond (#t => add1))
        "#;
        let forms = read_program(src, &mut arena).unwrap();
        let expanded = expand_program(&forms, &mut arena).unwrap();
        assert_eq!(expanded.forms.len(), 2);
        assert_eq!(arena.format_datum(expanded.forms[0]), "(begin 1 2 3)");
        let second = arena.format_datum(expanded.forms[1]);
        assert!(second.contains("__hyg$t$0"), "got: {second}");
        assert!(second.contains("(add1 __hyg$t$0)"), "got: {second}");
    }

    #[test]
    fn site_ids_are_deterministic_and_let_syntax_shadows_locally() {
        let mut arena1 = ValueArena::new();
        let mut arena2 = ValueArena::new();
        let src = "(let-syntax ((k (syntax-rules () ((k x) (+ x 1))))) (k 41))";
        let f1 = read_program(src, &mut arena1).unwrap();
        let f2 = read_program(src, &mut arena2).unwrap();
        let e1 = expand_program(&f1, &mut arena1).unwrap();
        let e2 = expand_program(&f2, &mut arena2).unwrap();
        assert_eq!(arena1.format_datum(e1.forms[0]), "(+ 41 1)");
        assert_eq!(arena1.site_id(e1.forms[0]), arena2.site_id(e2.forms[0]));
        assert_eq!(e1.site_ids.len(), e2.site_ids.len());
    }

    #[test]
    fn nested_ellipsis_and_quote_data_restore() {
        let mut arena = ValueArena::new();
        let src = r#"
            (define-syntax pairs
              (syntax-rules ()
                ((pairs (k v) ...) (list (list 'k v) ...))))
            (pairs (a 1) (b 2) (c 3))
        "#;
        let forms = read_program(src, &mut arena).unwrap();
        let expanded = expand_program(&forms, &mut arena).unwrap();
        assert_eq!(
            arena.format_datum(expanded.forms[0]),
            "(list (list (quote a) 1) (list (quote b) 2) (list (quote c) 3))"
        );
    }

    #[test]
    fn local_binding_shadows_macro_name() {
        let mut arena = ValueArena::new();
        let src = r#"
            (define-syntax f (syntax-rules () ((f x) (+ x 99))))
            (let ((f (lambda (x) x))) (f 1))
        "#;
        let forms = read_program(src, &mut arena).unwrap();
        let expanded = expand_program(&forms, &mut arena).unwrap();
        assert_eq!(
            arena.format_datum(expanded.forms[0]),
            "(let ((f (lambda (x) x))) (f 1))"
        );
    }

    #[test]
    fn expands_10k_deep_plus_and_if_without_stack_overflow() {
        use crate::reader::{ReadOptions, read_program_with_options};

        let opts = ReadOptions {
            max_nesting_depth: 20_000,
            ..ReadOptions::default()
        };

        let mut deep_plus = String::from("(+ 1 0)");
        for _ in 0..10_000 {
            deep_plus = format!("(+ 1 {deep_plus})");
        }
        let mut arena = ValueArena::new();
        let forms = read_program_with_options(&deep_plus, &mut arena, &opts).unwrap();
        let expanded = expand_program(&forms, &mut arena).unwrap();
        assert_eq!(expanded.forms.len(), 1);
        assert!(arena.site_id(expanded.forms[0]).is_some());

        let mut deep_if = String::from("42");
        for _ in 0..10_000 {
            deep_if = format!("(if #t {deep_if} 0)");
        }
        let mut arena_if = ValueArena::new();
        let forms_if = read_program_with_options(&deep_if, &mut arena_if, &opts).unwrap();
        let expanded_if = expand_program(&forms_if, &mut arena_if).unwrap();
        assert_eq!(expanded_if.forms.len(), 1);
        assert!(arena_if.site_id(expanded_if.forms[0]).is_some());
    }

    #[test]
    fn recursive_macro_still_hits_expansion_depth_limit() {
        let mut arena = ValueArena::new();
        let direct = "(define-syntax loop (syntax-rules () ((loop) (loop)))) (loop)";
        let forms = read_program(direct, &mut arena).unwrap();
        let err = expand_program(&forms, &mut arena).unwrap_err();
        assert!(
            err.message().contains("maximum macro expansion depth"),
            "got: {}",
            err.message()
        );

        let mut arena2 = ValueArena::new();
        let indirect = "(define-syntax m (syntax-rules () ((m) (list (m))))) (m)";
        let forms2 = read_program(indirect, &mut arena2).unwrap();
        let err2 = expand_program(&forms2, &mut arena2).unwrap_err();
        assert!(
            err2.message().contains("maximum macro expansion depth"),
            "got: {}",
            err2.message()
        );
    }
}
