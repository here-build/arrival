import { R7RSError } from "../errors.js";
import { ABool, schemeFalse, schemeTrue } from "../values/primitives/ABool.js";
import { ABytevector } from "../values/primitives/ABytevector.js";
import { ACharacter } from "../values/primitives/ACharacter.js";
import { ADict, type DictKey } from "../values/primitives/ADict.js";
import { AExact } from "../values/primitives/AExact.js";
import { AInexact } from "../values/primitives/AInexact.js";
import { ANil, nil } from "../values/primitives/ANil.js";
import { APair, __tieKnot } from "../values/primitives/APair.js";
import { AString } from "../values/primitives/AString.js";
import { AKeywordSymbol, ASymbol } from "../values/primitives/ASymbol.js";
import { AVector } from "../values/primitives/AVector.js";
import { AVoid, theVoid } from "../values/primitives/AVoid.js";
import type { SchemeValue } from "../values/types.js";
import {
  HostSlab,
  isHostHandleWire,
  type HostHandleKind,
  type HostHandlePayload,
  type HostHandleWire,
} from "./host-slab.js";
import {
  getFacadeRecord,
  isMintedValueExtension,
  isWireExtendedValue,
  type DefinedValueExtension,
} from "./value-extension.js";

/** Magic header bytes `b"AWT1"`. */
export const WIRE_TAPE_MAGIC = new Uint8Array([0x41, 0x57, 0x54, 0x31]);
/** Current wire tape format version. */
export const WIRE_TAPE_VERSION = 1;
/** Maximum container nesting depth during encode and decode. */
export const MAX_TAPE_DEPTH = 1000;

// Lossless value tags (must stay identical to `crates/arrival-core/src/wire_tape.rs`).
export const TAG_NIL = 0x00;
export const TAG_VOID = 0x01;
export const TAG_BOOL_FALSE = 0x02;
export const TAG_BOOL_TRUE = 0x03;
export const TAG_EXACT_I64 = 0x04;
export const TAG_EXACT_RAT = 0x05;
export const TAG_INEXACT_F64 = 0x06;
export const TAG_CHAR = 0x07;
export const TAG_STRING = 0x08;
export const TAG_SYMBOL = 0x09;
export const TAG_KEYWORD = 0x0a;
export const TAG_BYTEVECTOR = 0x0b;
export const TAG_PROPER_LIST = 0x0c;
export const TAG_IMPROPER_LIST = 0x0d;
export const TAG_VECTOR = 0x0e;
export const TAG_DICT = 0x0f;
export const TAG_HOST_HANDLE = 0x10;
export const TAG_SCHEME_CALLABLE = 0x11;
export const TAG_R7RS_ERROR = 0x12;
export const TAG_EXT_WRAP = 0x13;
export const TAG_CYCLE_DEF = 0x14;
export const TAG_CYCLE_REF = 0x15;

// Host handle kind discriminants (must stay identical to Rust).
export const HOST_KIND_OBJECT = 0;
export const HOST_KIND_ARRAY = 1;
export const HOST_KIND_OPAQUE = 2;
export const HOST_KIND_PROC = 3;

/** Vector flag bit matching `ValueFlags::EVAL_ELEMENTS` in Rust. */
export const VECTOR_FLAG_EVAL_ELEMENTS = 1 << 0;
/** Vector flag bit matching `ValueFlags::BORROWED_JS_ARRAY` in Rust. */
export const VECTOR_FLAG_BORROWED_JS_ARRAY = 1 << 5;

const textEncoder = new TextEncoder();
const textDecoder = new TextDecoder("utf-8", { fatal: true });

export class WireTapeError extends Error {
  override readonly name = "WireTapeError";
  constructor(
    readonly code:
      | "INVALID_MAGIC"
      | "UNSUPPORTED_VERSION"
      | "UNEXPECTED_EOF"
      | "INVALID_VARINT"
      | "INVALID_UTF8"
      | "INVALID_STRING_INDEX"
      | "INVALID_TAG"
      | "INVALID_CHAR"
      | "INVALID_EXACT"
      | "INVALID_HOST_HANDLE_KIND"
      | "INVALID_IMPROPER_LIST"
      | "INVALID_CYCLE_REF"
      | "DEPTH_LIMIT_EXCEEDED"
      | "TRAILING_BYTES",
    message: string,
  ) {
    super(message);
  }
}

export interface SchemeCallableTapeWire {
  readonly __schemeCallable: number;
  readonly __schemeCallableGen?: number;
}

export interface WireTapeExtWrap {
  readonly __wireExt: {
    readonly tag: string;
    readonly payload: unknown;
    readonly meta: unknown;
  };
}

export interface HostHandleTapePayload extends HostHandlePayload {
  readonly isPlainDict?: boolean;
}

export interface EncodeWireTapeOptions {
  /** Optional HostSlab for interning non-plain JS objects/functions. */
  readonly slab?: HostSlab;
  /** Optional ValueExtension map for encoding minted extensions / facades. */
  readonly extensionsByName?: ReadonlyMap<string, DefinedValueExtension<any, any, any>>;
  /** Optional hook returning `{ exportId, gen }` for wrapped Scheme callables. */
  readonly getSchemeCallable?: (fn: Function) => { readonly exportId: number; readonly gen: number } | undefined;
}

