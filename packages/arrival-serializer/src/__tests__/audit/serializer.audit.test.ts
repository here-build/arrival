import { EnvCapability, execState, parse, symbol, z } from "@here.build/arrival";
import {
  ABytevector,
  ACharacter,
  ADict,
  AExact,
  AString,
  ASymbol,
  AVector,
  nil,
} from "@here.build/arrival/reflect-internals";
import { ValueExtension } from "@here.build/arrival/wasm-host";
import "@here.build/arrival-env";
import { describe, expect, it } from "vitest";

import { toSExprString, toSExprStringWithElisions } from "../../serializer.js";

describe("Audit 3: arrival-serializer contracts & parseability", () => {
  it("positive: context.expr serializes compound forms with Symbol.toSExpr", () => {
    class Box {
      [Symbol.toSExpr](ctx: { expr: (h: string, ...args: unknown[]) => unknown }) {
        return [ctx.expr("pair", 1, 2)];
      }
    }
    expect(toSExprString(new Box())).toContain("(pair 1 2)");
  });

  it("negative: context.symbol should emit an unquoted bare symbol, NOT a :keyword", () => {
    class Op {
      [Symbol.toSExpr](ctx: { symbol: (s: string) => unknown }) {
        return [ctx.symbol("target-uuid")];
      }
    }
    expect(toSExprString(new Op())).toBe("(Op target-uuid)");
  });

  it("positive: plain JS strings with newlines escape cleanly and parse back", async () => {
    const out = toSExprString("a\\b\nc");
    const forms = await parse(out);
    expect(forms).toHaveLength(1);
  });

  it("negative: context.string should escape backslashes and newlines into valid parseable Scheme", async () => {
    class Msg {
      [Symbol.toSExpr](ctx: { string: (s: string) => unknown }) {
        return [ctx.string(String.raw`a\q`)];
      }
    }
    const out = toSExprString(new Msg());
    const forms = await parse(out);
    expect(forms).toHaveLength(1);
  });

  it("positive: default budget reduction produces parseable Scheme", async () => {
    const nested = { a: Array.from({ length: 10 }, (_, i) => ({ idx: i, text: "x".repeat(20) })) };
    const out = toSExprString(nested, { maxTotalChars: 200 });
    const forms = await parse(out);
    expect(forms.length).toBeGreaterThan(0);
  });

  it("negative: tight maxTotalChars hard-cut must still leave parseable Scheme", async () => {
    const nested = { alpha: "abcdefghij", beta: [1, 2, 3, 4, 5] };
    const out = toSExprString(nested, { maxTotalChars: 25 });
    const forms = await parse(out);
    expect(forms.length).toBeGreaterThan(0);
  });

  it("positive: ordinary JS strings with spaces serialize with quotes", () => {
    expect(toSExprString("hello world")).toBe('"hello world"');
  });

  it("negative: JS strings looking like quoted symbols or BigInt literals must stay quoted strings", () => {
    expect(toSExprString("'hello'")).toBe(`"'hello'"`);
    expect(toSExprString("10n")).toBe('"10n"');
  });

  it("negative: context.tagged escapes backslashes and newlines into valid parseable Scheme", async () => {
    class Snippet {
      [Symbol.toSExpr](ctx: { tagged: (t: string, v: string) => unknown }) {
        return [ctx.tagged("attachment", `${String.raw`a\q`}\nb`)];
      }
    }
    const out = toSExprString(new Snippet());
    expect(out).toBe(String.raw`(Snippet #attachment "a\\q\nb")`);
    const forms = await parse(out);
    expect(forms).toHaveLength(1);
  });

  it("negative: context.symbol and context.quote escape special characters into parseable |...| symbols", async () => {
    class Special {
      [Symbol.toSExpr](ctx: { symbol: (s: string) => unknown; quote: (s: string) => unknown }) {
        return [ctx.symbol(String.raw`has space|bar\x`), ctx.quote("a|b c")];
      }
    }
    const out = toSExprString(new Special());
    const forms = await parse(out);
    expect(forms).toHaveLength(1);
  });

  it("negative: JS strings in backticks or wrapping double-quotes stay properly escaped single strings", async () => {
    expect(toSExprString("`hello`")).toBe('"`hello`"');
    const multi = toSExprString('"foo" "bar"');
    const forms = await parse(multi);
    expect(forms).toHaveLength(1);
  });

  it("negative: direct serialization of boxed ADict, AVector, ABytevector, AKeywordSymbol, ACallable, ACharacter, AOpaqueHandle", async () => {
    const dict = new ADict([
      [new ASymbol("empty"), nil],
      [new ASymbol("ratio"), new AExact(1, 3)],
    ]);
    expect(toSExprString(dict)).toBe("{:empty nil :ratio 1/3}");

    const vec = new AVector([new AExact(1), new AExact(2), new AExact(3)]);
    expect(toSExprString(vec)).toBe("[1 2 3]");

    const bv = new ABytevector(Uint8Array.from([1, 2, 3]));
    const bvOut = toSExprString(bv);
    expect(bvOut).toBe("#u8(1 2 3)");
    expect(await parse(bvOut)).toHaveLength(1);

    const kw = (await execState(":foo")).values[0];
    expect(toSExprString(kw, { lineageEnvelopes: true })).toBe(":foo");

    const anonFn = (await execState("(lambda (x) x)")).values[0];
    expect(toSExprString(anonFn)).toBe("<function>");

    const namedFn = (await execState("(define (my-fn x) x) my-fn")).values[1];
    expect(toSExprString(namedFn)).toBe("(procedure my-fn)");

    const nativeFn = (await execState("car")).values[0];
    expect(toSExprString(nativeFn)).toBe("(procedure car)");

    class PrivateBox {}
    Object.defineProperty(PrivateBox, Symbol.for("scheme:interop-boundary"), { value: true });
    const cap = EnvCapability.define("audit/serializer-cap", {
      configuration: { reqKey: z.custom<string>((v) => typeof v === "string").optional() },
      symbols: () => ({
        "audit/rosetta": symbol.rosetta`audit/rosetta: test rosetta`({ input: [], output: [z.string] }, function () {
          return "ok";
        }),
        "audit/opaque": symbol.rosetta`audit/opaque: mints opaque`(
          { input: [], output: [z.instance(PrivateBox)] },
          function () {
            return new PrivateBox();
          },
        ),
        "audit/door": symbol.rosetta`audit/door: gated door`(
          { input: [], output: [z.string], requiresConfig: ["reqKey"] },
          function () {
            return "gated";
          },
        ),
      }),
    });

    const rosettaFn = (await execState("audit/rosetta", { capabilities: [cap] })).values[0];
    expect(toSExprString(rosettaFn)).toBe("(procedure audit/rosetta)");

    const doorFn = (await execState("audit/door", { capabilities: [cap] })).values[0];
    expect(toSExprString(doorFn)).toBe("(procedure audit/door)");

    const opaqueVal = (await execState("(audit/opaque)", { capabilities: [cap] })).values[0];
    expect(toSExprString(opaqueVal)).toBe("(opaque PrivateBox)");

    const chars = [new ACharacter("\n"), new ACharacter(" "), new ACharacter("\t"), new ACharacter("\r")];
    const renderedChars = chars.map((c) => toSExprString(c));
    expect(renderedChars).toEqual([
      String.raw`#\newline`,
      String.raw`#\space`,
      String.raw`#\tab`,
      String.raw`#\return`,
    ]);
    for (const c of renderedChars) {
      expect(await parse(c)).toHaveLength(1);
    }
  });

  it("negative: capped Map with maxItems renders TRUNCATED_MARKER cleanly without breaking key-value pairing", async () => {
    const m = new Map<string, number>([
      ["a", 1],
      ["b", 2],
      ["c", 3],
    ]);
    const out = toSExprString(m, { maxItems: 1 });
    expect(out).toContain("#| +2 more of 3 |#");
    expect(await parse(out)).toHaveLength(1);
  });

  it("negative: structural maxTotalChars hard-cut preserves parseable Scheme across dict, list, map, call, and root long string", async () => {
    class BigCall {
      [Symbol.toSExpr]() {
        return ["first", "second", "third", "fourth", "fifth", "sixth"];
      }
    }
    const shapes: unknown[] = [
      { alpha: "abcdefghij", beta: [1, 2, 3, 4, 5] },
      ["alpha-item", "beta-item", "gamma-item", "delta-item"],
      new Map([
        ["first-key", "abcdefghij"],
        ["second-key", "klmnopqrst"],
      ]),
      new BigCall(),
      "a".repeat(200),
    ];
    for (const shape of shapes) {
      const { text, reduced } = toSExprStringWithElisions(shape, { maxTotalChars: 25 });
      expect(reduced).toBe(true);
      expect(text).toContain("output hard-truncated at 25 chars");
      const forms = await parse(text);
      expect(forms).toHaveLength(1);
    }
  });

  it("serializes ValueExtension subclasses of AString as quoted strings, not bare symbols", async () => {
    class FilePathString extends AString {
      readonly meta: { path: string };

      constructor(value: string, meta: { path: string }, provenance?: ReadonlySet<number>) {
        super(value, provenance);
        this.meta = meta;
      }

      override withProvenance(p: ReadonlySet<number>): FilePathString {
        return new FilePathString(this.__string__, this.meta, p);
      }
    }

    const FilePathExt = ValueExtension.define<string, { path: string }, FilePathString>("audit/file-path@1", {
      base: AString,
      facade: FilePathString,
      propagation: "drop-on-derive",
      sigmaCodec: {
        encode: (meta) => ({ path: meta.path }),
        decode: (raw) => ({ path: String((raw as { path?: unknown }).path ?? "") }),
      },
    });

    // Direct subclass instance with an identifier-like string payload
    const direct = new FilePathString("hello", { path: "/fixtures/a.txt" });
    expect(toSExprString(direct)).toBe('"hello"');

    // Round-tripped through execState with a capability returning the ValueExtension
    const cap = EnvCapability.define("audit/value-ext-string", {
      symbols: () => ({
        "audit/read-word": symbol.rosetta`audit/read-word: returns extended string`(
          { input: [], output: [z.dynamic] },
          function () {
            return FilePathExt.mint("identifier-like", { path: "/fixtures/b.txt" });
          },
        ),
      }),
    });
    const { values } = await execState("(audit/read-word)", {
      capabilities: [cap],
      extensions: [FilePathExt],
    });
    expect(values[0]).toBeInstanceOf(FilePathString);
    expect(toSExprString(values[0])).toBe('"identifier-like"');
  });

  it("honors [Symbol.toSExpr] on AOpaqueHandle wrapped instances and falls back to (opaque ClassName)", async () => {
    class CustomOpaque {
      constructor(readonly label: string) {}

      [Symbol.SExpr]() {
        return "CustomOpaque";
      }

      [Symbol.toSExpr](ctx: SExprSerializationContext) {
        return [ctx.keyword("label"), ctx.string(this.label)];
      }
    }
    Object.defineProperty(CustomOpaque, Symbol.for("scheme:interop-boundary"), { value: true });

    const cap = EnvCapability.define("audit/opaque-tosexpr", {
      symbols: () => ({
        "audit/custom-opaque": symbol.rosetta`audit/custom-opaque: returns CustomOpaque`(
          { input: [], output: [z.instance(CustomOpaque)] },
          function () {
            return new CustomOpaque("alpha");
          },
        ),
      }),
    });

    const { values } = await execState("(audit/custom-opaque)", { capabilities: [cap] });
    expect(toSExprString(values[0])).toBe('(CustomOpaque :label "alpha")');
  });
});
