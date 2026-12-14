/**
 * store/sigma.ts — Unified storage Σ backing both retrospective coordinate history
 * (provenance / γ replay / resume) and time-bounded content-keyed caching + effects
 * (docs/execution.md §11 TWO-REPLAYS):
 *
 *   Policy 1 — Coordinate lookup (`readMintsByCoordinate`, `readByCoordinate`, `toPlayback`):
 *     Deterministic history keyed by `(op, track, siteId, site, occurrence)`. Timeless:
 *     never expires on `ttlMs` and is never skipped by uncached classes.
 *
 *   Policy 2 — `argsHash` lookup (`readByArgsHash`, `findMintsByArgsHash`, `asRunCache`):
 *     Time-bounded assumption & determinism oracle keyed by `runCacheKey(op, decodedArgs)`.
 *     Respects `ttlMs` on `view` entries and cache-class mode rules (`view` / `sink` only).
 */
import {
  registerEmissionHandledCallback,
  type ClosureSite,
  type RecordCoordinate,
} from "../../eval/provenance-hooks.js";
import { MemoryEffectLog, type EffectLog } from "../../run/effect-log.js";
import type { RunCache, RunCacheEntry } from "../../run/run-cache.js";
import type { RunEmission } from "../../run/RunContext.js";
import { hashPayload } from "./emit.js";
import { PayloadStoreFake, ProvenanceStoreFake } from "./fakes.js";
import {
  compareOrdinalPaths,
  ordinalPathKey,
  recordIdKey,
  type OrdinalPath,
  type PayloadHash,
  type RecordId,
  type RegionId,
} from "./ids.js";
import type {
  Payload,
  PayloadStore,
  PayloadTier,
  ProvenanceStore,
  RetentionClass,
  StreamHeader,
} from "./interfaces.js";
import type { CrossingLifecycleEvent, MintRecord, ProvenanceRecord } from "./records.js";
import type { DemandGrade } from "../wireframe/loops.js";

export interface SigmaCheckpointKey {
  readonly ordinalPath: OrdinalPath;
  readonly demand?: DemandGrade;
  readonly stepIndex?: number;
}

/** Checkpoint entry hashed independently of upstream raw payloads so huge-payload eviction (`stub`) spares it. */
export interface SigmaCheckpointEntry {
  readonly key: SigmaCheckpointKey;
  readonly payloadHash: PayloadHash;
  readonly payload: Payload;
}

export interface SigmaMintEntry {
  readonly record: MintRecord;
  readonly payload: Payload;
  readonly track: readonly number[];
}

export interface SigmaCoordinateQuery {
  readonly op: string;
  readonly track?: readonly number[];
  readonly siteId?: string;
  readonly site?: string;
  readonly occurrence?: number;
}

export type SigmaArgsHashHit =
  | {
      readonly kind: "value";
      readonly value: unknown;
      readonly payloadHash: PayloadHash;
      readonly recordedAt: number;
    }
  | {
      readonly kind: "effect";
      readonly recordedAt: number;
    };

/** Structurally assignable to `PlaybackEntry` in `../replay.ts` — kept duplicate here because `store/` sits below `replay.ts`. */
export interface SigmaPlaybackEntry extends Payload {
  readonly track: readonly number[];
  readonly site?: string;
  readonly siteId?: string;
  readonly argsHash?: string;
}

export interface SigmaRunCacheOptions {
  readonly ttlMs?: number;
  readonly now?: () => number;
}

type SigmaArgsSnapshotEntry =
  | {
      readonly argsHash: string;
      readonly kind: "value";
      readonly payloadHash: PayloadHash;
      readonly recordedAt: number;
    }
  | {
      readonly argsHash: string;
      readonly kind: "effect";
      readonly recordedAt: number;
    };

type SigmaPayloadSnapshotEntry = {
  readonly hash: PayloadHash;
  readonly tier: PayloadTier;
  readonly value?: unknown;
  readonly stampIds: readonly number[];
  readonly raised?: true;
  readonly retention: RetentionClass;
};

type SigmaRegionSnapshotEntry = {
  readonly regionId: RegionId;
  readonly header?: StreamHeader;
  readonly records: readonly ProvenanceRecord[];
};

