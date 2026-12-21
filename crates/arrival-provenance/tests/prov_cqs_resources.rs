//! Ported CQS resource-path algebra, `EffectLog`, `ReadTracker`, and read-write guard laws.
//!
//! Sources (read-only TS suites):
//! - `packages/arrival/src/run/__tests__/resource-path-overlap.law.test.ts` (all 11 cases)
//! - `packages/arrival/src/run/__tests__/read-guard.law.test.ts` (all pure guard + Phase 4 cases)
//! - `packages/arrival/src/run/__tests__/effect-log.law.test.ts` (all pure burst drain cases)
//! - Pure algebra / guard counterparts from `resource-path-cqs.law.test.ts`
//!
//! Note: `resource-path-bake.law.test.ts` and `applyResourcePathCqs` temporal `Q→E→Q`
//! inter-query coherence live in the TS `EnvCapability` layer and have no direct API
//! in `crates/arrival-provenance/src/cqs.rs`.

use arrival_provenance::{
    BurstDrainError, EffectLog, OrdinalPath, PARALLEL_BRANCH_MARKER, PathSegment, ReadEvent,
    ReadTracker, ReadYourDeferredWriteError, ResourcePath, any_path_overlap,
    check_read_write_guard, find_overlapping_pair, paths_overlap, serialize_resource_path,
};
use serde_json::json;

fn lit(segs: &[&str]) -> ResourcePath {
    ResourcePath::from_literals(segs.iter().copied())
}

fn wild_path(segs: &[Option<&str>]) -> ResourcePath {
    ResourcePath::new(
        segs.iter()
            .map(|s| match s {
                Some(v) => PathSegment::Literal((*v).to_string()),
                None => PathSegment::Wildcard,
            })
            .collect(),
    )
}

// ─────────────────────────────────────────────────────────────────────────────
// resource-path-overlap.law.test.ts (S0)
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn s0_a_eq_path_overlaps_itself() {
    let a = lit(&["db", "projects", "1"]);
    assert!(paths_overlap(&a, &a));
    assert!(a.overlaps(&a));
}

#[test]
fn s0_a_parent_child_and_child_parent_prefix_either_direction() {
    let parent = lit(&["db", "projects"]);
    let child = lit(&["db", "projects", "1"]);
    assert!(paths_overlap(&parent, &child));
    assert!(paths_overlap(&child, &parent));
}

#[test]
fn s0_a_sib_siblings_do_not_overlap() {
    assert!(!paths_overlap(
        &lit(&["db", "projects", "1"]),
        &lit(&["db", "projects", "2"])
    ));
}

#[test]
fn s0_a_disj_root_different_roots_do_not_overlap() {
    assert!(!paths_overlap(
        &lit(&["db", "projects"]),
        &lit(&["fs", "projects"])
    ));
}

#[test]
fn s0_a_disj_mid_diverge_mid_path_do_not_overlap() {
    assert!(!paths_overlap(
        &lit(&["db", "a", "x"]),
        &lit(&["db", "b", "x"])
    ));
}

#[test]
fn s0_a_string_segment_wise_only_project_vs_projects() {
    assert!(!paths_overlap(
        &lit(&["db", "project"]),
        &lit(&["db", "projects"])
    ));
    assert!(!paths_overlap(
        &lit(&["db", "project", "1"]),
        &lit(&["db", "projects"])
    ));
}

#[test]
fn s0_a_multi_exists_any_pair_and_find_overlapping_pair() {
    let prior = vec![lit(&["a"]), lit(&["db", "x"])];
    let query = vec![lit(&["z"]), lit(&["db", "x", "1"])];
    assert!(any_path_overlap(&prior, &query));
    let found = find_overlapping_pair(&prior, &query).expect("expected overlapping pair");
    assert_eq!(found.0, &lit(&["db", "x"]));
    assert_eq!(found.1, &lit(&["db", "x", "1"]));
}

#[test]
fn s0_a_empty_list_no_door_fuel() {
    let db = vec![lit(&["db"])];
    assert!(!any_path_overlap(&[], &db));
    assert!(!any_path_overlap(&db, &[]));
    assert!(!any_path_overlap(&[], &[]));
    assert!(find_overlapping_pair(&db, &[]).is_none());
}

#[test]
fn s0_a_empty_path_never_overlaps_either_side() {
    let empty = ResourcePath::default();
    let db = lit(&["db"]);
    assert!(!paths_overlap(&empty, &db));
    assert!(!paths_overlap(&db, &empty));
    assert!(!paths_overlap(&empty, &empty));
}

