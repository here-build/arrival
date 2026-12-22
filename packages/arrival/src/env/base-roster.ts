// BASE_ROSTER — full base capability set for self-hosting vocabulary, hydrated
// directly from the Rust/Wasm capability metadata catalog in C3 linearization order.

import type { EnvCapability } from "../common/capability.js";
import { loadBaseRoster } from "./rust-capability-loader.js";

export const BASE_ROSTER: readonly EnvCapability[] = loadBaseRoster();
