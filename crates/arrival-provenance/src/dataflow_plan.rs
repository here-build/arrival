//! Dataflow optimization primitives over [`WireframeGraph`]:
//!
//! 1. **Haxl-style Parallel Wave Scheduler** ([`compute_dataflow_waves`]): topologically layers
//!    port calls into parallel execution waves while respecting `Cut` dataflow edges, `Mux`
//!    selector control-flow gates, and sequential ordering barriers for effectful ports.
//! 2. **Pure Call Deduplication Groups** ([`find_dedup_groups`]): identifies duplicate pure
//!    port calls with identical `(op, static_args)` so the runtime can coalesce them.
//! 3. **Incremental Recomputation Planner** ([`compute_incremental_recompute`]): Salsa/Adapton-style
//!    minimal recomputation cone via [`crate::analysis::forward_cone`], partitioning the graph
//!    into `recompute_nodes` and `reusable_nodes`.
//! 4. **Static Field-Projection Hints** ([`extract_projection_hints`]): inspects downstream
//!    `Field` consumers of each port to compute exact `:field` keys for projection pushdown,
//!    falling back to [`ProjectionHint::Full`] when the result escapes to an opaque consumer.

use crate::analysis::forward_cone;
use arrival_semantic_model::{EmittedWire, Wire, WireParam, WirePathStep, WireframeGraph, WireframeNode};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};

/// A single port call scheduled inside a [`DataflowWave`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledPort {
    pub node_id: usize,
    pub op: String,
    pub effectful: bool,
    pub deps: Vec<usize>,
}

/// One parallel execution wave in a Haxl-style [`DataflowPlan`].
///
/// Every port in a wave has all of its dataflow, selector-gate, and effectful-barrier
/// dependencies satisfied by strictly earlier waves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataflowWave {
    pub wave_index: usize,
    pub ports: Vec<ScheduledPort>,
    pub has_effectful: bool,
}

/// Complete layered parallel execution plan for a [`WireframeGraph`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataflowPlan {
    pub waves: Vec<DataflowWave>,
    pub node_to_wave: BTreeMap<usize, usize>,
    pub total_ports: usize,
    pub max_parallelism: usize,
}

/// Group of duplicate pure port calls with identical `(op, static_args)` that can
/// be coalesced into a single host call at runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DedupGroup {
    pub op: String,
    pub static_args: Vec<String>,
    pub canonical_node: usize,
    pub duplicate_nodes: Vec<usize>,
    pub all_nodes: Vec<usize>,
}

/// Salsa/Adapton-style incremental recomputation partition over a [`WireframeGraph`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncrementalPlan {
    pub changed_nodes: BTreeSet<usize>,
    pub recompute_nodes: BTreeSet<usize>,
    pub reusable_nodes: BTreeSet<usize>,
    pub recompute_order: Vec<usize>,
    pub egress_affected: bool,
}

/// Static field-projection hint for a port node's return value, enabling
/// projection pushdown when all consumers only extract known `:field` keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "fields", rename_all = "kebab-case")]
pub enum ProjectionHint {
    Fields(Vec<String>),
    Full,
}

/// Extract the operation name if `node` is a schedulable port call.
fn port_op(node: &WireframeNode) -> Option<&str> {
    match node {
        WireframeNode::Source { op, .. }
        | WireframeNode::Sink { op, .. }
        | WireframeNode::Opaque { op, .. }
        | WireframeNode::Fan { op, .. } => Some(op.as_str()),
        WireframeNode::TemplateRef { name, .. } => Some(name.as_str()),
        WireframeNode::Mux { .. }
        | WireframeNode::Binder { .. }
        | WireframeNode::Closure { .. }
        | WireframeNode::Guard { .. }
        | WireframeNode::Recur { .. }
        | WireframeNode::Field { .. }
        | WireframeNode::OutPort { .. } => None,
    }
}

/// Returns `true` when `node` must be treated as effectful (cannot be reordered
/// with other effectful calls and cannot be deduplicated).
fn is_effectful_node(node: &WireframeNode, effectful_ops: &HashSet<String>) -> bool {
    match node {
        WireframeNode::Sink { .. } => true,
        WireframeNode::Source { op, .. }
        | WireframeNode::Opaque { op, .. }
        | WireframeNode::Fan { op, .. } => effectful_ops.contains(op),
        WireframeNode::TemplateRef { name, .. } => effectful_ops.contains(name),
        _ => false,
    }
}