export interface SigmaStoreSnapshot {
  readonly version: 1;
  readonly regions: readonly SigmaRegionSnapshotEntry[];
  readonly payloads: readonly SigmaPayloadSnapshotEntry[];
  readonly checkpoints: ReadonlyArray<{
    readonly regionId: RegionId;
    readonly key: SigmaCheckpointKey;
    readonly payloadHash: PayloadHash;
  }>;
  readonly argsIndex: readonly SigmaArgsSnapshotEntry[];
  readonly handledRaises?: Record<string, string[]>;
}

function trackProvenanceStore(store: ProvenanceStore, onRegion: (regionId: RegionId) => void): ProvenanceStore {
  return new Proxy(store, {
    get(target, prop, receiver) {
      const val: unknown = Reflect.get(target, prop, receiver);
      if (typeof val !== "function") return val;
      if (
        prop === "append" ||
        prop === "allocateSeq" ||
        prop === "readStream" ||
        prop === "getHeader" ||
        prop === "putHeader"
      ) {
        return (regionId: RegionId, ...rest: unknown[]) => {
          onRegion(regionId);
          return (val as (...args: unknown[]) => unknown).apply(target, [regionId, ...rest]);
        };
      }
      return (val as (...args: unknown[]) => unknown).bind(target);
    },
  });
}

function trackPayloadStore(store: PayloadStore, onPut: (hash: PayloadHash) => void): PayloadStore {
  return new Proxy(store, {
    get(target, prop, receiver) {
      const val: unknown = Reflect.get(target, prop, receiver);
      if (typeof val !== "function") return val;
      if (prop === "put") {
        return async (hash: PayloadHash, payload: Payload) => {
          await (val as (h: PayloadHash, p: Payload) => Promise<void>).apply(target, [hash, payload]);
          onPut(hash);
        };
      }
      return (val as (...args: unknown[]) => unknown).bind(target);
    },
  });
}

type StoredArgsEntry =
  | { readonly kind: "value"; readonly payloadHash: PayloadHash; readonly recordedAt: number }
  | { readonly kind: "effect"; readonly recordedAt: number };

function tracksEqual(a: readonly number[], b: readonly number[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) return false;
  }
  return true;
}

function toPayload(record: {
  readonly value: unknown;
  readonly stampIds: readonly number[];
  readonly raised?: true;
  readonly retention: Payload["retention"];
}): Payload {
  return {
    value: record.value,
    stampIds: record.stampIds,
    ...(record.raised === true ? { raised: true as const } : {}),
    ...(record.retention === undefined ? {} : { retention: record.retention }),
  };
}

export class SigmaStore {
  readonly provenance: ProvenanceStore;
  readonly payloads: PayloadStore;
  private readonly argsIndex = new Map<string, StoredArgsEntry>();
  private readonly effectLogs = new Map<string, EffectLog>();
  private readonly checkpoints = new Map<
    string,
    Map<string, { readonly key: SigmaCheckpointKey; readonly payloadHash: PayloadHash }>
  >();
  private readonly knownRegions = new Set<RegionId>();
  private readonly knownPayloads = new Set<PayloadHash>();
  private readonly handledRaises = new Map<RegionId, Set<string>>();

  constructor(opts: { provenance?: ProvenanceStore; payloads?: PayloadStore } = {}) {
    this.provenance = trackProvenanceStore(opts.provenance ?? new ProvenanceStoreFake(), (regionId) => {
      this.knownRegions.add(regionId);
    });
    this.payloads = trackPayloadStore(opts.payloads ?? new PayloadStoreFake(), (hash) => {
      this.knownPayloads.add(hash);
    });
  }

