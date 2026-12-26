// AInexact — floating-point inexact number (reals only; complex axis omitted, see numbers.ts).
// Safe-integer exact contract: float→exact conversion gates through mintExact (overflow throws).
// AInexact↔AExact and AInexact↔numbers.ts edges are benign runtime cycles (method-body only).
import { AValue, EMPTY_PROVENANCE } from "./AValue.js";
import { schemeCompare } from "../numbers.js";
import { AExact } from "./AExact.js";
import type { SourceLocation } from "../../errors.js";

export class AInexact extends AValue {
  readonly kind = "number" as const;

  readonly real: number;

  constructor(real: number, provenance: ReadonlySet<number> = EMPTY_PROVENANCE, location?: SourceLocation) {
    super(provenance, location);
    this.real = real;
  }

  override valueOf(): number {
    return this.real;
  }

  /** Mirrors the `toJS` rosetta path (reals-only). */
  ["arrival/toJS"](): number {
    return this.real;
  }

  withProvenance(p: ReadonlySet<number>): AInexact {
    return new AInexact(this.real, p, this.location);
  }

  // Scheme inexact form with decimal point; chibi-compatible markers for non-finites.
  override toString(): string {
    if (Object.is(this.real, -0)) return "-0.0";
    if (Number.isInteger(this.real)) {
      return `${this.real}.0`;
    }
    if (Number.isNaN(this.real)) return "+nan.0";
    if (this.real === Infinity) return "+inf.0";
    if (this.real === -Infinity) return "-inf.0";
    return this.real.toString();
  }

  ["arrival/print"](): string {
    return this.toString();
  }

  // R7RS §6.2.6 — every numeric comparison against +nan.0 is #f. Return NaN when
  // either operand is NaN so `=== 0` / `< 0` / `> 0` all correctly fail.
  cmp(other: AInexact): -1 | 0 | 1 | number {
    if (this.real < other.real) return -1;
    if (this.real > other.real) return 1;
    if (this.real === other.real) return 0;
    return Number.NaN;
  }

  equals(other: AInexact): boolean {
    return this.real === other.real;
  }

  // Setoid — inexact ≡ inexact ONLY. Object.is so reflexivity holds for NaN
  // (`(eqv? +nan.0 +nan.0)` ⇒ #t) and ±0 stay distinct.
  ["arrival/tagless-final/equals"](other: unknown): boolean {
    return other instanceof AInexact && Object.is(this.real, other.real);
  }

  // Ord — numeric value via schemeCompare (cross-type; NaN ⇒ #f). Distinct from Setoid's Object.is.
  override ["arrival/tagless-final/lte"](other: unknown): boolean {
    return (other instanceof AExact || other instanceof AInexact) && schemeCompare(this, other) <= 0;
  }

  add(other: AInexact): AInexact {
    return new AInexact(this.real + other.real);
  }
}
