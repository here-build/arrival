//! Chibi SRFI-1 conformance harness (Pass A — strict / chibi goldens) for
//! `arrival-stdlib` + `arrival-eval`.
//!
//! Reads `packages/arrival/vendor/chibi-scheme/lib/srfi/1/test.sld` (skipping cleanly when
//! the vendor submodule is absent), unwraps `(define-library (srfi 1 test) ... (begin
//! (define (run-tests) BODY...)))` structurally (matching `srfi1-manifest.ts`), filters out
//! forms matching `registries-srfi1.ts`'s excluded/doored inventory, and executes the pure
//! SRFI-1 assertions directly on our Rust engine.

use arrival_core::{
    ExtensionRegistry, ValueArena, ValueId, ValuePayload, expand_program, read_program,
};
use arrival_eval::{
    CapabilityNode, EnvStore, Evaluator, NativeOutcome, RustCapability, StepOutcome, Vocabulary,
};
use arrival_stdlib::{base_macro_prelude, base_roster_nodes, seed_env_frames};
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// Symbols excluded by design/scope (matching `registries-srfi1.ts` `EXCLUDED`).
const EXCLUDED_SYMBOLS: &[&str] = &[
    // Multiple values (R7RS §6.10 / SRFI-8) — omitted by design (continuation family)
    "values",
    "call-with-values",
    "let-values",
    "let*-values",
    "define-values",
    "receive",
    // Official SRFI-1 exports outside Arrival's shipped agent-grain subset
    "xcons",
    "cons*",
    "circular-list",
    "take-right",
    "drop-right",
    "split-at",
    "pair-fold-right",
    "pair-for-each",
    "list=",
    // List-as-set algebra (lset-*) outside the shipped SRFI-1 subset
    "lset<=",
    "lset=",
    "lset-adjoin",
    "lset-union",
    "lset-intersection",
    "lset-difference",
    "lset-xor",
];

/// Symbols doored by Arrival's purity invariant (matching `registries-srfi1.ts`
/// `EXPECTED_FAILURES`). `set-car!` is intentionally NOT listed here: its sole occurrence
/// in `test.sld` is `(test-error (set-car! (g) 3))`, which genuinely passes because the
/// purity door throws.
const DOORED_SYMBOLS: &[&str] = &["take!", "append!", "append-map!", "vector-set!", "set!"];