  emissionFor(
    regionId: RegionId,
    coordinate: RecordCoordinate,
    closureSitesOrOpts?:
      | ReadonlyMap<object, ClosureSite>
      | {
          readonly closureSites?: ReadonlyMap<object, ClosureSite>;
          readonly onCrossing?: (event: CrossingLifecycleEvent) => void;
        },
    onCrossing?: (event: CrossingLifecycleEvent) => void,
  ): RunEmission {
    this.knownRegions.add(regionId);
    const isOpts =
      closureSitesOrOpts !== undefined &&
      !(closureSitesOrOpts instanceof Map) &&
      typeof (closureSitesOrOpts as { get?: unknown }).get !== "function";
    const resolvedSites = isOpts
      ? (closureSitesOrOpts as { readonly closureSites?: ReadonlyMap<object, ClosureSite> }).closureSites
      : (closureSitesOrOpts as ReadonlyMap<object, ClosureSite> | undefined);
    const resolvedOnCrossing = isOpts
      ? (closureSitesOrOpts as { readonly onCrossing?: (event: CrossingLifecycleEvent) => void }).onCrossing
      : onCrossing;
    const emission: RunEmission = {
      store: this.provenance,
      payloads: this.payloads,
      regionId,
      coordinate,
      ...(resolvedSites === undefined ? {} : { closureSites: resolvedSites }),
      ...(resolvedOnCrossing === undefined ? {} : { onCrossing: resolvedOnCrossing }),
    };
    registerEmissionHandledCallback(emission, (id) => this.markRaisedHandled(regionId, id));
    return emission;
  }

  markRaisedHandled(regionId: RegionId, id: RecordId): void {
    this.knownRegions.add(regionId);
    let set = this.handledRaises.get(regionId);
    if (set === undefined) {
      set = new Set();
      this.handledRaises.set(regionId, set);
    }
    set.add(recordIdKey(id));
  }

  isRaisedHandled(regionId: RegionId, id: RecordId): boolean {
    return this.handledRaises.get(regionId)?.has(recordIdKey(id)) === true;
  }

  // ── Policy 1 — Coordinate Lookup (Deterministic History, timeless) ─────────

  /**
   * Read every recorded `mint` in `regionId`, sorted by `ordinalPath`.
   * P18 parallel completions append to `provenance` out of order, so stream `seq` order is non-deterministic.
   */
  async readMintsByCoordinate(regionId: RegionId, rootCoord: OrdinalPath = [0]): Promise<readonly SigmaMintEntry[]> {
    const stream = await this.provenance.readStream(regionId);
    const mints = stream
      .filter((r): r is MintRecord => r.kind === "mint" && r.op !== undefined)
      .toSorted((a, b) => compareOrdinalPaths(a.id.ordinalPath, b.id.ordinalPath));
    const entries: SigmaMintEntry[] = [];
    for (const record of mints) {
      const stored = await this.payloads.get(record.payloadHash);
      entries.push({
        record,
        payload: toPayload(stored),
        // Wire layout (`store/ids.ts`): `[...rootCoord, ...trackCoords, crossingOrd]`; drop prefix and own ordinal.
        track: record.id.ordinalPath.slice(rootCoord.length, -1),
      });
    }
    return entries;
  }

  /** Timeless Policy 1 coordinate lookup (never expires on `ttlMs` or checks content cache). */
  async readByCoordinate(
    regionId: RegionId,
    query: SigmaCoordinateQuery,
    rootCoord: OrdinalPath = [0],
  ): Promise<SigmaMintEntry | undefined> {
    const entries = await this.readMintsByCoordinate(regionId, rootCoord);
    const matches = entries.filter((entry) => {
      if (entry.record.op !== query.op) return false;
      if (query.track !== undefined && !tracksEqual(entry.track, query.track)) return false;
      if (query.siteId !== undefined && entry.record.siteId !== query.siteId) return false;
      if (query.site !== undefined && entry.record.site !== query.site) return false;
      return true;
    });
    return matches[query.occurrence ?? 0];
  }

  async toPlayback(regionId: RegionId, rootCoord: OrdinalPath = [0]): Promise<Map<string, SigmaPlaybackEntry[]>> {
    const entries = await this.readMintsByCoordinate(regionId, rootCoord);
    const playback = new Map<string, SigmaPlaybackEntry[]>();
    for (const { record, payload, track } of entries) {
      const op = record.op!;
      const item: SigmaPlaybackEntry = {
        ...payload,
        track,
        ...(record.site === undefined ? {} : { site: record.site }),
        ...(record.siteId === undefined ? {} : { siteId: record.siteId }),
        ...(record.argsHash === undefined ? {} : { argsHash: record.argsHash }),
      };
      const list = playback.get(op);
      if (list === undefined) playback.set(op, [item]);
      else list.push(item);
    }
    return playback;
  }

  // ── Policy 2 — `argsHash` Lookup (Time-Bounded View Cache + Oracle) ────────