/// Build direct `src -> dst` and `dst -> src` adjacency maps from `graph.wires`,
/// plus `Mux` selector-to-arm control-flow gating edges.
fn build_full_dependency_graph(
    graph: &WireframeGraph,
) -> (BTreeMap<usize, BTreeSet<usize>>, BTreeMap<usize, BTreeSet<usize>>) {
    let n = graph.nodes.len();
    let mut forward: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    let mut backward: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();

    for wire in &graph.wires {
        let dst = wire.consumer.node;
        if dst >= n {
            continue;
        }
        for param_ref in &wire.emitted.param_refs {
            if let WireParam::Node { node: src, .. } = *param_ref
                && src < n
                && src != dst
            {
                forward.entry(src).or_default().insert(dst);
                backward.entry(dst).or_default().insert(src);
            }
        }
    }

    // Add control-flow gating edges for `Mux` nodes:
    // Any node that belongs exclusively to a `Mux` arm (not in the selector's
    // backward cone and not bound before the `Mux`) depends on the selector's inputs.
    for (mux_idx, node) in graph.nodes.iter().enumerate() {
        if !matches!(node, WireframeNode::Mux { .. }) {
            continue;
        }
        let mut selector_direct: BTreeSet<usize> = BTreeSet::new();
        let mut arm_direct: BTreeSet<usize> = BTreeSet::new();
        for wire in &graph.wires {
            if wire.consumer.node != mux_idx {
                continue;
            }
            let target_set = if wire.consumer.slot == "selector" {
                &mut selector_direct
            } else if wire.consumer.slot.starts_with("arm") {
                &mut arm_direct
            } else {
                continue;
            };
            for param_ref in &wire.emitted.param_refs {
                if let WireParam::Node { node: src, .. } = *param_ref
                    && src < n
                    && src != mux_idx
                {
                    target_set.insert(src);
                }
            }
        }
        if selector_direct.is_empty() || arm_direct.is_empty() {
            continue;
        }

        let selector_cone = collect_cone(&backward, &selector_direct);
        let arm_cone = collect_cone(&backward, &arm_direct);
        let selector_lowered_after_mux = selector_direct.iter().any(|&s| s > mux_idx);

        // Nodes in `arm_cone` that are gated by `mux_idx`'s selector:
        // - not in `selector_cone`
        // - not outer-bound before `mux_idx` (when lowered by `wireframe.rs`)
        // - not consumed by any node outside `{mux_idx} ∪ arm_cone`
        let allowed_consumers: BTreeSet<usize> = arm_cone
            .iter()
            .copied()
            .chain(std::iter::once(mux_idx))
            .collect();

        for &arm_node in &arm_cone {
            if selector_cone.contains(&arm_node) {
                continue;
            }
            if selector_lowered_after_mux && arm_node < mux_idx {
                continue;
            }
            let escapes_arm = forward
                .get(&arm_node)
                .is_some_and(|consumers| consumers.iter().any(|c| !allowed_consumers.contains(c)));
            if escapes_arm {
                continue;
            }
            for &sel_node in &selector_direct {
                if sel_node != arm_node {
                    forward.entry(sel_node).or_default().insert(arm_node);
                    backward.entry(arm_node).or_default().insert(sel_node);
                }
            }
        }
    }

    (forward, backward)
}

fn collect_cone(
    adj: &BTreeMap<usize, BTreeSet<usize>>,
    seeds: &BTreeSet<usize>,
) -> BTreeSet<usize> {
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    for &s in seeds {
        if visited.insert(s) {
            queue.push_back(s);
        }
    }
    while let Some(curr) = queue.pop_front() {
        if let Some(neighbors) = adj.get(&curr) {
            for &next in neighbors {
                if visited.insert(next) {
                    queue.push_back(next);
                }
            }
        }
    }
    visited
}

