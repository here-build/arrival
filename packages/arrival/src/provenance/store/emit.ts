/**
 * Retrospective-stream emission core — pure builders through
 * ProvenanceStore/PayloadStore. WHEN to emit is region-scope's job.
 *
 * No enable flag (P19): whether a run emits is `RunContext.emission !== undefined`, decided by
 * the callers (provenance-hooks, region-scope) — these builders are only ever called once a
 * sink exists. Identity is caller-supplied `RecordId` (not seq) — store upserts by id, so
 * retries are idempotent without de-dup here, and DISTINCT events MUST carry distinct ids.
 */
import { contentHash } from "./hash.js";
import {
  ordinalPathKey,
  PARALLEL_BRANCH_MARKER,
  type OrdinalPath,
  type PayloadHash,
  type RecordId,
  type RegionId,
  type RegionSeq,
} from "./ids.js";
import type {
  FanInstantiationRecord,
  HostScheduleRecord,
  HostScheduleTriple,
  IngressBindingRecord,
  MintRecord,
  MuxDecisionRecord,
  ProvenanceRecord,
  TrackCloseRecord,
  TrackOpenRecord,
} from "./records.js";
import type { Payload, PayloadStore, ProvenanceStore } from "./interfaces.js";
import type { RunEmission } from "../../run/RunContext.js";

/** Next free instance ordinal per emission target. WeakMap keyed by the run's `RunEmission`
 *  (keyed residency, P19 — lifetime = the emission's, never a module counter). */
const instanceOrdinals = new WeakMap<RunEmission, number>();

export interface TrackResumeSeed {
  readonly hasOpen: boolean;
  readonly hasClose: boolean;
  readonly nextOrdinal: number;
}

const resumeTracksByEmission = new WeakMap<RunEmission, ReadonlyMap<string, TrackResumeSeed>>();

const pendingEmissions = new WeakMap<RunEmission, Set<Promise<unknown>>>();

/** Track background emission settlement for `flushEmission`; swallow rejections here so sidecar I/O never surfaces on the value path. */
export function trackEmission(emission: RunEmission, promise: Promise<unknown>): void {
  let set = pendingEmissions.get(emission);
  if (set === undefined) {
    set = new Set();
    pendingEmissions.set(emission, set);
  }
  const tracked = promise.catch(() => {}).finally(() => set!.delete(tracked));
  set.add(tracked);
}

export async function flushEmission(emission: RunEmission): Promise<void> {
  const set = pendingEmissions.get(emission);
  if (set === undefined) return;
  while (set.size > 0) await Promise.all([...set]);
}

/** Seed root instance ordinal floor so resumed live writes never collide with durable history. */
export function seedInstanceOrdinal(emission: RunEmission, minNextOrdinal: number): void {
  const current = instanceOrdinals.get(emission) ?? 0;
  if (minNextOrdinal > current) instanceOrdinals.set(emission, minNextOrdinal);
}

/**
 * Seed ordinal floors and `track-open`/`track-close` suppression state on `emission` from durable history.
 * Parallel forks emit no record directly at `[...parent, forkOrd]`, so interior `PARALLEL_BRANCH_MARKER` triples
 * must advance `maxRoot` / `forkParentKey.nextOrdinal` past recorded `forkOrd`s to prevent post-resume fork collisions.
 */