  /**
   * Read a cached `argsHash` entry (`execution.md §11`). `opts.maxAgeMs` applies strictly to `view`
   * (`kind: "value"`); returning `sink` (`kind: "effect"`) tombstones before TTL check prevents re-firing committed sinks.
   */
  async readByArgsHash(
    argsHash: string,
    opts?: { readonly maxAgeMs?: number; readonly now?: number },
  ): Promise<SigmaArgsHashHit | undefined> {
    const entry = this.argsIndex.get(argsHash);
    if (entry === undefined) return undefined;
    if (entry.kind === "effect") {
      return { kind: "effect", recordedAt: entry.recordedAt };
    }
    if (opts?.maxAgeMs !== undefined) {
      const now = opts.now ?? Date.now();
      if (now - entry.recordedAt > opts.maxAgeMs) return undefined;
    }
    const stored = await this.payloads.get(entry.payloadHash);
    // `PayloadStore.get` drops `value` to `undefined` exclusively when evicted to `stub`; surface as cache miss.
    if (stored.tier === "stub" && stored.value === undefined) return undefined;
    return {
      kind: "value",
      value: stored.value,
      payloadHash: entry.payloadHash,
      recordedAt: entry.recordedAt,
    };
  }

  async findMintsByArgsHash(
    regionId: RegionId,
    argsHash: string,
    rootCoord: OrdinalPath = [0],
  ): Promise<readonly SigmaMintEntry[]> {
    const entries = await this.readMintsByCoordinate(regionId, rootCoord);
    return entries.filter((entry) => entry.record.argsHash === argsHash);
  }

  asRunCache(mode: "record" | "replay", opts?: SigmaRunCacheOptions): RunCache {
    return {
      mode,
      get: async (key: string): Promise<RunCacheEntry | undefined> => {
        const hit = await this.readByArgsHash(key, {
          ...(opts?.ttlMs === undefined ? {} : { maxAgeMs: opts.ttlMs }),
          ...(opts?.now === undefined ? {} : { now: opts.now() }),
        });
        if (hit === undefined) return undefined;
        return hit.kind === "effect" ? { kind: "effect" } : { kind: "value", value: hit.value };
      },
      set: async (key: string, entry: RunCacheEntry): Promise<void> => {
        const recordedAt = opts?.now?.() ?? Date.now();
        if (entry.kind === "effect") {
          this.argsIndex.set(key, { kind: "effect", recordedAt });
          return;
        }
        // `view` cache strips per-run stamp/raise metadata (`[]`, `false`) while keeping collision safety in `payloads`.
        const payloadHash = hashPayload(entry.value, [], false);
        await this.payloads.put(payloadHash, { value: entry.value, stampIds: [] });
        this.argsIndex.set(key, { kind: "value", payloadHash, recordedAt });
      },
    };
  }

  // ── Effect Manifest View ───────────────────────────────────────────────────

  asEffectLog(regionId?: RegionId): EffectLog {
    const key = regionId === undefined ? "__default__" : regionId;
    let log = this.effectLogs.get(key);
    if (log === undefined) {
      log = new MemoryEffectLog();
      this.effectLogs.set(key, log);
    }
    return log;
  }

  // ── Checkpoints (Revolve + fact-projection persistence) ───────────────────

  private checkpointMap(
    regionId: RegionId,
  ): Map<string, { readonly key: SigmaCheckpointKey; readonly payloadHash: PayloadHash }> {
    let map = this.checkpoints.get(regionId);
    if (map === undefined) {
      map = new Map();
      this.checkpoints.set(regionId, map);
    }
    return map;
  }

  async putCheckpoint(regionId: RegionId, key: SigmaCheckpointKey, payload: Payload): Promise<PayloadHash> {
    this.knownRegions.add(regionId);
    const payloadHash = hashPayload(payload.value, payload.stampIds, payload.raised === true);
    await this.payloads.put(payloadHash, {
      value: payload.value,
      stampIds: payload.stampIds,
      ...(payload.raised === true ? { raised: true as const } : {}),
      ...(payload.retention === undefined ? {} : { retention: payload.retention }),
    });
    const mapKey = checkpointKeyString(key);
    this.checkpointMap(regionId).set(mapKey, { key, payloadHash });
    return payloadHash;
  }

