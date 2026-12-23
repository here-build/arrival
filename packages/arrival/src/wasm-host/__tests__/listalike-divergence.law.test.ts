/**
 * Restored LIST-CHART LAW on the Rust/Wasm engine:
 *
 * A list verb MUST NOT be able to tell whether its argument arrived as a tool-returned
 * JS array (`output: [z.dynamic]`) or as a native pair-list literal. Same elements in ⇒
 * same answer out.
 */
import { describe, expect, it } from "vitest";
import { EnvCapability } from "../../common/capability.js";
import { exec } from "../../eval/generator-exec.js";

const DEADLINE_MS = 4000;

async function runOne(code: string, toolArray?: readonly unknown[]): Promise<string> {
  const cap =
    toolArray === undefined
      ? undefined
      : EnvCapability.define("law/listalike-fixture", {
          symbols: (symbol, z) => ({
            "get-xs": symbol.rosetta`get-xs: return tool JSON array`(
              { input: [], output: [z.dynamic] },
              () => [...toolArray],
            ),
          }),
        });
  const src = toolArray === undefined ? code : `(let ((xs (get-xs))) ${code})`;
  try {
    const values = await Promise.race([
      exec(src, cap ? { capabilities: [cap] } : {}),
      new Promise<never>((_, reject) =>
        setTimeout(() => reject(new Error("__DEADLINE__")), DEADLINE_MS),
      ),
    ]);
    return `OK ${JSON.stringify(values[0])}`;
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    return message.includes("__DEADLINE__")
      ? "HANG (infinite walk)"
      : `THREW ${message.split("\n")[0]!.slice(0, 60)}`;
  }
}

const asPairListLiteral = (xs: readonly unknown[]): string =>
  `'(${xs.map((x) => (typeof x === "string" ? `#\\${x}` : String(x))).join(" ")})`;

const bothCharts = async (code: string, fixture: readonly unknown[]) => ({
  viaToolArray: await runOne(code, fixture),
  viaPairList: await runOne(`(let ((xs ${asPairListLiteral(fixture)})) ${code})`),
});

const CASES: readonly (readonly [string, string, readonly unknown[]])[] = [
  ["find", "(find even? xs)", [1, 2, 3]],
  ["find-tail (match)", "(find-tail even? xs)", [1, 2, 3]],
  ["member", "(member 2 xs)", [1, 2, 3]],
  ["list-ref", "(list-ref xs 1)", [1, 2, 3]],
  ["list-tail", "(list-tail xs 1)", [1, 2, 3]],
  ["list->vector", "(list->vector xs)", [1, 2, 3]],
  ["reverse", "(reverse xs)", [1, 2, 3]],
  ["for-each", "(for-each (lambda (x) x) xs)", [1, 2, 3]],
  ["append", "(append xs '(9))", [1, 2]],
  ["last", "(last xs)", [1, 2, 3]],
  ["null? on empty", "(null? xs)", []],
  ["delete-duplicates on empty", "(delete-duplicates xs)", []],
  ["length on empty", "(length xs)", []],
  ["reverse on empty", "(reverse xs)", []],
  ["map", "(map (lambda (x) (* x 2)) xs)", [1, 2, 3]],
  ["filter", "(filter even? xs)", [1, 2, 3]],
  ["reduce", "(reduce + 0 xs)", [1, 2, 3]],
  ["fold-right", "(fold-right + 0 xs)", [1, 2, 3]],
  ["delete-duplicates", "(delete-duplicates xs)", [1, 2, 1]],
  ["delete", "(delete 2 xs)", [1, 2, 3]],
  ["partition", "(partition even? xs)", [1, 2, 3, 4]],
  ["any? (no match)", "(any? even? xs)", [1, 3, 5]],
  ["every? (all match)", "(every? odd? xs)", [1, 3, 5]],
  ["count", "(count even? xs)", [1, 2, 3, 4]],
  ["sort", "(sort xs <)", [3, 1, 2]],
  ["car", "(car xs)", [1, 2, 3]],
  ["cdr", "(cdr xs)", [1, 2, 3]],
  ["length", "(length xs)", [1, 2, 3]],
  ["first", "(first xs)", [9, 8]],
  ["list-copy", "(list-copy xs)", [1, 2, 3]],
];

describe("LAW: no list verb may distinguish a tool array from a pair-list", () => {
  it.each(CASES.map(([verb, program, fixture]) => ({ verb, program, fixture })))(
    "$verb — $program",
    { timeout: DEADLINE_MS * 3 },
    async ({ verb, program, fixture }) => {
      const { viaToolArray, viaPairList } = await bothCharts(program, fixture);
      expect(viaToolArray.startsWith("HANG"), `${verb} tool-array hung`).toBe(false);
      expect(viaPairList.startsWith("HANG"), `${verb} pair-list hung`).toBe(false);
      expect({ verb, viaToolArray }).toEqual({ verb, viaToolArray: viaPairList });
    },
  );
});

describe("LAW: coercion helper refuses invalid chars", () => {
  it('(list->string \'(1 2)) throws instead of silently returning ""', async () => {
    const r = await runOne("(list->string '(1 2))");
    expect(r).not.toBe('OK ""');
    expect(r.startsWith("THREW")).toBe(true);
  });

  it("genuine character list works", async () => {
    expect(await runOne(String.raw`(list->string (list #\a #\b))`)).toBe('OK "ab"');
  });
});
