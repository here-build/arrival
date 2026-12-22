/**
 * wireframe-to-flow-graph — trace-free `(WireframeProgram, SigmaStore)` producer of `FlowGraph`.
 * Joins static wireframe with `Σ` crossing coordinates, then runs `collapseMDL` + `regionBoundariesFromEdges`.
 */
import type {
  SigmaMintEntry,
  Wire,
  WireframeGraph,
  WireframeNode,
  WireframeProgram,
} from "@here.build/arrival/provenance";

import { CONTROL_TYPE } from "./forms.js";
import type { FlowGraph, FlowGraphEdge, FlowGraphNode, FlowNodeKind } from "./flow-graph.js";
import { collapseMDL, type CollapseParams } from "./mdl-collapse.js";
import { regionBoundariesFromEdges } from "./region-boundaries.js";
import type { EdgeKind } from "./statechart.js";
import type { CandidateBox } from "./trace-to-forest.js";

export interface WireframeFlowGraphOptions extends CollapseParams {
  /** Optional explicit `:fields` overrides keyed as `"from>to"` (span or op prefix). */
  readonly fieldEdges?: ReadonlyMap<string, ReadonlySet<string>>;
}

/** `producerSpan -> plucked field names` (empty set = unprojected whole value). */
type ProducerMap = Map<string, Set<string>>;

interface EdgeAccumulatorEntry {
  from: string;
  to: string;
  fields: Set<string>;
  loopback: boolean;
}

function mergeProducers(target: ProducerMap, incoming: ProducerMap, forcedFields?: readonly string[]): void {
  for (const [from, fields] of incoming) {
    let dst = target.get(from);
    if (dst === undefined) {
      dst = new Set<string>();
      target.set(from, dst);
    }
    for (const f of fields) dst.add(f);
    if (forcedFields !== undefined) {
      for (const f of forcedFields) dst.add(f);
    }
  }
}

function escapeRegExp(s: string): string {
  return s.replaceAll(/[.*+?^${}()|[\]\\]/g, String.raw`\$&`);
}

/** Heuristic scan for literal `:key` / `(@|dict-ref)` field lookups on `paramName` in wire source. */
function wireParamFieldProjections(wireSource: string, paramName: string): string[] {
  const escaped = escapeRegExp(paramName);
  const found = new Set<string>();
  const kwCallRe = new RegExp(String.raw`\(:([a-zA-Z0-9_/?!<>=+*-]+)\s+${escaped}(?=[\s)])`, "g");
  for (const match of wireSource.matchAll(kwCallRe)) {
    if (match[1] !== undefined) found.add(match[1]);
  }
  const refRe = new RegExp(String.raw`\((?:@|dict-ref)\s+${escaped}\s+:([a-zA-Z0-9_/?!<>=+*-]+)(?=[\s)])`, "g");
  for (const match of wireSource.matchAll(refRe)) {
    if (match[1] !== undefined) found.add(match[1]);
  }
  return [...found];
}

function spanPosOf(span: string): readonly [number, number] | undefined {
  const m = /@(?:.*:)?(\d+):(\d+)$/.exec(span);
  if (m === null || m[1] === undefined || m[2] === undefined) return undefined;
  return [Number(m[1]), Number(m[2])];
}

function isStrictlyAfterSpan(candidateSpan: string, anchorSpan: string): boolean {
  const a = spanPosOf(candidateSpan);
  const b = spanPosOf(anchorSpan);
  if (a === undefined || b === undefined) return false;
  return a[0] > b[0] || (a[0] === b[0] && a[1] > b[1]);
}

function stripSourcePrefix(site: string): string {
  const atIdx = site.indexOf("@");
  if (atIdx === -1) return site;
  const tail = site.slice(atIdx + 1);
  const posMatch = /:(\d+:\d+)$/.exec(tail);
  if (posMatch === null) return site;
  const sourcePart = tail.slice(0, posMatch.index);
  if (sourcePart.length === 0 || sourcePart.includes("#")) return site;
  return `${site.slice(0, atIdx)}@${posMatch[1]}`;
}