  /**
   * Read one checkpoint from `regionId`. Checkpoints store their own independent payloadHash, so evicting
   * an upstream huge crossing leaves the checkpoint intact; if the checkpoint itself was evicted to `stub`, return `undefined` to force recompute.
   */
  async getCheckpoint(regionId: RegionId, key: SigmaCheckpointKey): Promise<SigmaCheckpointEntry | undefined> {
    const entry = this.checkpoints.get(regionId)?.get(checkpointKeyString(key));
    if (entry === undefined) return undefined;
    const stored = await this.payloads.get(entry.payloadHash);
    if (stored.tier === "stub" && stored.value === undefined) return undefined;
    return {
      key: entry.key,
      payloadHash: entry.payloadHash,
      payload: toPayload(stored),
    };
  }

  async listCheckpoints(regionId: RegionId): Promise<readonly SigmaCheckpointEntry[]> {
    const map = this.checkpoints.get(regionId);
    if (map === undefined) return [];
    const out: SigmaCheckpointEntry[] = [];
    for (const { key, payloadHash } of map.values()) {
      const stored = await this.payloads.get(payloadHash);
      if (stored.tier === "stub" && stored.value === undefined) continue;
      out.push({ key, payloadHash, payload: toPayload(stored) });
    }
    return out.toSorted((a, b) => {
      if (a.key.stepIndex !== undefined && b.key.stepIndex !== undefined && a.key.stepIndex !== b.key.stepIndex) {
        return a.key.stepIndex - b.key.stepIndex;
      }
      return compareOrdinalPaths(a.key.ordinalPath, b.key.ordinalPath);
    });
  }

  // ── Durable JSON-Safe Snapshot Export / Restore ────────────────────────────

  async exportSnapshot(): Promise<SigmaStoreSnapshot> {
    const allRegionIds = [...new Set([...this.knownRegions, ...this.checkpoints.keys()])].toSorted();
    const allPayloadHashes = new Set<PayloadHash>(this.knownPayloads);
    const regions = await this.exportRegions(allRegionIds, allPayloadHashes);
    const checkpoints = this.exportCheckpoints(allPayloadHashes);
    const argsIndex = this.exportArgsIndex(allPayloadHashes);
    const payloads = await this.exportPayloads(allPayloadHashes);
    const handledRaises: Record<string, string[]> = {};
    for (const [regionId, set] of this.handledRaises) {
      if (set.size > 0) handledRaises[regionId] = [...set].toSorted();
    }
    return {
      version: 1,
      regions,
      payloads,
      checkpoints,
      argsIndex,
      ...(Object.keys(handledRaises).length > 0 ? { handledRaises } : {}),
    };
  }

  private async exportRegions(
    regionIds: readonly RegionId[],
    payloadHashes: Set<PayloadHash>,
  ): Promise<SigmaRegionSnapshotEntry[]> {
    const regions: SigmaRegionSnapshotEntry[] = [];
    for (const regionId of regionIds) {
      const header = await this.provenance.getHeader(regionId);
      const records = await this.provenance.readStream(regionId);
      if (header === undefined && records.length === 0) continue;
      for (const record of records) {
        if (record.kind === "mint") payloadHashes.add(record.payloadHash);
      }
      regions.push({ regionId, ...(header === undefined ? {} : { header }), records });
    }
    return regions;
  }

  private exportCheckpoints(
    payloadHashes: Set<PayloadHash>,
  ): Array<{ readonly regionId: RegionId; readonly key: SigmaCheckpointKey; readonly payloadHash: PayloadHash }> {
    const checkpoints: Array<{
      readonly regionId: RegionId;
      readonly key: SigmaCheckpointKey;
      readonly payloadHash: PayloadHash;
    }> = [];
    for (const [regionId, map] of this.checkpoints) {
      for (const entry of map.values()) {
        payloadHashes.add(entry.payloadHash);
        checkpoints.push({ regionId, key: entry.key, payloadHash: entry.payloadHash });
      }
    }
    return checkpoints;
  }

  private exportArgsIndex(payloadHashes: Set<PayloadHash>): SigmaArgsSnapshotEntry[] {
    const argsIndex: SigmaArgsSnapshotEntry[] = [];
    for (const [argsHash, entry] of this.argsIndex) {
      if (entry.kind === "effect") {
        argsIndex.push({ argsHash, kind: "effect", recordedAt: entry.recordedAt });
      } else {
        payloadHashes.add(entry.payloadHash);
        argsIndex.push({ argsHash, kind: "value", payloadHash: entry.payloadHash, recordedAt: entry.recordedAt });
      }
    }
    return argsIndex;
  }

