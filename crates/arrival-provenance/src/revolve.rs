//! Griewank–Walther binomial checkpoint scheduler (`revolve_plan`).
//!
//! Mirrors `packages/arrival/src/provenance/revolve.ts` using exact `u128`
//! binomial capacity `β(c, r) = C(c + r, c)` with saturation.

use serde::{Deserialize, Serialize};

/// Computed optimal checkpoint placement schedule over a chain of `steps`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevolveSchedule {
    pub steps: usize,
    pub checkpoints: usize,
    /// 0-based post-step indices in `[0, steps - 2]` whose state should be checkpointed.
    pub indices: Vec<usize>,
    /// Griewank–Walther Alg. 799 forward recomputation bound `r * n - β(c + 1, r - 1)`.
    pub max_recompute_steps: usize,
    /// Naive restart-from-step-0 quadratic cost `n * (n - 1) / 2`.
    pub naive_recompute_steps: usize,
}

/// Binomial capacity `β(c, r) = C(c + r, c)`: max chain steps coverable with `c`
/// checkpoint slots and `r` recomputations. Saturates at `u128::MAX`.
pub fn binomial_capacity(checkpoints: usize, recomputes: usize) -> u128 {
    let k = checkpoints.min(recomputes);
    let total = checkpoints.saturating_add(recomputes);
    let mut res: u128 = 1;
    for i in 1..=k {
        let num = (total - k + i) as u128;
        let den = i as u128;
        // Exact division before multiplying next factor when possible; fallback to saturating_mul.
        let g = gcd_u128(res, den);
        let scaled = (res / g).saturating_mul(num / (den / g));
        res = scaled;
        if res == u128::MAX {
            return u128::MAX;
        }
    }
    res
}

fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

fn minimal_recomputes(steps: usize, checkpoints: usize) -> usize {
    let target = steps as u128;
    let mut r = 0usize;
    while binomial_capacity(checkpoints, r) < target {
        r = r.saturating_add(1);
    }
    r
}

/// Compute the Griewank–Walther binomial checkpoint schedule for `steps` steps
/// and `checkpoints` slots.
pub fn revolve_plan(steps: usize, checkpoints: usize) -> RevolveSchedule {
    let naive_recompute_steps = if steps <= 1 {
        0
    } else {
        let n = steps as u128;
        usize::try_from(n * (n - 1) / 2).unwrap_or(usize::MAX)
    };

    if steps <= 1 || checkpoints == 0 {
        return RevolveSchedule {
            steps,
            checkpoints,
            indices: Vec::new(),
            max_recompute_steps: if steps <= 1 { 0 } else { naive_recompute_steps },
            naive_recompute_steps,
        };
    }

    if checkpoints >= steps - 1 {
        return RevolveSchedule {
            steps,
            checkpoints,
            indices: (0..steps - 1).collect(),
            max_recompute_steps: 0,
            naive_recompute_steps,
        };
    }

    let r = minimal_recomputes(steps, checkpoints);
    let r_times_n = (r as u128).saturating_mul(steps as u128);
    let subtrahend = binomial_capacity(checkpoints.saturating_add(1), r.saturating_sub(1));
    let max_recompute_steps = usize::try_from(r_times_n.saturating_sub(subtrahend)).unwrap_or(usize::MAX);

    // Place `c` ordered checkpoints along `[0, steps - 2]`: spending 1 slot leaves
    // `c - 1` slots at `local_r` covering at most `β(c - 1, local_r)` suffix steps.
    let mut indices = Vec::with_capacity(checkpoints.min(steps.saturating_sub(1)).min(1_048_576));
    let mut offset = 0usize;
    let mut remaining_len = steps;
    let mut remaining_c = checkpoints;
    while remaining_c > 0 && remaining_len > 1 && offset < steps - 1 {
        let local_r = minimal_recomputes(remaining_len, remaining_c);
        let suffix_cap = binomial_capacity(remaining_c - 1, local_r);
        let suffix_cap_usize = usize::try_from(suffix_cap).unwrap_or(usize::MAX);
        let step_advance = remaining_len
            .saturating_sub(suffix_cap_usize)
            .clamp(1, remaining_len - 1);
        let idx = offset + step_advance - 1;
        if idx < steps - 1 && indices.last().copied() != Some(idx) {
            indices.push(idx);
        }
        offset += step_advance;
        remaining_len = steps - offset;
        remaining_c -= 1;
    }

    RevolveSchedule {
        steps,
        checkpoints,
        indices,
        max_recompute_steps,
        naive_recompute_steps,
    }
}
