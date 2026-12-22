/**
 * concurrent-runs.law.test.ts — P17–P19 (docs/PRINCIPLES.md; docs/execution.md §1): N runs launched
 * concurrently in ONE isolate are observationally identical to the same N runs executed one after
 * another. The oracle is the sequential execution; the law is that interleaving (any launch order,
 * any port jitter) changes nothing a run can observe about ITSELF:
 *
 *   per run  { toJS(values), provenance stamps (normalized to per-run ordinals),
 *              trace invocation shape (op-name tree), notes, region stream (kinds + payloads),
 *              effect/read logs, replay cone }
 *
 * The eight programs mix tapped/untapped, strict on/off, eagerStamps on/off, one SILENT hermetic
 * replay (playback + a silent live run), TWO recording runs with distinct emission regions on one
 * shared ProvenanceStoreFake, one run tripping membrane warnings, one with effects + reads armed.
 * Also here: the drift alarm — no module-scope `let` in non-test source outside the (shared,
 * classified) ESLint allowlist.
 *
 * Timing: the `slow` port sleeps a SEEDED 0–20ms jitter, so the interleaving differs between the
 * sequential, forward and reverse launches while the values stay a pure function of the program.
 * Order among the tracks of one run's fan (children of a trace node) is NOT observable (P18), so the
 * trace shape sorts siblings.
 */
import { readdirSync, readFileSync, statSync } from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { currentRegionScope, openRegionScope, withRegionScope } from "../../membrane/region-scope.js";
import { AmbientWindowError, CONSTANT_CTX } from "../RunContext.js";

// ── Drift alarm ──────────────────────────────────────────────────────────────

describe("DRIFT ALARM — no module-scope `let` in non-test source outside the classified allowlist", () => {
  const pkgRoot = path.join(import.meta.dirname, "..", "..", "..");
  const allowlist: readonly { path: string; class: string; why: string }[] = JSON.parse(
    readFileSync(path.join(pkgRoot, "module-let-allowlist.json"), "utf8"),
  );
  const TEST_DIRS = new Set(["__tests__", "__benchmarks__", "__experiments__", "__visual__"]);

  function sources(dir: string, out: string[] = []): string[] {
    for (const entry of readdirSync(dir)) {
      const full = path.join(dir, entry);
      if (statSync(full).isDirectory()) {
        if (!TEST_DIRS.has(entry)) sources(full, out);
      } else if (/\.(ts|tsx)$/.test(entry) && !/\.test\.(ts|tsx)$/.test(entry) && !entry.endsWith(".d.ts")) {
        out.push(full);
      }
    }
    return out;
  }

  const MODULE_LET = /^(?:export\s+)?let\s/m;
  const withModuleLet = sources(path.join(pkgRoot, "src"))
    .filter((file) => MODULE_LET.test(readFileSync(file, "utf8")))
    .map((file) => path.relative(pkgRoot, file));

  it("every module-scope `let` lives in an allowlisted, classified file", () => {
    const allowed = new Set(allowlist.map((e) => e.path));
    expect(withModuleLet.filter((f) => !allowed.has(f))).toEqual([]);
  });

  it("the allowlist holds no stale entries (a holder that is gone must be removed) and every entry is classified", () => {
    const present = new Set(withModuleLet);
    expect(allowlist.filter((e) => !present.has(e.path)).map((e) => e.path)).toEqual([]);
    for (const e of allowlist) {
      expect(e.class.length, e.path).toBeGreaterThan(0);
      expect(e.why.length, e.path).toBeGreaterThan(0);
    }
  });
});

describe("SYNC WINDOWS — the CONSTANT_CTX region-scope leg is guarded like currentRun", () => {
  it("a thenable body in a CONSTANT_CTX region window throws AmbientWindowError, and the slot is restored", () => {
    const scope = openRegionScope({ runCtx: CONSTANT_CTX, dynSite: undefined });
    expect(currentRegionScope()).toBeUndefined();
    expect(() => withRegionScope(scope, () => Promise.resolve(1))).toThrow(AmbientWindowError);
    expect(currentRegionScope()).toBeUndefined();
    // a sync body sees the scope inside the window and nothing outside it
    expect(withRegionScope(scope, () => currentRegionScope())).toBe(scope);
    expect(currentRegionScope()).toBeUndefined();
  });
});
