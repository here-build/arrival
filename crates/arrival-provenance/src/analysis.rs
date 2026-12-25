//! Provenance analysis stack: whole-result grounding verdict, wireframe + `Σ`
//! flow-graph fusion, optimal SLP/MDL forest collapse, causal cones, and
//! `uneval` reverse-chain slicing.

use crate::ids::{EvidenceTier, RegionId};
use crate::sigma::{MintRecord, SigmaStore};
use arrival_core::{OriginId, ProvSetId, ProvTable, ValueArena, ValueFlags, ValueId, ValuePayload};
use arrival_semantic_model::{
    CoreForm, CoreFormKind, WireParam, WireframeGraph, WireframeNode, WireframeProgram,
    classify_forms, free_vars,
};
use arrival_syntax::{ArrivalSyntaxError, ParseSyntaxOptions, parse_syntax};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};

/// Normative disclaimer carried verbatim on every grounding verdict.
pub const TRUTH_ORACLE_DISCLAIMER: &str = "This seal is a lineage-completeness oracle, not a truth oracle: `signable` means every leaf traces to recorded reads — it will sign a provably-traced fabrication from a lying tool. It never means 'true'.";

/// Result of checking every leaf of a value against recorded mints in `SigmaStore`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum GroundingVerdict {
    Grounded {
        leaf_count: usize,
        mint_ids: Vec<u32>,
        ops: Vec<String>,
        disclaimer: String,
    },
    Ungrounded {
        ungrounded_paths: Vec<String>,
        leaf_count: usize,
        disclaimer: String,
    },
    Degraded {
        tier: EvidenceTier,
        reason: String,
        disclaimer: String,
    },
}

/// Check a result value and its root `ProvSetId` against `SigmaStore`.
///
/// Signs [`GroundingVerdict::Grounded`] iff every leaf traces to a recorded
/// [`MintRecord`] at [`EvidenceTier::Full`].
pub fn grounding_verdict_from_sigma(
    value: &serde_json::Value,
    prov_id: ProvSetId,
    prov_table: &ProvTable,
    sigma: &SigmaStore,
    region_id: &RegionId,
) -> GroundingVerdict {
    let mut leaves = Vec::new();
    collect_leaf_paths(value, "$", &mut leaves);
    let leaf_prov: BTreeMap<String, ProvSetId> =
        leaves.into_iter().map(|path| (path, prov_id)).collect();
    grounding_verdict_per_leaf(value, &leaf_prov, prov_table, sigma, region_id)
}

/// Check every leaf `(ValuePath, ValueId)` of an arena value against `SigmaStore`.
///
/// Unlike root-level broadcast, this performs a hollow-container check: a container
/// carrying provenance only propagates it to children when `ValueFlags::CONTENT_GROUNDED`
/// is set; otherwise each leaf is verified on its own `ProvSetId`, catching partial
/// fabrications like `(list (fetch) "fabricated")`.
pub fn grounding_verdict_from_arena(
    arena: &ValueArena,
    root: ValueId,
    sigma: &SigmaStore,
    region_id: &RegionId,
) -> GroundingVerdict {
    let mut leaves: Vec<(String, ProvSetId)> = Vec::new();
    let mut active: HashSet<OriginId> = HashSet::new();
    collect_arena_leaf_prov(
        arena,
        root,
        "$",
        arrival_core::EMPTY_PROVENANCE,
        &mut active,
        &mut leaves,
    );
    let leaf_prov: BTreeMap<String, ProvSetId> = leaves.iter().cloned().collect();
    let leaf_paths: Vec<String> = leaves.into_iter().map(|(p, _)| p).collect();
    grounding_verdict_for_paths(&leaf_paths, &leaf_prov, &arena.prov, sigma, region_id)
}

