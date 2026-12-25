/**
 * The bottom-anchored TUI repl (V's "harness" layout, Ink): settled turns accumulate as
 * scrollback via `<Static>`, and the live region — the in-flight turn plus the input line —
 * stays pinned at the bottom, re-rendered each keystroke. This is the default TTY repl now;
 * `repl.ts`'s `replPlain` still serves the non-TTY (piped) path byte-identically.
 *
 * What's REUSED, not rebuilt: `emitForms` (parse → run each form → stream `ReplEvent`s) and
 * `foldReplEvent` (the Elm fold → `ReplBlock`s). Ink replaces only the OUTPUT mechanism —
 * the painter's cursor-up region repaint becomes Ink's declarative re-render, and `<Static>`
 * owns the scrollback the painter hand-managed. Source is syntax-highlighted (`highlight.ts`)
 * through the active lens; values are subtly colored (`sexpr-color.ts`).
 *
 * Input state lives in a ref (not useState) so the keystroke handler never reads a stale
 * line/cursor — a terminal editor cannot afford React's async-state lag mid-word.
 */
import React, { useCallback, useEffect, useReducer, useRef, useState } from "react";
import { LexicalScope, type SchemeValue, type SessionScope } from "@here.build/arrival";
import { scan } from "@here.build/arrival/lsp-internals";
import {
  EMPTY_REPL_MODEL,
  foldReplEvent,
  type ReplBlock,
  type ReplBlockState,
  type ReplFoldModel,
} from "./repl-model/repl-fold.js";
import { Box, render, Static, Text, useApp, useInput, useStdout } from "ink";

import { CLEAR_SCREEN, CURSOR_HOME, DISABLE_AUTOWRAP, ENABLE_AUTOWRAP } from "./ansi.js";
import { emitForms } from "./form-emitter.js";
import {
  highlightScheme,
  highlightSchemeWithCursor,
  nextCodePointOffset,
  prevCodePointOffset,
} from "./highlight.js";
import { pushHistory, recallNext, recallPrev, type NavState } from "./history-nav.js";
import { toLens, type Lens } from "./lens.js";
import { looksLikeMarkdown, renderMarkdown, topLevelString } from "./markdown.js";
import { clipboardSet, COMMAND_START, commandDone, notify } from "./osc.js";
import {
  activeParamHints,
  appendHistoryFile,
  applyCompletion,
  callContextAtCursor,
  collectCompletionItems,
  defaultHistoryPath,
  extractDefinedTypes,
  formatCapsReport,
  formatEnvReport,
  formatParamPlaceholder,
  formatProvReport,
  ghostSuffix,
  isCursorInStringOrComment,
  loadHistoryFile,
  longestCommonPrefix,
  rankCompletions,
  tokenPrefixAtCursor,
  type PrefixSpan,
  type RankedCompletion,
  type ValueTypeTag,
} from "./repl-helpers.js";
import type { LoaderSession } from "./session.js";
import { colorizeSexpr } from "./sexpr-color.js";
import { paint, colorMode, type TintName } from "./tints.js";

type ColorMode = ReturnType<typeof colorMode>;

const GLYPH: Record<ReplBlockState, string> = { pending: "·", running: "▸", done: "✓", error: "✗", skipped: "·" };
const TINT: Record<ReplBlockState, TintName> = {
  pending: "pending",
  running: "running",
  done: "done",
  error: "error",
  skipped: "skipped",
};

const PROMPT = "> ";
const CONTINUE = ". ";
const SPINNER_FRAMES = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"] as const;

/** A turn slower than this fires an OSC 9 desktop notification — long enough that a run you'd
 *  look away from (a slow `infer`, heavy compute) pings you back, short enough to catch it. */
const NOTIFY_MS = 4000;

/** Does the buffer close (balanced parens/strings/blocks)? The oracle's own scanner — the
 *  one lexer that reads `#\(`, strings, `#|…|#` faithfully. Unscannable ⇒ let it submit and
 *  the reader's door teach. */
function closeable(src: string): boolean {
  try {
    return scan(src).closeable;
  } catch {
    return true;
  }
}

/** Previous word boundary from `cursor` (readline/Emacs M-b): skip trailing whitespace, then
 *  the word. */
function wordLeft(line: string, cursor: number): number {
  let i = cursor;
  while (i > 0 && /\s/.test(line[i - 1]!)) i -= 1;
  while (i > 0 && !/\s/.test(line[i - 1]!)) i -= 1;
  return i;
}
/** Next word boundary from `cursor` (M-f): skip whitespace, then the word. */
function wordRight(line: string, cursor: number): number {
  let i = cursor;
  while (i < line.length && /\s/.test(line[i]!)) i += 1;
  while (i < line.length && !/\s/.test(line[i]!)) i += 1;
  return i;
}

