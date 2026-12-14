/**
 * provenance/replay-memo.ts — the EGRESS/CONE MEMO, plus the FULL ANSWER ENVELOPE
 * (tier honesty) that composes it with the payload-tier arm
 * (`store/tiering.ts`'s `PayloadEvidenceEnvelope`).
 *
 * ── The memo ───────────────────────────────────────────────────────────────────
 * A size-capped LRU keyed (templateHash, ordinalPath, demand grade) → egress,
 * living in the replay worker (ephemeral, never persisted — purity makes it
 * trivially sound). SCOPE: the memo serves egress/cone queries only.
 * `ordinalPath` (not a flat ingress-hash) because that is the coordinate
 * `store/ids.ts`'s `RecordId` already uses for a designated node's instance
 * identity ("record id = (template hash, instance-ordinal PATH, region epoch)"),
 * and a replay demand is always FOR one such coordinate; `demand` grade
 * (`wireframe/loops.ts`'s `DemandGrade`) rides along because a value-cone answer
 * and a count-cone answer at the SAME coordinate are different queries — keying
 * on coordinate alone would silently conflate them, exactly the kind of "reports
 * something it didn't compute" tier-honesty forbids.
 *
 * Step-WALKS are NOT memoized — enforced ARCHITECTURALLY: this file is never
 * imported by `replay-walk.ts`, and `replay-walk.ts`'s own header states the
 * converse — see that file's SCOPE section.
 *
 * EPHEMERAL, size-capped LRU: a plain `Map` doubles as one because `Map` iterates
 * in INSERTION order and `delete`+`set` moves a key to the MOST-recently-used end —
 * eviction always removes the FIRST (least-recently-used) entry once `cap` is
 * exceeded. Never persisted (no `store/*` write anywhere in this file) —
 * purity's own soundness argument ("purity makes it trivially sound") is exactly
 * why this needs no fault-injection/eviction-policy machinery beyond a cap: a
 * stale entry is never WRONG, only possibly outlived by its payload.
 *
 * ── The envelope ───────────────────────────────────────────────────────────────
 * The fuller envelope this file builds SUPERSEDES a `recorded` answer with
 * `replayed`/`replayed-cached` when a live replay or memo hit served the read
 * instead of a raw payload fetch. `answerQuery` below is that composition: try
 * the memo/replay path first (this file's OWN two arms); on a scope refusal
 * (`ReplayScopeError` — a demand outside γ's claimed reach, e.g. a fan/loop node),
 * fall through to the caller-supplied payload arm. One `tier` field either way —
 * the caller never infers freshness from which branch happened to answer.
 */
import { ReplayScopeError } from "../errors.js";
import { collapseProvenance } from "./provenance-collapse.js";
import type { ReplayedValue } from "./replay.js";
import type { EvidenceTier } from "./store/interfaces.js";
import type { PayloadEvidenceEnvelope } from "./store/tiering.js";
import type { OrdinalPath } from "./store/ids.js";
import type { DemandGrade } from "./wireframe/loops.js";

/** The memo's coordinate — see this file's header for why each of the three
 *  components is load-bearing. */
export interface ReplayMemoKey {
  readonly templateHash: string;
  readonly ordinalPath: OrdinalPath;
  readonly demand: DemandGrade;
}

function memoKeyString(key: ReplayMemoKey): string {
  // JSON-encoded tuple: collision-free without a delimiter assumption. In-memory only (m2) —
  // nothing persists this string.
  return JSON.stringify([key.templateHash, key.ordinalPath, key.demand]);
}

/** Ephemeral, size-capped, recency-ordered — never durable (m2). */
export class ReplayMemo {
  private readonly entries = new Map<string, ReplayedValue>();

  constructor(private readonly cap: number = 256) {
    if (cap <= 0) throw new Error(`ReplayMemo: cap must be positive, got ${cap}`);
  }

  /** A hit touches recency (moves to MRU); a miss returns `undefined` and leaves
   *  the memo unchanged — mirrors `Map.get`'s own non-mutating-on-miss contract. */
  get(key: ReplayMemoKey): ReplayedValue | undefined {
    const k = memoKeyString(key);
    const hit = this.entries.get(k);
    if (hit === undefined) return undefined;
    this.entries.delete(k);
    this.entries.set(k, hit);
    return hit;
  }