fn collect_arena_leaf_prov(
    arena: &ValueArena,
    id: ValueId,
    path: &str,
    inherited_grounded_prov: ProvSetId,
    active: &mut HashSet<OriginId>,
    out: &mut Vec<(String, ProvSetId)>,
) {
    let slot = arena.slot(id);
    let effective_prov = if slot.prov != arrival_core::EMPTY_PROVENANCE {
        slot.prov
    } else {
        inherited_grounded_prov
    };
    let child_inherited = if (slot.flags & ValueFlags::CONTENT_GROUNDED) != 0 {
        effective_prov
    } else {
        inherited_grounded_prov
    };
    match slot.payload {
        ValuePayload::Dict { len, .. } if len > 0 => {
            if !active.insert(slot.origin) {
                out.push((path.to_string(), effective_prov));
                return;
            }
            if let Some(entries) = arena.as_dict(id) {
                for &(k, v) in entries {
                    let key_str = match arena.slot(k).payload {
                        ValuePayload::Keyword(s) | ValuePayload::Symbol(s) => {
                            arena.symbol_name(s).to_owned()
                        }
                        ValuePayload::String(_) => arena.as_string(k).unwrap_or_default().to_owned(),
                        _ => arena.format_datum(k),
                    };
                    collect_arena_leaf_prov(
                        arena,
                        v,
                        &format!("{path}.{key_str}"),
                        child_inherited,
                        active,
                        out,
                    );
                }
            }
            active.remove(&slot.origin);
        }
        ValuePayload::Vector { len, .. } if len > 0 => {
            if !active.insert(slot.origin) {
                out.push((path.to_string(), effective_prov));
                return;
            }
            if let Some(elems) = arena.as_vector(id) {
                for (i, &el) in elems.iter().enumerate() {
                    collect_arena_leaf_prov(
                        arena,
                        el,
                        &format!("{path}[{i}]"),
                        child_inherited,
                        active,
                        out,
                    );
                }
            }
            active.remove(&slot.origin);
        }
        ValuePayload::Pair { .. } => {
            if !active.insert(slot.origin) {
                out.push((path.to_string(), effective_prov));
                return;
            }
            let (items, tail) = arena.split_list(id);
            for (i, item) in items.iter().enumerate() {
                collect_arena_leaf_prov(
                    arena,
                    *item,
                    &format!("{path}[{i}]"),
                    child_inherited,
                    active,
                    out,
                );
            }
            if !matches!(arena.slot(tail).payload, ValuePayload::Nil) {
                collect_arena_leaf_prov(
                    arena,
                    tail,
                    &format!("{path}[{}]", items.len()),
                    child_inherited,
                    active,
                    out,
                );
            }
            active.remove(&slot.origin);
        }
        _ => {
            out.push((path.to_string(), effective_prov));
        }
    }
}

/// Check each leaf of `value` using its own entry in `leaf_provenance`.
///
/// Catches partial fabrications where one leaf traces to a real read while a
/// sibling leaf is an ungrounded literal.
pub fn grounding_verdict_per_leaf(
    value: &serde_json::Value,
    leaf_provenance: &BTreeMap<String, ProvSetId>,
    prov_table: &ProvTable,
    sigma: &SigmaStore,
    region_id: &RegionId,
) -> GroundingVerdict {
    let mut leaves = Vec::new();
    collect_leaf_paths(value, "$", &mut leaves);
    grounding_verdict_for_paths(&leaves, leaf_provenance, prov_table, sigma, region_id)
}