#[test]
fn s0_f1_symmetry_and_wildcard_matching() {
    let a = lit(&["x", "y"]);
    let b = lit(&["x", "y", "z"]);
    let c = lit(&["x", "w"]);
    let w = wild_path(&[Some("x"), None, Some("z")]);

    assert_eq!(paths_overlap(&a, &b), paths_overlap(&b, &a));
    assert!(paths_overlap(&a, &a));
    assert!(!paths_overlap(&a, &c));

    assert!(paths_overlap(&w, &b));
    assert!(paths_overlap(&b, &w));
    assert!(paths_overlap(&w, &a)); // prefix match after wildcard
    assert!(!paths_overlap(&w, &lit(&["other", "y", "z"])));
    assert!(!paths_overlap(&w, &lit(&["x", "y", "q"])));
    assert!(PathSegment::Wildcard.matches(&PathSegment::Wildcard));
    assert!(PathSegment::Wildcard.matches(&PathSegment::Literal("any".into())));
    assert_eq!(PathSegment::Wildcard.to_string(), "*");
    assert_eq!(PathSegment::Literal("db".into()).to_string(), "db");
}

#[test]
fn s0_serialize_resource_path_stable_and_escapes_slash_segments() {
    assert_eq!(
        serialize_resource_path(&lit(&["db", "projects", "1"])),
        r#""db"/"projects"/"1""#
    );
    assert_eq!(
        serialize_resource_path(&lit(&["a/b", "c"])),
        r#""a/b"/"c""#
    );
    assert_eq!(serialize_resource_path(&ResourcePath::new(vec![])), "[]");
    assert_eq!(
        serialize_resource_path(&wild_path(&[Some("db"), None, Some("1")])),
        r#""db"/*/"1""#
    );
    // Segment-wise identity: project vs projects remain distinct keys.
    assert_ne!(
        serialize_resource_path(&lit(&["db", "project"])),
        serialize_resource_path(&lit(&["db", "projects"]))
    );
    // Display impl matches serialize_key.
    let p = lit(&["db", "a\"b"]);
    assert_eq!(p.to_string(), p.serialize_key());
}

// ─────────────────────────────────────────────────────────────────────────────
// read-guard.law.test.ts (pure guard + Phase 4 path-shaped keys + P18)
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn read_guard_read_before_enqueue_never_violates() {
    let mut log = EffectLog::new();
    let mut reads = ReadTracker::new();
    // 1-based read clock = 1 happens BEFORE enqueue (enqueued_at_read_clock = 1).
    let clock = reads.record(lit(&["x"]), None);
    assert_eq!(clock, 1);
    assert_eq!(reads.clock(), 1);
    log.enqueue("write!", json!(["x"]), false, reads.clock(), vec![lit(&["x"])], None);
    assert!(check_read_write_guard(log.entries(), reads.log()).is_ok());
}

#[test]
fn read_guard_read_after_enqueue_same_path_returns_teaching_door() {
    let mut log = EffectLog::new();
    log.enqueue("write!", json!(["x"]), false, 0, vec![lit(&["x"])], None);
    let reads = vec![ReadEvent {
        path: lit(&["x"]),
        clock: 1,
        coordinate: None,
    }];
    let err: ReadYourDeferredWriteError =
        check_read_write_guard(log.entries(), &reads).expect_err("must reject read-after-write");
    assert_eq!(err.effect_index, 0);
    assert_eq!(err.verb_name, "write!");
    assert_eq!(err.effect_path, lit(&["x"]));
    assert_eq!(err.read_path, lit(&["x"]));
    assert_eq!(err.read_clock, 1);
    assert_eq!(err.enqueued_at_read_clock, 0);
    let msg = err.to_string();
    assert!(msg.contains("write!"));
    assert!(msg.contains("\"x\""));
    assert!(msg.contains("read-clock 1"));
}

#[test]
fn read_guard_disjoint_paths_never_violate_regardless_of_clock() {
    let mut log = EffectLog::new();
    log.enqueue("write!", json!(["x"]), false, 0, vec![lit(&["x"])], None);
    let reads = vec![ReadEvent {
        path: lit(&["y"]),
        clock: 5,
        coordinate: None,
    }];
    assert!(check_read_write_guard(log.entries(), &reads).is_ok());
}

