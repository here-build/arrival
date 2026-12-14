/**
 * `string-contains` / `string-contains?` — the substring-search pair carved into the
 * strings cluster (env/strings.ts). `string-contains` is SRFI-13 (index of the first
 * occurrence, or #f); `string-contains?` is the boolean predicate the same way `member?`
 * pairs with `member`. Both carry the lineage of the strings they searched — a derived
 * "this name contains 'Alloy'" decision over an evidence read must stay grounded
 * ("provenance everything; exclusion is not possible in teleological mode").
 *
 * Previously `string-contains` lived inline in inference-env.ts as a raw `.includes`
 * boolean (lineage erased) and `string-contains?` did not exist at all — an agent
 * reaching for it got `Unbound variable string-contains?`.
 */
import { describe, it, expect } from "vitest";
import type { EnvWithInternals, ResolvingAmbient } from "../env/AmbientRuntime.js";
import {
  execOverFrameEager as execOverFrame,
  execStateOverFrameEager as execStateOverFrame,
} from "./_require-eager-oracle.js";
import { inferenceEnv } from "../env/inference-env.js";
import { AString } from "../values/primitives/AString.js";
import { AExact } from "../values/primitives/AExact.js";
import { AValue } from "../values/primitives/AValue.js";

const stamped = (s: string, ...points: number[]) => new AString(s, new Set(points));
const sorted = (set: Set<number>) => [...set].sort((a, b) => a - b);
// Literal-string args carry no provenance, so the result comes back raw (a JS boolean
// or a bare SchemeExact); a provenanced input boxes it. Unwrap either shape.
const js = (x: unknown) => (x instanceof AValue ? x["arrival/toJS"]() : x);

describe("string-contains? — boolean predicate", () => {
  it("true when present, false when absent", async () => {
    const env = inferenceEnv.child("string-contains-pred") as EnvWithInternals<ResolvingAmbient>;
    const [hit] = await execOverFrame('(string-contains? "research-Alloy.docx" "Alloy")', { env });
    const [miss] = await execOverFrame('(string-contains? "spoolsv.exe" "Alloy")', { env });
    expect(js(hit)).toBe(true);
    expect(js(miss)).toBe(false);
  });

  it("carries the provenance of the searched string (grounded decision)", async () => {
    const env = inferenceEnv.child("string-contains-pred-prov") as EnvWithInternals<ResolvingAmbient>;
    env.bind("name", stamped("Alloy.exe", 7));
    // execState (COMPLEX tier): asserts box discipline directly (RULINGS.md R1).
    const [r] = (await execStateOverFrame('(string-contains? name "Alloy")', { env })).values;
    expect(r).toBeInstanceOf(AValue);
    expect(sorted((r as AValue).provenance as Set<number>)).toEqual([7]);
  });
});

describe("string-contains — SRFI-13 index-or-#f", () => {
  it("returns the index of the first occurrence", async () => {
    const env = inferenceEnv.child("string-contains-idx") as EnvWithInternals<ResolvingAmbient>;
    const [r] = (await execStateOverFrame('(string-contains "abcAlloy" "Alloy")', { env })).values;
    expect(r).toBeInstanceOf(AExact);
    expect(js(r)).toBe(3);
  });

  it("returns #f when absent (still truthy-correct: 0 is a real index)", async () => {
    const env = inferenceEnv.child("string-contains-miss") as EnvWithInternals<ResolvingAmbient>;
    const [miss] = await execOverFrame('(string-contains "abc" "Alloy")', { env });
    const [zero] = await execOverFrame('(string-contains "Alloy" "Alloy")', { env });
    expect(js(miss)).toBe(false);
    expect(js(zero)).toBe(0); // index 0 — truthy in Scheme, #f is the only false
  });

  it("honors optional SRFI-13 start1/end1/start2/end2 bounds in code-point coordinates", async () => {
    const env = inferenceEnv.child("string-contains-bounds") as EnvWithInternals<ResolvingAmbient>;
    const [second] = await execOverFrame('(string-contains "ab-ab-ab" "ab" 1)', { env });
    const [third] = await execOverFrame('(string-contains "ab-ab-ab" "ab" 4)', { env });
    const [pastEnd] = await execOverFrame('(string-contains "ab-ab-ab" "ab" 7)', { env });
    const [atLen] = await execOverFrame('(string-contains "ab" "ab" 2)', { env });
    const [bounded] = await execOverFrame('(string-contains "ab-ab-ab" "ab" 1 4)', { env });
    const [subSlice] = await execOverFrame('(string-contains "hello world" "xxworldyy" 0 11 2 7)', { env });
    const [emoji] = await execOverFrame('(string-contains "😀ab😀ab" "ab" 2)', { env });
    const [predHit] = await execOverFrame('(string-contains? "ab-ab" "ab" 3)', { env });
    const [predMiss] = await execOverFrame('(string-contains? "ab-cd" "ab" 1)', { env });
    expect(js(second)).toBe(3);
    expect(js(third)).toBe(6);
    expect(js(pastEnd)).toBe(false);
    expect(js(atLen)).toBe(false);
    expect(js(bounded)).toBe(false);
    expect(js(subSlice)).toBe(6);
    expect(js(emoji)).toBe(4);
    expect(js(predHit)).toBe(true);
    expect(js(predMiss)).toBe(false);
  });

  it("terminates cleanly in an iterative find-all loop using start1", async () => {
    const env = inferenceEnv.child("string-contains-loop") as EnvWithInternals<ResolvingAmbient>;
    const results = await execOverFrame(
      `(define s "xx-r1ovw4-yy-r1ovw4")
       (define (where pat)
         (let loop ((from 0))
           (define p (string-contains s pat from))
           (if (not p) '() (cons p (loop (+ p 1))))))
       (where "r1ovw4")`,
      { env },
    );
    expect(js(results.at(-1))).toEqual([3, 13]);
  });

  it("rejects out-of-range bounds", async () => {
    const env = inferenceEnv.child("string-contains-range") as EnvWithInternals<ResolvingAmbient>;
    await expect(execOverFrame('(string-contains "abc" "a" -1)', { env })).rejects.toThrow(/out of range/);
    await expect(execOverFrame('(string-contains "abc" "a" 4)', { env })).rejects.toThrow(/out of range/);
    await expect(execOverFrame('(string-contains "abc" "a" 2 1)', { env })).rejects.toThrow(/out of range/);
  });
});
