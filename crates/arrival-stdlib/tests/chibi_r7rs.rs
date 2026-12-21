//! Chibi R7RS small-language conformance harness for `arrival-stdlib` + `arrival-eval`.
//!
//! Reads `packages/arrival/vendor/chibi-scheme/tests/r7rs-tests.scm` (skipping cleanly when the
//! vendor submodule is absent), filters out forms that intentionally depend on features Arrival
//! doors (mutation, continuations, multiple values, ports/IO, records, libraries, complex
//! numbers, etc.), and executes the pure R7RS assertions directly on our Rust engine.

use arrival_core::{
    ExtensionRegistry, ValueArena, ValueId, ValuePayload, expand_program, read_program,
};
use arrival_eval::{
    CapabilityNode, EnvStore, Evaluator, NativeOutcome, RustCapability, StepOutcome,
    Vocabulary,
};
use arrival_stdlib::{base_macro_prelude, base_roster_nodes, seed_env_frames};
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

const EXCLUDED_SECTIONS: &[&str] = &[
    "6.12 Environments and evaluation",
    "6.13 Input and output",
    "Read syntax",
    "Numeric syntax",
    "6.14 System interface",
];

/// Symbols belonging to features intentionally doored or omitted by Arrival's pure R7RS subset.
const DOORED_SYMBOLS: &[&str] = &[
    // Mutation doors
    "set!",
    "set-car!",
    "set-cdr!",
    "list-set!",
    "vector-set!",
    "vector-fill!",
    "vector-copy!",
    "string-set!",
    "string-fill!",
    "string-copy!",
    "bytevector-u8-set!",
    "bytevector-copy!",
    "set-kar!",
    // Continuations, dynamic-wind, multiple values, promises, parameters
    "call/cc",
    "call-with-current-continuation",
    "dynamic-wind",
    "values",
    "call-with-values",
    "let-values",
    "let*-values",
    "define-values",
    "test-values",
    "make-parameter",
    "parameterize",
    "delay",
    "delay-force",
    "force",
    "promise?",
    "make-promise",
    // Records, libraries, eval, imports
    "import",
    "define-library",
    "define-record-type",
    "eval",
    "environment",
    "scheme-report-environment",
    "null-environment",
    "interaction-environment",
    "load",
    // Ports & IO
    "port?",
    "input-port?",
    "output-port?",
    "textual-port?",
    "binary-port?",
    "input-port-open?",
    "output-port-open?",
    "close-port",
    "close-input-port",
    "close-output-port",
    "current-input-port",
    "current-output-port",
    "current-error-port",
    "open-input-string",
    "open-output-string",
    "get-output-string",
    "open-input-bytevector",
    "open-output-bytevector",
    "get-output-bytevector",
    "open-input-file",
    "open-output-file",
    "with-input-from-file",
    "with-output-to-file",
    "call-with-input-file",
    "call-with-output-file",
    "call-with-port",
    "eof-object",
    "eof-object?",
    "peek-char",
    "read-char",
    "read-line",
    "read-string",
    "read-u8",
    "read-bytevector",
    "read-bytevector!",
    "char-ready?",
    "u8-ready?",
    "write-char",
    "write-string",
    "write-u8",
    "write-bytevector",
    "write",
    "write-shared",
    "write-simple",
    "display",
    "newline",
    "flush-output-port",
    "read",
    "file-error?",
    "read-error?",
    // Complex tower
    "complex?",
    "make-rectangular",
    "make-polar",
    "real-part",
    "imag-part",
    "magnitude",
    "angle",
];

#[derive(Debug, Clone)]
struct RawForm {
    line: usize,
    section: String,
    text: String,
}

#[derive(Debug, Default)]
struct TestRecord {
    passed: usize,
    failed: usize,
    skipped_forms: usize,
    failures: Vec<String>,
    skip_reasons: Vec<(String, usize)>,
}