export interface DecodeWireTapeOptions {
  /** When `true` (default), decode into lossless `AValue` instances (`AExact`, `AInexact`, `APair`, etc.). When `false`, decode into plain JS values. */
  readonly boxed?: boolean;
  /** Optional HostSlab for resolving local-realm `HostHandle`s back to exact JS references. */
  readonly slab?: HostSlab;
  /** Optional ValueExtension map for materializing `EXT_WRAP` values. */
  readonly extensionsByName?: ReadonlyMap<string, DefinedValueExtension<any, any, any>>;
  /** Optional hook wrapping `SCHEME_CALLABLE(exportId, gen)` into a callable JS function. */
  readonly wrapSchemeCallable?: (exportId: number, gen: number) => unknown;
}

function isPlainObject(value: object): boolean {
  const proto = Object.getPrototypeOf(value) as object | null;
  return proto === Object.prototype || proto === null;
}

function isSchemeCallableTapeWire(value: unknown): value is SchemeCallableTapeWire {
  return (
    typeof value === "object" &&
    value !== null &&
    "__schemeCallable" in value &&
    typeof (value as { __schemeCallable?: unknown }).__schemeCallable === "number"
  );
}

function isWireTapeExtWrap(value: unknown): value is WireTapeExtWrap {
  if (typeof value !== "object" || value === null || !("__wireExt" in value)) return false;
  const inner = (value as { __wireExt?: unknown }).__wireExt;
  return (
    typeof inner === "object" &&
    inner !== null &&
    typeof (inner as { tag?: unknown }).tag === "string" &&
    "payload" in inner &&
    "meta" in inner
  );
}

function hostKindToByte(kind: HostHandleKind): number {
  switch (kind) {
    case "object":
      return HOST_KIND_OBJECT;
    case "array":
      return HOST_KIND_ARRAY;
    case "opaque":
      return HOST_KIND_OPAQUE;
    case "proc":
      return HOST_KIND_PROC;
  }
}

function byteToHostKind(byte: number): HostHandleKind {
  switch (byte) {
    case HOST_KIND_OBJECT:
      return "object";
    case HOST_KIND_ARRAY:
      return "array";
    case HOST_KIND_OPAQUE:
      return "opaque";
    case HOST_KIND_PROC:
      return "proc";
    default:
      throw new WireTapeError("INVALID_HOST_HANDLE_KIND", `wire tape: unknown host handle kind ${byte}`);
  }
}

// ---------------------------------------------------------------------------
// Growable binary writer
// ---------------------------------------------------------------------------

class ByteWriter {
  buf: Uint8Array;
  view: DataView;
  len = 0;

  constructor(initialCapacity = 128) {
    this.buf = new Uint8Array(initialCapacity);
    this.view = new DataView(this.buf.buffer);
  }

  private ensure(extra: number): void {
    const needed = this.len + extra;
    if (needed <= this.buf.byteLength) return;
    let cap = this.buf.byteLength;
    while (cap < needed) {
      cap = cap < 1024 ? cap * 2 : Math.ceil(cap * 1.5);
    }
    const next = new Uint8Array(cap);
    next.set(this.buf.subarray(0, this.len), 0);
    this.buf = next;
    this.view = new DataView(this.buf.buffer);
  }

  writeU8(b: number): void {
    this.ensure(1);
    this.buf[this.len++] = b & 0xff;
  }

  writeBytes(bytes: Uint8Array): void {
    this.ensure(bytes.byteLength);
    this.buf.set(bytes, this.len);
    this.len += bytes.byteLength;
  }

  writeF64LE(v: number): void {
    this.ensure(8);
    this.view.setFloat64(this.len, v, true);
    this.len += 8;
  }

  writeVaruint(v: number): void {
    if (!Number.isInteger(v) || v < 0 || v > 0xffff_ffff) {
      throw new WireTapeError("INVALID_VARINT", `wire tape: varuint out of range: ${v}`);
    }
    let x = v >>> 0;
    this.ensure(5);
    while (x >= 0x80) {
      this.buf[this.len++] = (x & 0x7f) | 0x80;
      x >>>= 7;
    }
    this.buf[this.len++] = x;
  }

  writeVarsint64(n: number | bigint): void {
    // Fast path for 31-bit signed integers (avoids BigInt allocation on hot numeric paths).
    if (typeof n === "number" && n >= -0x4000_0000 && n <= 0x3fff_ffff) {
      let zz = ((n << 1) ^ (n >> 31)) >>> 0;
      this.ensure(5);
      while (zz >= 0x80) {
        this.buf[this.len++] = (zz & 0x7f) | 0x80;
        zz >>>= 7;
      }
      this.buf[this.len++] = zz;
      return;
    }
    const bn = typeof n === "bigint" ? n : BigInt(Math.trunc(n));
    // ZigZag for signed 64-bit integer: (bn << 1n) ^ (bn >> 63n), masked to u64.
    let zz = ((bn << 1n) ^ (bn >> 63n)) & 0xffff_ffff_ffff_ffffn;
    this.ensure(10);
    while (zz >= 0x80n) {
      this.buf[this.len++] = Number(zz & 0x7fn) | 0x80;
      zz >>= 7n;
    }
    this.buf[this.len++] = Number(zz);
  }