export function seedResumeEmission(
  emission: RunEmission,
  records: readonly ProvenanceRecord[],
  root: OrdinalPath,
): void {
  let maxRoot = -1;
  const perTrack = new Map<string, { hasOpen: boolean; hasClose: boolean; nextOrdinal: number }>();
  for (const record of records) {
    const path = record.id.ordinalPath;
    if (path.length <= root.length) continue;
    let matchesRoot = true;
    for (let i = 0; i < root.length; i++) {
      if (path[i] !== root[i]) {
        matchesRoot = false;
        break;
      }
    }
    if (!matchesRoot) continue;
    for (let j = root.length + 1; j < path.length; j++) {
      if (path[j] !== PARALLEL_BRANCH_MARKER) continue;
      const forkOrd = path[j - 1]!;
      if (j - 1 === root.length) {
        if (forkOrd > maxRoot) maxRoot = forkOrd;
      } else {
        const forkParentKey = ordinalPathKey(path.slice(0, j - 1));
        let forkEntry = perTrack.get(forkParentKey);
        if (forkEntry === undefined) {
          forkEntry = { hasOpen: false, hasClose: false, nextOrdinal: 0 };
          perTrack.set(forkParentKey, forkEntry);
        }
        if (forkOrd + 1 > forkEntry.nextOrdinal) forkEntry.nextOrdinal = forkOrd + 1;
      }
    }
    if (path.length === root.length + 1) {
      const ord = path[root.length]!;
      if (ord > maxRoot) maxRoot = ord;
      continue;
    }
    const trackKey = ordinalPathKey(path.slice(0, -1));
    const trailing = path.at(-1)!;
    let entry = perTrack.get(trackKey);
    if (entry === undefined) {
      entry = { hasOpen: false, hasClose: false, nextOrdinal: 0 };
      perTrack.set(trackKey, entry);
    }
    if (record.kind === "track-open") entry.hasOpen = true;
    else if (record.kind === "track-close" && record.settled) entry.hasClose = true;
    if (trailing + 1 > entry.nextOrdinal) entry.nextOrdinal = trailing + 1;
  }
  seedInstanceOrdinal(emission, maxRoot + 1);
  if (perTrack.size > 0) resumeTracksByEmission.set(emission, perTrack);
}

export function getTrackResumeSeed(emission: RunEmission, coordinatePath: OrdinalPath): TrackResumeSeed | undefined {
  return resumeTracksByEmission.get(emission)?.get(ordinalPathKey(coordinatePath));
}

/**
 * Claim the next INSTANCE ordinal under `emission.coordinate` — shared by every event kind a run
 * emits there (port mints AND track open/close), because the store upserts by `RecordId` alone
 * (not kind): two events minting the same `coordinate ++ [n]` would collapse into one record.
 * One counter per emission makes id-collision-freedom structural across kinds and scopes.
 */
export function claimInstanceOrdinal(emission: RunEmission): number {
  const ordinal = instanceOrdinals.get(emission) ?? 0;
  instanceOrdinals.set(emission, ordinal + 1);
  return ordinal;
}

/** Stream-header epoch when no richer interpreter version exists. Bump trailing digit on replay-relevant semantic change. */
export const DEFAULT_SEMANTICS_EPOCH = "arrival-provenance-v0";

/** Content hash over value + stampIds (stampIds prevent value-only collisions). */
export function hashPayload(value: unknown, stampIds: readonly number[], raised = false): PayloadHash {
  let canonicalValue: string;
  try {
    canonicalValue = JSON.stringify(value) ?? "null";
  } catch {
    canonicalValue = String(value);
  }
  return `payload-v1:${contentHash("payload-v1", `${raised ? "raised:" : ""}${canonicalValue}#${stampIds.join(",")}`)}`;
}

/** Write stream header once (by absence); never overwrite an existing epoch. */
export async function ensureStreamHeader(
  store: ProvenanceStore,
  regionId: RegionId,
  semanticsEpoch: string = DEFAULT_SEMANTICS_EPOCH,
): Promise<void> {
  const existing = await store.getHeader(regionId);
  if (existing === undefined) await store.putHeader(regionId, { semanticsEpoch });
}

