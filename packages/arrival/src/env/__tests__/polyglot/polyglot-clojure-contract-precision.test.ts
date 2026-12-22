// polyglot-clojure Contract.type pins — harvest signatures for HOF stdlib
// completion (mapv/filterv/partial/juxt). Runtime behavior stays in polyglot-clojure.test.ts.

import { describe, expect, it } from "vitest";
import dedent from "dedent";
const polyglotClojure = loadRustCapability("scheme/polyglot-clojure");
import { harvestContracts } from "../../../__tests__/_symbols-harvest.js";
import { signatureOf } from "../../../type-layer/schema-to-ts.js";
import { loadRustCapability } from "../../rust-capability-loader.js";

const norm = (s: string) => s.replaceAll(/\s+/g, " ").trim();

// spec.symbols entries are minted A-values. harvestContracts pulls the AEntity
// contract (kind "define" / "native", plus Contract.type) off each one.
const symbols = harvestContracts(polyglotClojure.spec.symbols ?? {});

function defineDef(name: string) {
  const def = symbols[name];
  if (def === undefined) throw new Error(`polyglot-clojure pack: no symbol named ${name}`);
  if (def.kind !== "define") throw new Error(`polyglot-clojure pack: ${name} is not a define def (got ${def.kind})`);
  return def;
}

describe("scheme/polyglot-clojure Contract.type — mapv/filterv/partial/juxt harvest", () => {
  it("mapv: map list arities → readonly vector", () => {
    expect(norm(signatureOf(defineDef("mapv")))).toBe(
      norm(dedent`
        {
          <T, B>(f: (x: T) => B, xs: List<T>): readonly B[];
          <A, B, R>(f: (a: A, b: B) => R, as: List<A>, bs: List<B>): readonly R[];
          <A, B, C, R>(f: (a: A, b: B, c: C) => R, as: List<A>, bs: List<B>, cs: List<C>): readonly R[];
        }
      `),
    );
  });

  it("filterv: filter guard arms → readonly vector", () => {
    expect(norm(signatureOf(defineDef("filterv")))).toBe(
      norm(dedent`
        {
          <T, S extends T>(p: (x: T) => x is S, xs: List<T>): readonly S[];
          <T>(p: (x: T) => unknown, xs: List<T>): readonly T[];
        }
      `),
    );
  });

  it("partial: always returns a function", () => {
    expect(norm(signatureOf(defineDef("partial")))).toBe(
      norm(dedent`
        {
          <A extends unknown[], R>(f: (...args: A) => R): (...args: A) => R;
          <A, B, R>(f: (a: A, b: B) => R, a: A): (b: B) => R;
          <A, B, C, R>(f: (a: A, b: B, c: C) => R, a: A): (b: B, c: C) => R;
          <A, B, C, R>(f: (a: A, b: B, c: C) => R, a: A, b: B): (c: C) => R;
          <A, B, C, R>(f: (a: A, b: B, c: C) => R, a: A, b: B, c: C): () => R;
          <R>(f: (...args: unknown[]) => R, ...fixed: unknown[]): (...more: unknown[]) => R;
        }
      `),
    );
  });

  it("juxt: fn rest → (...args) => List<…>", () => {
    expect(norm(signatureOf(defineDef("juxt")))).toBe(
      norm(dedent`
        {
          <A extends unknown[], R1>(f1: (...args: A) => R1): (...args: A) => List<R1>;
          <A extends unknown[], R1, R2>(f1: (...args: A) => R1, f2: (...args: A) => R2): (...args: A) => List<R1 | R2>;
          <A extends unknown[], R1, R2, R3>(f1: (...args: A) => R1, f2: (...args: A) => R2, f3: (...args: A) => R3): (...args: A) => List<R1 | R2 | R3>;
          (...fns: ((...args: unknown[]) => unknown)[]): (...args: unknown[]) => List<unknown>;
        }
      `),
    );
  });

  // comp is a CONSTANT define (eq? compose) — no Contract.type channel.
  it("comp: constant alias — no type override (callable false)", () => {
    const def = defineDef("comp");
    expect(def.callable).toBe(false);
    expect(def.type).toBeUndefined();
  });
});

describe("scheme/polyglot-clojure Contract.type — optional collection/dict harvest", () => {
  it("update-in: three-arg shape with unary updater", () => {
    const def = symbols["update-in"];
    if (def === undefined) throw new Error("polyglot-clojure pack: no symbol named update-in");
    expect(norm(signatureOf(def))).toBe(
      norm(dedent`
        {
          (obj: unknown, ks: List<unknown>, f: (cur: unknown) => unknown): unknown;
        }
      `),
    );
  });

  it("zipmap: keys → Record string values", () => {
    expect(norm(signatureOf(defineDef("zipmap")))).toBe(
      norm(dedent`
        {
          <V>(ks: List<string>, vs: List<V>): Record<string, V>;
          <V>(ks: List<unknown>, vs: List<V>): Record<string, V>;
        }
      `),
    );
  });

  it("frequencies: coll → Record string counts", () => {
    expect(norm(signatureOf(defineDef("frequencies")))).toBe(
      norm(dedent`
        {
          <T>(coll: List<T>): Record<string, number>;
          <T>(coll: readonly T[]): Record<string, number>;
        }
      `),
    );
  });

  it("group-by: f + coll → Record of Lists", () => {
    expect(norm(signatureOf(defineDef("group-by")))).toBe(
      norm(dedent`
        {
          <T>(f: (x: T) => unknown, coll: List<T>): Record<string, List<T>>;
          <T>(f: (x: T) => unknown, coll: readonly T[]): Record<string, List<T>>;
        }
      `),
    );
  });

  it("rest: List preserve + tolerant unknown", () => {
    expect(norm(signatureOf(defineDef("rest")))).toBe(
      norm(dedent`
        {
          <T>(xs: List<T>): List<T>;
          (xs: unknown): List<unknown>;
        }
      `),
    );
  });

  it("empty?: multi-carrier domain → boolean", () => {
    expect(norm(signatureOf(defineDef("empty?")))).toBe(
      norm(dedent`
        {
          (xs: List<unknown> | readonly unknown[] | string | Record<string, unknown>): boolean;
        }
      `),
    );
  });
});