  subarray(): Uint8Array {
    return this.buf.subarray(0, this.len);
  }
}

// ---------------------------------------------------------------------------
// Encoder
// ---------------------------------------------------------------------------

class TapeEncoder {
  private readonly strings: Uint8Array[] = [];
  private readonly stringIndex = new Map<string, number>();
  private readonly body = new ByteWriter(128);
  private readonly cycleIds = new Map<object, number>();
  private readonly emittedCycles = new Set<object>();
  private readonly opts: EncodeWireTapeOptions;

  constructor(opts: EncodeWireTapeOptions = {}) {
    this.opts = opts;
  }

  private internStr(s: string): number {
    const existing = this.stringIndex.get(s);
    if (existing !== undefined) return existing;
    const idx = this.strings.length;
    this.strings.push(textEncoder.encode(s));
    this.stringIndex.set(s, idx);
    return idx;
  }

  prescan(root: unknown): void {
    const active = new Set<object>();
    const visited = new Set<object>();
    let nextCycleId = 0;

    const visit = (val: unknown, depth: number): void => {
      if (depth > MAX_TAPE_DEPTH) {
        throw new WireTapeError("DEPTH_LIMIT_EXCEEDED", `wire tape: nesting depth exceeded ${MAX_TAPE_DEPTH}`);
      }
      if (val === null || val === undefined || typeof val !== "object") return;

      if (val instanceof APair) {
        const spine: APair<any, any>[] = [];
        let cur: unknown = val;
        while (cur instanceof APair) {
          if (active.has(cur)) {
            if (!this.cycleIds.has(cur)) {
              this.cycleIds.set(cur, nextCycleId++);
            }
            break;
          }
          if (visited.has(cur)) break;
          active.add(cur);
          spine.push(cur);
          visit(cur.car, depth + 1);
          cur = cur.cdr;
        }
        if (!(cur instanceof APair)) {
          visit(cur, depth + 1);
        }
        for (const node of spine) {
          active.delete(node);
          visited.add(node);
        }
        return;
      }

      if (val instanceof AVector) {
        if (active.has(val)) {
          if (!this.cycleIds.has(val)) this.cycleIds.set(val, nextCycleId++);
          return;
        }
        if (visited.has(val)) return;
        active.add(val);
        for (const elem of val.__vector__) {
          visit(elem, depth + 1);
        }
        active.delete(val);
        visited.add(val);
        return;
      }

      if (val instanceof ADict) {
        if (active.has(val)) {
          if (!this.cycleIds.has(val)) this.cycleIds.set(val, nextCycleId++);
          return;
        }
        if (visited.has(val)) return;
        active.add(val);
        for (const key of val.keys()) {
          visit(val.get(key), depth + 1);
        }
        active.delete(val);
        visited.add(val);
        return;
      }

      if (Array.isArray(val)) {
        if (active.has(val)) {
          if (!this.cycleIds.has(val)) this.cycleIds.set(val, nextCycleId++);
          return;
        }
        if (visited.has(val)) return;
        active.add(val);
        for (const elem of val) {
          visit(elem, depth + 1);
        }
        active.delete(val);
        visited.add(val);
        return;
      }

      if (
        val instanceof ANil ||
        val instanceof AVoid ||
        val instanceof ABool ||
        val instanceof AExact ||
        val instanceof AInexact ||
        val instanceof ACharacter ||
        val instanceof AString ||
        val instanceof ASymbol ||
        val instanceof ABytevector ||
        val instanceof Uint8Array ||
        val instanceof R7RSError ||
        isHostHandleWire(val) ||
        isSchemeCallableTapeWire(val) ||
        isWireTapeExtWrap(val) ||
        isMintedValueExtension(val) ||
        isWireExtendedValue(val) ||
        getFacadeRecord(val) !== undefined
      ) {
        return;
      }

      if (isPlainObject(val)) {
        if (active.has(val)) {
          if (!this.cycleIds.has(val)) this.cycleIds.set(val, nextCycleId++);
          return;
        }
        if (visited.has(val)) return;
        active.add(val);
        for (const key of Object.keys(val)) {
          visit((val as Record<string, unknown>)[key], depth + 1);
        }
        active.delete(val);
        visited.add(val);
      }
    };

    visit(root, 0);
  }