/** One block's lines. Source is highlighted through the lens; content (the value) subtly
 *  colored; the glyph carries state. Mirrors painter.ts's `renderBlock` but in Ink Text. */
function BlockView({
  block,
  lens,
  mode,
  width,
}: {
  block: ReplBlock;
  lens: Lens;
  mode: ColorMode;
  width: number;
}): React.ReactElement {
  const glyph = paint(GLYPH[block.state], TINT[block.state], mode);
  const src = block.source === "" ? "" : highlightScheme(toLens(block.source, lens), mode);
  const srcLines = src.split("\n");
  // Execution time rides the FAR RIGHT of the source line (space-between, like the prompt
  // row's status). A settled block lives in <Static>, whose items size to CONTENT not
  // terminal width — so the row needs an explicit `width` for space-between to have room
  // to push the time right.
  const elapsed =
    block.counters !== undefined && (block.state === "done" || block.state === "error")
      ? paint(`${block.counters.elapsedMs}ms`, "gutter", mode)
      : "";
  const rows: React.ReactElement[] = [
    <Box key="s0" width={width} justifyContent="space-between">
      <Text>{`${glyph} ${srcLines[0] ?? ""}`}</Text>
      {elapsed === "" ? null : (
        <Box flexShrink={0} marginLeft={1}>
          <Text>{elapsed}</Text>
        </Box>
      )}
    </Box>,
  ];
  for (const [i, l] of srcLines.slice(1).entries()) rows.push(<Text key={`s${i + 1}`}>{`  ${l}`}</Text>);

  if (block.state === "skipped") {
    rows.push(
      <Text key="skip">{paint("  (skipped — an earlier form in this submission crashed)", "skipped", mode)}</Text>,
    );
  } else if (block.state === "error") {
    // Paint error text directly (never wrap `colorizeSexpr`, whose inner SGR resets cancel the
    // outer error tint). Separate recovery hints into the quieter `gutter` tier.
    const errText =
      block.error ??
      block.content
        .filter((c) => c.type === "text")
        .map((c) => c.text)
        .join("\n");
    let ci = 0;
    for (const line of errText.split("\n")) {
      const trimmed = line.trimStart();
      const isHint = trimmed.startsWith("hint:") || trimmed.startsWith("→") || trimmed.startsWith("try:");
      rows.push(<Text key={`e${ci++}`}>{`  ${paint(line, isHint ? "gutter" : "error", mode)}`}</Text>);
    }
  } else {
    let ci = 0;
    for (const c of block.content) {
      if (c.type !== "text") continue;
      // A done value that IS a markdown string renders as markdown (headers/lists/code/links)
      // instead of a quoted literal — a RENDERING choice, so it applies in every mode (`mode`
      // only gates color: uncolored markdown structure under `none`). Everything else is
      // darcula-colored through the sugarcoat lens.
      const md = block.state === "done" ? topLevelString(c.text) : null;
      const contentLines =
        md !== null && looksLikeMarkdown(md)
          ? renderMarkdown(md, mode)
          : colorizeSexpr(toLens(c.text, lens), mode).split("\n");
      for (const line of contentLines) rows.push(<Text key={`c${ci++}`}>{`  ${line}`}</Text>);
    }
  }
  return <Box flexDirection="column">{rows}</Box>;
}

function TurnView({
  blocks,
  lens,
  mode,
  width,
  settled = false,
}: {
  blocks: readonly ReplBlock[];
  lens: Lens;
  mode: ColorMode;
  width: number;
  settled?: boolean;
}): React.ReactElement {
  return (
    <Box flexDirection="column" marginBottom={settled ? 1 : 0}>
      {blocks.map((b, i) => (
        <BlockView key={i} block={b} lens={lens} mode={mode} width={width} />
      ))}
    </Box>
  );
}

/** A settled turn's OSC 133 exit code (§ TASK 2): 1 iff any block errored, else 0. */
function turnExitCode(blocks: readonly ReplBlock[]): number {
  return blocks.some((b) => b.state === "error") ? 1 : 0;
}

/** The plain (uncolored) value text of a settled turn — every "text" content chunk across
 *  every block, joined. Feeds `,copy` (§ TASK 3): the user wants the VALUE they can paste
 *  elsewhere, not the ANSI-painted rendering. */
function turnValueText(blocks: readonly ReplBlock[]): string {
  const parts: string[] = [];
  for (const b of blocks) {
    for (const c of b.content) {
      if (c.type === "text") parts.push(c.text);
    }
  }
  return parts.join("\n");
}