#[test]
fn read_guard_empty_resource_paths_entry_is_skipped() {
    let mut log = EffectLog::new();
    log.enqueue("opaque-sink!", json!(["x"]), false, 0, vec![], None);
    let reads = vec![ReadEvent {
        path: lit(&["x"]),
        clock: 1,
        coordinate: None,
    }];
    assert!(check_read_write_guard(log.entries(), &reads).is_ok());
}

#[test]
fn read_guard_fired_entries_are_skipped_deferral_subject_only() {
    let mut log = EffectLog::new();
    log.enqueue(
        "upsert!",
        json!([]),
        true,
        0,
        vec![lit(&["test", "x"])],
        None,
    );
    let reads = vec![ReadEvent {
        path: lit(&["test", "x"]),
        clock: 1,
        coordinate: None,
    }];
    assert!(check_read_write_guard(log.entries(), &reads).is_ok());
}

#[test]
fn read_guard_prefix_and_multi_path_writes_trip_on_any_overlapping_read() {
    let mut log = EffectLog::new();
    log.enqueue(
        "write-many!",
        json!([]),
        false,
        0,
        vec![lit(&["test", "a", "1"]), lit(&["test", "b", "2"])],
        None,
    );
    // Overlapping child of second path trips the guard.
    let err = check_read_write_guard(
        log.entries(),
        &[ReadEvent {
            path: lit(&["test", "b", "2", "detail"]),
            clock: 1,
            coordinate: None,
        }],
    )
    .expect_err("overlapping child read must trip guard");
    assert_eq!(err.effect_path, lit(&["test", "b", "2"]));

    // Segment-wise non-match ("project" vs "projects") and sibling ("b/3") pass.
    let mut seg_log = EffectLog::new();
    seg_log.enqueue(
        "write-project!",
        json!([]),
        false,
        0,
        vec![lit(&["test", "project"])],
        None,
    );
    assert!(check_read_write_guard(
        seg_log.entries(),
        &[ReadEvent {
            path: lit(&["test", "projects"]),
            clock: 1,
            coordinate: None,
        }],
    )
    .is_ok());
}

#[test]
fn read_guard_p18_coordinate_partial_order_rejects_after_same_and_concurrent() {
    let path = lit(&["db", "rows", "7"]);

    let mut log = EffectLog::new();
    log.enqueue(
        "write-branch-0",
        json!({}),
        false,
        0,
        vec![path.clone()],
        Some(OrdinalPath::from([0, 2, PARALLEL_BRANCH_MARKER, 0, 1])),
    );

    // Causal-before read on the same branch precedes the write -> OK.
    let before = ReadEvent {
        path: path.clone(),
        clock: 1,
        coordinate: Some(OrdinalPath::from([0, 2, PARALLEL_BRANCH_MARKER, 0, 0])),
    };
    assert!(check_read_write_guard(log.entries(), &[before]).is_ok());

    // Root prefix strictly precedes branch write -> OK.
    let root_before = ReadEvent {
        path: path.clone(),
        clock: 1,
        coordinate: Some(OrdinalPath::from([0, 1])),
    };
    assert!(check_read_write_guard(log.entries(), &[root_before]).is_ok());

    // Concurrent sibling branch read -> REJECTED under P18 even if clock is 1.
    let sibling = ReadEvent {
        path: path.clone(),
        clock: 1,
        coordinate: Some(OrdinalPath::from([0, 2, PARALLEL_BRANCH_MARKER, 1, 0])),
    };
    assert!(check_read_write_guard(log.entries(), &[sibling]).is_err());

    // Same coordinate (e.g. unordered self-overlap) -> REJECTED because coordinate_precedes is strict.
    let same = ReadEvent {
        path: path.clone(),
        clock: 1,
        coordinate: Some(OrdinalPath::from([0, 2, PARALLEL_BRANCH_MARKER, 0, 1])),
    };
    assert!(check_read_write_guard(log.entries(), &[same]).is_err());

    // Causal-after read on same branch -> REJECTED.
    let after = ReadEvent {
        path,
        clock: 1,
        coordinate: Some(OrdinalPath::from([0, 2, PARALLEL_BRANCH_MARKER, 0, 2])),
    };
    assert!(check_read_write_guard(log.entries(), &[after]).is_err());
}

