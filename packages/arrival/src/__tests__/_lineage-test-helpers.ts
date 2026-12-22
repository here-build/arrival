/**
 * Shared TEST-ONLY helpers for the static-lineage / provenance suites
 * (golden-prov-*, lineage-*, coercion-soundness).
 *
 * `provOf` is production — exported from `../provenance/lineage`. This file
 * holds only the stamped-value fixture constructors (`sStr`/`sNum`).
 */
import * as z from "../common/scheme-zod/index.js";
import type { AString } from "../values/primitives/AString.js";
import type { AValue } from "../values/primitives/AValue.js";

/** Stamp a single source-id onto a string input (the per-element id carrier). Codec
 *  encode + withProvenance, not a direct AString construction. */
export const sStr = (s: string, p: number): AString => z.string.encode(s).withProvenance(new Set([p]));

/** Stamp a single source-id onto a number input (the scalar arithmetic carrier). Codec
 *  encode canonicalizes to AInexact — matches fromJs's old default for a bare JS number. */
export const sNum = (n: number, p: number): AValue => z.number.encode(n).withProvenance(new Set([p]));
