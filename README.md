# Arrival

[![CI](https://github.com/here-build/arrival/actions/workflows/ci.yml/badge.svg)](https://github.com/here-build/arrival/actions/workflows/ci.yml)

**A sandboxed R7RS-subset Scheme for LLM agents that need to compute, not just call tools.**

![Elegant weapons, for a more civilized age.](./assets/xkcd-297-lisp-cycles.png)

Lisp was born in 1958 for AI research — the first language built _for_ AI. arrival is a
Lisp dialect built for AI _as the user_: the agent writes the programs.

This repository is the public home of the `@here.build/arrival*` family, published by
[here.build](https://here.build). `@here.build/arrival-env` lives in this repository.
Shared floor packages (`@here.build/tsconfig`, `collections`, `editor-theme`, …) live in
[here-build/commons](https://github.com/here-build/commons).

Agents are good at intent and bad at materialization. Arrival is a faithful R7RS sandbox
without `set!` or `call/cc`, so the executed output is predictable. Syntax is extended toward
Clojure, Racket, and Common Lisp only where R7RS is silent; attempts to violate the spec get a
classified diagnostic that names the intended form. The interpreter is a Rust engine compiled
to WebAssembly ([`crates/`](./crates)); JavaScript hosts capabilities and IO at the membrane.
Language, `exec` API, and capabilities: [`packages/arrival`](./packages/arrival/README.md).

## Install

From npm (interpreter):

```bash
npm install @here.build/arrival
```

```typescript
import { exec } from "@here.build/arrival";
const [result] = await exec(`(filter (lambda (x) (> x 5)) (list 1 3 7 9 2))`);
// [7, 9]
```

CLI:

```bash
npx @here.build/arrival-cli --help
# or: npm install -g @here.build/arrival-cli   # installs the `arrival` bin
```

From this repository (Node `>=22`, pnpm `10.3.0`):

```bash
git clone --recurse-submodules https://github.com/here-build/arrival.git
cd arrival
pnpm install
pnpm build
pnpm test
```

`--recurse-submodules` is required for the Chibi-scheme R7RS conformance corpus
(`packages/arrival/vendor/chibi-scheme`, gitlink-pinned to a chibi SHA). `pnpm install`
sparse-checkouts that working tree to `tests/r7rs-tests.scm` and `lib/srfi/1/test.sld`.
A clone without the submodule still builds; those tests skip.

## Documentation

The Starlight site lives in [`docs/site`](./docs/site/README.md). `pnpm docs:dev` serves it
locally; pushing `main` publishes [here-build.github.io/arrival](https://here-build.github.io/arrival/).
Package documents stay next to the code and are mounted into the site at build time.
Editorial notes live in [`docs/site-draft`](./docs/site-draft/README.md).

## Packages

All names are `@here.build/<dir>`.

**Language**

- [`arrival`](./packages/arrival/README.md) — interpreter, capability environments, JS membrane. MIT
- [`arrival-cli`](./packages/arrival-cli/README.md) — `arrival run`, REPL, `arrival check`. MIT
- [`arrival-syntax`](./packages/arrival-syntax/README.md) — span-preserving Scheme s-expression forest (`parseSexprs`). MIT
- [`arrival-sugarcoat`](./packages/arrival-sugarcoat/README.md) — reversible Scheme ↔ sugarcoat view. MIT
- [`arrival-modules`](./packages/arrival-modules/README.md) — `(require …)`; yaml/toml/handlebars are optional subpaths. MIT
- [`arrival-env`](./packages/arrival-env/README.md) — `Symbol.toSExpr` / `Symbol.SExpr` protocol, no interpreter. MIT
- [`arrival-serializer`](./packages/arrival-serializer/README.md) — JS → compact s-expressions. MIT
- [`arrival-overridable-lens`](./packages/arrival-overridable-lens/README.md) — static read of `(define/overridable …)`. MIT

**Types / editor**

- [`arrival-lsp`](./packages/arrival-lsp/README.md) — Scheme→TS type lens (not the Language Server Protocol). MIT
- [`arrival-types-bridge`](./packages/arrival-types-bridge/README.md) — virtual-TS emitter the lens (and Mercury) share. MIT
- [`arrival-internals-types-prelude`](./packages/arrival-internals-types-prelude/README.md) — shared `.d.ts` leaves so LSP and mercury do not cycle. MIT
- [`arrival-codemirror`](./packages/arrival-codemirror/README.md) — CodeMirror 6 (Scheme + sugarcoat). MIT

**Analysis**

- [`arrival-provenance`](./packages/arrival-provenance/README.md) — forest, slicer, grounding seal over a finished `EvalTrace`. MIT
- [`arrival-execution-graph`](./packages/arrival-execution-graph/README.md) — React execution graph component (potential plan and live trace progress). MIT
- [`arrival-mercury`](./packages/arrival-mercury/README.md) — lookahead-only Scheme→TS compiler and wireframe builder, backed by the Rust/WASM engine. MIT

**Rust engine (`crates/`)**

The interpreter and its analysis passes are Rust, compiled to WASM by `arrival-engine-wasm`
(the `exec` engine) and `arrival-wasm` (sugarcoat). Workspace crates: `arrival-syntax`,
`arrival-core`, `arrival-sugarcoat`, `arrival-semantic-model`, `arrival-eval`, `arrival-stdlib`,
`arrival-provenance`, `arrival-mercury`.

## Status

0.x. The API surface is still settling. Issues welcome; we are not yet optimizing for external PRs. See [CONTRIBUTING.md](./CONTRIBUTING.md). Security reports: [SECURITY.md](./SECURITY.md). Interpreter ontology: [`packages/arrival/docs/README.md`](./packages/arrival/docs/README.md).

## License

[MIT](./LICENSE.md). Each package's `LICENSE.md` is authoritative.

The interpreter is a fork of [LIPS.js](https://github.com/jcubic/lips) (MIT, Jakub T. Jankiewicz).
The Chibi-scheme vendor tree is BSD-3-Clause (Alex Shinn), tests-only, not in the npm tarball.
The xkcd 297 image is [CC BY-NC 2.5](https://creativecommons.org/licenses/by-nc/2.5/) (image only, not the software).