  encodeNode(value: unknown, depth: number): void {
    if (depth > MAX_TAPE_DEPTH) {
      throw new WireTapeError("DEPTH_LIMIT_EXCEEDED", `wire tape: nesting depth exceeded ${MAX_TAPE_DEPTH}`);
    }

    // Check cycle markers for container objects first.
    if (typeof value === "object" && value !== null) {
      const cid = this.cycleIds.get(value);
      if (cid !== undefined) {
        if (this.emittedCycles.has(value)) {
          this.body.writeU8(TAG_CYCLE_REF);
          this.body.writeVaruint(cid);
          return;
        }
        this.emittedCycles.add(value);
        this.body.writeU8(TAG_CYCLE_DEF);
        this.body.writeVaruint(cid);
      }
    }

    // Extension wrappers (must be checked before base AValue subclasses because facades extend AValue).
    if (isWireTapeExtWrap(value)) {
      const { tag, payload, meta } = value.__wireExt;
      this.body.writeU8(TAG_EXT_WRAP);
      this.body.writeVaruint(this.internStr(tag));
      this.encodeNode(payload, depth + 1);
      this.encodeNode(meta, depth + 1);
      return;
    }
    if (isMintedValueExtension(value)) {
      const { tag, baseValue, meta } = value.__arrivalExt;
      const extDef = this.opts.extensionsByName?.get(tag);
      const encodedMeta = extDef ? extDef.sigmaCodec.encode(meta) : meta;
      this.body.writeU8(TAG_EXT_WRAP);
      this.body.writeVaruint(this.internStr(tag));
      this.encodeNode(baseValue, depth + 1);
      this.encodeNode(encodedMeta, depth + 1);
      return;
    }
    const facadeRec = getFacadeRecord(value);
    if (facadeRec) {
      this.body.writeU8(TAG_EXT_WRAP);
      this.body.writeVaruint(this.internStr(facadeRec.ext.name));
      this.encodeNode(facadeRec.baseValue, depth + 1);
      this.encodeNode(facadeRec.ext.sigmaCodec.encode(facadeRec.meta), depth + 1);
      return;
    }
    if (isWireExtendedValue(value)) {
      this.body.writeU8(TAG_EXT_WRAP);
      this.body.writeVaruint(this.internStr(value.ext.typeName));
      this.encodeNode(value.value, depth + 1);
      this.encodeNode(value.ext.payload, depth + 1);
      return;
    }

    // Primitives & AValue instances
    if (value === null || value instanceof ANil) {
      this.body.writeU8(TAG_NIL);
      return;
    }
    if (value === undefined || value instanceof AVoid) {
      this.body.writeU8(TAG_VOID);
      return;
    }
    if (typeof value === "boolean") {
      this.body.writeU8(value ? TAG_BOOL_TRUE : TAG_BOOL_FALSE);
      return;
    }
    if (value instanceof ABool) {
      this.body.writeU8(value.value ? TAG_BOOL_TRUE : TAG_BOOL_FALSE);
      return;
    }
    if (value instanceof AExact) {
      if (value.denom === 1) {
        this.body.writeU8(TAG_EXACT_I64);
        this.body.writeVarsint64(value.num);
      } else {
        this.body.writeU8(TAG_EXACT_RAT);
        this.body.writeVarsint64(value.num);
        this.body.writeVarsint64(value.denom);
      }
      return;
    }
    if (value instanceof AInexact) {
      this.body.writeU8(TAG_INEXACT_F64);
      this.body.writeF64LE(value.real);
      return;
    }
    if (typeof value === "number") {
      // Preserve -0.0, non-integers, NaN, and ±Inf as INEXACT_F64; safe integers as EXACT_I64.
      if (Number.isSafeInteger(value) && !Object.is(value, -0)) {
        this.body.writeU8(TAG_EXACT_I64);
        this.body.writeVarsint64(value);
      } else {
        this.body.writeU8(TAG_INEXACT_F64);
        this.body.writeF64LE(value);
      }
      return;
    }
    if (value instanceof ACharacter) {
      const cp = value.__char__.codePointAt(0) ?? 0;
      this.body.writeU8(TAG_CHAR);
      this.body.writeVaruint(cp);
      return;
    }
    if (typeof value === "string") {
      this.body.writeU8(TAG_STRING);
      this.body.writeVaruint(this.internStr(value));
      return;
    }
    if (value instanceof AString) {
      this.body.writeU8(TAG_STRING);
      this.body.writeVaruint(this.internStr(value.__string__));
      return;
    }
    if (value instanceof AKeywordSymbol) {
      const raw = typeof value.__name__ === "string" ? value.__name__ : String(value.valueOf());
      const bare = raw.startsWith(":") ? raw.slice(1) : raw;
      this.body.writeU8(TAG_KEYWORD);
      this.body.writeVaruint(this.internStr(bare));
      return;
    }
    if (value instanceof ASymbol) {
      const raw = typeof value.__name__ === "string" ? value.__name__ : (value.__name__.description ?? "");
      this.body.writeU8(TAG_SYMBOL);
      this.body.writeVaruint(this.internStr(raw));
      return;
    }
    if (value instanceof ABytevector) {
      this.body.writeU8(TAG_BYTEVECTOR);
      this.body.writeVaruint(value.__bytevector__.byteLength);
      this.body.writeBytes(value.__bytevector__);
      return;
    }
    if (value instanceof Uint8Array) {
      this.body.writeU8(TAG_BYTEVECTOR);
      this.body.writeVaruint(value.byteLength);
      this.body.writeBytes(value);
      return;
    }
    if (value instanceof APair) {
      const items: unknown[] = [value.car];
      let tail: unknown = value.cdr;
      while (tail instanceof APair && !this.cycleIds.has(tail)) {
        items.push(tail.car);
        tail = tail.cdr;
      }
      if (tail instanceof ANil || tail === null) {
        this.body.writeU8(TAG_PROPER_LIST);
        this.body.writeVaruint(items.length);
        for (const item of items) {
          this.encodeNode(item, depth + 1);
        }
      } else {
        this.body.writeU8(TAG_IMPROPER_LIST);
        this.body.writeVaruint(items.length);
        for (const item of items) {
          this.encodeNode(item, depth + 1);
        }
        this.encodeNode(tail, depth + 1);
      }
      return;
    }
    if (value instanceof AVector) {
      const flags = value.evalElements ? VECTOR_FLAG_EVAL_ELEMENTS : 0;
      this.body.writeU8(TAG_VECTOR);
      this.body.writeVaruint(value.__vector__.length);
      this.body.writeVaruint(flags);
      for (const elem of value.__vector__) {
        this.encodeNode(elem, depth + 1);
      }
      return;
    }
    if (value instanceof ADict) {
      const keys = value.keys();
      this.body.writeU8(TAG_DICT);
      this.body.writeVaruint(keys.length);
      for (const k of keys) {
        this.body.writeVaruint(this.internStr(k));
        this.encodeNode(value.get(k), depth + 1);
      }
      return;
    }
    if (value instanceof R7RSError) {
      const maybeCode = (value as { code?: unknown }).code;
      const code = typeof maybeCode === "string" ? maybeCode : "";
      this.body.writeU8(TAG_R7RS_ERROR);
      this.body.writeVaruint(this.internStr(code));
      this.body.writeVaruint(this.internStr(value.message));
      this.body.writeVaruint(value.irritants.length);
      for (const irr of value.irritants) {
        this.encodeNode(irr, depth + 1);
      }
      return;
    }
    if (isHostHandleWire(value)) {
      const h = value.__hostHandle as HostHandleTapePayload;
      this.writeHostHandle(h.realmId, h.handleId, h.originId, h.kind, Boolean(h.isPlainDict));
      return;
    }
    if (isSchemeCallableTapeWire(value)) {
      this.body.writeU8(TAG_SCHEME_CALLABLE);
      this.body.writeVaruint(value.__schemeCallable);
      this.body.writeVaruint(value.__schemeCallableGen ?? 0);
      return;
    }
    if (typeof value === "function") {
      const callableRef = this.opts.getSchemeCallable?.(value);
      if (callableRef) {
        this.body.writeU8(TAG_SCHEME_CALLABLE);
        this.body.writeVaruint(callableRef.exportId);
        this.body.writeVaruint(callableRef.gen);
        return;
      }
      if (this.opts.slab) {
        const h = this.opts.slab.intern(value, "proc");
        this.writeHostHandle(h.realmId, h.handleId, h.originId, h.kind, false);
        return;
      }
      this.body.writeU8(TAG_NIL);
      return;
    }
    if (Array.isArray(value)) {
      this.body.writeU8(TAG_VECTOR);
      this.body.writeVaruint(value.length);
      this.body.writeVaruint(VECTOR_FLAG_BORROWED_JS_ARRAY);
      for (const elem of value) {
        this.encodeNode(elem, depth + 1);
      }
      return;
    }
    if (typeof value === "object" && value !== null) {
      if (isPlainObject(value)) {
        const keys = Object.keys(value);
        this.body.writeU8(TAG_DICT);
        this.body.writeVaruint(keys.length);
        const rec = value as Record<string, unknown>;
        for (const k of keys) {
          this.body.writeVaruint(this.internStr(k));
          this.encodeNode(rec[k], depth + 1);
        }
        return;
      }
      if (this.opts.slab) {
        const h = this.opts.slab.intern(value, "object");
        this.writeHostHandle(h.realmId, h.handleId, h.originId, h.kind, false);
        return;
      }
    }
    this.body.writeU8(TAG_NIL);
  }