fn grounding_verdict_for_paths(
    leaves: &[String],
    leaf_provenance: &BTreeMap<String, ProvSetId>,
    prov_table: &ProvTable,
    sigma: &SigmaStore,
    region_id: &RegionId,
) -> GroundingVerdict {
    let mints: Vec<&MintRecord> = sigma.region_mints(region_id).collect();
    let has_explicit_site_ids = mints.iter().any(|m| m.site_id.is_some());
    let by_site_id: BTreeMap<u32, &MintRecord> = mints
        .iter()
        .filter_map(|m| m.site_id.map(|sid| (sid, *m)))
        .collect();

    let mut ungrounded_paths = Vec::new();
    let mut worst_tier = EvidenceTier::Full;
    let mut degraded_op: Option<String> = None;
    let mut seen_ids = BTreeSet::new();
    let mut seen_ops = BTreeSet::new();

    for path in leaves {
        let Some(&prov_id) = leaf_provenance.get(path) else {
            ungrounded_paths.push(path.clone());
            continue;
        };
        let members = prov_table.members(prov_id);
        if members.is_empty() {
            ungrounded_paths.push(path.clone());
            continue;
        }
        let mut leaf_resolved = false;
        for id in members {
            let resolved = if has_explicit_site_ids {
                by_site_id.get(&id).copied()
            } else {
                mints.get(id as usize).copied()
            };
            if let Some(mint) = resolved {
                leaf_resolved = true;
                seen_ids.insert(id);
                seen_ops.insert(mint.op.clone());
                if mint.tier > worst_tier {
                    worst_tier = mint.tier;
                    degraded_op = Some(mint.op.clone());
                }
            }
        }
        if !leaf_resolved {
            ungrounded_paths.push(path.clone());
        }
    }

    if !ungrounded_paths.is_empty() {
        return GroundingVerdict::Ungrounded {
            ungrounded_paths,
            leaf_count: leaves.len(),
            disclaimer: TRUTH_ORACLE_DISCLAIMER.to_string(),
        };
    }

    if worst_tier != EvidenceTier::Full {
        let op = degraded_op.unwrap_or_else(|| "<unknown>".to_string());
        return GroundingVerdict::Degraded {
            tier: worst_tier,
            reason: format!(
                "mint for op '{op}' is retained only at '{worst_tier}' evidence tier"
            ),
            disclaimer: TRUTH_ORACLE_DISCLAIMER.to_string(),
        };
    }

    GroundingVerdict::Grounded {
        leaf_count: leaves.len(),
        mint_ids: seen_ids.into_iter().collect(),
        ops: seen_ops.into_iter().collect(),
        disclaimer: TRUTH_ORACLE_DISCLAIMER.to_string(),
    }
}

fn collect_leaf_paths(value: &serde_json::Value, path: &str, out: &mut Vec<String>) {
    match value {
        serde_json::Value::Object(map) if !map.is_empty() => {
            for (k, v) in map {
                collect_leaf_paths(v, &format!("{path}.{k}"), out);
            }
        }
        serde_json::Value::Array(items) if !items.is_empty() => {
            for (i, item) in items.iter().enumerate() {
                collect_leaf_paths(item, &format!("{path}[{i}]"), out);
            }
        }
        _ => out.push(path.to_string()),
    }
}

/// Flow-graph node kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlowNodeKind {
    Region,
    Leaf,
}

/// Structural box classification matching TS `BoxType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlowBoxType {
    Unfold,
    Loop,
    Dnf,
    Fold,
    Leaf,
}

/// Directed edge kind in a [`FlowGraph`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlowEdgeKind {
    Forward,
    Loopback,
}

/// Execution status merged from retrospective `Σ` mints onto a prospective node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlowNodeStatus {
    Static,
    Executed,
    Raised,
    Degraded,
}

/// Collapse/expand verdict for a candidate box in the MDL forest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CollapseDecision {
    Collapsed,
    Expanded,
}

/// One node in the AST-licensed laminar containment forest consumed by [`collapse_mdl`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateBox {
    pub id: String,
    pub box_type: FlowBoxType,
    pub n: f64,
    pub local_bits: f64,
    #[serde(default)]
    pub boundary_ports: usize,
    #[serde(default = "default_distinct_shapes")]
    pub distinct_shapes: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub force: Option<CollapseDecision>,
    #[serde(default)]
    pub children: Vec<CandidateBox>,
}

fn default_distinct_shapes() -> usize {
    1
}

/// Output of [`collapse_mdl`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollapseResult {
    pub decisions: BTreeMap<String, CollapseDecision>,
    pub total_bits: f64,
    pub raw_bits: f64,
}

fn safe_log2(k: f64) -> f64 {
    if k <= 1.0 { 0.0 } else { k.log2() }
}

fn universal_int_bits(n: f64) -> f64 {
    safe_log2(n) + 2.865_f64.log2()
}

struct IndexedBox {
    box_ref: CandidateBox,
    children: Vec<usize>,
}