/// Topologically layer all port calls in `graph` into Haxl-style parallel execution waves.
///
/// Respects:
/// - `Cut` dataflow edges (including transitive edges through `Field`, `Mux`, etc.)
/// - `Mux` selector control-flow gates (arm ports wait for selector ports)
/// - Effectful ordering barriers (effectful ports preserve strict sequential order in
///   node-index order, while independent pure/read ports run in parallel in the same wave).
pub fn compute_dataflow_waves(
    graph: &WireframeGraph,
    effectful_ops: &HashSet<String>,
) -> DataflowPlan {
    let port_nodes: Vec<usize> = graph
        .nodes
        .iter()
        .enumerate()
        .filter_map(|(idx, node)| port_op(node).map(|_| idx))
        .collect();

    if port_nodes.is_empty() {
        return DataflowPlan::default();
    }

    let port_set: BTreeSet<usize> = port_nodes.iter().copied().collect();
    let (_, backward) = build_full_dependency_graph(graph);

    // Project full graph dependencies onto port-to-port dependencies by walking backward
    // through non-port structural nodes (`Field`, `Mux`, etc.) until hitting upstream ports.
    let mut port_deps: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    for &p in &port_nodes {
        let mut deps = BTreeSet::new();
        let mut visited = BTreeSet::new();
        let mut queue = VecDeque::new();
        visited.insert(p);
        if let Some(parents) = backward.get(&p) {
            for &par in parents {
                if visited.insert(par) {
                    queue.push_back(par);
                }
            }
        }
        while let Some(curr) = queue.pop_front() {
            if port_set.contains(&curr) {
                deps.insert(curr);
            } else if let Some(parents) = backward.get(&curr) {
                for &par in parents {
                    if visited.insert(par) {
                        queue.push_back(par);
                    }
                }
            }
        }
        port_deps.insert(p, deps);
    }

    // Add strict sequential ordering barriers between consecutive effectful port nodes.
    let mut prev_effectful: Option<usize> = None;
    for &p in &port_nodes {
        if is_effectful_node(&graph.nodes[p], effectful_ops) {
            if let Some(prev) = prev_effectful {
                port_deps.entry(p).or_default().insert(prev);
            }
            prev_effectful = Some(p);
        }
    }

    // Build forward port adjacency and in-degrees for Kahn's wave layering.
    let mut port_dependents: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    let mut in_degree: BTreeMap<usize, usize> = BTreeMap::new();
    for &p in &port_nodes {
        let deps = port_deps.get(&p).map_or(0, BTreeSet::len);
        in_degree.insert(p, deps);
        if let Some(dset) = port_deps.get(&p) {
            for &u in dset {
                port_dependents.entry(u).or_default().insert(p);
            }
        }
    }

    let mut waves: Vec<DataflowWave> = Vec::new();
    let mut node_to_wave: BTreeMap<usize, usize> = BTreeMap::new();
    let mut scheduled: BTreeSet<usize> = BTreeSet::new();

    let mut frontier: Vec<usize> = in_degree
        .iter()
        .filter_map(|(&p, &deg)| (deg == 0).then_some(p))
        .collect();

    while !frontier.is_empty() {
        frontier.sort_unstable();
        let wave_index = waves.len();
        let mut ports = Vec::with_capacity(frontier.len());
        let mut has_effectful = false;

        for &p in &frontier {
            scheduled.insert(p);
            node_to_wave.insert(p, wave_index);
            let op = port_op(&graph.nodes[p]).unwrap_or_default().to_string();
            let effectful = is_effectful_node(&graph.nodes[p], effectful_ops);
            has_effectful |= effectful;
            let deps: Vec<usize> = port_deps
                .get(&p)
                .map(|s| s.iter().copied().collect())
                .unwrap_or_default();
            ports.push(ScheduledPort {
                node_id: p,
                op,
                effectful,
                deps,
            });
        }

        waves.push(DataflowWave {
            wave_index,
            ports,
            has_effectful,
        });

        let mut next_frontier = Vec::new();
        for &p in &frontier {
            if let Some(dependents) = port_dependents.get(&p) {
                for &v in dependents {
                    if let Some(deg) = in_degree.get_mut(&v) {
                        *deg = deg.saturating_sub(1);
                        if *deg == 0 && !scheduled.contains(&v) {
                            next_frontier.push(v);
                        }
                    }
                }
            }
        }
        frontier = next_frontier;
    }

    // Fallback for any cyclic port nodes so no port is ever dropped.
    if scheduled.len() < port_nodes.len() {
        let mut remaining: Vec<usize> = port_nodes
            .iter()
            .copied()
            .filter(|p| !scheduled.contains(p))
            .collect();
        remaining.sort_unstable();
        for p in remaining {
            let wave_index = waves.len();
            node_to_wave.insert(p, wave_index);
            let op = port_op(&graph.nodes[p]).unwrap_or_default().to_string();
            let effectful = is_effectful_node(&graph.nodes[p], effectful_ops);
            let deps: Vec<usize> = port_deps
                .get(&p)
                .map(|s| s.iter().copied().collect())
                .unwrap_or_default();
            waves.push(DataflowWave {
                wave_index,
                ports: vec![ScheduledPort {
                    node_id: p,
                    op,
                    effectful,
                    deps,
                }],
                has_effectful: effectful,
            });
        }
    }

    let max_parallelism = waves.iter().map(|w| w.ports.len()).max().unwrap_or(0);
    DataflowPlan {
        total_ports: port_nodes.len(),
        max_parallelism,
        waves,
        node_to_wave,
    }
}

