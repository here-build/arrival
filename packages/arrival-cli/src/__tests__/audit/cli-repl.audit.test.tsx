import { spawnSync } from "node:child_process";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

import { disposeRunContext, LexicalScope, RunContext } from "@here.build/arrival";
import { render } from "ink-testing-library";
import React from "react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { emitForms } from "../../form-emitter.js";
import { identityLine } from "../../greeting.js";
import { highlightScheme } from "../../highlight.js";
import { ReplApp } from "../../repl-ink.js";
import { loaderSession, type LoaderSession } from "../../session.js";
import { colorizeSexpr } from "../../sexpr-color.js";
import type { ReplEvent } from "../../repl-model/repl-event.js";
import { stripAnsi } from "../ansi-strip.js";

const CLI = fileURLToPath(new URL("../../../dist/cli.js", import.meta.url));
const SCORE_MTS = fileURLToPath(new URL("../../../../arrival-language-guide/src/score.mts", import.meta.url));

function runCli(args: string[]): { code: number | null; stdout: string; stderr: string } {
  const res = spawnSync(process.execPath, [CLI, ...args], {
    encoding: "utf8",
    timeout: 90_000,
    cwd: path.dirname(CLI),
  });
  if (res.error) throw res.error;
  return { code: res.status, stdout: res.stdout, stderr: res.stderr };
}

async function waitUntil(get: () => string | undefined, pred: (s: string) => boolean, ms = 30_000): Promise<string> {
  const start = Date.now();
  while (Date.now() - start < ms) {
    const frame = get() ?? "";
    if (pred(frame)) return frame;
    await new Promise((r) => setTimeout(r, 20));
  }
  throw new Error(`waitUntil timed out after ${ms}ms; last frame:\n${get() ?? ""}`);
}

describe("Audit 14.1: arrival-cli Ink REPL (,lens, ? help)", () => {
  let session: LoaderSession;

  beforeEach(async () => {
    session = await loaderSession(process.cwd(), "test-audit-repl");
  });

  afterEach(async () => {
    await disposeRunContext(session.runCtx);
  });

  it("positive: ReplApp renders settled define verbatim in canonical Scheme by default and in Sugarcoat with initialLens='sugarcoat'", async () => {
    const { stdin, lastFrame, unmount } = render(
      <ReplApp session={session} budgetMs={30_000} capabilityCount={0} version="test" mode="none" />,
    );
    stdin.write("(define (sq n) (* n n))\r");
    const frame = await waitUntil(lastFrame, (f) => stripAnsi(f).includes("(* n n)"));
    expect(stripAnsi(frame)).toContain("(* n n)");
    expect(stripAnsi(frame)).not.toContain("{n * n}");
    unmount();

    const {
      stdin: s2,
      lastFrame: f2,
      unmount: u2,
    } = render(
      <ReplApp
        session={session}
        budgetMs={30_000}
        capabilityCount={0}
        version="test"
        mode="none"
        initialLens="sugarcoat"
      />,
    );
    s2.write("(define (cb n) (* n n n))\r");
    const sugarFrame = await waitUntil(f2, (f) => stripAnsi(f).includes("{n * n * n}"));
    expect(stripAnsi(sugarFrame)).toContain("{n * n * n}");
    u2();
  });

  it("negative: ,lens should repaint settled scrollback from Scheme to Sugarcoat and back", async () => {
    const { stdin, lastFrame, unmount } = render(
      <ReplApp
        session={session}
        budgetMs={30_000}
        capabilityCount={0}
        version="test"
        mode="none"
        initialLens="sugarcoat"
      />,
    );
    stdin.write("(define (sq n) (* n n))\r");
    await waitUntil(lastFrame, (f) => stripAnsi(f).includes("{n * n}"), 5000);

    stdin.write(",lens\r");
    const flipped = await waitUntil(lastFrame, (f) => stripAnsi(f).includes("· scheme"), 2000);
    expect(stripAnsi(flipped)).toContain("(* n n)");
    unmount();
  });

  it("negative: ? (advertised by '? for help' in greeting) should display help instead of Unbound error", async () => {
    expect(identityLine({ version: "0.10.0", capabilityCount: 0, lens: "sugarcoat" }, "none")).toContain("? for help");
    const { stdin, lastFrame, unmount } = render(
      <ReplApp session={session} budgetMs={30_000} capabilityCount={0} version="test" mode="none" />,
    );
    stdin.write("?\r");
    const frame = await waitUntil(
      lastFrame,
      (f) => stripAnsi(f).includes("Unbound") || stripAnsi(f).includes("help"),
      2000,
    );
    expect(stripAnsi(frame)).not.toContain("Unbound");
    unmount();
  });
});