  private writeHostHandle(
    realmId: number,
    handleId: number,
    originId: number,
    kind: HostHandleKind,
    isPlainDict: boolean,
  ): void {
    this.body.writeU8(TAG_HOST_HANDLE);
    this.body.writeVaruint(realmId);
    this.body.writeVaruint(handleId);
    this.body.writeVaruint(originId);
    this.body.writeU8(hostKindToByte(kind));
    this.body.writeU8(isPlainDict ? 1 : 0);
  }

  finish(): Uint8Array {
    let headerSize = 6 + 5;
    for (const s of this.strings) {
      headerSize += 5 + s.byteLength;
    }
    const out = new ByteWriter(headerSize + this.body.len);
    out.writeBytes(WIRE_TAPE_MAGIC);
    out.writeU8(WIRE_TAPE_VERSION);
    out.writeU8(0); // flags
    out.writeVaruint(this.strings.length);
    for (const s of this.strings) {
      out.writeVaruint(s.byteLength);
      out.writeBytes(s);
    }
    out.writeBytes(this.body.subarray());
    // Return an owned, exact-sized Uint8Array whose `.buffer` is safe for zero-copy postMessage transfer.
    return out.buf.slice(0, out.len);
  }
}

/**
 * Encode any Scheme `AValue` or plain JS value into an `ArrivalWireTape v1` binary buffer.
 * The returned `Uint8Array` owns its exact-sized `ArrayBuffer` (eligible for zero-copy Worker transfer).
 */
export function encodeWireTape(value: unknown, opts?: EncodeWireTapeOptions): Uint8Array {
  const enc = new TapeEncoder(opts);
  enc.prescan(value);
  enc.encodeNode(value, 0);
  return enc.finish();
}

// ---------------------------------------------------------------------------
// Decoder
// ---------------------------------------------------------------------------