/** Mint: put payload then append record (hash never dangles). */
export async function emitMint(opts: {
  readonly store: ProvenanceStore;
  readonly payloads: PayloadStore;
  readonly regionId: RegionId;
  readonly id: RecordId;
  readonly op?: string;
  readonly site?: string;
  readonly siteId?: string;
  readonly rootSite?: string;
  readonly argsHash?: string;
  readonly value: unknown;
  readonly stampIds: readonly number[];
  /** The crossing rejected: `value` is the condition message (see `Payload.raised`). */
  readonly raised?: true;
}): Promise<MintRecord | undefined> {
  const { store, payloads, regionId, id, op, site, siteId, rootSite, argsHash, value, stampIds, raised } = opts;
  const payloadHash = hashPayload(value, stampIds, raised === true);
  const payload: Payload = { value, stampIds, ...(raised === true ? { raised: true as const } : {}) };
  await payloads.put(payloadHash, payload);
  const seq: RegionSeq = await store.allocateSeq(regionId);
  const record: MintRecord = {
    kind: "mint",
    id,
    seq,
    payloadHash,
    ...(op === undefined ? {} : { op }),
    ...(site === undefined ? {} : { site }),
    ...(siteId === undefined ? {} : { siteId }),
    ...(rootSite === undefined ? {} : { rootSite }),
    ...(argsHash === undefined ? {} : { argsHash }),
  };
  await store.append(regionId, record);
  return record;
}

/** Port-coupled mux arm index (pure-selector muxes are never recorded). */
export async function emitMuxDecision(opts: {
  readonly store: ProvenanceStore;
  readonly regionId: RegionId;
  readonly id: RecordId;
  readonly arm: number;
}): Promise<MuxDecisionRecord | undefined> {
  const { store, regionId, id, arm } = opts;
  const seq: RegionSeq = await store.allocateSeq(regionId);
  const record: MuxDecisionRecord = { kind: "mux-decision", id, seq, arm };
  await store.append(regionId, record);
  return record;
}

/** Fan instance presence at ordinal (aggregation is fold's job). */
export async function emitFanInstantiation(opts: {
  readonly store: ProvenanceStore;
  readonly regionId: RegionId;
  readonly id: RecordId;
}): Promise<FanInstantiationRecord | undefined> {
  const { store, regionId, id } = opts;
  const seq: RegionSeq = await store.allocateSeq(regionId);
  const record: FanInstantiationRecord = { kind: "fan-instantiation", id, seq };
  await store.append(regionId, record);
  return record;
}

/** Stable binder ingress wiring (varying values are mints, not this kind). */
export async function emitIngressBinding(opts: {
  readonly store: ProvenanceStore;
  readonly regionId: RegionId;
  readonly id: RecordId;
}): Promise<IngressBindingRecord | undefined> {
  const { store, regionId, id } = opts;
  const seq: RegionSeq = await store.allocateSeq(regionId);
  const record: IngressBindingRecord = { kind: "ingress-binding", id, seq };
  await store.append(regionId, record);
  return record;
}

/** Track open (raw per-call; fold aggregates). */
export async function emitTrackOpen(opts: {
  readonly store: ProvenanceStore;
  readonly regionId: RegionId;
  readonly id: RecordId;
}): Promise<TrackOpenRecord | undefined> {
  const { store, regionId, id } = opts;
  const seq: RegionSeq = await store.allocateSeq(regionId);
  const record: TrackOpenRecord = { kind: "track-open", id, seq };
  await store.append(regionId, record);
  return record;
}

/** Track close. Production always `settled: true`; false is shape-test only. */
export async function emitTrackClose(opts: {
  readonly store: ProvenanceStore;
  readonly regionId: RegionId;
  readonly id: RecordId;
  readonly settled: boolean;
}): Promise<TrackCloseRecord | undefined> {
  const { store, regionId, id, settled } = opts;
  const seq: RegionSeq = await store.allocateSeq(regionId);
  const record: TrackCloseRecord = { kind: "track-close", id, seq, settled };
  await store.append(regionId, record);
  return record;
}

/** Full host comparator schedule once at boundary; empty triples → no write. */
export async function emitHostSchedule(opts: {
  readonly store: ProvenanceStore;
  readonly regionId: RegionId;
  readonly id: RecordId;
  readonly triples: readonly HostScheduleTriple[];
}): Promise<HostScheduleRecord | undefined> {
  const { store, regionId, id, triples } = opts;
  if (triples.length === 0) return undefined;
  const seq: RegionSeq = await store.allocateSeq(regionId);
  const record: HostScheduleRecord = { kind: "host-schedule", id, seq, triples };
  await store.append(regionId, record);
  return record;
}
