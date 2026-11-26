/**
 * effect-log — effect manifest for one run, ORDERED sibling of RunCache.
 * Model: docs/execution.md §BURST ("two effects, always"; poison rule; where entries gather).
 * Owns the log entity and drain (`burst`); not the read-clock guard or conflict re-exec.
 *
 * Entries store DECODED args (post-zod, same face RunCache keys on) — plain JS for later
 * consumers. This file carries them in program order, does not interpret.
 *
 * TWO KINDS OF ENTRY, one axis apart (`fired`) — the run's effects in program order either way:
 *   - DEFERRED (default) — the void-`sink` gather: the impl has NOT run, the burst owes it.
 *   - FIRED (`fired: true`) — a CQS path-E penetration (Phase 3b I6/I8), SEPARATE arm from
 *     sink: the impl already ran (return may be readable / hybrid must not void-skip), so the
 *     entry is manifest-only. Drain skips it; read-guard deferral does not apply to it.
 *
 * `resourcePaths` carries the contract `effects` path tuples when the path-E arm enqueued.
 */

import { anyPathOverlap, type ResourcePath } from "./path-algebra.js";
import { compareOrdinalPaths, coordinatePrecedes, type OrdinalPath } from "../provenance/store/ids.js";

/** One effect penetration. `index` is minted by `enqueue` — program order, never
 *  re-derived from a statement position (a burst replays in THIS order, not a recomputed one). */
export interface EffectEntry {
  readonly index: number;
  readonly verbName: string;
  readonly decodedArgs: readonly unknown[];
  /** The impl ALREADY RAN when this entry was appended — the effect is history, not a debt
   *  (file header, TWO KINDS OF ENTRY). Absent/false = the classic deferred sink gather. */
  readonly fired?: boolean;
  /** The read-clock at enqueue (read-guard.ts), stamped by `penetrateThroughCache` when the
   *  run carries a `reads` tracker; absent when it doesn't (the guard treats a missing clock as
   *  `0`, i.e. every read counts). Reads at or below this clock are the query that motivated the
   *  effect; reads above it are post-enqueue. */
  readonly enqueuedAtReadClock?: number;
  /** The RAW pre-decode args — the interpreter's own boxed scheme values (AValue-tagged,
   *  provenance intact), exactly as the rosetta wrapper held them BEFORE `z.decode` stripped
   *  identity down to plain JS. Kept ALONGSIDE `decodedArgs`, never in place of it, so a
   *  confirmation-manifest host can re-derive each argument's lineage (a walk needs the boxed
   *  value, not its decoded shadow) and reconstruct THIS effect's minimal re-runnable invocation
   *  (`writeForm` over these nodes serializes back to re-parseable Scheme source). Absent when the
   *  penetration carries no raw-args source. */
  readonly rawArgs?: readonly unknown[];
  /** Resource paths from the contract `effects` producer (Phase 3b I6/I8). Copied at enqueue. */
  readonly resourcePaths?: readonly ResourcePath[];
  /** Structural crossing coordinate assigned before await (`P18`). */
  readonly coordinate?: OrdinalPath;
}

/** An ordered, append-only manifest of the run's effect penetrations. Never
 *  deduplicates (contrast `RunCache`'s content-keyed `Map`) and never drops an entry (the poison
 *  rule, docs/execution.md §BURST — a failed burst leaves the log as-is; the CALLER decides
 *  whether a poisoned log is drained again, this entity does not self-police). */
export interface EffectLog {
  readonly entries: readonly EffectEntry[];
  /** Append one entry; `index` is minted here (`entries.length` at call time) — the
   *  caller never supplies it, so two enqueues can never collide on index. */
  enqueue(entry: {
    verbName: string;
    decodedArgs: readonly unknown[];
    fired?: boolean;
    enqueuedAtReadClock?: number;
    rawArgs?: readonly unknown[];
    resourcePaths?: readonly ResourcePath[];
    coordinate?: OrdinalPath;
  }): void;
}

/** The in-memory materialization — a plain array. One per run; it does not outlive the run
 *  that gathered it (the burst executor drains it and discards it). */
export class MemoryEffectLog implements EffectLog {
  private readonly _entries: EffectEntry[] = [];

  get entries(): readonly EffectEntry[] {
    return this._entries;
  }

  enqueue(entry: {
    verbName: string;
    decodedArgs: readonly unknown[];
    fired?: boolean;
    enqueuedAtReadClock?: number;
    rawArgs?: readonly unknown[];
    resourcePaths?: readonly ResourcePath[];
    coordinate?: OrdinalPath;
  }): void {
    this._entries.push({
      index: this._entries.length,
      verbName: entry.verbName,
      decodedArgs: entry.decodedArgs,
      ...(entry.fired === undefined ? {} : { fired: entry.fired }),
      ...(entry.enqueuedAtReadClock === undefined ? {} : { enqueuedAtReadClock: entry.enqueuedAtReadClock }),
      ...(entry.rawArgs === undefined ? {} : { rawArgs: entry.rawArgs }),
      ...(entry.resourcePaths === undefined || entry.resourcePaths.length === 0
        ? {}
        : { resourcePaths: entry.resourcePaths.map((p) => Object.freeze([...p]) as ResourcePath) }),
      ...(entry.coordinate === undefined ? {} : { coordinate: Object.freeze([...entry.coordinate]) as OrdinalPath }),
    });
  }
}