fn flatten_sorted(boxes: &[CandidateBox], flat: &mut Vec<IndexedBox>) -> Vec<usize> {
    let mut sorted: Vec<&CandidateBox> = boxes.iter().collect();
    sorted.sort_by(|a, b| a.id.cmp(&b.id));
    let mut ids = Vec::with_capacity(sorted.len());
    for b in sorted {
        let child_ids = flatten_sorted(&b.children, flat);
        let idx = flat.len();
        flat.push(IndexedBox {
            box_ref: b.clone(),
            children: child_ids,
        });
        ids.push(idx);
    }
    ids
}

fn raw_cost(roots: &[usize], flat: &[IndexedBox], ancestor_mult: f64) -> f64 {
    let mut total = 0.0;
    for &idx in roots {
        let node = &flat[idx];
        let n = node.box_ref.n.max(1.0);
        total += ancestor_mult * n * node.box_ref.local_bits.max(0.0);
        total += raw_cost(&node.children, flat, ancestor_mult * n);
    }
    total
}

#[derive(Clone, Copy)]
struct DpEntry {
    cost: f64,
    decision: CollapseDecision,
    child_mult: f64,
}

/// Optimal two-state top-down memoized SLP/MDL collapse over a laminar candidate forest.
///
/// `lambda` scales per-occurrence reference overhead: low `lambda` collapses more;
/// high `lambda` inlines more. Guarantees `total_bits <= raw_bits` when no box is forced.
pub fn collapse_mdl(forest: &[CandidateBox], lambda: f64) -> CollapseResult {
    let mut flat = Vec::new();
    let roots = flatten_sorted(forest, &mut flat);
    let scope_count = flat.len();
    let raw_bits = raw_cost(&roots, &flat, 1.0);
    if scope_count == 0 {
        return CollapseResult {
            decisions: BTreeMap::new(),
            total_bits: 0.0,
            raw_bits: 0.0,
        };
    }

    let ref_bits = {
        let b = safe_log2(scope_count as f64);
        if b == 0.0 { 1.0 } else { b }
    };
    let mut memo: BTreeMap<(usize, u64), DpEntry> = BTreeMap::new();

    fn solve(
        idx: usize,
        mult: f64,
        flat: &[IndexedBox],
        lambda: f64,
        ref_bits: f64,
        memo: &mut BTreeMap<(usize, u64), DpEntry>,
    ) -> DpEntry {
        let key = (idx, mult.to_bits());
        if let Some(&hit) = memo.get(&key) {
            return hit;
        }
        let node = &flat[idx];
        let n = node.box_ref.n.max(1.0);
        let local = node.box_ref.local_bits.max(0.0);
        let ports = node.box_ref.boundary_ports as f64;
        let distinct = node.box_ref.distinct_shapes.max(1) as f64;
        let ref_cost = lambda * (ref_bits + universal_int_bits(n) + ports * ref_bits);

        let compute_collapsed = |memo: &mut BTreeMap<(usize, u64), DpEntry>| -> f64 {
            let mut body = local;
            for &ch in &node.children {
                body += solve(ch, 1.0, flat, lambda, ref_bits, memo).cost;
            }
            let shape_selector = mult * n * safe_log2(distinct);
            body + mult * ref_cost + shape_selector
        };

        let compute_expanded = |memo: &mut BTreeMap<(usize, u64), DpEntry>| -> f64 {
            let next_mult = mult * n;
            let mut cost = next_mult * local;
            for &ch in &node.children {
                cost += solve(ch, next_mult, flat, lambda, ref_bits, memo).cost;
            }
            cost
        };

        let entry = match node.box_ref.force {
            Some(CollapseDecision::Collapsed) => DpEntry {
                cost: compute_collapsed(memo),
                decision: CollapseDecision::Collapsed,
                child_mult: 1.0,
            },
            Some(CollapseDecision::Expanded) => DpEntry {
                cost: compute_expanded(memo),
                decision: CollapseDecision::Expanded,
                child_mult: mult * n,
            },
            None => {
                let collapsed_cost = compute_collapsed(memo);
                let expanded_cost = compute_expanded(memo);
                if collapsed_cost <= expanded_cost {
                    DpEntry {
                        cost: collapsed_cost,
                        decision: CollapseDecision::Collapsed,
                        child_mult: 1.0,
                    }
                } else {
                    DpEntry {
                        cost: expanded_cost,
                        decision: CollapseDecision::Expanded,
                        child_mult: mult * n,
                    }
                }
            }
        };

        memo.insert(key, entry);
        entry
    }

    let mut total_bits = 0.0;
    for &r in &roots {
        total_bits += solve(r, 1.0, &flat, lambda, ref_bits, &mut memo).cost;
    }

    let mut decisions = BTreeMap::new();
    fn emit_decisions(
        idx: usize,
        mult: f64,
        flat: &[IndexedBox],
        memo: &BTreeMap<(usize, u64), DpEntry>,
        out: &mut BTreeMap<String, CollapseDecision>,
    ) {
        let Some(&entry) = memo.get(&(idx, mult.to_bits())) else {
            return;
        };
        let node = &flat[idx];
        out.insert(node.box_ref.id.clone(), entry.decision);
        for &ch in &node.children {
            emit_decisions(ch, entry.child_mult, flat, memo, out);
        }
    }
    for &r in &roots {
        emit_decisions(r, 1.0, &flat, &memo, &mut decisions);
    }

    CollapseResult {
        decisions,
        total_bits,
        raw_bits,
    }
}