interface MintIndex {
  readonly bySiteId: Map<string, SigmaMintEntry[]>;
  readonly bySite: Map<string, SigmaMintEntry[]>;
  readonly byNormalizedSite: Map<string, SigmaMintEntry[]>;
  readonly byDefineOp: Map<string, SigmaMintEntry[]>;
  readonly unmatched: Set<SigmaMintEntry>;
}

const TEMPLATE_SITE_RE = /^([^@]+)@[^#]*#([^:]+):/;

function addMintBucket(map: Map<string, SigmaMintEntry[]>, key: string | undefined, entry: SigmaMintEntry): void {
  if (key === undefined) return;
  const arr = map.get(key);
  if (arr) arr.push(entry);
  else map.set(key, [entry]);
}

function indexMints(mints: readonly SigmaMintEntry[]): MintIndex {
  const bySiteId = new Map<string, SigmaMintEntry[]>();
  const bySite = new Map<string, SigmaMintEntry[]>();
  const byNormalizedSite = new Map<string, SigmaMintEntry[]>();
  const byDefineOp = new Map<string, SigmaMintEntry[]>();
  for (const m of mints) {
    addMintBucket(bySiteId, m.record.siteId, m);
    addMintBucket(bySite, m.record.site, m);
    if (m.record.site !== undefined) {
      addMintBucket(byNormalizedSite, stripSourcePrefix(m.record.site), m);
      const atIdx = m.record.site.indexOf("@");
      if (atIdx !== -1 && m.record.op !== undefined) {
        const siteHead = m.record.site.slice(0, atIdx);
        if (siteHead !== m.record.op) {
          addMintBucket(byDefineOp, `${siteHead}\0${m.record.op}`, m);
        }
      }
    }
  }
  return { bySiteId, bySite, byNormalizedSite, byDefineOp, unmatched: new Set<SigmaMintEntry>(mints) };
}

function lookupMints(index: MintIndex, site: string, siteId?: string): readonly SigmaMintEntry[] {
  let entries = siteId === undefined ? undefined : index.bySiteId.get(siteId);
  entries ??= index.bySite.get(site);
  if (entries === undefined || entries.length === 0) {
    const norm = index.byNormalizedSite.get(stripSourcePrefix(site));
    if (norm !== undefined && norm.length > 0) {
      const firstSite = norm[0]?.record.site;
      if (norm.every((e) => e.record.site === firstSite)) entries = norm;
    }
  }
  if (entries === undefined || entries.length === 0) {
    const tmpl = TEMPLATE_SITE_RE.exec(site);
    if (tmpl !== null && tmpl[1] !== undefined && tmpl[2] !== undefined) {
      entries = index.byDefineOp.get(`${tmpl[2]}\0${tmpl[1]}`);
    }
  }
  const resolved = entries ?? [];
  for (const e of resolved) index.unmatched.delete(e);
  return resolved;
}

interface GraphWalkContext {
  readonly program: WireframeProgram;
  readonly mintIdx: MintIndex;
  readonly firedLeafSpans: Set<string>;
  readonly edgeAcc: Map<string, EdgeAccumulatorEntry>;
  readonly activeTemplates: Set<string>;
  readonly loopbackTemplates: Set<string>;
  readonly templateLoopbackArgs: Map<string, ProducerMap[]>;
}

function recordEdgeIn(
  ctx: GraphWalkContext,
  from: string,
  to: string,
  fields: Iterable<string>,
  loopback = false,
): void {
  if (from === to && !loopback) return;
  const key = `${from}>${to}`;
  const existing = ctx.edgeAcc.get(key);
  if (existing) {
    for (const f of fields) existing.fields.add(f);
    if (loopback) existing.loopback = true;
  } else {
    ctx.edgeAcc.set(key, { from, to, fields: new Set(fields), loopback });
  }
}

function indexIncomingWires(graph: WireframeGraph): Map<number, Map<string, Wire>> {
  const incoming = new Map<number, Map<string, Wire>>();
  for (const w of graph.wires) {
    let bySlot = incoming.get(w.consumer.node);
    if (bySlot === undefined) {
      bySlot = new Map();
      incoming.set(w.consumer.node, bySlot);
    }
    bySlot.set(w.consumer.slot, w);
  }
  return incoming;
}

function resolveWireStatic(
  subGraph: WireframeGraph,
  wire: Wire,
  subEnv: ReadonlyMap<string, ProducerMap>,
  firedLeafSpans: ReadonlySet<string>,
): ProducerMap {
  const out: ProducerMap = new Map();
  const seen = new Set<number>();
  const walkSub = (nIdx: number): ProducerMap => {
    const res: ProducerMap = new Map();
    if (seen.has(nIdx)) return res;
    seen.add(nIdx);
    const n = subGraph.nodes[nIdx];
    if (!n) return res;
    if ((n.kind === "source" || n.kind === "sink" || n.kind === "opaque") && firedLeafSpans.has(n.span)) {
      res.set(n.span, new Set());
      return res;
    }
    for (const w of subGraph.wires) {
      if (w.consumer.node === nIdx) mergeProducers(res, resolveWireStatic(subGraph, w, subEnv, firedLeafSpans));
    }
    return res;
  };
  for (const ref of wire.paramRefs) {
    const inlineFields = wireParamFieldProjections(wire.source, ref.name);
    if (ref.kind === "slot") {
      const bound = subEnv.get(ref.name);
      if (bound !== undefined) mergeProducers(out, bound, inlineFields);
    } else if (ref.kind === "node") {
      mergeProducers(out, walkSub(ref.node), inlineFields);
    }
  }
  return out;
}

interface WalkGraphResult {
  readonly boxes: CandidateBox[];
  readonly egressProducers: ProducerMap;
}

interface NodeEvalEnv {
  readonly ctx: GraphWalkContext;
  readonly graph: WireframeGraph;
  readonly incomingWires: Map<number, Map<string, Wire>>;
  readonly envSlots: ReadonlyMap<string, ProducerMap>;
  readonly parentOcc: number;
  readonly guardConditions: Map<number, ProducerMap>;
  readonly boxesByNode: Map<number, CandidateBox[]>;
  readonly evalWire: (wire: Wire) => ProducerMap;
  readonly evalNode: (idx: number) => ProducerMap;
}

function evalFanNode(
  node: Extract<WireframeNode, { kind: "fan" }>,
  wires: Map<string, Wire> | undefined,
  env: NodeEvalEnv,
  nodeChildren: CandidateBox[],
  result: ProducerMap,
): void {
  const sourceProds: ProducerMap = new Map();
  const subEnv = new Map(env.envSlots);
  if (wires) {
    for (const [slot, wire] of wires) {
      const p = env.evalWire(wire);
      if (slot.startsWith("source")) mergeProducers(sourceProds, p);
      else if (slot.startsWith("capture:")) subEnv.set(slot.slice("capture:".length), p);
    }
  }
  if (node.elementParams) {
    for (const ep of node.elementParams) subEnv.set(ep, sourceProds);
  }
  if (node.elementRest !== undefined) subEnv.set(node.elementRest, sourceProds);

  const boxOcc = env.parentOcc || 1;
  const bodyRes =
    node.template === undefined
      ? evalFanCallbackWire(node, wires, sourceProds, subEnv, env, nodeChildren, result)
      : walkWireframeGraph(env.ctx, node.template, subEnv, boxOcc);

  if (bodyRes !== undefined) {
    mergeProducers(result, bodyRes.egressProducers);
    if (bodyRes.boxes.length > 0) {
      nodeChildren.push({
        id: node.span,
        type: CONTROL_TYPE[node.op] ?? "unfold",
        n: boxOcc,
        localBits: 1,
        distinctShapes: 1,
        children: bodyRes.boxes,
      });
    }
  }
  mergeProducers(result, sourceProds);
}

function evalFanCallbackWire(
  node: Extract<WireframeNode, { kind: "fan" }>,
  wires: Map<string, Wire> | undefined,
  sourceProds: ProducerMap,
  subEnv: Map<string, ProducerMap>,
  env: NodeEvalEnv,
  nodeChildren: CandidateBox[],
  result: ProducerMap,
): WalkGraphResult | undefined {
  const boxOcc = env.parentOcc || 1;
  const fnClosureRef = wires?.get("fn")?.paramRefs.find((r) => r.kind === "node");
  const fnClosureNode = fnClosureRef?.kind === "node" ? env.graph.nodes[fnClosureRef.node] : undefined;
  if (fnClosureNode?.kind !== "closure") return undefined;

  if (fnClosureNode.template !== undefined) {
    const fnEnv = new Map(subEnv);
    for (const pName of fnClosureNode.params) fnEnv.set(pName, sourceProds);
    if (fnClosureNode.rest !== undefined) fnEnv.set(fnClosureNode.rest, sourceProds);
    return walkWireframeGraph(env.ctx, fnClosureNode.template, fnEnv, boxOcc);
  }
  if (fnClosureNode.ref?.kind === "define") {
    const tpl = env.ctx.program.templates.get(fnClosureNode.ref.name);
    if (tpl === undefined) return undefined;
    const fnEnv = new Map(subEnv);
    for (const pName of tpl.params) fnEnv.set(pName, sourceProds);
    if (tpl.rest !== undefined) fnEnv.set(tpl.rest, sourceProds);
    return walkWireframeGraph(env.ctx, tpl.graph, fnEnv, boxOcc);
  }
  if (fnClosureNode.ref?.kind === "port") {
    const hits = lookupMints(env.ctx.mintIdx, fnClosureNode.span, fnClosureNode.siteId);
    if (hits.length > 0) {
      env.ctx.firedLeafSpans.add(fnClosureNode.span);
      for (const [from, fields] of sourceProds) recordEdgeIn(env.ctx, from, fnClosureNode.span, fields);
      nodeChildren.push({
        id: node.span,
        type: CONTROL_TYPE[node.op] ?? "unfold",
        n: boxOcc,
        localBits: 1,
        distinctShapes: 1,
        children: [
          {
            id: fnClosureNode.span,
            type: "leaf",
            n: Math.max(1, hits.length / boxOcc),
            localBits: 1,
            distinctShapes: 1,
            children: [],
          },
        ],
      });
      result.set(fnClosureNode.span, new Set());
    }
  }
  return undefined;
}

function evalBinderNode(
  node: Extract<WireframeNode, { kind: "binder" }>,
  wires: Map<string, Wire> | undefined,
  env: NodeEvalEnv,
  nodeChildren: CandidateBox[],
  result: ProducerMap,
): void {
  const intEnv = new Map(env.envSlots);
  if (wires) {
    for (const [slot, wire] of wires) {
      const p = env.evalWire(wire);
      if (slot.startsWith("arg")) {
        const paramName = node.params[Number(slot.slice(3))];
        if (paramName !== undefined) intEnv.set(paramName, p);
      } else if (slot.startsWith("capture:")) {
        intEnv.set(slot.slice("capture:".length), p);
      }
    }
  }
  const pass1 = walkWireframeGraph(env.ctx, node.interior, intEnv, env.parentOcc);
  let changed = false;
  for (let i = 0; i < node.interior.nodes.length; i++) {
    if (node.interior.nodes[i]!.kind !== "recur") continue;
    for (const w of node.interior.wires) {
      if (w.consumer.node !== i || !w.consumer.slot.startsWith("arg")) continue;
      const paramName = node.params[Number(w.consumer.slot.slice(3))];
      if (paramName === undefined) continue;
      const backProds = resolveWireStatic(node.interior, w, intEnv, env.ctx.firedLeafSpans);
      if (backProds.size > 0) {
        const next = new Map(intEnv.get(paramName));
        mergeProducers(next, backProds);
        intEnv.set(paramName, next);
        changed = true;
      }
    }
  }
  const finalRes = changed ? walkWireframeGraph(env.ctx, node.interior, intEnv, env.parentOcc) : pass1;
  mergeProducers(result, finalRes.egressProducers);
  if (finalRes.boxes.length > 0) {
    nodeChildren.push({
      id: node.span,
      type: "loop",
      n: Math.max(1, env.parentOcc),
      localBits: 1,
      distinctShapes: 1,
      children: finalRes.boxes,
    });
  }
}

function evalTemplateRefNode(
  node: Extract<WireframeNode, { kind: "template-ref" }>,
  wires: Map<string, Wire> | undefined,
  env: NodeEvalEnv,
  nodeChildren: CandidateBox[],
  result: ProducerMap,
): void {
  const template = env.ctx.program.templates.get(node.name);
  if (template === undefined) return;
  const argProds: ProducerMap[] = [];
  const capEnv = new Map<string, ProducerMap>();
  if (wires) {
    for (const [slot, wire] of wires) {
      const p = env.evalWire(wire);
      if (slot.startsWith("arg")) argProds[Number(slot.slice(3))] = p;
      else if (slot.startsWith("capture:")) capEnv.set(slot.slice("capture:".length), p);
    }
  }
  for (let i = 0; i < template.params.length; i++) {
    if (argProds[i] !== undefined) capEnv.set(template.params[i]!, argProds[i]!);
  }
  if (template.rest !== undefined) {
    const restMap: ProducerMap = new Map();
    for (let i = template.params.length; i < argProds.length; i++) {
      if (argProds[i] !== undefined) mergeProducers(restMap, argProds[i]!);
    }
    if (restMap.size > 0) capEnv.set(template.rest, restMap);
  }
  if (env.ctx.activeTemplates.has(node.name)) {
    env.ctx.loopbackTemplates.add(node.name);
    const acc = env.ctx.templateLoopbackArgs.get(node.name) ?? [];
    for (let i = 0; i < template.params.length; i++) {
      const ap = argProds[i];
      if (ap !== undefined) {
        acc[i] ??= new Map();
        mergeProducers(acc[i]!, ap);
      }
    }
    env.ctx.templateLoopbackArgs.set(node.name, acc);
    return;
  }

  env.ctx.activeTemplates.add(node.name);
  let tplRes = walkWireframeGraph(env.ctx, template.graph, capEnv, env.parentOcc);
  const loopArgs = env.ctx.templateLoopbackArgs.get(node.name);
  if (env.ctx.loopbackTemplates.has(node.name) && loopArgs !== undefined) {
    const pass2Env = new Map(capEnv);
    for (let i = 0; i < template.params.length; i++) {
      const loopP = loopArgs[i];
      if (loopP !== undefined) {
        const merged = new Map(pass2Env.get(template.params[i]!));
        mergeProducers(merged, loopP);
        pass2Env.set(template.params[i]!, merged);
      }
    }
    const prevEdges = new Set(env.ctx.edgeAcc.keys());
    tplRes = walkWireframeGraph(env.ctx, template.graph, pass2Env, env.parentOcc);
    for (const [k, e] of env.ctx.edgeAcc) {
      if (!prevEdges.has(k)) e.loopback = true;
    }
  }
  env.ctx.activeTemplates.delete(node.name);
  mergeProducers(result, tplRes.egressProducers);
  if (tplRes.boxes.length > 0) {
    if (env.ctx.loopbackTemplates.has(node.name)) {
      nodeChildren.push({
        id: node.span,
        type: "loop",
        n: Math.max(1, env.parentOcc),
        localBits: 1,
        distinctShapes: 1,
        children: tplRes.boxes,
      });
    } else {
      nodeChildren.push(...tplRes.boxes);
    }
  }
}

function drainNestedBoxesAfter(
  wires: Map<string, Wire> | undefined,
  anchorSpan: string,
  env: NodeEvalEnv,
  outBoxes: CandidateBox[],
  seen = new Set<number>(),
): void {
  if (!wires) return;
  for (const w of wires.values()) {
    for (const ref of w.paramRefs) {
      if (ref.kind !== "node" || seen.has(ref.node)) continue;
      seen.add(ref.node);
      const refNode = env.graph.nodes[ref.node];
      if (refNode === undefined || !isStrictlyAfterSpan(refNode.span, anchorSpan)) continue;
      env.evalNode(ref.node);
      const b = env.boxesByNode.get(ref.node);
      if (b && b.length > 0) {
        outBoxes.push(...b);
        env.boxesByNode.delete(ref.node);
      } else if (refNode.kind === "field" || refNode.kind === "mux" || refNode.kind === "guard") {
        drainNestedBoxesAfter(env.incomingWires.get(ref.node), anchorSpan, env, outBoxes, seen);
      }
    }
  }
}

function evalNodeByKind(
  idx: number,
  node: WireframeNode,
  env: NodeEvalEnv,
): { children: CandidateBox[]; out: ProducerMap } {
  const wires = env.incomingWires.get(idx);
  const nodeChildren: CandidateBox[] = [];
  const result: ProducerMap = new Map();

  switch (node.kind) {
    case "source":
    case "sink":
    case "opaque": {
      const hits = lookupMints(env.ctx.mintIdx, node.span, node.siteId);
      if (hits.length > 0) {
        env.ctx.firedLeafSpans.add(node.span);
        nodeChildren.push({
          id: node.span,
          type: "leaf",
          n: Math.max(1, hits.length / (env.parentOcc || 1)),
          localBits: 1 + (wires ? wires.size : 0),
          distinctShapes: 1,
          children: [],
        });
        if (wires) {
          for (const wire of wires.values()) {
            for (const [from, fields] of env.evalWire(wire)) recordEdgeIn(env.ctx, from, node.span, fields);
          }
        }
        if (node.kind !== "sink") result.set(node.span, new Set());
      } else if (wires) {
        for (const wire of wires.values()) env.evalWire(wire);
      }
      break;
    }
    case "field": {
      const valWire = wires?.get("value");
      if (valWire !== undefined) {
        mergeProducers(result, env.evalWire(valWire), node.step.kind === "key" ? [node.step.key] : undefined);
      }
      break;
    }
    case "mux": {
      const subBoxes: CandidateBox[] = [];
      if (wires) {
        for (const [slot, wire] of wires) {
          if (slot.startsWith("selector") || slot.startsWith("arm")) mergeProducers(result, env.evalWire(wire));
        }
        drainNestedBoxesAfter(wires, node.span, env, subBoxes);
      }
      if (CONTROL_TYPE[node.op] === "dnf" && subBoxes.length > 0) {
        nodeChildren.push({
          id: node.span,
          type: "dnf",
          n: Math.max(1, env.parentOcc),
          localBits: 1,
          distinctShapes: 1,
          children: subBoxes,
        });
      } else {
        nodeChildren.push(...subBoxes);
      }
      break;
    }
    case "fan": {
      evalFanNode(node, wires, env, nodeChildren, result);
      break;
    }
    case "binder": {
      evalBinderNode(node, wires, env, nodeChildren, result);
      break;
    }
    case "template-ref": {
      evalTemplateRefNode(node, wires, env, nodeChildren, result);
      break;
    }
    case "closure": {
      if (node.template !== undefined) {
        const capEnv = new Map(env.envSlots);
        if (wires) {
          for (const [slot, wire] of wires) {
            if (slot.startsWith("capture:")) capEnv.set(slot.slice("capture:".length), env.evalWire(wire));
          }
        }
        const cRes = walkWireframeGraph(env.ctx, node.template, capEnv, env.parentOcc);
        nodeChildren.push(...cRes.boxes);
        mergeProducers(result, cRes.egressProducers);
      } else if (node.ref?.kind === "port") {
        const hits = lookupMints(env.ctx.mintIdx, node.span, node.siteId);
        if (hits.length > 0) {
          env.ctx.firedLeafSpans.add(node.span);
          nodeChildren.push({
            id: node.span,
            type: "leaf",
            n: Math.max(1, hits.length / (env.parentOcc || 1)),
            localBits: 1,
            distinctShapes: 1,
            children: [],
          });
          result.set(node.span, new Set());
        }
      }
      break;
    }
    case "guard": {
      const bodyWire = wires?.get("body");
      if (bodyWire !== undefined) {
        const bodyProds = env.evalWire(bodyWire);
        env.guardConditions.set(idx, bodyProds);
        mergeProducers(result, bodyProds);
      }
      if (wires) {
        for (const [slot, wire] of wires) {
          if (slot !== "body") mergeProducers(result, env.evalWire(wire));
        }
        drainNestedBoxesAfter(wires, node.span, env, nodeChildren);
      }
      break;
    }
    case "recur":
    case "port": {
      if (wires) {
        for (const wire of wires.values()) mergeProducers(result, env.evalWire(wire));
      }
      break;
    }
  }
  return { children: nodeChildren, out: result };
}

function walkWireframeGraph(
  ctx: GraphWalkContext,
  graph: WireframeGraph,
  envSlots: ReadonlyMap<string, ProducerMap>,
  parentOcc: number,
): WalkGraphResult {
  const incomingWires = indexIncomingWires(graph);
  const nodeCache = new Map<number, ProducerMap>();
  const nodeInProgress = new Set<number>();
  const wireCache = new WeakMap<Wire, ProducerMap>();
  const guardConditions = new Map<number, ProducerMap>();
  const boxesByNode = new Map<number, CandidateBox[]>();

  const evalWire = (wire: Wire): ProducerMap => {
    const cached = wireCache.get(wire);
    if (cached !== undefined) return cached;
    const result: ProducerMap = new Map();
    wireCache.set(wire, result);
    for (const ref of wire.paramRefs) {
      const inlineFields = wireParamFieldProjections(wire.source, ref.name);
      if (ref.kind === "slot") {
        const bound = envSlots.get(ref.name);
        if (bound !== undefined) mergeProducers(result, bound, inlineFields);
      } else if (ref.slot === "condition") {
        const cond = guardConditions.get(ref.node);
        if (cond !== undefined) mergeProducers(result, cond, inlineFields);
      } else if (ref.slot === undefined) {
        mergeProducers(result, evalNode(ref.node), inlineFields);
      } else {
        const slotWire = incomingWires.get(ref.node)?.get(ref.slot);
        if (slotWire !== undefined) mergeProducers(result, evalWire(slotWire), inlineFields);
      }
    }
    return result;
  };

  const env: NodeEvalEnv = {
    ctx,
    graph,
    incomingWires,
    envSlots,
    parentOcc,
    guardConditions,
    boxesByNode,
    evalWire,
    evalNode: (idx) => evalNode(idx),
  };

  const evalNode = (idx: number): ProducerMap => {
    const cached = nodeCache.get(idx);
    if (cached !== undefined) return cached;
    if (nodeInProgress.has(idx)) return new Map();
    nodeInProgress.add(idx);
    const { children, out } = evalNodeByKind(idx, graph.nodes[idx]!, env);
    nodeCache.set(idx, out);
    if (children.length > 0) boxesByNode.set(idx, children);
    nodeInProgress.delete(idx);
    return out;
  };

  for (let i = 0; i < graph.nodes.length; i++) evalNode(i);

  const egressProducers: ProducerMap = new Map();
  if (graph.egress !== null) {
    const outWire = incomingWires.get(graph.egress)?.get("out");
    if (outWire !== undefined) mergeProducers(egressProducers, evalWire(outWire));
  }

  const collectedBoxes: CandidateBox[] = [];
  for (let i = 0; i < graph.nodes.length; i++) {
    const remaining = boxesByNode.get(i);
    if (remaining !== undefined) {
      collectedBoxes.push(...remaining);
      boxesByNode.delete(i);
    }
  }
  return { boxes: collectedBoxes, egressProducers };
}

function computeCausalLayers(
  firedLeafSpans: ReadonlySet<string>,
  rawEdges: readonly EdgeAccumulatorEntry[],
): Map<string, number> {
  const upstreamBySpan = new Map<string, Set<string>>();
  for (const span of firedLeafSpans) upstreamBySpan.set(span, new Set());
  for (const e of rawEdges) {
    if (!e.loopback && e.from !== e.to) upstreamBySpan.get(e.to)?.add(e.from);
  }
  const layerOf = new Map<string, number>();
  const visitState = new Map<string, 1 | 2>();
  const computeLayer = (span: string): number => {
    const cached = layerOf.get(span);
    if (cached !== undefined) return cached;
    if (visitState.get(span) === 1) return 0;
    visitState.set(span, 1);
    let layer = 0;
    for (const u of upstreamBySpan.get(span) ?? []) {
      if (visitState.get(u) === 1) continue;
      layer = Math.max(layer, computeLayer(u) + 1);
    }
    visitState.set(span, 2);
    layerOf.set(span, layer);
    return layer;
  };
  for (const span of firedLeafSpans) computeLayer(span);
  return layerOf;
}

export function wireframeToFlowGraph(
  program: WireframeProgram,
  mints: readonly SigmaMintEntry[],
  opts: WireframeFlowGraphOptions = {},
): FlowGraph {
  const ctx: GraphWalkContext = {
    program,
    mintIdx: indexMints(mints),
    firedLeafSpans: new Set(),
    edgeAcc: new Map(),
    activeTemplates: new Set(),
    loopbackTemplates: new Set(),
    templateLoopbackArgs: new Map(),
  };

  const mainResult = walkWireframeGraph(ctx, program.main, new Map(), 1);
  const forest: CandidateBox[] = [...mainResult.boxes];

  const leftoversBySite = new Map<string, number>();
  for (const unmatched of ctx.mintIdx.unmatched) {
    const site = unmatched.record.site ?? `${unmatched.record.op ?? "crossing"}@0:0`;
    leftoversBySite.set(site, (leftoversBySite.get(site) ?? 0) + 1);
  }
  for (const [site, count] of leftoversBySite) {
    ctx.firedLeafSpans.add(site);
    forest.push({ id: site, type: "leaf", n: count, localBits: 1, distinctShapes: 1, children: [] });
  }

  const rawEdges: EdgeAccumulatorEntry[] = [];
  for (const e of ctx.edgeAcc.values()) {
    if (ctx.firedLeafSpans.has(e.from) && ctx.firedLeafSpans.has(e.to)) rawEdges.push(e);
  }
  if (opts.fieldEdges !== undefined) {
    for (const [edgeKey, fields] of opts.fieldEdges) {
      const gt = edgeKey.indexOf(">");
      if (gt === -1) continue;
      const fromKey = edgeKey.slice(0, gt);
      const toKey = edgeKey.slice(gt + 1);
      for (const e of rawEdges) {
        if (
          (e.from === fromKey || e.from.startsWith(`${fromKey}@`)) &&
          (e.to === toKey || e.to.startsWith(`${toKey}@`))
        ) {
          for (const f of fields) e.fields.add(f);
        }
      }
    }
  }

  const layerOf = computeCausalLayers(ctx.firedLeafSpans, rawEdges);
  const { decisions, totalBits, rawBits } = collapseMDL(forest, { lambda: opts.lambda });
  const nodes: FlowGraphNode[] = [];
  const emittedIds = new Set<string>();
  const flatten = (box: CandidateBox, parentId: string | null): void => {
    const kind: FlowNodeKind = box.type !== "leaf" && box.children.length > 0 ? "region" : "leaf";
    const duplicate = emittedIds.has(box.id);
    const nodeId = duplicate ? `${box.id}#dup${nodes.length}` : box.id;
    emittedIds.add(nodeId);
    const layer = layerOf.get(box.id);
    nodes.push({
      id: nodeId,
      kind,
      boxType: box.type,
      parentId,
      label: box.id.split("@")[0] ?? box.id,
      count: Math.max(1, Math.ceil(box.n)),
      layer: !duplicate && layer !== undefined ? layer : null,
      collapsedByDefault: (decisions.get(box.id) ?? "expanded") === "collapsed",
      forced: box.force === "collapsed",
    });
    for (const ch of box.children) flatten(ch, nodeId);
  };
  for (const root of forest) flatten(root, null);

  const edges: FlowGraphEdge[] = rawEdges.map((e) => {
    const fromLayer = layerOf.get(e.from) ?? 0;
    const toLayer = layerOf.get(e.to) ?? 0;
    const kind: EdgeKind = e.loopback || fromLayer >= toLayer ? "loopback" : "forward";
    return e.fields.size > 0
      ? { from: e.from, to: e.to, kind, fields: [...e.fields].sort() }
      : { from: e.from, to: e.to, kind };
  });

  const boundaries = new Map(regionBoundariesFromEdges(forest, edges).map((b) => [b.id, b] as const));
  for (const node of nodes) {
    const b = boundaries.get(node.id);
    if (b && (b.entrance.length > 0 || b.exit.length > 0)) {
      node.entrance = b.entrance;
      node.exit = b.exit;
    }
  }

  return { nodes, edges, totalBits, rawBits, warnings: [] };
}
