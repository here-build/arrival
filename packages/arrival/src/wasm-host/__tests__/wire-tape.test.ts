import { describe, expect, it } from "vitest";
import { R7RSError } from "../../errors.js";
import { ABool, schemeFalse, schemeTrue } from "../../values/primitives/ABool.js";
import { ABytevector } from "../../values/primitives/ABytevector.js";
import { ACharacter } from "../../values/primitives/ACharacter.js";
import { ADict } from "../../values/primitives/ADict.js";
import { AExact } from "../../values/primitives/AExact.js";
import { AInexact } from "../../values/primitives/AInexact.js";
import { ANil, nil } from "../../values/primitives/ANil.js";
import { APair, __tieKnot } from "../../values/primitives/APair.js";
import { AString } from "../../values/primitives/AString.js";
import { AKeywordSymbol, ASymbol } from "../../values/primitives/ASymbol.js";
import { AVector } from "../../values/primitives/AVector.js";
import { AVoid, theVoid } from "../../values/primitives/AVoid.js";
import type { SchemeValue } from "../../values/types.js";
import { HostSlab } from "../host-slab.js";
import { collectTransferables, postMessageWithTransfer, type MessagePortLike } from "../rpc-protocol.js";
import { ValueExtension } from "../value-extension.js";
import {
  MAX_TAPE_DEPTH,
  TAG_DICT,
  TAG_EXACT_I64,
  TAG_EXACT_RAT,
  TAG_INEXACT_F64,
  TAG_STRING,
  WIRE_TAPE_MAGIC,
  WIRE_TAPE_VERSION,
  WireTapeError,
  decodeWireTape,
  encodeWireTape,
} from "../wire-tape.js";
import { connectArrivalWorker } from "../client.js";
import { attachArrivalWorker } from "../worker.js";

function createInMemoryPortPair(): [
  MessagePortLike & { readonly transfers: Transferable[][] },
  MessagePortLike & { readonly transfers: Transferable[][] },
] {
  const listenersA = new Set<(event: { readonly data: unknown }) => void>();
  const listenersB = new Set<(event: { readonly data: unknown }) => void>();
  const transfersA: Transferable[][] = [];
  const transfersB: Transferable[][] = [];

  const portA: MessagePortLike & { readonly transfers: Transferable[][] } = {
    transfers: transfersA,
    postMessage(message: unknown, transfer?: Transferable[]) {
      if (transfer) transfersA.push([...transfer]);
      queueMicrotask(() => {
        for (const fn of listenersB) fn({ data: message });
      });
    },
    addEventListener(_type, listener) {
      listenersA.add(listener);
    },
    removeEventListener(_type, listener) {
      listenersA.delete(listener);
    },
  };

  const portB: MessagePortLike & { readonly transfers: Transferable[][] } = {
    transfers: transfersB,
    postMessage(message: unknown, transfer?: Transferable[]) {
      if (transfer) transfersB.push([...transfer]);
      queueMicrotask(() => {
        for (const fn of listenersA) fn({ data: message });
      });
    },
    addEventListener(_type, listener) {
      listenersB.add(listener);
    },
    removeEventListener(_type, listener) {
      listenersB.delete(listener);
    },
  };

  return [portA, portB];
}