/// Render-ready flow-graph node merging prospective wireframe and retrospective `Σ` data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowGraphNode {
    pub id: String,
    pub kind: FlowNodeKind,
    pub box_type: FlowBoxType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub label: String,
    pub count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer: Option<usize>,
    pub collapsed_by_default: bool,
    pub forced: bool,
    pub status: FlowNodeStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub op: Option<String>,
    pub mint_count: usize,
}

/// Directed edge inside a [`FlowGraph`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowGraphEdge {
    pub from: String,
    pub to: String,
    pub kind: FlowEdgeKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
}

/// Unified prospective + retrospective flow graph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowGraph {
    pub nodes: Vec<FlowGraphNode>,
    pub edges: Vec<FlowGraphEdge>,
    pub total_bits: f64,
    pub raw_bits: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Merge a static prospective [`WireframeProgram`] with retrospective `Σ` mint counts
/// and execution statuses into a render-ready [`FlowGraph`].
pub fn wireframe_to_flow_graph(program: &WireframeProgram, sigma: &SigmaStore) -> FlowGraph {
    let all_mints: Vec<&MintRecord> = sigma.all_mints().collect();
    let mut mints_by_site: BTreeMap<u32, Vec<&MintRecord>> = BTreeMap::new();
    let mut mints_by_op: BTreeMap<&str, Vec<&MintRecord>> = BTreeMap::new();
    for m in &all_mints {
        if let Some(sid) = m.site_id {
            mints_by_site.entry(sid).or_default().push(*m);
        }
        mints_by_op.entry(m.op.as_str()).or_default().push(*m);
    }

    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let mut boxes = Vec::new();

    append_graph_to_flow(
        &program.main,
        "main",
        None,
        &mints_by_site,
        &mints_by_op,
        &mut nodes,
        &mut edges,
        &mut boxes,
    );

    for (name, template) in &program.templates {
        append_graph_to_flow(
            &template.graph,
            &format!("tpl:{name}"),
            None,
            &mints_by_site,
            &mints_by_op,
            &mut nodes,
            &mut edges,
            &mut boxes,
        );
    }

    let layers = compute_layers(&nodes, &edges);
    for node in &mut nodes {
        node.layer = layers.get(&node.id).copied();
    }

    let collapse = collapse_mdl(&boxes, 1.0);
    for node in &mut nodes {
        node.collapsed_by_default =
            collapse.decisions.get(&node.id) == Some(&CollapseDecision::Collapsed) && node.count > 1;
    }

    FlowGraph {
        nodes,
        edges,
        total_bits: collapse.total_bits,
        raw_bits: collapse.raw_bits,
        warnings: Vec::new(),
    }
}

