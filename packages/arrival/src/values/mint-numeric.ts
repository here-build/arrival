// mint-numeric.ts — ExactOverflowError teaching door for safe-integer exact overflow.
import { ArrivalError, type ErrorClass } from "../errors.js";

/**
 * The teaching door for crash-on-overflow: an exact result (or an intermediate
 * rational component) left the safe-integer range.
 */
export class ExactOverflowError extends ArrivalError {
  public override readonly name = "ExactOverflowError";
  readonly "arrival/error-category": ErrorClass = "exact-overflow";

  constructor(
    public readonly op: string | undefined,
    public readonly magnitude: string,
  ) {
    super(
      `exact overflow${op ? ` in ${op}` : ""}: ${magnitude} exceeds safe-integer components — ` +
        `use inexact operands (1.0, exact->inexact) if approximation is acceptable`,
    );
  }
}
