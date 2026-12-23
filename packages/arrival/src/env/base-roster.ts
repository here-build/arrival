// BASE_ROSTER — full base capability set for self-hosting vocabulary, hydrated
// lazily from the Rust/Wasm capability metadata catalog in C3 linearization order
// so importing `@here.build/arrival` in browsers never touches Wasm before `initArrivalWasm()`.

import type { EnvCapability } from "../common/capability.js";
import { loadBaseRoster } from "./rust-capability-loader.js";

let cachedRoster: readonly EnvCapability[] | undefined;

export function getBaseRoster(): readonly EnvCapability[] {
  return (cachedRoster ??= loadBaseRoster());
}

export const BASE_ROSTER: readonly EnvCapability[] = new Proxy([] as EnvCapability[], {
  get(_target, prop) {
    const roster = getBaseRoster();
    const value = Reflect.get(roster, prop, roster);
    return typeof value === "function" ? value.bind(roster) : value;
  },
  has(_target, prop) {
    return Reflect.has(getBaseRoster(), prop);
  },
  ownKeys() {
    return Reflect.ownKeys(getBaseRoster());
  },
  getOwnPropertyDescriptor(target, prop) {
    if (prop === "length") {
      return Reflect.getOwnPropertyDescriptor(target, prop);
    }
    const desc = Reflect.getOwnPropertyDescriptor(getBaseRoster(), prop);
    return desc === undefined ? undefined : { ...desc, configurable: true };
  },
  getPrototypeOf() {
    return Reflect.getPrototypeOf(getBaseRoster());
  },
});
