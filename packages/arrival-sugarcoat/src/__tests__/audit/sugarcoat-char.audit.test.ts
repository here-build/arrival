import { describe, expect, it } from "vitest";

import { alignSugarcoatScheme } from "../../sugarcoat-align.js";
import { schemeToSugarcoat, sugarcoatToScheme } from "../../sugarcoat.js";

describe(String.raw`Audit 8: arrival-sugarcoat character literals (#\; #\" #\()`, () => {
  it(String.raw`positive: round-trips ordinary strings and #\a char literal`, () => {
    const src = String.raw`(list "a" #\a)`;
    const sweet = schemeToSugarcoat(src);
    expect(sugarcoatToScheme(sweet, "")).toContain(String.raw`#\a`);
  });

  it(String.raw`negative: preserves #\; character literal without stripping as comment`, () => {
    const src = String.raw`(list #\; "ok")`;
    const sweet = schemeToSugarcoat(src);
    const back = sugarcoatToScheme(sweet, "");
    expect(back).toContain(String.raw`#\;`);
  });

  it(String.raw`negative: preserves #\" character literal without corrupting string scanning`, () => {
    const src = String.raw`(list #\" "ok")`;
    const sweet = schemeToSugarcoat(src);
    const back = sugarcoatToScheme(sweet, "");
    expect(back).toContain(String.raw`#\"`);
    expect(back).toContain(`"ok"`);
  });

  it(String.raw`negative: preserves #\( character literal without corrupting bracket depth`, () => {
    const src = String.raw`(list #\( "ok")`;
    const sweet = schemeToSugarcoat(src);
    const back = sugarcoatToScheme(sweet, "");
    expect(back).toContain(String.raw`#\(`);
  });
});

describe("Stage A — Sugarcoat comments, brace parity, double-colon & alignment", () => {
  it("positive: pure R7RS define preserves comments on sugarcoatToScheme(schemeToSugarcoat(prev), prev) round-trip", () => {
    const prev = "; keep comment\n(define x 1)";
    expect(sugarcoatToScheme(schemeToSugarcoat(prev), prev)).toBe(prev);
  });

  it("negative: R7RS (cond ... => ...) and 'a => b' strings must not misroute into Sugarcoat reader or lose comments on round-trip", () => {
    // "a => b" inside a string literal must not falsely trigger surfaceNeedsSugarReader
    // into readSugarcoat (which cannot read bar-quoted symbols like |foo bar|).
    const sweet = schemeToSugarcoat(String.raw`(define s (list "a => b" '|foo bar|))`);
    expect(sweet).toContain("|foo bar|");

    const withBlock = "#| block |#\n; keep me\n(cond ((assv 'a xs) => cdr))";
    expect(sugarcoatToScheme(schemeToSugarcoat(withBlock), withBlock)).toBe(withBlock);
  });

  it('negative: {"a": 1}, {a:: 1}, and (case x ((let a) "hit")) keep valid Scheme parity', () => {
    expect(sugarcoatToScheme('{"a": 1}', "")).not.toContain('(: "a" 1)');
    expect(sugarcoatToScheme("{a:: 1}", "")).not.toContain(":a:");

    const caseOut = sugarcoatToScheme('(case x ((let a) "hit"))', "");
    expect(caseOut).toContain("(let a)");
  });

  it("negative: incremental sugarcoatToScheme splice handles top-level {:a 1}, #;, and @(prose '(') without collapse", () => {
    const prev = "{:a 1}\n#; (skipped)\n(define keep 2)";
    const updated = sugarcoatToScheme("{:a 1}\ndefine keep 3", prev);
    expect(updated).toContain("{:a 1}");
    expect(updated).toContain("#; (skipped)");

    const atBalanced = sugarcoatToScheme("@head{prose with (}\n(define x 1)", "");
    expect(atBalanced).toContain("(define x 1)");
  });

  it("negative: alignSugarcoatScheme must not match exact length on normalized #:limit -> :limit", () => {
    const aligned = alignSugarcoatScheme("(take #:limit 5)");
    expect(aligned).not.toBeNull();
    const pair = aligned!.pairs.find(
      (p) => p.exact && p.sugarcoatEnd - p.sugarcoatStart !== p.schemeEnd - p.schemeStart,
    );
    expect(pair).toBeUndefined();
  });
});