class TapeDecoder {
  private readonly bytes: Uint8Array;
  private readonly view: DataView;
  private pos = 0;
  private readonly strings: string[] = [];
  private readonly cycles = new Map<number, unknown>();
  private boxed: boolean;
  private readonly opts: DecodeWireTapeOptions;

  constructor(bytes: Uint8Array, opts: DecodeWireTapeOptions = {}) {
    this.bytes = bytes;
    this.view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    this.opts = opts;
    this.boxed = opts.boxed ?? true;

    if (bytes.byteLength < 6) {
      throw new WireTapeError("UNEXPECTED_EOF", "wire tape: buffer shorter than 6-byte header");
    }
    if (
      bytes[0] !== WIRE_TAPE_MAGIC[0] ||
      bytes[1] !== WIRE_TAPE_MAGIC[1] ||
      bytes[2] !== WIRE_TAPE_MAGIC[2] ||
      bytes[3] !== WIRE_TAPE_MAGIC[3]
    ) {
      throw new WireTapeError("INVALID_MAGIC", "wire tape: invalid magic header (expected AWT1)");
    }
    const version = bytes[4]!;
    if (version !== WIRE_TAPE_VERSION) {
      throw new WireTapeError(
        "UNSUPPORTED_VERSION",
        `wire tape: unsupported version ${version} (expected ${WIRE_TAPE_VERSION})`,
      );
    }
    this.pos = 6; // byte 5 is flags

    const strCount = this.readVaruint();
    if (strCount > this.bytes.byteLength - this.pos) {
      throw new WireTapeError("UNEXPECTED_EOF", "wire tape: string table count exceeds remaining bytes");
    }
    for (let i = 0; i < strCount; i++) {
      const len = this.readVaruint();
      const slice = this.readSlice(len);
      try {
        this.strings.push(textDecoder.decode(slice));
      } catch {
        throw new WireTapeError("INVALID_UTF8", "wire tape: invalid UTF-8 in string table");
      }
    }
  }

  private readU8(): number {
    if (this.pos >= this.bytes.byteLength) {
      throw new WireTapeError("UNEXPECTED_EOF", "wire tape: unexpected end of buffer");
    }
    return this.bytes[this.pos++]!;
  }

  private readSlice(len: number): Uint8Array {
    if (len < 0 || this.pos + len > this.bytes.byteLength) {
      throw new WireTapeError("UNEXPECTED_EOF", "wire tape: unexpected end of buffer");
    }
    const slice = this.bytes.subarray(this.pos, this.pos + len);
    this.pos += len;
    return slice;
  }

  private readF64LE(): number {
    if (this.pos + 8 > this.bytes.byteLength) {
      throw new WireTapeError("UNEXPECTED_EOF", "wire tape: unexpected end of buffer reading f64");
    }
    const v = this.view.getFloat64(this.pos, true);
    this.pos += 8;
    return v;
  }

  private readVaruint(): number {
    let result = 0;
    let shift = 0;
    for (let i = 0; i < 5; i++) {
      const b = this.readU8();
      if (shift === 28 && (b & 0xf0) !== 0) {
        throw new WireTapeError("INVALID_VARINT", "wire tape: u32 varint overflow");
      }
      result = (result | ((b & 0x7f) << shift)) >>> 0;
      if ((b & 0x80) === 0) {
        return result;
      }
      shift += 7;
    }
    throw new WireTapeError("INVALID_VARINT", "wire tape: malformed u32 varint");
  }

  private readVarsint64(): number {
    let zz = 0n;
    let shift = 0n;
    for (let i = 0; i < 10; i++) {
      const b = this.readU8();
      if (shift === 63n && b > 1) {
        throw new WireTapeError("INVALID_VARINT", "wire tape: i64 varint overflow");
      }
      zz |= BigInt(b & 0x7f) << shift;
      if ((b & 0x80) === 0) {
        const signed = (zz >> 1n) ^ -(zz & 1n);
        const asNum = Number(signed);
        if (!Number.isSafeInteger(asNum)) {
          throw new WireTapeError("INVALID_EXACT", `wire tape: exact integer ${signed} outside safe range`);
        }
        return asNum;
      }
      shift += 7n;
    }
    throw new WireTapeError("INVALID_VARINT", "wire tape: malformed i64 varint");
  }

  private getStr(idx: number): string {
    if (idx < 0 || idx >= this.strings.length) {
      throw new WireTapeError("INVALID_STRING_INDEX", `wire tape: string index ${idx} out of bounds`);
    }
    return this.strings[idx]!;
  }

  decodeRoot(): unknown {
    const val = this.decodeNode(0, undefined);
    if (this.pos < this.bytes.byteLength) {
      throw new WireTapeError(
        "TRAILING_BYTES",
        `wire tape: ${this.bytes.byteLength - this.pos} trailing unread byte(s)`,
      );
    }
    return val;
  }