#[allow(clippy::too_many_arguments)]
fn append_graph_to_flow(
    graph: &WireframeGraph,
    scope_prefix: &str,
    parent_id: Option<&str>,
    mints_by_site: &BTreeMap<u32, Vec<&MintRecord>>,
    mints_by_op: &BTreeMap<&str, Vec<&MintRecord>>,
    nodes: &mut Vec<FlowGraphNode>,
    edges: &mut Vec<FlowGraphEdge>,
    boxes: &mut Vec<CandidateBox>,
) {
    for (idx, wf_node) in graph.nodes.iter().enumerate() {
        let id = format!("{scope_prefix}:{idx}");
        let (kind, box_type, label, op, site_id, child_graph) = describe_wireframe_node(wf_node);

        let matched_mints: &[&MintRecord] = site_id
            .and_then(|s| s.parse::<u32>().ok())
            .and_then(|sid| mints_by_site.get(&sid))
            .or_else(|| op.and_then(|o| mints_by_op.get(o)))
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        let mint_count = matched_mints.len();
        let status = if matched_mints.is_empty() {
            FlowNodeStatus::Static
        } else if matched_mints.iter().any(|m| m.raised) {
            FlowNodeStatus::Raised
        } else if matched_mints.iter().any(|m| m.tier != EvidenceTier::Full) {
            FlowNodeStatus::Degraded
        } else {
            FlowNodeStatus::Executed
        };

        let count = mint_count.max(1);
        nodes.push(FlowGraphNode {
            id: id.clone(),
            kind,
            box_type,
            parent_id: parent_id.map(str::to_owned),
            label,
            count,
            layer: None,
            collapsed_by_default: false,
            forced: false,
            status,
            op: op.map(str::to_owned),
            mint_count,
        });

        let mut child_boxes = Vec::new();
        if let Some(sub) = child_graph {
            append_graph_to_flow(
                sub,
                &id,
                Some(&id),
                mints_by_site,
                mints_by_op,
                nodes,
                edges,
                &mut child_boxes,
            );
        }

        boxes.push(CandidateBox {
            id,
            box_type,
            n: count as f64,
            local_bits: 4.0,
            boundary_ports: 1,
            distinct_shapes: 1,
            force: None,
            children: child_boxes,
        });
    }

    for wire in &graph.wires {
        let to = format!("{scope_prefix}:{}", wire.consumer.node);
        for param_ref in &wire.emitted.param_refs {
            if let WireParam::Node { node: src, .. } = param_ref {
                let from = format!("{scope_prefix}:{src}");
                let kind = if src == &wire.consumer.node {
                    FlowEdgeKind::Loopback
                } else {
                    FlowEdgeKind::Forward
                };
                edges.push(FlowGraphEdge {
                    from,
                    to: to.clone(),
                    kind,
                    fields: Vec::new(),
                });
            }
        }
    }
}

fn describe_wireframe_node(
    node: &WireframeNode,
) -> (
    FlowNodeKind,
    FlowBoxType,
    String,
    Option<&str>,
    Option<&str>,
    Option<&WireframeGraph>,
) {
    match node {
        WireframeNode::Source { op, site_id, .. } => (
            FlowNodeKind::Leaf,
            FlowBoxType::Leaf,
            op.clone(),
            Some(op.as_str()),
            site_id.as_deref(),
            None,
        ),
        WireframeNode::Sink { op, site_id, .. } => (
            FlowNodeKind::Leaf,
            FlowBoxType::Leaf,
            op.clone(),
            Some(op.as_str()),
            site_id.as_deref(),
            None,
        ),
        WireframeNode::Opaque { op, site_id, .. } => (
            FlowNodeKind::Leaf,
            FlowBoxType::Leaf,
            op.clone(),
            Some(op.as_str()),
            site_id.as_deref(),
            None,
        ),
        WireframeNode::Mux { op, .. } => (
            FlowNodeKind::Region,
            FlowBoxType::Dnf,
            op.clone(),
            None,
            None,
            None,
        ),
        WireframeNode::Fan {
            op,
            site_id,
            template,
            ..
        } => (
            FlowNodeKind::Region,
            FlowBoxType::Unfold,
            op.clone(),
            Some(op.as_str()),
            site_id.as_deref(),
            template.as_deref(),
        ),
        WireframeNode::Binder {
            op,
            cycles,
            interior,
            ..
        } => (
            FlowNodeKind::Region,
            if *cycles {
                FlowBoxType::Loop
            } else {
                FlowBoxType::Fold
            },
            op.clone(),
            None,
            None,
            Some(interior.as_ref()),
        ),
        WireframeNode::Closure {
            site_id, template, ..
        } => (
            FlowNodeKind::Region,
            FlowBoxType::Leaf,
            "lambda".to_string(),
            None,
            site_id.as_deref(),
            template.as_deref(),
        ),
        WireframeNode::Guard { op, .. } => (
            FlowNodeKind::Region,
            FlowBoxType::Dnf,
            op.clone(),
            None,
            None,
            None,
        ),
        WireframeNode::Recur { .. } => (
            FlowNodeKind::Leaf,
            FlowBoxType::Loop,
            "recur".to_string(),
            None,
            None,
            None,
        ),
        WireframeNode::TemplateRef { name, .. } => (
            FlowNodeKind::Leaf,
            FlowBoxType::Leaf,
            name.clone(),
            Some(name.as_str()),
            None,
            None,
        ),
        WireframeNode::Field { op, .. } => (
            FlowNodeKind::Leaf,
            FlowBoxType::Leaf,
            op.clone(),
            None,
            None,
            None,
        ),
        WireframeNode::OutPort { .. } => (
            FlowNodeKind::Leaf,
            FlowBoxType::Leaf,
            "out".to_string(),
            None,
            None,
            None,
        ),
    }
}