describe("ArrivalWireTape v1 codec (TS)", () => {
  it("matches the exact Rust golden binary vector byte-for-byte", () => {
    // Must stay byte-for-byte identical to `wire_tape::tests::golden_vector_exact_bytes` in Rust:
    // dict { :a 42, :b -1/3, :c -0.0, :d "hi" }
    const dict = new ADict([
      [new AKeywordSymbol(":a"), new AExact(42, 1)],
      [new AKeywordSymbol(":b"), new AExact(-1, 3)],
      [new AKeywordSymbol(":c"), new AInexact(-0.0)],
      [new AKeywordSymbol(":d"), new AString("hi")],
    ]);

    const encoded = encodeWireTape(dict);
    const expected = new Uint8Array([
      0x41,
      0x57,
      0x54,
      0x31, // "AWT1"
      0x01, // version 1
      0x00, // flags 0
      0x05, // string table count = 5 ("a", "b", "c", "d", "hi")
      0x01,
      0x61, // "a"
      0x01,
      0x62, // "b"
      0x01,
      0x63, // "c"
      0x01,
      0x64, // "d"
      0x02,
      0x68,
      0x69, // "hi"
      TAG_DICT,
      0x04, // dict len 4
      0x00,
      TAG_EXACT_I64,
      0x54, // :a => 42
      0x01,
      TAG_EXACT_RAT,
      0x01,
      0x06, // :b => -1/3
      0x02,
      TAG_INEXACT_F64,
      0x00,
      0x00,
      0x00,
      0x00,
      0x00,
      0x00,
      0x00,
      0x80, // :c => -0.0 LE
      0x03,
      TAG_STRING,
      0x04, // :d => "hi"
    ]);

    expect(Array.from(encoded)).toEqual(Array.from(expected));

    const decoded = decodeWireTape(expected) as ADict;
    expect(decoded).toBeInstanceOf(ADict);
    expect(decoded.get("a")).toBeInstanceOf(AExact);
    expect((decoded.get("a") as AExact).num).toBe(42);
    expect((decoded.get("b") as AExact).num).toBe(-1);
    expect((decoded.get("b") as AExact).denom).toBe(3);
    const cVal = decoded.get("c") as AInexact;
    expect(cVal).toBeInstanceOf(AInexact);
    expect(Object.is(cVal.real, -0.0)).toBe(true);
    expect((decoded.get("d") as AString).__string__).toBe("hi");
  });

  it("losslessly round-trips all primitive, numeric, collection, error, handle, callable, and extension tags", () => {
    const slab = new HostSlab(1);
    const hostObj = { secret: 123 };
    const hostHandle = slab.internWire(hostObj, "object");
    const remoteHandle = { __hostHandle: { realmId: 9, handleId: 77, originId: 5, kind: "opaque" as const } };

    class Money extends AExact {
      constructor(
        base: number,
        readonly meta: { currency: string },
      ) {
        super(base, 1);
      }
    }
    const MoneyExt = ValueExtension.define("Money", { base: AExact, facade: Money });
    const extMap = new Map([[MoneyExt.name, MoneyExt]]);

    const improper = new APair<SchemeValue, SchemeValue>(
      new AExact(10),
      new APair<SchemeValue, SchemeValue>(new AExact(20), new AExact(30)),
    );
    const proper = new APair<SchemeValue, SchemeValue>(
      new AString("head"),
      new APair<SchemeValue, SchemeValue>(new AExact(2), nil),
    );
    const evalVec = new AVector<SchemeValue>([new AExact(1), new AExact(2)]);
    evalVec.evalElements = true;

    const r7rsErr = new R7RSError("something failed", new AExact(99), new AString("detail"));
    (r7rsErr as { code?: string }).code = "E-USER-FAIL";

    const items: unknown[] = [
      nil,
      theVoid,
      schemeFalse,
      schemeTrue,
      new AExact(0),
      new AExact(Number.MAX_SAFE_INTEGER),
      new AExact(Number.MIN_SAFE_INTEGER),
      new AExact(-7, 13),
      new AInexact(-0.0),
      new AInexact(42.0),
      new AInexact(Number.NaN),
      new AInexact(Number.POSITIVE_INFINITY),
      new AInexact(Number.NEGATIVE_INFINITY),
      new ACharacter("λ"),
      new ACharacter("😀"),
      new AString("hello utf-8 🚀"),
      new ASymbol("plain-sym"),
      new ASymbol(":bar-quoted-sym", undefined, true, true),
      new AKeywordSymbol(":score"),
      new ABytevector(new Uint8Array([0xde, 0xad, 0xbe, 0xef])),
      proper,
      improper,
      evalVec,
      hostHandle,
      remoteHandle,
      { __schemeCallable: 12, __schemeCallableGen: 3 },
      r7rsErr,
      MoneyExt.mint(500, { currency: "USD" }),
    ];

    const root = new AVector(items as SchemeValue[]);
    const tape = encodeWireTape(root, { slab, extensionsByName: extMap });
    expect(Array.from(tape.subarray(0, 4))).toEqual(Array.from(WIRE_TAPE_MAGIC));
    expect(tape[4]).toBe(WIRE_TAPE_VERSION);

    let wrappedCallable: { exportId: number; gen: number } | undefined;
    const decoded = decodeWireTape(tape, {
      boxed: true,
      slab,
      extensionsByName: extMap,
      wrapSchemeCallable: (exportId, gen) => {
        wrappedCallable = { exportId, gen };
        return () => exportId;
      },
    }) as AVector;

    expect(decoded).toBeInstanceOf(AVector);
    const out = decoded.__vector__ as unknown[];
    expect(out.length).toBe(items.length);

    expect(out[0]).toBeInstanceOf(ANil);
    expect(out[1]).toBeInstanceOf(AVoid);
    expect((out[2] as ABool).value).toBe(false);
    expect((out[3] as ABool).value).toBe(true);
    expect((out[4] as AExact).num).toBe(0);
    expect((out[5] as AExact).num).toBe(Number.MAX_SAFE_INTEGER);
    expect((out[6] as AExact).num).toBe(Number.MIN_SAFE_INTEGER);
    expect((out[7] as AExact).num).toBe(-7);
    expect((out[7] as AExact).denom).toBe(13);

    expect(out[8]).toBeInstanceOf(AInexact);
    expect(Object.is((out[8] as AInexact).real, -0.0)).toBe(true);
    expect(out[9]).toBeInstanceOf(AInexact);
    expect((out[9] as AInexact).real).toBe(42.0);
    expect(Number.isNaN((out[10] as AInexact).real)).toBe(true);
    expect((out[11] as AInexact).real).toBe(Number.POSITIVE_INFINITY);
    expect((out[12] as AInexact).real).toBe(Number.NEGATIVE_INFINITY);

    expect((out[13] as ACharacter).__char__).toBe("λ");
    expect((out[14] as ACharacter).__char__).toBe("😀");
    expect((out[15] as AString).__string__).toBe("hello utf-8 🚀");
    expect(out[16]).toBeInstanceOf(ASymbol);
    expect(out[16]).not.toBeInstanceOf(AKeywordSymbol);
    expect((out[16] as ASymbol).__name__).toBe("plain-sym");
    expect(out[17]).toBeInstanceOf(ASymbol);
    expect(out[17]).not.toBeInstanceOf(AKeywordSymbol);
    expect((out[17] as ASymbol).__name__).toBe(":bar-quoted-sym");
    expect(out[18]).toBeInstanceOf(AKeywordSymbol);
    expect((out[18] as AKeywordSymbol).__name__).toBe(":score");
    expect(Array.from((out[19] as ABytevector).__bytevector__)).toEqual([0xde, 0xad, 0xbe, 0xef]);

    const dProper = out[20] as APair<SchemeValue, SchemeValue>;
    expect(dProper).toBeInstanceOf(APair);
    expect((dProper.car as AString).__string__).toBe("head");
    expect(((dProper.cdr as APair<SchemeValue, SchemeValue>).car as AExact).num).toBe(2);
    expect((dProper.cdr as APair<SchemeValue, SchemeValue>).cdr).toBeInstanceOf(ANil);

    const dImproper = out[21] as APair<SchemeValue, SchemeValue>;
    expect((dImproper.car as AExact).num).toBe(10);
    expect(((dImproper.cdr as APair<SchemeValue, SchemeValue>).car as AExact).num).toBe(20);
    expect(((dImproper.cdr as APair<SchemeValue, SchemeValue>).cdr as AExact).num).toBe(30);

    const dEvalVec = out[22] as AVector;
    expect(dEvalVec.evalElements).toBe(true);
    expect(dEvalVec.length).toBe(2);

    // Local HostSlab handle resolves back to exact === reference
    expect(out[23]).toBe(hostObj);
    // Remote handle stays wire-tagged
    expect(out[24]).toEqual(remoteHandle);
    expect(wrappedCallable).toEqual({ exportId: 12, gen: 3 });

    const dErr = out[26] as R7RSError & { code?: string };
    expect(dErr).toBeInstanceOf(R7RSError);
    expect(dErr.message).toBe("something failed");
    expect(dErr.code).toBe("E-USER-FAIL");
    expect((dErr.irritants[0] as AExact).num).toBe(99);

    // ValueExtension decoded via MoneyExt.materialize
    const dMoney = out[27] as Money;
    expect(dMoney).toBeInstanceOf(Money);
    expect(dMoney.num).toBe(500);
  });

  it("round-trips cyclic APair, cyclic AVector, and cyclic plain JS objects", () => {
    // Cyclic APair: #0=(1 2 . #0#)
    const head = new APair<SchemeValue, SchemeValue>(new AExact(1), nil);
    const second = new APair<SchemeValue, SchemeValue>(new AExact(2), head);
    __tieKnot(head, "cdr", second);

    const listTape = encodeWireTape(head);
    const decHead = decodeWireTape(listTape) as APair<SchemeValue, SchemeValue>;
    expect((decHead.car as AExact).num).toBe(1);
    const decSecond = decHead.cdr as APair<SchemeValue, SchemeValue>;
    expect((decSecond.car as AExact).num).toBe(2);
    expect(decSecond.cdr).toBe(decHead);

    // Cyclic AVector: #0=#(99 #0#)
    const arr: SchemeValue[] = [new AExact(99)];
    const vec = new AVector(arr);
    arr.push(vec);
    const vecTape = encodeWireTape(vec);
    const decVec = decodeWireTape(vecTape) as AVector;
    expect((decVec.__vector__[0] as AExact).num).toBe(99);
    expect(decVec.__vector__[1]).toBe(decVec);

    // Cyclic plain JS object (boxed: false)
    const obj: Record<string, unknown> = { name: "loop" };
    obj.self = obj;
    const objTape = encodeWireTape(obj);
    const decObj = decodeWireTape(objTape, { boxed: false }) as Record<string, unknown>;
    expect(decObj.name).toBe("loop");
    expect(decObj.self).toBe(decObj);
  });

  it("compresses 1,000-row dicts via per-message string table interning", () => {
    const rows: Record<string, unknown>[] = [];
    for (let i = 0; i < 1000; i++) {
      rows.push({
        customer_identifier_field: i * 10,
        transaction_timestamp_utc: i * 10 + 1,
        billing_amount_cents: i * 10 + 2,
        merchant_category_code: i * 10 + 3,
        verification_status_flag: i * 10 + 4,
      });
    }
    const tape = encodeWireTape(rows);
    // Without interning, 1000 rows * ~120 bytes of field names > 120 KB.
    expect(tape.byteLength).toBeLessThan(30_000);

    const decoded = decodeWireTape(tape, { boxed: false }) as Record<string, number>[];
    expect(decoded.length).toBe(1000);
    expect(decoded[0]).toEqual({
      customer_identifier_field: 0,
      transaction_timestamp_utc: 1,
      billing_amount_cents: 2,
      merchant_category_code: 3,
      verification_status_flag: 4,
    });
    expect(decoded[999]?.verification_status_flag).toBe(9994);
  });

  it("enforces MAX_TAPE_DEPTH and rejects truncated, bad-magic, bad-version, and trailing-byte buffers", () => {
    let deep: unknown = null;
    for (let i = 0; i <= MAX_TAPE_DEPTH; i++) {
      deep = [deep];
    }
    expect(() => encodeWireTape(deep)).toThrow(WireTapeError);

    const valid = encodeWireTape({ hello: "world", count: 42 });
    for (let cut = 0; cut < valid.byteLength; cut++) {
      expect(() => decodeWireTape(valid.subarray(0, cut))).toThrow(WireTapeError);
    }

    const badMagic = valid.slice();
    badMagic[0] = 0x58;
    expect(() => decodeWireTape(badMagic)).toThrow(/invalid magic/i);

    const badVersion = valid.slice();
    badVersion[4] = 99;
    expect(() => decodeWireTape(badVersion)).toThrow(/unsupported version/i);

    const withTrailing = new Uint8Array(valid.byteLength + 1);
    withTrailing.set(valid, 0);
    withTrailing[valid.byteLength] = 0x00;
    expect(() => decodeWireTape(withTrailing)).toThrow(/trailing/i);
  });

  it("supports zero-copy Transferable extraction and releaseCallableExport over Worker RPC", async () => {
    const tape = encodeWireTape({ a: 1, b: "transfer-me" });
    const transfers = collectTransferables({ payload: tape });
    expect(transfers).toHaveLength(1);
    expect(transfers[0]).toBe(tape.buffer);

    const [portA, portB] = createInMemoryPortPair();
    postMessageWithTransfer(portA, { tape }, transfers);
    expect(portA.transfers).toHaveLength(1);
    expect(portA.transfers[0]?.[0]).toBe(tape.buffer);

    // End-to-end releaseCallableExport RPC plumbing between client and worker
    const detach = attachArrivalWorker(portB);
    const client = connectArrivalWorker(portA);
    try {
      const session = await client.createSession();
      await expect(session.releaseCallableExport(42)).resolves.toBeUndefined();
      await session.dispose();
    } finally {
      client.dispose();
      detach();
    }
  });
});