  private decodeNode(depth: number, pendingCycleId: number | undefined): unknown {
    if (depth > MAX_TAPE_DEPTH) {
      throw new WireTapeError("DEPTH_LIMIT_EXCEEDED", `wire tape: nesting depth exceeded ${MAX_TAPE_DEPTH}`);
    }
    const tag = this.readU8();
    switch (tag) {
      case TAG_NIL:
        return this.boxed ? nil : null;
      case TAG_VOID:
        return this.boxed ? theVoid : undefined;
      case TAG_BOOL_FALSE:
        return this.boxed ? schemeFalse : false;
      case TAG_BOOL_TRUE:
        return this.boxed ? schemeTrue : true;
      case TAG_EXACT_I64: {
        const n = this.readVarsint64();
        return this.boxed ? new AExact(n, 1) : n;
      }
      case TAG_EXACT_RAT: {
        const num = this.readVarsint64();
        const den = this.readVarsint64();
        if (den === 0) {
          throw new WireTapeError("INVALID_EXACT", "wire tape: rational denominator is zero");
        }
        return this.boxed ? new AExact(num, den) : num / den;
      }
      case TAG_INEXACT_F64: {
        const f = this.readF64LE();
        return this.boxed ? new AInexact(f) : f;
      }
      case TAG_CHAR: {
        const cp = this.readVaruint();
        if (cp > 0x10_ffff || (cp >= 0xd800 && cp <= 0xdfff)) {
          throw new WireTapeError("INVALID_CHAR", `wire tape: invalid Unicode scalar value 0x${cp.toString(16)}`);
        }
        const ch = String.fromCodePoint(cp);
        return this.boxed ? new ACharacter(ch) : ch;
      }
      case TAG_STRING: {
        const s = this.getStr(this.readVaruint());
        return this.boxed ? new AString(s) : s;
      }
      case TAG_SYMBOL: {
        const s = this.getStr(this.readVaruint());
        return this.boxed ? new ASymbol(s, undefined, true, true) : s;
      }
      case TAG_KEYWORD: {
        const s = this.getStr(this.readVaruint());
        return this.boxed ? new AKeywordSymbol(`:${s}`) : `:${s}`;
      }
      case TAG_BYTEVECTOR: {
        const len = this.readVaruint();
        const copy = this.readSlice(len).slice();
        return this.boxed ? new ABytevector(copy) : copy;
      }
      case TAG_PROPER_LIST: {
        const len = this.readVaruint();
        if (len > this.bytes.byteLength - this.pos) {
          throw new WireTapeError("UNEXPECTED_EOF", "wire tape: list length exceeds remaining bytes");
        }
        if (len === 0) {
          const empty = this.boxed ? nil : [];
          if (pendingCycleId !== undefined) this.cycles.set(pendingCycleId, empty);
          return empty;
        }
        if (!this.boxed) {
          const arr: unknown[] = [];
          if (pendingCycleId !== undefined) this.cycles.set(pendingCycleId, arr);
          for (let i = 0; i < len; i++) {
            arr.push(this.decodeNode(depth + 1, undefined));
          }
          return arr;
        }
        const head = new APair<SchemeValue, SchemeValue>(nil, nil);
        if (pendingCycleId !== undefined) this.cycles.set(pendingCycleId, head);
        const first = this.decodeNode(depth + 1, undefined) as SchemeValue;
        __tieKnot(head, "car", first);
        let cur = head;
        for (let i = 1; i < len; i++) {
          const next = new APair<SchemeValue, SchemeValue>(nil, nil);
          __tieKnot(cur, "cdr", next);
          const item = this.decodeNode(depth + 1, undefined) as SchemeValue;
          __tieKnot(next, "car", item);
          cur = next;
        }
        __tieKnot(cur, "cdr", nil);
        return head;
      }
      case TAG_IMPROPER_LIST: {
        const len = this.readVaruint();
        if (len === 0) {
          throw new WireTapeError("INVALID_IMPROPER_LIST", "wire tape: improper list must have len >= 1");
        }
        if (len > this.bytes.byteLength - this.pos) {
          throw new WireTapeError("UNEXPECTED_EOF", "wire tape: improper list length exceeds remaining bytes");
        }
        const head = new APair<SchemeValue, SchemeValue>(nil, nil);
        if (pendingCycleId !== undefined) this.cycles.set(pendingCycleId, head);
        const first = this.decodeNode(depth + 1, undefined) as SchemeValue;
        __tieKnot(head, "car", first);
        let cur = head;
        for (let i = 1; i < len; i++) {
          const next = new APair<SchemeValue, SchemeValue>(nil, nil);
          __tieKnot(cur, "cdr", next);
          const item = this.decodeNode(depth + 1, undefined) as SchemeValue;
          __tieKnot(next, "car", item);
          cur = next;
        }
        const tail = this.decodeNode(depth + 1, undefined) as SchemeValue;
        __tieKnot(cur, "cdr", tail);
        return head;
      }
      case TAG_VECTOR: {
        const len = this.readVaruint();
        const flags = this.readVaruint();
        if (len > this.bytes.byteLength - this.pos) {
          throw new WireTapeError("UNEXPECTED_EOF", "wire tape: vector length exceeds remaining bytes");
        }
        const arr: SchemeValue[] = [];
        if (this.boxed) {
          const vec = new AVector(arr);
          if ((flags & VECTOR_FLAG_EVAL_ELEMENTS) !== 0) {
            vec.evalElements = true;
          }
          if (pendingCycleId !== undefined) this.cycles.set(pendingCycleId, vec);
          for (let i = 0; i < len; i++) {
            arr.push(this.decodeNode(depth + 1, undefined) as SchemeValue);
          }
          return vec;
        }
        if (pendingCycleId !== undefined) this.cycles.set(pendingCycleId, arr);
        for (let i = 0; i < len; i++) {
          arr.push(this.decodeNode(depth + 1, undefined) as SchemeValue);
        }
        return arr;
      }
      case TAG_DICT: {
        const len = this.readVaruint();
        if (len > this.bytes.byteLength - this.pos) {
          throw new WireTapeError("UNEXPECTED_EOF", "wire tape: dict length exceeds remaining bytes");
        }
        if (!this.boxed) {
          const out: Record<string, unknown> = {};
          if (pendingCycleId !== undefined) this.cycles.set(pendingCycleId, out);
          for (let i = 0; i < len; i++) {
            const key = this.getStr(this.readVaruint());
            const val = this.decodeNode(depth + 1, undefined);
            Object.defineProperty(out, key, {
              value: val,
              enumerable: true,
              writable: true,
              configurable: true,
            });
          }
          return out;
        }
        const deduped = new Map<string, readonly [DictKey, SchemeValue]>();
        for (let i = 0; i < len; i++) {
          const keyStr = this.getStr(this.readVaruint());
          const val = this.decodeNode(depth + 1, undefined) as SchemeValue;
          const dictKey: DictKey =
            keyStr.length === 0 || keyStr.startsWith(":")
              ? new AString(keyStr)
              : new AKeywordSymbol(`:${keyStr}`);
          deduped.set(keyStr, [dictKey, val]);
        }
        const dict = new ADict([...deduped.values()]);
        if (pendingCycleId !== undefined) this.cycles.set(pendingCycleId, dict);
        return dict;
      }
      case TAG_HOST_HANDLE: {
        const realmId = this.readVaruint();
        const handleId = this.readVaruint();
        const originId = this.readVaruint();
        const kind = byteToHostKind(this.readU8());
        const isPlainDict = this.readU8() !== 0;
        if (this.opts.slab && this.opts.slab.realmId === realmId && this.opts.slab.has(handleId)) {
          return this.opts.slab.resolve(handleId);
        }
        const wire: HostHandleWire = {
          __hostHandle: {
            realmId,
            handleId,
            originId,
            kind,
            ...(isPlainDict ? { isPlainDict: true } : {}),
          } as HostHandlePayload,
        };
        return wire;
      }
      case TAG_SCHEME_CALLABLE: {
        const exportId = this.readVaruint();
        const gen = this.readVaruint();
        if (this.opts.wrapSchemeCallable) {
          return this.opts.wrapSchemeCallable(exportId, gen);
        }
        const wire: SchemeCallableTapeWire = {
          __schemeCallable: exportId,
          __schemeCallableGen: gen,
        };
        return wire;
      }
      case TAG_R7RS_ERROR: {
        const code = this.getStr(this.readVaruint());
        const msg = this.getStr(this.readVaruint());
        const irrLen = this.readVaruint();
        if (irrLen > this.bytes.byteLength - this.pos) {
          throw new WireTapeError("UNEXPECTED_EOF", "wire tape: error irritants length exceeds remaining bytes");
        }
        const irritants: unknown[] = [];
        for (let i = 0; i < irrLen; i++) {
          irritants.push(this.decodeNode(depth + 1, undefined));
        }
        const err = new R7RSError(msg, ...irritants);
        if (code.length > 0) {
          (err as { code?: string }).code = code;
        }
        return err;
      }
      case TAG_EXT_WRAP: {
        const tagStr = this.getStr(this.readVaruint());
        const extDef = this.opts.extensionsByName?.get(tagStr);
        if (extDef) {
          const prevBoxed = this.boxed;
          this.boxed = false;
          try {
            const payload = this.decodeNode(depth + 1, undefined);
            const meta = this.decodeNode(depth + 1, undefined);
            return extDef.materialize(payload, meta);
          } finally {
            this.boxed = prevBoxed;
          }
        }
        const payload = this.decodeNode(depth + 1, undefined);
        const meta = this.decodeNode(depth + 1, undefined);
        const wrapped: WireTapeExtWrap = { __wireExt: { tag: tagStr, payload, meta } };
        return wrapped;
      }
      case TAG_CYCLE_DEF: {
        const cid = this.readVaruint();
        return this.decodeNode(depth + 1, cid);
      }
      case TAG_CYCLE_REF: {
        const cid = this.readVaruint();
        if (!this.cycles.has(cid)) {
          throw new WireTapeError("INVALID_CYCLE_REF", `wire tape: unresolved cycle reference #${cid}#`);
        }
        return this.cycles.get(cid);
      }
      default:
        throw new WireTapeError("INVALID_TAG", `wire tape: unknown value tag 0x${tag.toString(16)}`);
    }
  }
}

/**
 * Decode an `ArrivalWireTape v1` binary buffer into lossless `AValue`s (default `boxed: true`)
 * or plain JS values (`boxed: false`).
 */
export function decodeWireTape(bytes: Uint8Array, opts?: DecodeWireTapeOptions): unknown {
  const dec = new TapeDecoder(bytes, opts);
  return dec.decodeRoot();
}