// ─────────────────────────────────────────────────────────────────────────────
// effect-log.law.test.ts (program order, no dedup, burst drain, poison rule)
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn effect_log_preserves_program_order_and_does_not_deduplicate_identical_sinks() {
    let mut effects = EffectLog::new();
    assert_eq!(effects.enqueue("sink", json!([1]), false, 0, vec![], None), 0);
    assert_eq!(effects.enqueue("sink", json!([1]), false, 0, vec![], None), 1);
    assert_eq!(effects.enqueue("sink", json!([2]), false, 0, vec![], None), 2);
    let args: Vec<_> = effects.entries().iter().map(|e| e.args.clone()).collect();
    assert_eq!(args, vec![json!([1]), json!([1]), json!([2])]);
    let indices: Vec<_> = effects.entries().iter().map(|e| e.index).collect();
    assert_eq!(indices, vec![0, 1, 2]);
}

#[test]
fn burst_drain_executes_in_order_and_skips_fired_entries() {
    let mut effects = EffectLog::new();
    effects.enqueue("deferred", json!([1]), false, 0, vec![], None);
    effects.enqueue(
        "already-fired",
        json!([2]),
        true,
        0,
        vec![lit(&["test", "x"])],
        None,
    );
    effects.enqueue("deferred-2", json!([3]), false, 0, vec![], None);

    let mut seen = Vec::new();
    let drained = effects
        .drain(|entry| {
            seen.push(entry.verb_name.clone());
            Ok(())
        })
        .expect("drain succeeds");
    assert_eq!(drained, 2);
    assert_eq!(seen, vec!["deferred", "deferred-2"]);
    // Fired entry remains in the manifest.
    let all_names: Vec<_> = effects.entries().iter().map(|e| e.verb_name.as_str()).collect();
    assert_eq!(all_names, vec!["deferred", "already-fired", "deferred-2"]);
}

#[test]
fn burst_drain_stops_on_first_error_reports_position_and_poisons_nothing() {
    let mut effects = EffectLog::new();
    effects.enqueue("a", json!([]), false, 0, vec![], None);
    effects.enqueue("b", json!([]), false, 0, vec![], None);
    effects.enqueue("c", json!([]), false, 0, vec![], None);

    let mut ran = Vec::new();
    let err: BurstDrainError = effects
        .drain(|entry| {
            ran.push(entry.verb_name.clone());
            if entry.verb_name == "b" {
                Err("boom".to_string())
            } else {
                Ok(())
            }
        })
        .expect_err("mid-drain error must abort drain");
    assert_eq!(ran, vec!["a", "b"]); // "c" never fired
    assert_eq!(err.entry_index, 1);
    assert_eq!(err.verb_name, "b");
    assert_eq!(err.message, "boom");
    assert_eq!(err.remaining_count, 1);
    assert!(err.to_string().contains("entry 1 (b) failed (boom)"));
    assert!(err.to_string().contains("1 remaining"));
    // Poison rule: log itself stays untouched after failed drain.
    assert_eq!(effects.entries().len(), 3);
}

#[test]
fn burst_drain_empty_log_is_trivial_noop() {
    let effects = EffectLog::new();
    let mut called = false;
    let count = effects
        .drain(|_| {
            called = true;
            Ok(())
        })
        .expect("empty drain succeeds");
    assert_eq!(count, 0);
    assert!(!called);
}

#[test]
fn burst_drain_orders_coordinated_before_uncoordinated_then_by_enqueue_index() {
    let mut effects = EffectLog::new();
    effects.enqueue("uncoord-0", json!([]), false, 0, vec![], None);
    effects.enqueue(
        "coord-late",
        json!([]),
        false,
        0,
        vec![],
        Some(OrdinalPath::from([1, 0])),
    );
    effects.enqueue(
        "coord-early-a",
        json!([]),
        false,
        0,
        vec![],
        Some(OrdinalPath::from([0, 1])),
    );
    effects.enqueue(
        "coord-early-b",
        json!([]),
        false,
        0,
        vec![],
        Some(OrdinalPath::from([0, 1])),
    );
    effects.enqueue("uncoord-1", json!([]), false, 0, vec![], None);

    let ordered: Vec<_> = effects
        .pending_ordered()
        .into_iter()
        .map(|e| e.verb_name.as_str())
        .collect();
    assert_eq!(
        ordered,
        vec![
            "coord-early-a",
            "coord-early-b",
            "coord-late",
            "uncoord-0",
            "uncoord-1",
        ]
    );
}