  private async exportPayloads(payloadHashes: ReadonlySet<PayloadHash>): Promise<SigmaPayloadSnapshotEntry[]> {
    const payloads: SigmaPayloadSnapshotEntry[] = [];
    for (const hash of [...payloadHashes].toSorted()) {
      const stored = await this.payloads.get(hash);
      payloads.push({
        hash,
        tier: stored.tier,
        ...(stored.value === undefined ? {} : { value: stored.value }),
        stampIds: [...stored.stampIds],
        ...(stored.raised === true ? { raised: true as const } : {}),
        retention: stored.retention,
      });
    }
    return payloads;
  }

  static async fromSnapshot(
    snapshot: SigmaStoreSnapshot,
    opts: { provenance?: ProvenanceStore; payloads?: PayloadStore } = {},
  ): Promise<SigmaStore> {
    if (snapshot.version !== 1) {
      throw new Error(`SigmaStore.fromSnapshot: unsupported snapshot version ${String(snapshot.version)}`);
    }
    const sigma = new SigmaStore(opts);
    await sigma.restorePayloads(snapshot.payloads);
    await sigma.restoreRegions(snapshot.regions);
    sigma.restoreCheckpoints(snapshot.checkpoints);
    sigma.restoreArgsIndex(snapshot.argsIndex);
    if (snapshot.handledRaises !== undefined) sigma.restoreHandledRaises(snapshot.handledRaises);
    return sigma;
  }

  private async restorePayloads(entries: readonly SigmaPayloadSnapshotEntry[]): Promise<void> {
    for (const p of entries) {
      await this.payloads.put(p.hash, {
        value: p.value,
        stampIds: [...p.stampIds],
        ...(p.raised === true ? { raised: true as const } : {}),
        retention: p.retention,
      });
      if (p.tier === "stub") {
        await this.payloads.evict(p.hash);
      } else if (p.tier === "r2") {
        const current = await this.payloads.get(p.hash);
        if (current.tier === "pending") await this.payloads.settle(p.hash, "settled");
      }
    }
  }

  private async restoreRegions(regions: readonly SigmaRegionSnapshotEntry[]): Promise<void> {
    for (const region of regions) {
      this.knownRegions.add(region.regionId);
      if (region.header !== undefined) await this.provenance.putHeader(region.regionId, region.header);
      let maxSeq = 0;
      for (const record of region.records) {
        if (record.seq > maxSeq) maxSeq = record.seq;
        await this.provenance.append(region.regionId, record);
      }
      let allocated = 0;
      while (allocated < maxSeq) {
        const nextSeq = await this.provenance.allocateSeq(region.regionId);
        if (nextSeq <= allocated) break;
        allocated = nextSeq;
      }
    }
  }

  private restoreCheckpoints(
    checkpoints: readonly {
      readonly regionId: RegionId;
      readonly key: SigmaCheckpointKey;
      readonly payloadHash: PayloadHash;
    }[],
  ): void {
    for (const ckpt of checkpoints) {
      this.knownRegions.add(ckpt.regionId);
      this.checkpointMap(ckpt.regionId).set(checkpointKeyString(ckpt.key), {
        key: ckpt.key,
        payloadHash: ckpt.payloadHash,
      });
    }
  }

  private restoreArgsIndex(entries: readonly SigmaArgsSnapshotEntry[]): void {
    for (const entry of entries) {
      if (entry.kind === "effect") {
        this.argsIndex.set(entry.argsHash, { kind: "effect", recordedAt: entry.recordedAt });
      } else {
        this.argsIndex.set(entry.argsHash, {
          kind: "value",
          payloadHash: entry.payloadHash,
          recordedAt: entry.recordedAt,
        });
      }
    }
  }

  private restoreHandledRaises(entries: Record<string, readonly string[]>): void {
    for (const [regionId, keys] of Object.entries(entries)) {
      this.knownRegions.add(regionId);
      this.handledRaises.set(regionId, new Set(keys));
    }
  }
}

function checkpointKeyString(key: SigmaCheckpointKey): string {
  return `${ordinalPathKey(key.ordinalPath)}\0${key.demand ?? ""}\0${key.stepIndex ?? ""}`;
}