#[derive(Debug, Default)]
struct SharedResults {
    passed: usize,
    failed: usize,
    failures: Vec<String>,
    current_line: usize,
    current_section: String,
    current_form_preview: String,
}

fn preview(s: &str) -> String {
    let one_line: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.len() > 110 {
        format!("{}...", &one_line[..107])
    } else {
        one_line
    }
}

/// Extract balanced top-level S-expression slices from a Scheme source file,
/// handling `;` line comments, `#| ... |#` nested block comments, `"..."` strings,
/// `|...|` escaped symbols, and `#\...` character literals (including `#\"`, `#\(`, `#\)`, `#\|`).
fn split_top_level_forms(src: &str) -> Vec<(usize, String)> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut out = Vec::new();

    while i < len {
        // Skip whitespace and comments
        match bytes[i] {
            b'\n' => {
                line += 1;
                i += 1;
                continue;
            }
            b' ' | b'\t' | b'\r' | 0x0c => {
                i += 1;
                continue;
            }
            b';' => {
                while i < len && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'#' if i + 1 < len && bytes[i + 1] == b'|' => {
                i += 2;
                let mut depth = 1usize;
                while i < len && depth > 0 {
                    if bytes[i] == b'\n' {
                        line += 1;
                        i += 1;
                    } else if bytes[i] == b'#' && i + 1 < len && bytes[i + 1] == b'|' {
                        depth += 1;
                        i += 2;
                    } else if bytes[i] == b'|' && i + 1 < len && bytes[i + 1] == b'#' {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                continue;
            }
            _ => {}
        }

        let start = i;
        let start_line = line;
        let mut depth = 0usize;
        let mut started_compound = false;

        loop {
            if i >= len {
                break;
            }
            let b = bytes[i];
            match b {
                b'\n' => {
                    line += 1;
                    i += 1;
                    if depth == 0 && !started_compound {
                        break;
                    }
                }
                b' ' | b'\t' | b'\r' | 0x0c if depth == 0 && !started_compound => {
                    break;
                }
                b';' => {
                    while i < len && bytes[i] != b'\n' {
                        i += 1;
                    }
                }
                b'"' => {
                    i += 1;
                    while i < len {
                        if bytes[i] == b'\\' && i + 1 < len {
                            if bytes[i + 1] == b'\n' {
                                line += 1;
                            }
                            i += 2;
                        } else if bytes[i] == b'"' {
                            i += 1;
                            break;
                        } else {
                            if bytes[i] == b'\n' {
                                line += 1;
                            }
                            i += 1;
                        }
                    }
                    if depth == 0 && !started_compound {
                        break;
                    }
                }
                b'|' => {
                    i += 1;
                    while i < len {
                        if bytes[i] == b'\\' && i + 1 < len {
                            if bytes[i + 1] == b'\n' {
                                line += 1;
                            }
                            i += 2;
                        } else if bytes[i] == b'|' {
                            i += 1;
                            break;
                        } else {
                            if bytes[i] == b'\n' {
                                line += 1;
                            }
                            i += 1;
                        }
                    }
                    if depth == 0 && !started_compound {
                        break;
                    }
                }
                b'#' if i + 1 < len && bytes[i + 1] == b'|' => {
                    i += 2;
                    let mut cdepth = 1usize;
                    while i < len && cdepth > 0 {
                        if bytes[i] == b'\n' {
                            line += 1;
                            i += 1;
                        } else if bytes[i] == b'#' && i + 1 < len && bytes[i + 1] == b'|' {
                            cdepth += 1;
                            i += 2;
                        } else if bytes[i] == b'|' && i + 1 < len && bytes[i + 1] == b'#' {
                            cdepth -= 1;
                            i += 2;
                        } else {
                            i += 1;
                        }
                    }
                }
                b'#' if i + 1 < len && bytes[i + 1] == b'\\' => {
                    // Character literal: consume `#\` + at least one UTF-8 char, then identifier chars
                    i += 2;
                    if i < len {
                        let ch_len = src[i..].chars().next().map_or(1, char::len_utf8);
                        if ch_len == 1 && bytes[i] == b'\n' {
                            line += 1;
                        }
                        i += ch_len;
                        // Named chars like #\space, #\x0E50
                        while i < len {
                            let c = bytes[i];
                            if c.is_ascii_alphanumeric() {
                                i += 1;
                            } else {
                                break;
                            }
                        }
                    }
                    if depth == 0 && !started_compound {
                        break;
                    }
                }
                b'(' | b'[' => {
                    started_compound = true;
                    depth += 1;
                    i += 1;
                }
                b')' | b']' => {
                    if depth > 0 {
                        depth -= 1;
                    }
                    i += 1;
                    if depth == 0 {
                        break;
                    }
                }
                b'\'' | b'`' | b',' if depth == 0 && !started_compound => {
                    // Quote prefix attaches to following datum
                    i += 1;
                    if i < len && bytes[i] == b'@' {
                        i += 1;
                    }
                }
                b'#' if depth == 0 && !started_compound => {
                    // #(...), #u8(...), or #t/#f
                    i += 1;
                }
                _ => {
                    let ch_len = src[i..].chars().next().map_or(1, char::len_utf8);
                    i += ch_len;
                    if depth == 0 && !started_compound {
                        // Consume rest of atom
                        while i < len {
                            let c = bytes[i];
                            if matches!(
                                c,
                                b' ' | b'\t' | b'\r' | b'\n' | 0x0c | b'(' | b')' | b'[' | b']' | b';' | b'"'
                            ) {
                                break;
                            }
                            let l = src[i..].chars().next().map_or(1, char::len_utf8);
                            i += l;
                        }
                        break;
                    }
                }
            }
        }

        let text = src[start..i].trim();
        if !text.is_empty() {
            out.push((start_line, text.to_owned()));
        }
    }

    out
}

fn tag_sections(raw_forms: Vec<(usize, String)>) -> Vec<RawForm> {
    let mut stack: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for (line, text) in raw_forms {
        if let Some(rest) = text.strip_prefix("(test-begin") {
            let trimmed = rest.trim();
            if let Some(after_q) = trimmed.strip_prefix('"')
                && let Some(end_q) = after_q.find('"')
            {
                let name = after_q[..end_q].to_owned();
                stack.push(name);
            } else {
                stack.push("unnamed".to_owned());
            }
            continue;
        }
        if text.starts_with("(test-end") {
            stack.pop();
            continue;
        }
        let section = stack
            .iter()
            .filter(|s| s.as_str() != "R7RS")
            .cloned()
            .collect::<Vec<_>>()
            .join(" > ");
        out.push(RawForm {
            line,
            section,
            text,
        });
    }
    out
}

fn collect_symbols(arena: &ValueArena, id: ValueId, out: &mut HashSet<String>) {
    let mut stack = vec![id];
    while let Some(cur) = stack.pop() {
        match arena.slot(cur).payload {
            ValuePayload::Symbol(sym) => {
                out.insert(arena.symbol_name(sym).to_owned());
            }
            ValuePayload::Pair { car, cdr } => {
                stack.push(car);
                stack.push(cdr);
            }
            ValuePayload::Vector { .. } => {
                if let Some(items) = arena.as_vector(cur) {
                    for &item in items {
                        stack.push(item);
                    }
                }
            }
            _ => {}
        }
    }
}

fn chibish_approx_equal(arena: &ValueArena, expected: ValueId, actual: ValueId) -> bool {
    if arena.equal(expected, actual) {
        return true;
    }
    match (arena.slot(expected).payload, arena.slot(actual).payload) {
        (ValuePayload::Inexact(a), ValuePayload::Inexact(b)) => {
            let (fa, fb) = (a.value(), b.value());
            if fa.is_nan() && fb.is_nan() {
                return true;
            }
            if !fa.is_finite() || !fb.is_finite() {
                return fa == fb;
            }
            let scale = fa.abs().max(fb.abs()).max(1.0);
            (fa - fb).abs() <= 1e-5 * scale
        }
        (ValuePayload::Pair { car: ea, cdr: ed }, ValuePayload::Pair { car: aa, cdr: ad }) => {
            chibish_approx_equal(arena, ea, aa) && chibish_approx_equal(arena, ed, ad)
        }
        (ValuePayload::Vector { .. }, ValuePayload::Vector { .. }) => {
            match (arena.as_vector(expected), arena.as_vector(actual)) {
                (Some(es), Some(as_)) => {
                    es.len() == as_.len()
                        && es
                            .iter()
                            .zip(as_.iter())
                            .all(|(&e, &a)| chibish_approx_equal(arena, e, a))
                }
                _ => false,
            }
        }
        _ => false,
    }
}

fn build_harness_cap(shared: Arc<Mutex<SharedResults>>) -> RustCapability {
    let mut b = RustCapability::define("test/chibi-harness");
    let s1 = Arc::clone(&shared);
    b = b.native_pure(
        "test",
        2,
        Some(2),
        Arc::new(move |ctx, args| {
            let expected = args[0];
            let actual = args[1];
            let ok = chibish_approx_equal(ctx.arena, expected, actual);
            let mut st = s1.lock().expect("lock results");
            if ok {
                st.passed += 1;
            } else {
                st.failed += 1;
                let msg = format!(
                    "[{} L{}] expected {} got {} — {}",
                    st.current_section,
                    st.current_line,
                    ctx.arena.format_datum(expected),
                    ctx.arena.format_datum(actual),
                    st.current_form_preview
                );
                st.failures.push(msg);
            }
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    let s2 = Arc::clone(&shared);
    b = b.native_pure(
        "test-assert",
        1,
        Some(1),
        Arc::new(move |ctx, args| {
            let ok = !matches!(ctx.arena.slot(args[0]).payload, ValuePayload::Bool(false));
            let mut st = s2.lock().expect("lock results");
            if ok {
                st.passed += 1;
            } else {
                st.failed += 1;
                let msg = format!(
                    "[{} L{}] test-assert got {} — {}",
                    st.current_section,
                    st.current_line,
                    ctx.arena.format_datum(args[0]),
                    st.current_form_preview
                );
                st.failures.push(msg);
            }
            Ok(NativeOutcome::Value(ctx.merge_prov(args, ctx.arena.bool_val(ok))))
        }),
    );

    b = b.native_pure(
        "test-begin",
        0,
        Some(1),
        Arc::new(|ctx, _| {
            Ok(NativeOutcome::Value(arrival_eval::StampedValue::unstamped(
                ctx.arena.void(),
            )))
        }),
    );
    b = b.native_pure(
        "test-end",
        0,
        Some(1),
        Arc::new(|ctx, _| {
            Ok(NativeOutcome::Value(arrival_eval::StampedValue::unstamped(
                ctx.arena.void(),
            )))
        }),
    );
    b.build()
}

fn extract_defined_names(arena: &ValueArena, id: ValueId) -> Vec<String> {
    let (items, _) = arena.split_list(id);
    let Some(&head) = items.first() else {
        return Vec::new();
    };
    let Some(head_sym) = arena.as_symbol(head) else {
        return Vec::new();
    };
    let head_name = arena.symbol_name(head_sym);
    match head_name {
        "define" => {
            if let Some(&target) = items.get(1) {
                if let Some(sym) = arena.as_symbol(target) {
                    return vec![arena.symbol_name(sym).to_owned()];
                }
                let (sig, _) = arena.split_list(target);
                if let Some(&fn_id) = sig.first()
                    && let Some(sym) = arena.as_symbol(fn_id)
                {
                    return vec![arena.symbol_name(sym).to_owned()];
                }
            }
            Vec::new()
        }
        "define-record-type" => {
            let mut out = Vec::new();
            // (define-record-type <name> (ctor ...) pred (field getter [setter]) ...)
            if let Some(&ctor_form) = items.get(2) {
                let (ctor_items, _) = arena.split_list(ctor_form);
                if let Some(&ctor_id) = ctor_items.first()
                    && let Some(sym) = arena.as_symbol(ctor_id)
                {
                    out.push(arena.symbol_name(sym).to_owned());
                }
            }
            if let Some(&pred_id) = items.get(3)
                && let Some(sym) = arena.as_symbol(pred_id)
            {
                out.push(arena.symbol_name(sym).to_owned());
            }
            for &field_spec in items.iter().skip(4) {
                let (f_items, _) = arena.split_list(field_spec);
                for &accessor in f_items.iter().skip(1) {
                    if let Some(sym) = arena.as_symbol(accessor) {
                        out.push(arena.symbol_name(sym).to_owned());
                    }
                }
            }
            out
        }
        _ => Vec::new(),
    }
}

fn is_excluded_section(section: &str) -> bool {
    EXCLUDED_SECTIONS
        .iter()
        .any(|excl| section.split(" > ").any(|part| part == *excl))
}

fn is_define_syntax_form(text: &str) -> bool {
    text.starts_with("(define-syntax ") || text.starts_with("(define-syntax\n")
}

fn is_test_error_form(text: &str) -> bool {
    text.starts_with("(test-error ") || text.starts_with("(test-error\n")
}

fn bump_skip(rec: &mut TestRecord, reason: &str) {
    rec.skipped_forms += 1;
    if let Some((_, c)) = rec.skip_reasons.iter_mut().find(|(r, _)| r == reason) {
        *c += 1;
    } else {
        rec.skip_reasons.push((reason.to_owned(), 1));
    }
}

#[test]
fn chibi_r7rs_conformance() {
    let corpus_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/arrival/vendor/chibi-scheme/tests/r7rs-tests.scm");
    if !corpus_path.exists() {
        eprintln!(
            "SKIP chibi_r7rs_conformance: {} not found (vendor submodule absent)",
            corpus_path.display()
        );
        return;
    }
    let src = std::fs::read_to_string(&corpus_path).expect("read r7rs-tests.scm");
    let raw_forms = tag_sections(split_top_level_forms(&src));

    let doored_set: HashSet<&'static str> = DOORED_SYMBOLS.iter().copied().collect();
    let shared = Arc::new(Mutex::new(SharedResults::default()));
    let harness_cap = build_harness_cap(Arc::clone(&shared));

    let mut roots = vec![CapabilityNode::rust(harness_cap)];
    roots.extend(base_roster_nodes());

    let mut base_arena = ValueArena::new();
    let exts = Arc::new(ExtensionRegistry::new());
    let vocab = Vocabulary::assemble(&roots, &mut base_arena, Arc::clone(&exts))
        .expect("assemble base roster + chibi harness");
    let chain = Arc::clone(vocab.chain());
    let mut base_envs = EnvStore::new();
    let root_frame = seed_env_frames(&mut base_envs, &chain, &base_arena);
    let base_turn = base_envs.alloc_frame(Some(root_frame));

    let base_prelude = base_macro_prelude();
    let mut section_arena = base_arena.clone();
    let mut section_envs = base_envs.clone();
    let mut section_macros: Vec<String> = Vec::new();
    let mut skipped_defs: HashSet<String> = HashSet::new();
    let mut current_section = String::new();
    let mut rec = TestRecord::default();

    for form in &raw_forms {
        if is_excluded_section(&form.section) {
            bump_skip(&mut rec, "excluded-section");
            continue;
        }
        if form.section != current_section {
            current_section = form.section.clone();
            section_arena = base_arena.clone();
            section_envs = base_envs.clone();
            section_macros.clear();
            skipped_defs.clear();
        }

        // Pre-read just the form itself to inspect symbols & catch reader-doored literals (e.g. 3+4i).
        let mut probe_arena = ValueArena::new();
        let probe_forms = match read_program(&form.text, &mut probe_arena) {
            Ok(fs) => fs,
            Err(err) => {
                let reason = format!("unreadable({})", err.code());
                bump_skip(&mut rec, &reason);
                continue;
            }
        };
        let mut syms = HashSet::new();
        for &id in &probe_forms {
            collect_symbols(&probe_arena, id, &mut syms);
        }
        if let Some(doored) = doored_set.iter().find(|&&d| syms.contains(d)) {
            for &id in &probe_forms {
                for name in extract_defined_names(&probe_arena, id) {
                    skipped_defs.insert(name);
                }
            }
            // Only mark a variable tainted when `set!` appears directly at top level
            // (not inside a `let`/`lambda`/`define` body), so local `(set! x ...)` never
            // taints unrelated tests that bind `x`.
            for &id in &probe_forms {
                let (items, _) = probe_arena.split_list(id);
                if let (Some(&hd), Some(&target)) = (items.first(), items.get(1))
                    && probe_arena.as_symbol(hd).map(|s| probe_arena.symbol_name(s)) == Some("set!")
                    && let Some(sym) = probe_arena.as_symbol(target)
                {
                    skipped_defs.insert(probe_arena.symbol_name(sym).to_owned());
                }
            }
            bump_skip(&mut rec, &format!("doored:{doored}"));
            continue;
        }
        if let Some(dep) = skipped_defs.iter().find(|d| syms.contains(d.as_str())).cloned() {
            for &id in &probe_forms {
                for name in extract_defined_names(&probe_arena, id) {
                    skipped_defs.insert(name);
                }
            }
            bump_skip(&mut rec, &format!("depends-on-doored:{dep}"));
            continue;
        }

        // Remember shared context for failure reporting.
        let prev_passed;
        let prev_failed;
        {
            let mut st = shared.lock().expect("lock results");
            st.current_line = form.line;
            st.current_section = form.section.clone();
            st.current_form_preview = preview(&form.text);
            prev_passed = st.passed;
            prev_failed = st.failed;
        }

        // Build prelude (base + section macros) and expand separately so we can detect
        // macro-generating forms (e.g. `(be-like-begin1 sequence1)`, `(jabberwocky mad-hatter)`)
        // and evaluate only the newly emitted runtime forms from `form.text`.
        let mut prelude_src = String::with_capacity(base_prelude.len() + 64);
        prelude_src.push_str(&base_prelude);
        prelude_src.push('\n');
        for m in &section_macros {
            prelude_src.push_str(m);
            prelude_src.push('\n');
        }
        let target_src = if is_test_error_form(&form.text) {
            // Unwrap (test-error expr) -> expr and expect StepOutcome::Err
            let inner = form
                .text
                .strip_prefix("(test-error")
                .and_then(|s| s.strip_suffix(')'))
                .unwrap_or("")
                .trim();
            inner.to_owned()
        } else {
            form.text.clone()
        };

        let snap_arena = section_arena.clone();
        let snap_envs = section_envs.clone();

        let prelude_raw = read_program(&prelude_src, &mut section_arena).expect("read prelude");
        let prelude_expanded =
            expand_program(&prelude_raw, &mut section_arena).expect("expand prelude");
        let prelude_forms_len = prelude_expanded.forms.len();
        let prelude_macro_count = prelude_expanded.macro_count;

        let mut full = String::with_capacity(prelude_src.len() + target_src.len() + 1);
        full.push_str(&prelude_src);
        full.push_str(&target_src);

        let raw = match read_program(&full, &mut section_arena) {
            Ok(fs) => fs,
            Err(err) => {
                section_arena = snap_arena;
                section_envs = snap_envs;
                let mut st = shared.lock().expect("lock results");
                st.failed += 1;
                st.failures.push(format!(
                    "[{} L{}] read error {}: {}",
                    form.section,
                    form.line,
                    err.message(),
                    preview(&form.text)
                ));
                continue;
            }
        };
        let expanded = match expand_program(&raw, &mut section_arena) {
            Ok(ex) => ex,
            Err(err) => {
                section_arena = snap_arena;
                section_envs = snap_envs;
                let mut st = shared.lock().expect("lock results");
                st.failed += 1;
                st.failures.push(format!(
                    "[{} L{}] expand error ({}): {} — {}",
                    form.section,
                    form.line,
                    err.code(),
                    err.message(),
                    preview(&form.text)
                ));
                continue;
            }
        };
        let registered_macro = expanded.macro_count > prelude_macro_count;
        let new_forms = if expanded.forms.len() > prelude_forms_len {
            &expanded.forms[prelude_forms_len..]
        } else {
            &[]
        };

        let mut eval = Evaluator::with_state(
            section_arena,
            section_envs,
            Arc::clone(&chain),
            Arc::clone(&exts),
            false,
        )
        .with_strict(true);
        eval.eval_forms_in_frame(new_forms, base_turn);
        let outcome = eval.step_until_yield(Some(200_000));
        let (next_arena, next_envs) = eval.into_arena_and_envs();

        if is_test_error_form(&form.text) {
            // Do not commit state for test-error forms.
            section_arena = snap_arena;
            section_envs = snap_envs;
            let mut st = shared.lock().expect("lock results");
            match outcome {
                StepOutcome::Err(_) => st.passed += 1,
                other => {
                    st.failed += 1;
                    st.failures.push(format!(
                        "[{} L{}] test-error expected error, got {:?} — {}",
                        form.section,
                        form.line,
                        other,
                        preview(&form.text)
                    ));
                }
            }
            continue;
        }

        match outcome {
            StepOutcome::Done(_) => {
                section_arena = next_arena;
                section_envs = next_envs;
                if is_define_syntax_form(&form.text) || registered_macro {
                    section_macros.push(form.text.clone());
                }
            }
            StepOutcome::Err(err) => {
                section_arena = snap_arena;
                section_envs = snap_envs;
                let mut st = shared.lock().expect("lock results");
                // Only count as a new failure if the form didn't already record assertions before failing.
                if st.passed == prev_passed && st.failed == prev_failed {
                    st.failed += 1;
                }
                st.failures.push(format!(
                    "[{} L{}] eval error ({}): {} — {}",
                    form.section,
                    form.line,
                    err.code(),
                    err.message(),
                    preview(&form.text)
                ));
            }
            other => {
                section_arena = snap_arena;
                section_envs = snap_envs;
                let mut st = shared.lock().expect("lock results");
                st.failed += 1;
                st.failures.push(format!(
                    "[{} L{}] unexpected outcome {:?} — {}",
                    form.section,
                    form.line,
                    other,
                    preview(&form.text)
                ));
            }
        }
    }

    let st = shared.lock().expect("lock results");
    rec.passed = st.passed;
    rec.failed = st.failed;
    rec.failures = st.failures.clone();
    drop(st);

    let attempted = rec.passed + rec.failed;
    eprintln!(
        "\n=== Chibi R7RS Conformance Summary ===\npassed:    {}\nfailed:    {}\nattempted: {}\nskipped:   {} (forms)\n",
        rec.passed, rec.failed, attempted, rec.skipped_forms
    );
    let mut reasons = rec.skip_reasons.clone();
    reasons.sort_by(|a, b| b.1.cmp(&a.1));
    eprintln!("Top skip reasons:");
    for (r, c) in reasons.iter().take(20) {
        eprintln!("  {c:4}  {r}");
    }
    eprintln!("\nFailures ({}):", rec.failures.len());
    for f in &rec.failures {
        eprintln!("  FAIL {f}");
    }

    // Concrete floor verified against `r7rs-tests.scm` pure R7RS subset (669 passing as of 2026-12-21).
    assert!(
        rec.passed >= 669,
        "expected at least 669 passing Chibi R7RS assertions, got {}",
        rec.passed
    );
}