/// Sort key for argument slots so `arg0`, `arg1`, ..., `arg10` order numerically.
fn slot_sort_key(slot: &str) -> (u8, usize, &str) {
    if let Some(rest) = slot.strip_prefix("arg")
        && let Ok(idx) = rest.parse::<usize>()
    {
        return (0, idx, slot);
    }
    (1, 0, slot)
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum CanonicalParamRef {
    Slot(String),
    Node(String, usize, Option<String>),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct DedupKey {
    op: String,
    args: Vec<(String, String, Vec<CanonicalParamRef>)>,
}

/// Identify pure (`!effectful`) port calls with identical `(op, static_args)` so
/// the runtime can coalesce duplicate host calls into a single invocation.
///
/// Only groups with 2 or more duplicate calls are returned. Effectful ports
/// (including all `Sink` nodes and any op in `effectful_ops`) are never coalesced.
pub fn find_dedup_groups(
    graph: &WireframeGraph,
    effectful_ops: &HashSet<String>,
) -> Vec<DedupGroup> {
    let mut incoming_wires: BTreeMap<usize, Vec<&Wire>> = BTreeMap::new();
    for wire in &graph.wires {
        incoming_wires
            .entry(wire.consumer.node)
            .or_default()
            .push(wire);
    }

    let mut buckets: BTreeMap<DedupKey, Vec<usize>> = BTreeMap::new();
    let mut display_args: BTreeMap<DedupKey, Vec<String>> = BTreeMap::new();

    for (idx, node) in graph.nodes.iter().enumerate() {
        // Only pure `Source` (or non-effectful `Opaque`) port calls can be deduplicated.
        let op = match node {
            WireframeNode::Source { op, .. } | WireframeNode::Opaque { op, .. } => op.as_str(),
            _ => continue,
        };
        if is_effectful_node(node, effectful_ops) {
            continue;
        }

        let mut wires = incoming_wires.get(&idx).cloned().unwrap_or_default();
        wires.sort_by(|a, b| slot_sort_key(&a.consumer.slot).cmp(&slot_sort_key(&b.consumer.slot)));

        let mut arg_keys = Vec::with_capacity(wires.len());
        let mut arg_sources = Vec::with_capacity(wires.len());
        for w in wires {
            let refs: Vec<CanonicalParamRef> = w
                .emitted
                .param_refs
                .iter()
                .map(|r| match r {
                    WireParam::Slot { name } => CanonicalParamRef::Slot(name.clone()),
                    WireParam::Node { name, node, slot } => {
                        CanonicalParamRef::Node(name.clone(), *node, slot.clone())
                    }
                })
                .collect();
            arg_keys.push((w.consumer.slot.clone(), w.emitted.source.clone(), refs));
            arg_sources.push(w.emitted.source.clone());
        }

        let key = DedupKey {
            op: op.to_string(),
            args: arg_keys,
        };
        display_args.entry(key.clone()).or_insert(arg_sources);
        buckets.entry(key).or_default().push(idx);
    }

    let mut groups: Vec<DedupGroup> = buckets
        .into_iter()
        .filter(|(_, nodes)| nodes.len() >= 2)
        .map(|(key, mut all_nodes)| {
            all_nodes.sort_unstable();
            let canonical_node = all_nodes[0];
            let duplicate_nodes = all_nodes[1..].to_vec();
            let static_args = display_args.remove(&key).unwrap_or_default();
            DedupGroup {
                op: key.op,
                static_args,
                canonical_node,
                duplicate_nodes,
                all_nodes,
            }
        })
        .collect();

    groups.sort_by_key(|g| g.canonical_node);
    groups
}

/// Salsa/Adapton-style minimal incremental recomputation planner over `graph`.
///
/// Given `changed_nodes`, computes the minimal affected forward cone using
/// [`forward_cone`], partitioning all graph nodes into `recompute_nodes` and
/// `reusable_nodes` (safe to replay directly from `SigmaStore`).
pub fn compute_incremental_recompute(
    graph: &WireframeGraph,
    changed_nodes: &[usize],
) -> IncrementalPlan {
    let n = graph.nodes.len();
    let changed: BTreeSet<usize> = changed_nodes.iter().copied().filter(|&id| id < n).collect();

    let mut recompute_nodes: BTreeSet<usize> = BTreeSet::new();
    for &id in &changed {
        recompute_nodes.insert(id);
        recompute_nodes.extend(forward_cone(graph, id));
    }

    let reusable_nodes: BTreeSet<usize> = (0..n)
        .filter(|id| !recompute_nodes.contains(id))
        .collect();

    // Compute a deterministic topological execution order over `recompute_nodes`.
    let mut adj: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    let mut in_degree: BTreeMap<usize, usize> =
        recompute_nodes.iter().map(|&id| (id, 0)).collect();

    for wire in &graph.wires {
        let dst = wire.consumer.node;
        if !recompute_nodes.contains(&dst) {
            continue;
        }
        for param_ref in &wire.emitted.param_refs {
            if let WireParam::Node { node: src, .. } = *param_ref
                && src != dst
                && recompute_nodes.contains(&src)
                && adj.entry(src).or_default().insert(dst)
                && let Some(deg) = in_degree.get_mut(&dst)
            {
                *deg += 1;
            }
        }
    }

    let mut ready: BTreeSet<usize> = in_degree
        .iter()
        .filter_map(|(&id, &deg)| (deg == 0).then_some(id))
        .collect();
    let mut recompute_order = Vec::with_capacity(recompute_nodes.len());
    let mut emitted = BTreeSet::new();

    while let Some(curr) = ready.pop_first() {
        emitted.insert(curr);
        recompute_order.push(curr);
        if let Some(nexts) = adj.get(&curr) {
            for &next in nexts {
                if let Some(deg) = in_degree.get_mut(&next) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 && !emitted.contains(&next) {
                        ready.insert(next);
                    }
                }
            }
        }
    }

    // Append any remaining cyclic nodes deterministically.
    for &id in &recompute_nodes {
        if !emitted.contains(&id) {
            recompute_order.push(id);
        }
    }

    let egress_affected = graph
        .egress
        .is_some_and(|e| recompute_nodes.contains(&e));

    IncrementalPlan {
        changed_nodes: changed,
        recompute_nodes,
        reusable_nodes,
        recompute_order,
        egress_affected,
    }
}

fn is_identity_wire_for_node(emitted: &EmittedWire, node_id: usize) -> bool {
    if emitted.params.len() != 1 || emitted.param_refs.len() != 1 {
        return false;
    }
    let pname = &emitted.params[0];
    matches!(
        &emitted.param_refs[0],
        WireParam::Node { name, node, slot: None } if name == pname && *node == node_id
    ) && emitted.source == format!("(lambda ({pname}) {pname})")
}

/// Extract static field-projection hints for every value-producing port node in `graph`.
///
/// If every downstream consumer of a port node is a `WireframeNode::Field` node
/// extracting a static `WirePathStep::Key` directly from that port, returns
/// [`ProjectionHint::Fields`] with the sorted deduplicated key names (leading `:` stripped).
/// Otherwise — when any consumer is non-`Field`, uses a non-key step, or passes the port
/// result through a non-identity expression — returns [`ProjectionHint::Full`].
pub fn extract_projection_hints(graph: &WireframeGraph) -> BTreeMap<usize, ProjectionHint> {
    let mut outgoing: BTreeMap<usize, Vec<&Wire>> = BTreeMap::new();
    for wire in &graph.wires {
        for param_ref in &wire.emitted.param_refs {
            if let WireParam::Node { node: src, .. } = *param_ref {
                outgoing.entry(src).or_default().push(wire);
            }
        }
    }

    let mut hints = BTreeMap::new();
    for (idx, node) in graph.nodes.iter().enumerate() {
        let is_value_port = matches!(
            node,
            WireframeNode::Source { .. }
                | WireframeNode::Opaque { .. }
                | WireframeNode::Fan { .. }
                | WireframeNode::TemplateRef { .. }
        );
        if !is_value_port {
            continue;
        }

        let Some(consumers) = outgoing.get(&idx) else {
            // Port result is unused (no consumers read any field).
            hints.insert(idx, ProjectionHint::Fields(Vec::new()));
            continue;
        };

        let mut fields = BTreeSet::new();
        let mut full = false;

        for wire in consumers {
            let dst = wire.consumer.node;
            if dst >= graph.nodes.len() {
                full = true;
                break;
            }
            if wire.consumer.slot != "source" || !is_identity_wire_for_node(&wire.emitted, idx) {
                full = true;
                break;
            }
            match &graph.nodes[dst] {
                WireframeNode::Field {
                    step: WirePathStep::Key { key },
                    ..
                } => {
                    let normalized = key.strip_prefix(':').unwrap_or(key).to_string();
                    fields.insert(normalized);
                }
                _ => {
                    full = true;
                    break;
                }
            }
        }

        if full {
            hints.insert(idx, ProjectionHint::Full);
        } else {
            hints.insert(idx, ProjectionHint::Fields(fields.into_iter().collect()));
        }
    }

    hints
}