describe("Audit 14.2: arrival-cli exit codes, check (require ...) bypass & highlightScheme", () => {
  let tmpDir: string;

  beforeEach(async () => {
    tmpDir = await fs.mkdtemp(path.join(os.tmpdir(), "arrival-cli-audit-"));
  });

  afterEach(async () => {
    await fs.rm(tmpDir, { recursive: true, force: true });
  });

  it("positive: usage error (too many files) exits 2, and check catches unbound symbol without require", async () => {
    const okFile = path.join(tmpDir, "ok.scm");
    const badFile = path.join(tmpDir, "bad.scm");
    await fs.writeFile(okFile, "(+ 1 2)\n", "utf8");
    await fs.writeFile(badFile, "(totally-unbound-fn 1)\n", "utf8");

    expect(runCli(["run", okFile, okFile]).code).toBe(2);
    expect(runCli(["check", badFile]).code).toBe(1);
  });

  it("negative: unknown CLI flag --nonexistent-flag should exit with usage code 2, not 1", () => {
    const res = runCli(["--nonexistent-flag"]);
    expect(res.code).toBe(2);
  });

  it("negative: arrival check should catch unbound symbols even when (require ...) appears in the file", async () => {
    const jsonFile = path.join(tmpDir, "ok.json");
    const scmFile = path.join(tmpDir, "with-req.scm");
    await fs.writeFile(jsonFile, '{"ok": true}\n', "utf8");
    await fs.writeFile(scmFile, `(define cfg (require "ok.json"))\n(totally-unbound-fn 1)\n`, "utf8");

    const res = runCli(["check", scmFile]);
    expect(res.code).toBe(1);
    expect(res.stdout + res.stderr).toContain("totally-unbound-fn");
  });

  it(String.raw`positive: highlightScheme colors string after #\a as string literal`, () => {
    const ref = highlightScheme(String.raw`#\a "ok"`, "truecolor");
    const okSpan = ref.slice(ref.indexOf(`"ok"`) - 20);
    expect(okSpan).toContain(`"ok"`);
  });

  it(
    String.raw`negative: highlightScheme should not treat #\; as a ; line comment coloring trailing string as comment`,
    () => {
      const cleanRef = highlightScheme(String.raw`#\a "ok"`, "truecolor");
      const semiCase = highlightScheme(String.raw`#\; "ok"`, "truecolor");
      // The trailing "ok" string token must receive the exact same string tint ANSI wrap in both cases.
      const refStrToken = cleanRef.slice(cleanRef.indexOf(String.raw`#\a`) + 3);
      const semiStrToken = semiCase.slice(semiCase.indexOf(String.raw`#\;`) + 3);
      expect(semiStrToken).toBe(refStrToken);
    },
  );

  it(
    String.raw`negative: highlightScheme handles #\", nested #|...|#, and |foo bar|; colorizeSexpr keeps 1abc as symbol and splits 'foo`,
    () => {
      expect(highlightScheme(String.raw`#\" x`, "truecolor")).toBe(
        `${highlightScheme(String.raw`#\"`, "truecolor")} ${highlightScheme("x", "truecolor")}`,
      );

      const nested = highlightScheme("#| a #| b |# c |# x", "truecolor");
      expect(nested.endsWith(highlightScheme("x", "truecolor"))).toBe(true);

      const bar = highlightScheme("|foo bar|", "truecolor");
      expect(bar).toBe(highlightScheme("foo", "truecolor").replace("foo", "|foo bar|"));

      expect(colorizeSexpr("1abc", "truecolor")).toBe(colorizeSexpr("sym", "truecolor").replace("sym", "1abc"));
      expect(colorizeSexpr("'foo", "truecolor")).toBe(
        `${colorizeSexpr("'", "truecolor")}${colorizeSexpr("foo", "truecolor")}`,
      );
    },
  );

  it(
    String.raw`negative: emitForms CRLF sourceTextFor preserves exact source across multiple CRLF lines without cumulative \r shift`,
    async () => {
      const runCtx = new RunContext();
      const scope = LexicalScope.fresh("audit-crlf-cli");
      const events: ReplEvent[] = [];
      await emitForms("(+ 1 2)\r\n(+ 3 4)\r\n(+ 5 6)\r\n(+ 7 8)", {
        capabilities: [],
        config: {},
        runCtx,
        scope,
        budgetMs: 10_000,
        onEvent: (ev) => events.push(ev),
      });
      await disposeRunContext(runCtx);
      const topo = events.find((e) => e.kind === "topology") as Extract<ReplEvent, { kind: "topology" }>;
      expect(topo.forms[2]?.source).toBe("(+ 5 6)");
      expect(topo.forms[3]?.source).toBe("(+ 7 8)");
    },
  );
});

describe("Audit 14.3: arrival-language-guide score.mts deepEqual(null, undefined)", () => {
  it("positive: deepEqual ignores leading colon differences on object keys", async () => {
    const mod = (await import(pathToFileURL(SCORE_MTS).href)) as { deepEqual: (a: unknown, b: unknown) => boolean };
    expect(mod.deepEqual({ ":a": 1 }, { a: 1 })).toBe(true);
  });

  it("negative: deepEqual should collapse null and undefined (line 122 unreachable due to line 120)", async () => {
    const mod = (await import(pathToFileURL(SCORE_MTS).href)) as { deepEqual: (a: unknown, b: unknown) => boolean };
    expect(mod.deepEqual(null, undefined)).toBe(true);
  });

  it("negative: scoreProgram stripComments must preserve '; print' in string literals and strip #|...|# comments", async () => {
    const mod = (await import(pathToFileURL(SCORE_MTS).href)) as {
      scoreProgram: (p: string, invite: never[], inviteAny: boolean, ok: boolean) => { oddities: string[] };
    };
    const fromString = mod.scoreProgram('(define s "; print")\ns', [], false, true);
    expect(fromString.oddities).not.toContain("print");
    const fromBlockComment = mod.scoreProgram("#| print |#\n42", [], false, true);
    expect(fromBlockComment.oddities).not.toContain("print");
  });
});