fn compute_layers(nodes: &[FlowGraphNode], edges: &[FlowGraphEdge]) -> BTreeMap<String, usize> {
    let mut in_degree: BTreeMap<&str, usize> = BTreeMap::new();
    let mut adj: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for n in nodes {
        in_degree.insert(n.id.as_str(), 0);
    }
    for e in edges {
        if e.kind == FlowEdgeKind::Loopback {
            continue;
        }
        adj.entry(e.from.as_str()).or_default().push(e.to.as_str());
        if let Some(deg) = in_degree.get_mut(e.to.as_str()) {
            *deg += 1;
        }
    }
    let mut layer: BTreeMap<String, usize> = BTreeMap::new();
    let mut queue: VecDeque<&str> = VecDeque::new();
    for (&id, &deg) in &in_degree {
        if deg == 0 {
            layer.insert(id.to_string(), 0);
            queue.push_back(id);
        }
    }
    while let Some(u) = queue.pop_front() {
        let u_layer = layer.get(u).copied().unwrap_or(0);
        if let Some(neighbors) = adj.get(u) {
            for &v in neighbors {
                let entry = layer.entry(v.to_string()).or_insert(0);
                if u_layer + 1 > *entry {
                    *entry = u_layer + 1;
                }
                if let Some(deg) = in_degree.get_mut(v) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 {
                        queue.push_back(v);
                    }
                }
            }
        }
    }
    layer
}

/// Backward causal cone over a [`WireframeGraph`] (upstream dependencies of `target`).
///
/// Excludes `target` itself; terminates cleanly on cycles.
pub fn backward_cone(graph: &WireframeGraph, target: usize) -> BTreeSet<usize> {
    wireframe_cone(graph, target, false)
}

/// Forward causal cone over a [`WireframeGraph`] (downstream blast radius of `source`).
///
/// Excludes `source` itself; terminates cleanly on cycles.
pub fn forward_cone(graph: &WireframeGraph, source: usize) -> BTreeSet<usize> {
    wireframe_cone(graph, source, true)
}

fn wireframe_cone(graph: &WireframeGraph, start: usize, forward: bool) -> BTreeSet<usize> {
    let mut adj: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for wire in &graph.wires {
        let dst = wire.consumer.node;
        for param_ref in &wire.emitted.param_refs {
            if let WireParam::Node { node: src, .. } = param_ref {
                if forward {
                    adj.entry(*src).or_default().push(dst);
                } else {
                    adj.entry(dst).or_default().push(*src);
                }
            }
        }
    }

    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    queue.push_back(start);
    while let Some(curr) = queue.pop_front() {
        if let Some(neighbors) = adj.get(&curr) {
            for &next in neighbors {
                if next == start || !visited.insert(next) {
                    continue;
                }
                queue.push_back(next);
            }
        }
    }
    visited
}