/// Chibi-style `test-error` macro so both top-level and `let`-nested `(test-error expr)`
/// forms execute and assert that evaluation raises an error (including purity doors).
const TEST_ERROR_MACRO: &str = r#"
(define-syntax test-error
  (syntax-rules ()
    ((test-error expr)
     (guard (exn (#t (test-assert #t)))
       expr
       (test-assert #f)))))
"#;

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
/// `|...|` escaped symbols, and `#\...` character literals.
fn split_top_level_forms(src: &str) -> Vec<(usize, String)> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut out = Vec::new();

    while i < len {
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
                    i += 2;
                    if i < len {
                        let ch_len = src[i..].chars().next().map_or(1, char::len_utf8);
                        if ch_len == 1 && bytes[i] == b'\n' {
                            line += 1;
                        }
                        i += ch_len;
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
                    i += 1;
                    if i < len && bytes[i] == b'@' {
                        i += 1;
                    }
                }
                b'#' if depth == 0 && !started_compound => {
                    i += 1;
                }
                _ => {
                    let ch_len = src[i..].chars().next().map_or(1, char::len_utf8);
                    i += ch_len;
                    if depth == 0 && !started_compound {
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

fn children(raw: &(usize, String)) -> Vec<(usize, String)> {
    let inner = &raw.1[1..raw.1.len() - 1];
    split_top_level_forms(inner)
        .into_iter()
        .map(|(rel_line, text)| (rel_line + raw.0 - 1, text))
        .collect()
}

fn head_symbol_name(text: &str) -> Option<String> {
    let mut arena = ValueArena::new();
    let forms = read_program(text, &mut arena).ok()?;
    if forms.len() != 1 {
        return None;
    }
    let (car, _) = arena.as_pair(forms[0])?;
    let sym = arena.as_symbol(car)?;
    Some(arena.symbol_name(sym).to_owned())
}

fn find_child_headed(kids: &[(usize, String)], head: &str) -> (usize, String) {
    kids.iter()
        .find(|(_, text)| head_symbol_name(text).as_deref() == Some(head))
        .cloned()
        .unwrap_or_else(|| {
            let previews: Vec<_> = kids.iter().map(|(_, t)| preview(t)).collect();
            panic!(
                "chibi srfi-1 corpus: expected a direct child headed '{head}' among [{}]",
                previews.join(", ")
            )
        })
}

/// Structurally unwrap `test.sld` down to `run-tests`'s body:
/// `define-library` → `begin` → `define` → body (past `define` and `(run-tests)`).
fn extract_srfi1_body(src: &str) -> Vec<(usize, String)> {
    let top_forms = split_top_level_forms(src);
    assert_eq!(
        top_forms.len(),
        1,
        "chibi srfi-1 corpus: expected exactly 1 top-level form (define-library), got {}",
        top_forms.len()
    );
    let begin_form = find_child_headed(&children(&top_forms[0]), "begin");
    let run_tests_define = find_child_headed(&children(&begin_form), "define");
    let define_children = children(&run_tests_define);
    assert!(
        define_children.len() >= 3,
        "chibi srfi-1 corpus: expected (define (run-tests) body...), got {} children",
        define_children.len()
    );
    define_children[2..].to_vec()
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
                stack.push(after_q[..end_q].to_owned());
            } else {
                stack.push("unnamed".to_owned());
            }
            continue;
        }
        if text.starts_with("(test-end") {
            stack.pop();
            continue;
        }
        let section = stack.join(" > ");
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
    let mut b = RustCapability::define("test/chibi-srfi1-harness");
    let s1 = Arc::clone(&shared);
    b = b.native_pure(
        "test",
        2,
        Some(3),
        Arc::new(move |ctx, args| {
            let (name, expected, actual) = if args.len() == 3 {
                (
                    Some(ctx.arena.format_datum(args[0])),
                    args[1],
                    args[2],
                )
            } else {
                (None, args[0], args[1])
            };
            let ok = chibish_approx_equal(ctx.arena, expected, actual);
            let mut st = s1.lock().expect("lock results");
            if ok {
                st.passed += 1;
            } else {
                st.failed += 1;
                let prefix = name.map_or_else(String::new, |n| format!("{n}: "));
                let msg = format!(
                    "[{} L{}] {}expected {} got {} — {}",
                    st.current_section,
                    st.current_line,
                    prefix,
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

fn bump_skip(rec: &mut TestRecord, reason: &str) {
    rec.skipped_forms += 1;
    if let Some((_, c)) = rec.skip_reasons.iter_mut().find(|(r, _)| r == reason) {
        *c += 1;
    } else {
        rec.skip_reasons.push((reason.to_owned(), 1));
    }
}

#[test]
fn chibi_srfi1_conformance() {
    let corpus_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/arrival/vendor/chibi-scheme/lib/srfi/1/test.sld");
    if !corpus_path.exists() {
        eprintln!(
            "SKIP chibi_srfi1_conformance: {} not found (vendor submodule absent)",
            corpus_path.display()
        );
        return;
    }
    let src = std::fs::read_to_string(&corpus_path).expect("read srfi/1/test.sld");
    let body_forms = extract_srfi1_body(&src);
    let raw_forms = tag_sections(body_forms);

    let excluded_set: HashSet<&'static str> = EXCLUDED_SYMBOLS.iter().copied().collect();
    let doored_set: HashSet<&'static str> = DOORED_SYMBOLS.iter().copied().collect();
    let shared = Arc::new(Mutex::new(SharedResults::default()));
    let harness_cap = build_harness_cap(Arc::clone(&shared));

    let mut roots = vec![CapabilityNode::rust(harness_cap)];
    roots.extend(base_roster_nodes());

    let mut base_arena = ValueArena::new();
    let exts = Arc::new(ExtensionRegistry::new());
    let vocab = Vocabulary::assemble(&roots, &mut base_arena, Arc::clone(&exts))
        .expect("assemble base roster + chibi srfi-1 harness");
    let chain = Arc::clone(vocab.chain());
    let mut base_envs = EnvStore::new();
    let root_frame = seed_env_frames(&mut base_envs, &chain, &base_arena);
    let base_turn = base_envs.alloc_frame(Some(root_frame));

    let prelude_src = format!("{}\n{}", base_macro_prelude(), TEST_ERROR_MACRO);
    let mut arena = base_arena;
    let mut envs = base_envs;
    let mut rec = TestRecord::default();

    for form in &raw_forms {
        let mut probe_arena = ValueArena::new();
        let probe_forms = match read_program(&form.text, &mut probe_arena) {
            Ok(fs) => fs,
            Err(err) => {
                bump_skip(&mut rec, &format!("unreadable({})", err.code()));
                continue;
            }
        };
        let mut syms = HashSet::new();
        for &id in &probe_forms {
            collect_symbols(&probe_arena, id, &mut syms);
        }
        if let Some(excl) = excluded_set.iter().find(|&&d| syms.contains(d)) {
            bump_skip(&mut rec, &format!("excluded:{excl}"));
            continue;
        }
        if let Some(doored) = doored_set.iter().find(|&&d| syms.contains(d)) {
            bump_skip(&mut rec, &format!("doored:{doored}"));
            continue;
        }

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

        let snap_arena = arena.clone();
        let snap_envs = envs.clone();

        let prelude_raw = read_program(&prelude_src, &mut arena).expect("read prelude");
        let prelude_expanded = expand_program(&prelude_raw, &mut arena).expect("expand prelude");
        let prelude_forms_len = prelude_expanded.forms.len();

        let full = format!("{prelude_src}\n{}", form.text);
        let raw = match read_program(&full, &mut arena) {
            Ok(fs) => fs,
            Err(err) => {
                arena = snap_arena;
                envs = snap_envs;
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
        let expanded = match expand_program(&raw, &mut arena) {
            Ok(ex) => ex,
            Err(err) => {
                arena = snap_arena;
                envs = snap_envs;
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
        let new_forms = if expanded.forms.len() > prelude_forms_len {
            &expanded.forms[prelude_forms_len..]
        } else {
            &[]
        };

        let mut eval = Evaluator::with_state(
            arena,
            envs,
            Arc::clone(&chain),
            Arc::clone(&exts),
            false,
        )
        .with_strict(true);
        eval.eval_forms_in_frame(new_forms, base_turn);
        let outcome = eval.step_until_yield(Some(200_000));
        let (next_arena, next_envs) = eval.into_arena_and_envs();

        match outcome {
            StepOutcome::Done(_) => {
                arena = next_arena;
                envs = next_envs;
            }
            StepOutcome::Err(err) => {
                arena = snap_arena;
                envs = snap_envs;
                let mut st = shared.lock().expect("lock results");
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
                arena = snap_arena;
                envs = snap_envs;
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
        "\n=== Chibi SRFI-1 Conformance Summary ===\npassed:    {}\nfailed:    {}\nattempted: {}\nskipped:   {} (forms)\n",
        rec.passed, rec.failed, attempted, rec.skipped_forms
    );
    let mut reasons = rec.skip_reasons.clone();
    reasons.sort_by(|a, b| b.1.cmp(&a.1));
    eprintln!("Top skip reasons:");
    for (r, c) in reasons.iter().take(25) {
        eprintln!("  {c:4}  {r}");
    }
    eprintln!("\nFailures ({}):", rec.failures.len());
    for f in &rec.failures {
        eprintln!("  FAIL {f}");
    }

    assert_eq!(
        rec.failed, 0,
        "expected 0 failing Chibi SRFI-1 assertions, got {} (passed {})",
        rec.failed, rec.passed
    );
    assert!(
        rec.passed >= 97,
        "expected at least 97 passing Chibi SRFI-1 assertions, got {}",
        rec.passed
    );
}
