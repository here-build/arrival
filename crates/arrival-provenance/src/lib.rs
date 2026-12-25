//! Retrospective `Σ` provenance store, Griewank–Walther binomial checkpointing,
//! CQS resource-path algebra / deferred effect log, and provenance analysis stack.
//!
//! `wasm32-unknown-unknown`-compatible with zero `unsafe`.

#![forbid(unsafe_code)]
#![deny(unused_must_use)]

pub mod analysis;
pub mod cqs;
pub mod dataflow_plan;
pub mod gamma;
pub mod ids;
pub mod revolve;
pub mod sigma;

pub use analysis::{
    CandidateBox, CollapseDecision, CollapseResult, FlowBoxType, FlowEdgeKind, FlowGraph,
    FlowGraphEdge, FlowGraphNode, FlowNodeKind, FlowNodeStatus, GroundingVerdict, Slice,
    TRUTH_ORACLE_DISCLAIMER, backward_cone, build_slice, collapse_mdl, forward_cone,
    grounding_verdict_from_arena, grounding_verdict_from_sigma, grounding_verdict_per_leaf,
    wireframe_to_flow_graph,
};
pub use cqs::{
    BurstDrainError, EffectEntry, EffectLog, PathSegment, ReadEvent, ReadTracker,
    ReadYourDeferredWriteError, ResourcePath, any_path_overlap, check_read_write_guard,
    find_overlapping_pair, paths_overlap, serialize_resource_path,
};
pub use dataflow_plan::{
    DataflowPlan, DataflowWave, DedupGroup, IncrementalPlan, ProjectionHint, ScheduledPort,
    compute_dataflow_waves, compute_incremental_recompute, extract_projection_hints,
    find_dedup_groups,
};
pub use gamma::{
    DegradedExtension, GammaError, PendingLiveCall, PlaybackSession, ReplayResult, ResumeOutcome,
    UnrecordedCrossing, canonical_sigma_json, hash_host_args, hermetic_apply_wire,
    hermetic_apply_wire_json, hermetic_apply_wire_json_with_prov, json_to_value,
    replay_with_playback, resume_exec, value_to_json,
};
pub use ids::{
    EvidenceTier, OrdinalPath, PARALLEL_BRANCH_MARKER, RecordId, RegionEpoch, RegionId,
    TemplateHash, compare_ordinal_paths, coordinate_precedes, coordinates_are_concurrent,
    strip_branch_track_segments,
};
pub use revolve::{RevolveSchedule, binomial_capacity, revolve_plan};
pub use sigma::{
    HostScheduleEntry, MintRecord, ProvenanceRecord, RegionFoldState, ReplayDivergenceError,
    SigmaError, SigmaStore, TrackTreeNode, fold_region_stream,
};