/// Minimal closed Scheme slice produced by [`build_slice`] for `uneval` replay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Slice {
    pub forms: Vec<String>,
    pub source: String,
    pub kept_defines: BTreeSet<String>,
}

/// Build a minimal closed runnable Scheme slice for `output_expr` (or the last
/// non-define top-level form in `source` when `output_expr` is `None`).
///
/// Selection uses static backward reference closure: starting from the symbols
/// referenced by the output expression, transitively keep every top-level
/// `define` needed to evaluate it, preserving original source order.
pub fn build_slice(source: &str, output_expr: Option<&str>) -> Result<Slice, ArrivalSyntaxError> {
    let opts = ParseSyntaxOptions::default();
    let parsed = parse_syntax(source, &opts)?;
    let core = classify_forms(&parsed.forms);

    let mut defines: BTreeMap<String, (usize, &CoreForm)> = BTreeMap::new();
    let mut last_non_define: Option<(usize, &CoreForm)> = None;
    for (idx, form) in core.forms.iter().enumerate() {
        if let Some(name) = form.define_name() {
            defines.insert(name.to_string(), (idx, form));
        } else {
            last_non_define = Some((idx, form));
        }
    }

    let mut worklist: VecDeque<String> = VecDeque::new();
    let mut output_source: Option<String> = None;
    let mut output_idx: Option<usize> = None;

    if let Some(expr_src) = output_expr {
        let out_parsed = parse_syntax(expr_src, &opts)?;
        let out_core = classify_forms(&out_parsed.forms);
        for form in &out_core.forms {
            for sym in free_vars(form, &BTreeSet::new()) {
                worklist.push_back(sym);
            }
        }
        output_source = Some(expr_src.trim().to_string());
    } else if let Some((idx, form)) = last_non_define {
        for sym in free_vars(form, &BTreeSet::new()) {
            worklist.push_back(sym);
        }
        output_idx = Some(idx);
    }

    let mut kept_defines = BTreeSet::new();
    while let Some(sym) = worklist.pop_front() {
        if !kept_defines.insert(sym.clone()) {
            continue;
        }
        if let Some(&(_, def_form)) = defines.get(&sym) {
            let mut bound = BTreeSet::new();
            if matches!(def_form.kind, CoreFormKind::DefineFn { .. }) {
                bound.insert(sym);
            }
            for dep in free_vars(def_form, &bound) {
                if defines.contains_key(&dep) && !kept_defines.contains(&dep) {
                    worklist.push_back(dep);
                }
            }
        } else {
            kept_defines.remove(&sym);
        }
    }

    let mut kept_indices: Vec<(usize, String)> = Vec::new();
    for (idx, form) in core.forms.iter().enumerate() {
        let keep = form
            .define_name()
            .is_some_and(|name| kept_defines.contains(name))
            || output_idx == Some(idx);
        if keep {
            let slice_text = extract_span_text(source, form.span[0] as usize, form.span[1] as usize);
            kept_indices.push((idx, slice_text));
        }
    }
    kept_indices.sort_by_key(|(idx, _)| *idx);

    let mut forms: Vec<String> = kept_indices.into_iter().map(|(_, s)| s).collect();
    if let Some(out_src) = output_source
        && !out_src.is_empty()
    {
        forms.push(out_src);
    }

    let joined = forms.join("\n");
    Ok(Slice {
        forms,
        source: joined,
        kept_defines,
    })
}

fn extract_span_text(source: &str, utf16_start: usize, utf16_end: usize) -> String {
    let mut u16_pos = 0usize;
    let mut byte_start = 0usize;
    let mut byte_end = source.len();
    let mut found_start = false;
    for (byte_idx, ch) in source.char_indices() {
        if !found_start && u16_pos >= utf16_start {
            byte_start = byte_idx;
            found_start = true;
        }
        if u16_pos >= utf16_end {
            byte_end = byte_idx;
            break;
        }
        u16_pos += ch.len_utf16();
    }
    source[byte_start..byte_end].trim().to_string()
}