interface InputBuffer {
  line: string;
  cursor: number;
  /** Committed continuation lines waiting for a closing form. */
  pending: string;
}

interface CompletionMenuState {
  readonly items: readonly RankedCompletion[];
  readonly index: number;
  readonly span: PrefixSpan;
  readonly expectedType?: ValueTypeTag;
}

const MENU_MAX_VISIBLE = 6;

function CompletionMenuView({
  menu,
  mode,
}: {
  menu: CompletionMenuState;
  mode: ColorMode;
}): React.ReactElement {
  const total = menu.items.length;
  const visibleCount = Math.min(MENU_MAX_VISIBLE, total);
  const start = Math.max(0, Math.min(menu.index - Math.floor(visibleCount / 2), total - visibleCount));
  const slice = menu.items.slice(start, start + visibleCount);
  const displayLabel = (entry: RankedCompletion): string =>
    entry.insertMode === "call" ? `(${entry.item.name} …)` : entry.item.name;
  const nameCol = Math.min(28, Math.max(12, ...slice.map((it) => displayLabel(it).length)) + 2);
  const expectedTag =
    menu.expectedType !== undefined && menu.expectedType !== "any" && menu.expectedType !== "expr"
      ? `expected ${menu.expectedType} · `
      : "";
  const callHeader =
    menu.expectedType !== undefined && menu.expectedType !== "any" && menu.expectedType !== "expr"
      ? `── functions returning ${menu.expectedType} ──`
      : "── functions returning matching value ──";

  const rows: React.ReactElement[] = [];
  for (let i = 0; i < slice.length; i++) {
    const entry = slice[i]!;
    const absIdx = start + i;
    const prev = i > 0 ? slice[i - 1] : undefined;
    const showCallDivider =
      entry.insertMode === "call" && (prev === undefined || prev.insertMode !== "call");
    const showOtherDivider =
      entry.insertMode === "value" && prev !== undefined && prev.insertMode === "call";
    if (showCallDivider) {
      rows.push(
        <Text key={`div-call-${absIdx}`}>{paint(`  ${callHeader}`, "gutter", mode)}</Text>,
      );
    } else if (showOtherDivider) {
      rows.push(
        <Text key={`div-other-${absIdx}`}>{paint("  ── other ──", "gutter", mode)}</Text>,
      );
    }
    const { item } = entry;
    const selected = absIdx === menu.index;
    const label = displayLabel(entry).padEnd(nameCol, " ");
    const kindCol = (entry.insertMode === "call" ? `→${item.returnType ?? "val"}` : item.kind).padEnd(6, " ");
    const marker = selected ? paint("▸", "accent", mode) : " ";
    const nameText = selected ? paint(label, "accent", mode) : label;
    const metaText = paint(`${kindCol} ${item.detail}`, "gutter", mode);
    rows.push(
      <Text key={`${entry.insertMode}-${item.name}`}>
        {`  ${marker} `}
        {selected ? <Text bold>{nameText}</Text> : nameText}
        {metaText}
      </Text>,
    );
  }

  return (
    <Box flexDirection="column" marginTop={0}>
      {rows}
      <Text>
        {paint(
          `    ${expectedTag}Tab/↑↓ select · Enter accept · Esc dismiss  (${menu.index + 1}/${total})`,
          "gutter",
          mode,
        )}
      </Text>
    </Box>
  );
}

type HistoryItem = { kind: "turn"; blocks: ReplBlock[] } | { kind: "help"; text: string };

const REPL_HELP = [
  "arrival repl help:",
  "  ,lens          flip display between sugarcoat and canonical scheme",
  "  ,copy          copy last result to clipboard (OSC 52)",
  "  ,env           list session bindings defined in this repl",
  "  ,caps          list armed capabilities",
  "  ,prov          inspect provenance stamps of the last result",
  "  ,clear         clear screen and scrollback (also Ctrl-L)",
  "  ,reset         start a fresh lexical scope",
  "  Tab            complete symbols and ,commands",
  "  Ctrl-C         cancel running form / clear current line",
  "  ?  or  ,help   show this help",
  "  Ctrl-D         exit",
].join("\n");

export interface ReplAppProps {
  readonly session: LoaderSession;
  readonly budgetMs: number;
  readonly capabilityCount: number;
  readonly version: string;
  readonly mode?: ColorMode;
  /** Clock for the OSC 9 notify threshold. Tests inject a fake; production uses `Date.now`. */
  readonly now?: () => number;
  /** Elapsed-ms after which a settled turn fires OSC 9. Default 4000. */
  readonly notifyAfterMs?: number;
  /** Path for persistent history file (`null` disables disk persistence, e.g. in tests). */
  readonly historyPath?: string | null;
  /** Initial display lens (`"scheme"` by default; `"sugarcoat"` via `--sugarcoat`). */
  readonly initialLens?: Lens;
}