// The drain — the bare sequential-execution primitive a real burst executor wraps: no
// plexus region, no sync bracket, no rollback of its own.

/** Where a drain stopped — the throwing entry's position plus the entries that never ran, so a
 *  caller can render "form N's effect threw; effects after it never fired" without re-deriving
 *  the cut point from a bare index. */
export interface BurstFailure {
  readonly entry: EffectEntry;
  readonly error: unknown;
  readonly remaining: readonly EffectEntry[];
}

/** Raised by `burst` on a mid-drain throw. Carries the failure so a caller can report
 *  position without parsing a message string. */
export class BurstDrainError extends Error {
  constructor(readonly failure: BurstFailure) {
    super(
      `burst: entry ${failure.entry.index} (${failure.entry.verbName}) threw — ` +
        `${failure.remaining.length} entr${failure.remaining.length === 1 ? "y" : "ies"} after it never fired`,
    );
  }
}

/** True when two effects may touch overlapping resources (omitted paths conservatively conflict so Concurrent burst never races undeclared host state). */
function effectEntriesConflict(a: EffectEntry, b: EffectEntry): boolean {
  if (
    a.resourcePaths === undefined ||
    a.resourcePaths.length === 0 ||
    b.resourcePaths === undefined ||
    b.resourcePaths.length === 0
  ) {
    return true;
  }
  return anyPathOverlap(a.resourcePaths, b.resourcePaths);
}

/**
 * Deterministically order effect entries by structural coordinate first, then enqueue index.
 * Coordinated entries MUST sort strictly before uncoordinated ones so mixed pairs keep strict weak order.
 */
function orderEffectEntries(entries: readonly EffectEntry[]): readonly EffectEntry[] {
  return [...entries].sort((a, b) => {
    if (a.coordinate !== undefined && b.coordinate !== undefined) {
      const cmp = compareOrdinalPaths(a.coordinate, b.coordinate);
      return cmp === 0 ? a.index - b.index : cmp;
    }
    if (a.coordinate !== undefined) return -1;
    if (b.coordinate !== undefined) return 1;
    return a.index - b.index;
  });
}

/** Partition entries into conflict-free, causally-ordered waves (uncoordinated entries serialize via `effectEntriesConflict`). */
function partitionEffectWaves(entries: readonly EffectEntry[]): readonly (readonly EffectEntry[])[] {
  const ordered = orderEffectEntries(entries);
  if (ordered.length === 0) return [];
  const assignedWave: number[] = Array.from({ length: ordered.length }, () => 0);
  let maxWave = 0;
  for (let i = 0; i < ordered.length; i++) {
    const entry = ordered[i]!;
    let waveIndex = 0;
    for (let j = 0; j < i; j++) {
      const prev = ordered[j]!;
      const precedes =
        prev.coordinate !== undefined &&
        entry.coordinate !== undefined &&
        coordinatePrecedes(prev.coordinate, entry.coordinate);
      if (precedes || effectEntriesConflict(prev, entry)) {
        const candidate = assignedWave[j]! + 1;
        if (candidate > waveIndex) waveIndex = candidate;
      }
    }
    assignedWave[i] = waveIndex;
    if (waveIndex > maxWave) maxWave = waveIndex;
  }
  const waves: EffectEntry[][] = Array.from({ length: maxWave + 1 }, () => []);
  for (const [i, entry] of ordered.entries()) {
    waves[assignedWave[i]!]!.push(entry);
  }
  return waves;
}

/**
 * Drain `log` in strict coordinate/index order (or conflict-free waves when `{ concurrent: true }`),
 * firing each entry through the caller-supplied `executor`. A mid-drain throw stops immediately and
 * rethrows `BurstDrainError` carrying the failing entry and unstarted entries that never fired.
 *
 * `fired` entries are skipped — their impls already ran inside the run.
 */
export async function burst(
  log: EffectLog,
  executor: (entry: EffectEntry) => unknown | Promise<unknown>,
  options?: { readonly concurrent?: boolean },
): Promise<void> {
  const pending = orderEffectEntries(log.entries.filter((entry) => entry.fired !== true));
  if (options?.concurrent !== true) {
    for (let i = 0; i < pending.length; i++) {
      const entry = pending[i]!;
      try {
        await executor(entry);
      } catch (error) {
        throw new BurstDrainError({ entry, error, remaining: pending.slice(i + 1) });
      }
    }
    return;
  }

  const waves = partitionEffectWaves(pending);
  for (let w = 0; w < waves.length; w++) {
    const wave = waves[w]!;
    const settled = await Promise.allSettled(wave.map((entry) => Promise.resolve().then(() => executor(entry))));
    for (const [k, outcome] of settled.entries()) {
      if (outcome.status === "rejected") {
        throw new BurstDrainError({
          entry: wave[k]!,
          error: outcome.reason,
          remaining: waves.slice(w + 1).flat(),
        });
      }
    }
  }
}
