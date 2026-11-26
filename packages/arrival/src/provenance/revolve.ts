/**
 * revolve.ts — Griewank–Walther binomial checkpoint scheduling (`revolvePlan`).
 */

export interface RevolveSchedule {
  readonly steps: number;
  readonly checkpoints: number;
  /** 0-based post-step indices in `[0, steps - 2]` whose state should be checkpointed (terminal `steps - 1` has no suffix). */
  readonly indices: readonly number[];
  /** Griewank–Walther Alg. 799 forward evaluation bound `r * n - β(c + 1, r - 1)` (`O(n log n)` when `c = Θ(log n)`). */
  readonly maxRecomputeSteps: number;
  /** Naive restart-from-step-0 quadratic cost (`n * (n - 1) / 2`). */
  readonly naiveRecomputeSteps: number;
}

const MAX_SAFE_BIGINT = BigInt(Number.MAX_SAFE_INTEGER);

/**
 * Binomial capacity β(c, r) = C(c + r, c): max chain steps coverable with `c` slots and `r` recomputations.
 * Uses `BigInt` internally because intermediate `res * (n - k + i)` overflows `2^53 - 1` before `/ i`
 * (e.g. `C(59, 22)`), losing ULP precision while the post-division result still passes `Number.isSafeInteger`.
 */
function binomialCapacity(checkpoints: number, recomputes: number): number {
  if (checkpoints < 0 || recomputes < 0) return 0;
  const k = Math.min(checkpoints, recomputes);
  let res = 1n;
  for (let i = 1; i <= k; i++) {
    res = (res * BigInt(checkpoints + recomputes - k + i)) / BigInt(i);
    if (res >= MAX_SAFE_BIGINT) return Number.MAX_SAFE_INTEGER;
  }
  return Number(res);
}

function minimalRecomputes(steps: number, checkpoints: number): number {
  let r = 0;
  while (binomialCapacity(checkpoints, r) < steps) r += 1;
  return r;
}

export function revolvePlan(steps: number, checkpoints: number): RevolveSchedule {
  const n = Math.max(0, Math.floor(steps));
  const c = Math.max(0, Math.floor(checkpoints));
  const naiveRecomputeSteps = n <= 1 ? 0 : Math.floor((n * (n - 1)) / 2);

  if (n <= 1 || c === 0) {
    return {
      steps: n,
      checkpoints: c,
      indices: [],
      maxRecomputeSteps: n <= 1 ? 0 : naiveRecomputeSteps,
      naiveRecomputeSteps,
    };
  }

  if (c >= n - 1) {
    const indices = Array.from({ length: n - 1 }, (_, i) => i);
    return { steps: n, checkpoints: c, indices, maxRecomputeSteps: 0, naiveRecomputeSteps };
  }

  const r = minimalRecomputes(n, c);
  const maxRecomputeSteps = Math.max(0, r * n - binomialCapacity(c + 1, r - 1));

  // Place `c` ordered checkpoints along `[0, n - 2]`: spending 1 slot leaves `c - 1` slots at `localR`
  // covering at most `β(c - 1, localR)` suffix steps; terminal step `n - 1` has no suffix and is skipped.
  const indices: number[] = [];
  let offset = 0;
  let remainingLen = n;
  let remainingC = c;
  while (remainingC > 0 && remainingLen > 1 && offset < n - 1) {
    const localR = minimalRecomputes(remainingLen, remainingC);
    const suffixCap = binomialCapacity(remainingC - 1, localR);
    const stepAdvance = Math.max(1, Math.min(remainingLen - 1, remainingLen - suffixCap));
    const idx = offset + stepAdvance - 1;
    if (idx < n - 1 && indices.at(-1) !== idx) {
      indices.push(idx);
    }
    offset += stepAdvance;
    remainingLen = n - offset;
    remainingC -= 1;
  }

  return { steps: n, checkpoints: c, indices, maxRecomputeSteps, naiveRecomputeSteps };
}