function ReplApp({
  session,
  budgetMs,
  version,
  capabilityCount,
  mode = colorMode(),
  now = Date.now,
  notifyAfterMs = NOTIFY_MS,
  historyPath = null,
  initialLens = "scheme",
}: ReplAppProps): React.ReactElement {
  const { exit, waitUntilRenderFlush } = useApp();
  const { write: writeStdout, stdout } = useStdout();
  const [width, setWidth] = useState<number>(stdout.columns ?? 80);
  const [history, setHistory] = useState<HistoryItem[]>([]);
  const [running, setRunning] = useState<ReplFoldModel | null>(null);
  const [runningStartedAt, setRunningStartedAt] = useState<number | null>(null);
  const [spinnerTick, setSpinnerTick] = useState(0);
  const [lens, setLens] = useState<Lens>(initialLens);
  const [lensEpoch, setLensEpoch] = useState(0);
  const [notice, setNotice] = useState<string | null>(null);
  const menuRef = useRef<CompletionMenuState | null>(null);
  const historyLenRef = useRef(0);
  historyLenRef.current = history.length;
  const scopeRef = useRef<SessionScope>(session.scope);
  const input = useRef<InputBuffer>({ line: "", cursor: 0, pending: "" });
  const cmdHistory = useRef<string[]>(loadHistoryFile(historyPath));
  const userDefines = useRef<Map<string, ValueTypeTag>>(new Map());
  const nav = useRef<NavState | null>(null);
  const lastValueText = useRef<string | null>(null);
  const lastBoxedValues = useRef<readonly SchemeValue[] | null>(null);
  const activeAbort = useRef<AbortController | null>(null);
  const abortCountRef = useRef(0);
  const turnQueue = useRef<Promise<void>>(Promise.resolve());
  const [, redraw] = useReducer((x: number) => x + 1, 0);

  // Track terminal resize events so right-aligned elapsed times and status stay aligned.
  useEffect(() => {
    if (typeof stdout.on !== "function" || typeof stdout.off !== "function") return;
    const onResize = (): void => {
      setWidth(stdout.columns ?? 80);
    };
    stdout.on("resize", onResize);
    return () => {
      stdout.off("resize", onResize);
    };
  }, [stdout]);

  // Quiet progress indicator while a turn is evaluating.
  useEffect(() => {
    if (running === null) return;
    const timer = setInterval(() => {
      setSpinnerTick((t) => (t + 1) % SPINNER_FRAMES.length);
    }, 100);
    return () => clearInterval(timer);
  }, [running !== null]);

  const reset = useCallback((): void => {
    input.current = { line: "", cursor: 0, pending: "" };
    nav.current = null;
    menuRef.current = null;
  }, []);

  const bufferCallContext = (buf: InputBuffer) => {
    const full = buf.pending === "" ? buf.line : `${buf.pending}\n${buf.line}`;
    const fullCursor = buf.pending === "" ? buf.cursor : buf.pending.length + 1 + buf.cursor;
    return { full, fullCursor, callCtx: callContextAtCursor(full, fullCursor) };
  };

  const refreshMenu = useCallback((): void => {
    if (menuRef.current === null) return;
    const st = input.current;
    const { full, fullCursor, callCtx } = bufferCallContext(st);
    if (isCursorInStringOrComment(full, fullCursor)) {
      menuRef.current = null;
      return;
    }
    const span = tokenPrefixAtCursor(st.line, st.cursor);
    const allItems = collectCompletionItems(session.capabilities, scopeRef.current, userDefines.current);
    const hints = activeParamHints(callCtx, allItems);
    const expectedType = hints?.expected?.type;
    if (span.prefix === "" && (expectedType === undefined || expectedType === "any" || expectedType === "expr")) {
      menuRef.current = null;
      return;
    }
    const matches = rankCompletions(span.prefix, allItems, expectedType);
    menuRef.current = matches.length === 0 ? null : { items: matches, index: 0, span, expectedType };
  }, [session.capabilities]);

  /** Place a recalled entry into the buffer: a multi-line form restores its own
   *  pending/line split so the continuation state is faithful, cursor at end. */
  const applyEntry = (st: InputBuffer, entry: string): void => {
    const lines = entry.split("\n");
    st.pending = lines.slice(0, -1).join("\n");
    st.line = lines.at(-1) ?? "";
    st.cursor = st.line.length;
  };

  const submit = useCallback(
    async (src: string): Promise<void> => {
      let model = EMPTY_REPL_MODEL;
      const controller = new AbortController();
      activeAbort.current = controller;
      abortCountRef.current = 0;
      const started = now();
      setRunning(model);
      setRunningStartedAt(started);
      try {
        await emitForms(src, {
          capabilities: session.capabilities,
          config: session.config,
          runCtx: session.runCtx,
          scope: scopeRef.current,
          budgetMs,
          signal: controller.signal,
          onValues: (vals) => {
            lastBoxedValues.current = vals;
          },
          onEvent: (event) => {
            model = foldReplEvent(model, event);
            setRunning(model);
          },
        });
      } finally {
        activeAbort.current = null;
        abortCountRef.current = 0;
      }
      if (!model.blocks.some((b) => b.state === "error")) {
        for (const { name, type } of extractDefinedTypes(src)) {
          userDefines.current.set(name, type);
        }
      }
      const elapsed = now() - started;
      if (elapsed >= notifyAfterMs) {
        const label = src.split("\n")[0]!.slice(0, 60);
        writeStdout(notify(`arrival — done in ${(elapsed / 1000).toFixed(1)}s · ${label}`));
      }
      lastValueText.current = turnValueText(model.blocks);
      writeStdout(COMMAND_START);
      setHistory((h) => [...h, { kind: "turn", blocks: [...model.blocks] }]);
      setRunning(null);
      setRunningStartedAt(null);
      await waitUntilRenderFlush();
      writeStdout(commandDone(turnExitCode(model.blocks)));
    },
    [session, budgetMs, writeStdout, waitUntilRenderFlush, now, notifyAfterMs],
  );

  const onEnter = useCallback(
    (full: string): void => {
      const trimmed = full.trim();
      setNotice(null);
      if (trimmed === "") {
        reset();
        redraw();
        return;
      }
      if (trimmed === ",lens") {
        setLens((l) => {
          const next = l === "sugarcoat" ? "scheme" : "sugarcoat";
          setNotice(`lens: ${next}`);
          return next;
        });
        setLensEpoch((e) => e + 1);
        if (historyLenRef.current > 0 && stdout.isTTY) {
          writeStdout(CLEAR_SCREEN + CURSOR_HOME);
        }
        reset();
        redraw();
        return;
      }
      if (trimmed === "?" || trimmed === ",help") {
        setHistory((h) => [...h, { kind: "help", text: REPL_HELP }]);
        reset();
        redraw();
        return;
      }
      if (trimmed === ",copy") {
        const text = lastValueText.current;
        if (text !== null && text !== "") {
          process.stdout.write(clipboardSet(text));
          setNotice(`copied ${text.length} char${text.length === 1 ? "" : "s"} to clipboard`);
        } else {
          setNotice("nothing to copy yet");
        }
        reset();
        redraw();
        return;
      }
      if (trimmed === ",env") {
        setHistory((h) => [...h, { kind: "help", text: formatEnvReport(scopeRef.current, userDefines.current) }]);
        reset();
        redraw();
        return;
      }
      if (trimmed === ",caps") {
        setHistory((h) => [...h, { kind: "help", text: formatCapsReport(session.capabilities) }]);
        reset();
        redraw();
        return;
      }
      if (trimmed === ",prov") {
        setHistory((h) => [...h, { kind: "help", text: formatProvReport(lastBoxedValues.current) }]);
        reset();
        redraw();
        return;
      }
      if (trimmed === ",clear") {
        setHistory([]);
        setLensEpoch((e) => e + 1);
        if (stdout.isTTY) {
          writeStdout(CLEAR_SCREEN + CURSOR_HOME);
        }
        reset();
        redraw();
        return;
      }
      if (trimmed === ",reset") {
        scopeRef.current = LexicalScope.fresh("repl");
        userDefines.current = new Map();
        lastBoxedValues.current = null;
        setNotice("scope reset");
        reset();
        redraw();
        return;
      }
      if (!closeable(full)) {
        input.current = { line: "", cursor: 0, pending: full }; // continuation
        redraw();
        return;
      }
      cmdHistory.current = pushHistory(cmdHistory.current, full);
      appendHistoryFile(historyPath, full);
      reset();
      redraw();
      const turn = (): Promise<void> => submit(full);
      turnQueue.current = turnQueue.current.then(turn, turn);
      turnQueue.current.catch((error: unknown) => {
        process.stderr.write(`arrival repl: turn failed: ${String(error)}\n`);
      });
    },
    [reset, submit, session.capabilities, historyPath, stdout.isTTY, writeStdout],
  );

  useInput(
    (ch, key) => {
      if (running !== null) {
        if (key.ctrl && ch === "c") {
          abortCountRef.current += 1;
          if (abortCountRef.current >= 2) {
            exit();
            return;
          }
          activeAbort.current?.abort();
          setNotice("cancelling… (press Ctrl-C again to force exit)");
          redraw();
        }
        return;
      }
      const st = input.current;
      if (notice !== null) setNotice(null);

      if (key.ctrl && ch === "d") {
        exit();
        return;
      }
      if (key.ctrl && ch === "l") {
        menuRef.current = null;
        setHistory([]);
        setLensEpoch((e) => e + 1);
        if (stdout.isTTY) {
          writeStdout(CLEAR_SCREEN + CURSOR_HOME);
        }
        redraw();
        return;
      }
      if (key.escape && menuRef.current !== null) {
        menuRef.current = null;
        redraw();
        return;
      }
      if (key.tab) {
        const openMenu = menuRef.current;
        if (openMenu !== null) {
          const step = key.shift ? -1 : 1;
          const nextIdx = (openMenu.index + step + openMenu.items.length) % openMenu.items.length;
          menuRef.current = { ...openMenu, index: nextIdx };
          redraw();
          return;
        }
        const { full, fullCursor, callCtx } = bufferCallContext(st);
        if (isCursorInStringOrComment(full, fullCursor)) {
          return;
        }
        const span = tokenPrefixAtCursor(st.line, st.cursor);
        const allItems = collectCompletionItems(session.capabilities, scopeRef.current, userDefines.current);
        const hints = activeParamHints(callCtx, allItems);
        const expectedType = hints?.expected?.type;
        const matches = rankCompletions(span.prefix, allItems, expectedType);
        if (matches.length === 1) {
          const only = matches[0]!;
          const applied = applyCompletion(st.line, span, only.item.name, only.insertMode);
          st.line = applied.nextLine;
          st.cursor = applied.nextCursor;
          nav.current = null;
          redraw();
        } else if (matches.length > 1) {
          // If all matches share a longer prefix (for non-empty prefix-matched items), advance to it first.
          let nextSpan = span;
          if (span.prefix !== "") {
            const prefixMatches = matches.filter((m) =>
              m.item.name.toLowerCase().startsWith(span.prefix.toLowerCase()),
            );
            if (prefixMatches.length === matches.length) {
              const lcp = longestCommonPrefix(prefixMatches.map((m) => m.item.name));
              if (lcp.length > span.prefix.length) {
                const applied = applyCompletion(st.line, span, lcp, "value");
                st.line = applied.nextLine;
                st.cursor = applied.nextCursor;
                nav.current = null;
                nextSpan = tokenPrefixAtCursor(st.line, st.cursor);
              }
            }
          }
          menuRef.current = { items: matches, index: 0, span: nextSpan, expectedType };
          redraw();
        }
        return;
      }
      if (key.ctrl && ch === "c") {
        if (menuRef.current !== null) {
          menuRef.current = null;
          redraw();
          return;
        }
        if (st.line === "" && st.pending === "") exit();
        else {
          reset();
          redraw();
        }
        return;
      }
      // readline/Emacs line navigation + editing.
      if (key.ctrl && ch === "a") {
        st.cursor = 0; // line start (also Home on most terminals)
        redraw();
        return;
      }
      if (key.ctrl && ch === "e") {
        st.cursor = st.line.length; // line end (also End)
        redraw();
        return;
      }
      if (key.ctrl && ch === "u") {
        st.line = st.line.slice(st.cursor); // kill to line start
        st.cursor = 0;
        nav.current = null;
        redraw();
        return;
      }
      if (key.ctrl && ch === "k") {
        st.line = st.line.slice(0, st.cursor); // kill to line end
        nav.current = null;
        redraw();
        return;
      }
      if (key.ctrl && ch === "w") {
        const w = wordLeft(st.line, st.cursor); // kill word before cursor
        st.line = st.line.slice(0, w) + st.line.slice(st.cursor);
        st.cursor = w;
        nav.current = null;
        redraw();
        return;
      }
      // Alt/Option word navigation (M-b / M-f; Option+←/→ also arrive as meta on most terminals).
      if (key.meta && ch === "b") {
        st.cursor = wordLeft(st.line, st.cursor);
        redraw();
        return;
      }
      if (key.meta && ch === "f") {
        st.cursor = wordRight(st.line, st.cursor);
        redraw();
        return;
      }
      if (key.leftArrow) {
        // A word jump when Alt/Ctrl-modified (Option/Ctrl+←), else one Unicode code point.
        st.cursor =
          key.meta || key.ctrl ? wordLeft(st.line, st.cursor) : prevCodePointOffset(st.line, st.cursor);
        redraw();
        return;
      }
      if (key.rightArrow) {
        st.cursor =
          key.meta || key.ctrl ? wordRight(st.line, st.cursor) : nextCodePointOffset(st.line, st.cursor);
        redraw();
        return;
      }
      // Prefix-match history recall (zsh / Chrome-console): Up matches entries starting with
      // the typed line; Down walks forward, past-newest restores the draft. Cursor moves
      // don't reset nav; a content edit (below) does.
      if (key.upArrow) {
        if (menuRef.current !== null) {
          const m = menuRef.current;
          menuRef.current = { ...m, index: (m.index - 1 + m.items.length) % m.items.length };
          redraw();
          return;
        }
        const r = recallPrev(cmdHistory.current, nav.current, st.line);
        if (r !== null) {
          nav.current = r.nav;
          applyEntry(st, r.entry);
          redraw();
        }
        return;
      }
      if (key.downArrow) {
        if (menuRef.current !== null) {
          const m = menuRef.current;
          menuRef.current = { ...m, index: (m.index + 1) % m.items.length };
          redraw();
          return;
        }
        const r = recallNext(cmdHistory.current, nav.current);
        if (r !== null) {
          nav.current = r.nav;
          applyEntry(st, r.entry);
          redraw();
        }
        return;
      }
      if (key.backspace || key.delete) {
        if (st.cursor > 0) {
          const from = key.meta ? wordLeft(st.line, st.cursor) : prevCodePointOffset(st.line, st.cursor);
          st.line = st.line.slice(0, from) + st.line.slice(st.cursor);
          st.cursor = from;
          nav.current = null;
          refreshMenu();
          redraw();
        }
        return;
      }

      if (key.return === true) {
        if (menuRef.current !== null) {
          const m = menuRef.current;
          const chosen = m.items[m.index];
          if (chosen !== undefined) {
            const applied = applyCompletion(st.line, m.span, chosen.item.name, chosen.insertMode);
            st.line = applied.nextLine;
            st.cursor = applied.nextCursor;
            nav.current = null;
          }
          menuRef.current = null;
          redraw();
          return;
        }
        onEnter(st.pending === "" ? st.line : `${st.pending}\n${st.line}`);
        return;
      }

      // A chunk can batch MULTIPLE lines: a bracketed-paste chunk (Ink's input parser hands
      // the whole paste to this handler as ONE `ch` string when no `usePaste` listener is
      // registered — see ink's input-parser.js) or a test's single `write("form\r")`/
      // `write("a\nb\n")`. Split on every `\r`/`\n`: each COMPLETE segment (text before a
      // newline) is typed at the cursor, then run through the same submit path as a real
      // Enter, in order — so `(+ 1 2)\n(* 3 4)\n` submits BOTH forms, not just the first.
      // The trailing segment (after the last newline, no newline of its own — "" if the
      // chunk ended in a newline) is only typed into the line, never submitted.
      if (ch.includes("\r") || ch.includes("\n")) {
        const segments = ch.split(/\r\n|\r|\n/);
        for (let i = 0; i < segments.length - 1; i++) {
          const seg = segments[i]!;
          // `onEnter` may reset/replace `input.current` (submit, continuation, `,lens`), so
          // re-fetch it fresh each iteration rather than reusing the outer `st`.
          const cur = input.current;
          if (seg !== "" && !key.ctrl && !key.meta) {
            cur.line = cur.line.slice(0, cur.cursor) + seg + cur.line.slice(cur.cursor);
            cur.cursor += seg.length;
            nav.current = null;
          }
          onEnter(cur.pending === "" ? cur.line : `${cur.pending}\n${cur.line}`);
        }
        const trailing = segments.at(-1) ?? "";
        const cur = input.current;
        if (trailing !== "" && !key.ctrl && !key.meta) {
          cur.line = cur.line.slice(0, cur.cursor) + trailing + cur.line.slice(cur.cursor);
          cur.cursor += trailing.length;
          nav.current = null;
        }
        redraw();
        return;
      }

      if (ch !== "" && !key.ctrl && !key.meta) {
        st.line = st.line.slice(0, st.cursor) + ch + st.line.slice(st.cursor);
        st.cursor += ch.length;
        nav.current = null; // typing rebases the prefix
        refreshMenu();
      }
      redraw();
    },
    { isActive: true },
  );

  const st = input.current;
  const promptStr = st.pending === "" ? PROMPT : CONTINUE;
  const { before, atChar, after } = highlightSchemeWithCursor(st.line, st.cursor, mode);
  const pendingLines = st.pending === "" ? [] : st.pending.split("\n");
  const menu = menuRef.current;
  const allItems =
    running === null && (st.line.length > 0 || st.pending.length > 0)
      ? collectCompletionItems(session.capabilities, scopeRef.current, userDefines.current)
      : [];
  const { full: fullBuf, fullCursor: fullBufCursor, callCtx } =
    running === null ? bufferCallContext(st) : { full: "", fullCursor: 0, callCtx: null };
  const inStrOrComment = running === null && isCursorInStringOrComment(fullBuf, fullBufCursor);
  const paramHints = activeParamHints(callCtx, allItems);
  const ghost =
    !inStrOrComment && menu === null && allItems.length > 0 && st.cursor === st.line.length
      ? ghostSuffix(st.line, st.cursor, allItems, paramHints?.expected?.type)
      : "";
  // Empty-argument type placeholders: when cursor is at end of line inside a call
  // `(join-by rows `, render the active missing argument in `variant` tint and remaining ones in `gutter`.
  const showParamPlaceholders =
    !inStrOrComment &&
    ghost === "" &&
    st.cursor === st.line.length &&
    callCtx !== null &&
    callCtx.atEmptySlot &&
    paramHints !== null &&
    paramHints.remaining.length > 0;
  const activeParamLabel = showParamPlaceholders
    ? formatParamPlaceholder(paramHints.remaining[0]!)
    : "";
  const restParamLabels =
    showParamPlaceholders && paramHints.remaining.length > 1
      ? " " + paramHints.remaining.slice(1).map(formatParamPlaceholder).join(" ")
      : "";

  const caps = capabilityCount > 0 ? ` · ${capabilityCount} cap${capabilityCount === 1 ? "" : "s"}` : "";
  const info = `arrival ${version} · ${lens}${caps} · ? help`;
  const showInfo = st.line === "" && st.pending === "";

  const runningElapsed =
    running !== null && runningStartedAt !== null ? Math.max(0, now() - runningStartedAt) : 0;
  const spinner = SPINNER_FRAMES[spinnerTick] ?? "⠋";
  const runningHint =
    runningElapsed >= 300
      ? `${spinner} running (${(runningElapsed / 1000).toFixed(1)}s) · Ctrl-C to cancel`
      : `${spinner} running · Ctrl-C to cancel`;

  return (
    <Box flexDirection="column">
      <Static key={lensEpoch} items={history}>
        {(item, i) =>
          item.kind === "turn" ? (
            <TurnView key={i} blocks={item.blocks} lens={lens} mode={mode} width={width} settled />
          ) : (
            <Box key={i} marginBottom={1}>
              <Text>{paint(item.text, "gutter", mode)}</Text>
            </Box>
          )
        }
      </Static>
      {running !== null && (
        <Box flexDirection="column">
          <TurnView blocks={running.blocks} lens={lens} mode={mode} width={width} />
          <Text>{paint(runningHint, "gutter", mode)}</Text>
        </Box>
      )}
      {pendingLines.map((l, i) => (
        <Text key={`p${i}`}>{paint(i === 0 ? PROMPT : CONTINUE, "gutter", mode) + highlightScheme(l, mode)}</Text>
      ))}
      {running === null && (
        <Box flexDirection="column">
          <Box justifyContent="space-between">
            <Text>
              {paint(promptStr, st.pending === "" ? "accent" : "gutter", mode)}
              {before}
              <Text inverse>{atChar}</Text>
              {after}
              {ghost === "" ? null : paint(ghost, "gutter", mode)}
              {activeParamLabel === "" ? null : paint(activeParamLabel, "variant", mode)}
              {restParamLabels === "" ? null : paint(restParamLabels, "gutter", mode)}
            </Text>
            {showInfo ? <Text>{paint(info, "gutter", mode)}</Text> : null}
          </Box>
          {menu !== null ? <CompletionMenuView menu={menu} mode={mode} /> : null}
          {menu === null && notice !== null ? <Text>{paint(`  ${notice}`, "gutter", mode)}</Text> : null}
        </Box>
      )}
    </Box>
  );
}

export async function replInk(props: ReplAppProps): Promise<void> {
  const restore = (): void => {
    process.stdout.write(ENABLE_AUTOWRAP);
  };
  process.stdout.write(DISABLE_AUTOWRAP);
  process.once("exit", restore); // backstop for a signal that skips the finally
  try {
    const app = render(<ReplApp historyPath={defaultHistoryPath()} {...props} />);
    await app.waitUntilExit();
  } finally {
    process.removeListener("exit", restore);
    restore();
  }
}

export { ReplApp };