  /** Insert/refresh, then evict from the LRU end while over cap. Idempotent by
   *  key — re-`set`ting an existing key refreshes its recency AND its value (a
   *  caller re-replaying the identical coordinate is assumed to have recomputed the
   *  SAME egress, purity-sound; this never asserts equality, it just overwrites). */
  set(key: ReplayMemoKey, value: ReplayedValue): void {
    const k = memoKeyString(key);
    this.entries.delete(k);
    this.entries.set(k, value);
    while (this.entries.size > this.cap) {
      const oldest = this.entries.keys().next().value;
      if (oldest === undefined) break;
      this.entries.delete(oldest);
    }
  }

  has(key: ReplayMemoKey): boolean {
    return this.entries.has(memoKeyString(key));
  }

  get size(): number {
    return this.entries.size;
  }
}

/** m2's egress/cone memo layered directly over a caller-supplied γ call (never a
 *  second replay entry point — the caller passes the SAME `replayGraphEgress` call
 *  it would have made unmemoized; this wrapper adds only the cache around it). A
 *  hit never re-runs γ (the whole point of the SCOPE clause); a miss runs it once
 *  and populates the memo before returning. */
export interface MemoizedReplayResult extends ReplayedValue {
  readonly tier: "replayed" | "replayed-cached";
}

export async function memoizedReplayGraphEgress(
  memo: ReplayMemo,
  key: ReplayMemoKey,
  replay: () => Promise<ReplayedValue>,
): Promise<MemoizedReplayResult> {
  const cached = memo.get(key);
  if (cached !== undefined) return { ...cached, tier: "replayed-cached" };
  const fresh = await replay();
  memo.set(key, fresh);
  return { ...fresh, tier: "replayed" };
}

/** THE full answer envelope — the shape a query answer carries, whichever tier
 *  served it. `stampIds` survive every tier (tier 4: "identity + stamps
 *  retained"); `value` is `undefined` only at `stub`. */
export interface QueryAnswerEnvelope {
  readonly tier: EvidenceTier;
  readonly value: unknown;
  readonly stampIds: readonly number[];
}

function envelopeOfReplay(replayed: MemoizedReplayResult): QueryAnswerEnvelope {
  return { tier: replayed.tier, value: replayed.value, stampIds: [...collapseProvenance(replayed.boxed)] };
}

function envelopeOfPayload(payload: PayloadEvidenceEnvelope): QueryAnswerEnvelope {
  return { tier: payload.tier, value: payload.value, stampIds: payload.stampIds };
}

export interface AnswerQueryOptions {
  readonly memo: ReplayMemo;
  readonly key: ReplayMemoKey;
  /** γ-replay this query — typically a closure over `replayGraphEgress` (replay.ts)
   *  with this call's options already bound. MUST throw (or let propagate)
   *  `ReplayScopeError` for a demand outside the replay driver's claimed scope
   *  (D4 — a fan/binder/loop/transparent/opaque node); any OTHER thrown error
   *  propagates uncaught (never silently degraded to a fallback answer — a real
   *  bug in the replay path is not tier-honesty's problem to paper over). */
  readonly replay: () => Promise<ReplayedValue>;
  /** The payload arm — invoked ONLY when `replay` refused via `ReplayScopeError`: the
   *  `recorded`/`stub` answer straight from `PayloadTierMachine.read` (or an
   *  equivalent `PayloadEvidenceEnvelope` source). */
  readonly fallback: () => Promise<PayloadEvidenceEnvelope>;
}

/**
 * THE full answer envelope: the memo/replay path first (this file's two
 * arms — γ replay, the cache in front of it); on a scope refusal, the
 * `PayloadEvidenceEnvelope` arm. Tier-honest by construction — every path returns
 * the SAME shape, so a caller reads ONE `tier` field, never infers freshness from
 * which branch happened to run.
 */
export async function answerQuery(opts: AnswerQueryOptions): Promise<QueryAnswerEnvelope> {
  let replayed: MemoizedReplayResult;
  try {
    replayed = await memoizedReplayGraphEgress(opts.memo, opts.key, opts.replay);
  } catch (error) {
    if (!(error instanceof ReplayScopeError)) throw error;
    const payload = await opts.fallback();
    return envelopeOfPayload(payload);
  }
  return envelopeOfReplay(replayed);
}
