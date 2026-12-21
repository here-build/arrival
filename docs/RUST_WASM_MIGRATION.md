# Миграция `inhuman-harness-public` и `inhuman-saas` на Rust/Wasm рантайм `@here.build/arrival` 0.12.0

Пошаговый план перевода обоих репозиториев на `arrival_engine_wasm` (`@here.build/arrival` 0.12.0 и `@here.build/arrival-mercury` 0.12.0) за один вечер (2-3 часа). Все пути, номера строк и сигнатуры сверены с исходниками обоих репозиториев и текущего монорепо `arrival`.

## План по времени

| Этап | Репозиторий | Оценка | Что меняется |
| --- | --- | --- | --- |
| 1. Замена monkey-patch `file-path.ts` | `inhuman-harness-public` | 25 мин | `ValueExtension.define("harness/file-path@1", ...)` вместо мутации `AString.prototype.withProvenance` |
| 2. Проверка `isBorrowedJs` в `diff.ts` | `inhuman-harness-public` | 20 мин | `AJSObject`/`AJSArray` и `isHostHandleWire` вместо duck-type `"source" in value` |
| 3. Фикс утечки `RunContext` в `evaluate.ts` | `inhuman-harness-public` | 15 мин | `disposeRunContext` в `finally` (в `mcp-worker` утечек нет, см. раздел 5) |
| 4. 4-файловый shim `arrival-mercury` | `inhuman-saas` | 45 мин | Реэкспорт `.`, `/product`, `/circuit`, `/type-emit` из `@here.build/arrival-mercury` и проверка 5 потребителей |
| 5. `vite.config.ts`, `SharedWorker` и `workerd` | `inhuman-saas` | 35 мин | `optimizeDeps.exclude`, подключение `@here.build/arrival/client` + `/worker`, проверка `wrangler.toml` |
| 6. Опционально: вероятностный `JevBool` | `inhuman-harness-public` | 25 мин | `ValueExtension.define("jev/boolean@1", ...)` с `confidence`, `alternatives` и `sigmaCodec` |

Итого: 2 часа 20 минут без учета опционального шага 6 (2 часа 45 минут с ним).

> [!IMPORTANT]
> `ValueExtension` экспортируется из подпути `@here.build/arrival/wasm-host` (см. [index.ts](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/wasm-host/index.ts#L17-L32)), а не из корневого barrel `@here.build/arrival`. `AString`, `ABool`, `AJSObject`, `AJSArray` экспортируются из `@here.build/arrival/reflect-internals`.

---

## 1. `file-path.ts`: замена monkey-patch на `ValueExtension.define`

### Почему старый код ломает границу Wasm

Файл `../inhuman-harness-public/packages-runtime/scheme-program/src/file-path.ts` (строки 10-18) перезаписывает `AString.prototype.withProvenance` через `Object.defineProperty` и хранит путь в локальном `WeakMap<AString, string>`. При выполнении в Rust/Wasm (`RustExecSession`) строки живут внутри линейной памяти Wasm и не проходят через `AString.prototype.withProvenance` в JS.

### Before / After diff: `packages-runtime/scheme-program/src/file-path.ts`

```diff
 /**
- * Path stamp on a `read_file` string. Identity-keyed: substring/append mint a
- * new `AString` and drop it. `withProvenance` clones the same box — copy the
- * stamp onto the clone. Not provenance.
+ * Path stamp on a `read_file` string via first-class ValueExtension.
+ * `drop-on-derive` drops the stamp on substring/append inside the Rust/Wasm engine.
  */
 import { AString } from "@here.build/arrival/reflect-internals";
+import {
+  ValueExtension,
+  type MintedValueExtension,
+} from "@here.build/arrival/wasm-host";
 
-const paths = new WeakMap<AString, string>();
+export interface FilePathMeta {
+  readonly path: string;
+}
 
-const originalWithProvenance = AString.prototype.withProvenance;
-Object.defineProperty(AString.prototype, "withProvenance", {
-  value(this: AString, p: ReadonlySet<number>) {
-    const next = originalWithProvenance.call(this, p);
-    const path = paths.get(this);
-    if (path !== undefined && next instanceof AString) paths.set(next, path);
-    return next;
-  },
+export class FilePathString extends AString {
+  readonly meta: FilePathMeta;
+
+  constructor(value: string, meta: FilePathMeta) {
+    super(value);
+    this.meta = meta;
+  }
+
+  get path(): string {
+    return this.meta.path;
+  }
+
+  override withProvenance(p: ReadonlySet<number>): FilePathString {
+    const next = new FilePathString(this.__string__, this.meta);
+    next.provenance = p;
+    return next;
+  }
+}
+
+export const FilePathExtension = ValueExtension.define<
+  string,
+  FilePathMeta,
+  FilePathString
+>("harness/file-path@1", {
+  base: AString,
+  facade: FilePathString,
+  propagation: "drop-on-derive",
+  sigmaCodec: {
+    encode: (meta) => ({ path: meta.path }),
+    decode: (raw) => {
+      if (typeof raw !== "object" || raw === null || typeof (raw as { path?: unknown }).path !== "string") {
+        throw new TypeError("harness/file-path@1: invalid sigma payload");
+      }
+      return { path: (raw as { path: string }).path };
+    },
+  },
 });
 
-export function stampFilePath(value: AString, path: string): AString {
-  paths.set(value, path);
-  return value;
+export function stampFilePath(
+  value: string | AString,
+  path: string,
+): MintedValueExtension<string, FilePathMeta> {
+  const text = typeof value === "string" ? value : value.valueOf();
+  return FilePathExtension.mint(text, { path });
 }
 
 export function filePathOf(value: unknown): string | undefined {
-  return value instanceof AString ? paths.get(value) : undefined;
+  return value instanceof FilePathExtension.Facade ? value.path : undefined;
 }
```

### Связанные точки вызова (проверено `rg`)

Всего 4 места в `inhuman-harness-public`:

1. `packages-runtime/scheme-program/src/evaluate.ts:116`: `observationText` проверяет `value instanceof AString` и вызывает `filePathOf(value)`. Правка не нужна: `FilePathString` наследует `AString` и сохраняет `value.valueOf()`.
2. `packages/harness-scheme/src/env.ts:1264`: сейчас передает `new AString(...)` в `stampFilePath`. После перехода на `RustExecSession` можно передавать строку напрямую, а для TS-пути (`execState`) при необходимости возвращать `FilePathExtension.materialize(text, { path: pathText })` (или обернуть в `new FilePathString(text, { path: pathText })`, так как `withProvenance` переопределен на классе).
3. `packages-runtime/scheme-program/src/index.ts:2` и `packages/harness-scheme/src/file-path.ts:1`: реэкспорт `filePathOf` и `stampFilePath` (стоит добавить туда `FilePathExtension`, чтобы передавать его в `extensions: [FilePathExtension]` при создании `RustExecSession` или `client.createSession`).
4. `packages/harness/src/server/scheme-repl/__tests__/env.test.ts:483-485`: использует `filePathOf(...)`, контракт не меняется.

Реальный пример `ValueExtension.define` с `propagation: "drop-on-derive"` и тестом на `string-append` уже есть в [rust-engine.e2e.test.ts](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/wasm-host/__tests__/rust-engine.e2e.test.ts#L90-L116) и [rust-engine.e2e.test.ts](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/wasm-host/__tests__/rust-engine.e2e.test.ts#L259-L292).

---

## 2. `env-capability-meta-reactivity/src/diff.ts`: замена `isBorrowedJs`

В `../inhuman-harness-public/env-capabilities/env-capability-meta-reactivity/src/diff.ts` (строки 28-30 и 79-81) используется проверка `"source" in value` на `AValue`. В `packages/arrival/src/membrane/{AJSObject,AJSArray}.ts` поле `source` определено именно на `AJSObject` (строка 60) и `AJSArray` (строка 84), а при работе через Rust/Wasm и `Worker` объекты пересекают границу как `HostHandleWire` (`{ __hostHandle: { realmId, handleId, originId, kind } }`, см. [host-slab.ts](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/wasm-host/host-slab.ts#L16-L32)).

### Before / After diff: `env-capabilities/env-capability-meta-reactivity/src/diff.ts`

```diff
 import { jsToScheme, toJS, type CallCtx, type SchemeValue } from "@here.build/arrival";
 import { is_applyable } from "@here.build/arrival/host-internals";
-import { ANil, APair, AValue, nil } from "@here.build/arrival/reflect-internals";
+import { AJSArray, AJSObject, ANil, APair, AValue, nil } from "@here.build/arrival/reflect-internals";
+import { isHostHandleWire, type HostHandleWire } from "@here.build/arrival/wasm-host";
 import invariant from "tiny-invariant";
 
 export type Identified =
@@
 const EMPTY_DIFF: ListDiff = { added: [], removed: [], changed: [] };
 
-function isBorrowedJs(value: unknown): value is AValue & { readonly source: unknown } {
-  return value instanceof AValue && "source" in value;
+function isBorrowedJs(value: unknown): value is AJSObject | AJSArray {
+  return value instanceof AJSObject || value instanceof AJSArray;
+}
+
+function sameHostHandle(a: HostHandleWire, b: HostHandleWire): boolean {
+  return (
+    a.__hostHandle.realmId === b.__hostHandle.realmId &&
+    a.__hostHandle.handleId === b.__hostHandle.handleId
+  );
 }
 
 function borrowedEqual(a: unknown, b: unknown, seen: WeakMap<object, WeakSet<object>>): boolean {
@@
 export function schemeEqual(a: unknown, b: unknown): boolean {
   if (a === b) return true;
+  if (isHostHandleWire(a) && isHostHandleWire(b)) return sameHostHandle(a, b);
   if (isBorrowedJs(a) && isBorrowedJs(b)) return borrowedEqual(a, b, new WeakMap());
   if (a instanceof AValue) return a["arrival/tagless-final/equals"](b);
   if (b instanceof AValue) return b["arrival/tagless-final/equals"](a);
   return false;
 }
@@
 function isBorrowedJsArray(value: unknown): boolean {
-  return value instanceof AValue && Array.isArray((value as { source?: unknown }).source);
+  return value instanceof AJSArray;
 }
 
 function asJsArray(value: unknown): unknown[] {
```

Что это дает:
- Убирает хрупкую проверку `"source" in value` и небезопасное приведение `(value as { source?: unknown }).source` (строка 80).
- Сохраняет текущую структурную проверку `borrowedEqual` для `AJSObject` и `AJSArray` в TS-рантайме.
- Добавляет O(1) сравнение идентичности `HostHandleWire` для кросс-реалмовых объектов из Rust/Wasm и `Worker` (`HostSlab` гарантирует, что один и тот же JS-объект получает один и тот же `handleId` в рамках одного `realmId`).

---

## 3. Миграция `@inhuman.tools/arrival-mercury` на `@here.build/arrival-mercury`

В [packages/arrival-mercury/package.json](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-mercury/package.json#L29-L46) ровно 4 публичных входа: `.`, `./product`, `./circuit`, `./type-emit`.

### Точный список 5 пакетов-потребителей в `inhuman-saas`

Проверено по `package.json` и `rg` по `from "@inhuman.tools/arrival-mercury"`:

1. `public-packages/arrival-mercury-oracle` (`@inhuman.tools/arrival-mercury-oracle`)
   - `src/harness.ts:80` (корень `.`)
   - `src/__tests__/narrows-fuzz.test.ts:56,65,66` (корень `.`: `emitRegistryOf`, `narrowsMembersOf`, `phase1Rules`, `withRules`, `SchemeSample`)
   - `src/__tests__/cross-pass-fixtures.test.ts:23,25` (корень `.`: `extractFacts`, `narrowsMembersOf`, `render`, `walk`, типы)
2. `public-packages/cloud-cli` (`@inhuman.tools/cloud-cli`)
   - `src/sdk/build.ts:15-23` (корень `.`: `buildProject`, `emittedPackageJson`, `pipelinesDirClassifier`, типы)
   - `src/sdk/eject.ts:4` (`/product`: `EJECT_TARGETS`, `ejectPipeline`, `EjectTarget`)
3. `saas/mcp-worker`
   - `src/mcp/attest-provider.ts:55-63` (корень `.`: `leafVerdicts`, `seal`, `witnessesFor`, типы)
   - `src/mcp/discovery-run.ts:66-74` (корень `.`: `circuitToSexpr`, `classify`, `defaultRegistry`, `desugar`, `extractProgram`, `fieldProv`, `FieldPath`, `parseSexprs`)
4. `saas/studio`
   - `src/workbench/trace/plane-host-harvest.ts:13` (`/type-emit`: `decodeSchemeIdent`)
   - `src/workbench/trace/wireframe-provenance-session.ts:21-29` (`/circuit`: `classify`, `defaultRegistry`, `desugar`, `extractProgram`, `parseSexprs`, `toWireframe`, `WireframeProjection`)
   - `src/workbench/trace/WireframePane.tsx:16` (корень `.`: тип `WireframeSideMaps`)
   - `src/workbench/__tests__/wireframe-provenance-stories.test.ts:32` (корень `.`: тип `WireframeSideMaps`)
5. `e2e/types`
   - `src/support/studio-roster.ts:18` (`/type-emit`: `decodeSchemeIdent`)

Дополнительно в корневом `inhuman-saas/package.json:9` есть скрипт `"check:mercury-gates": "pnpm --filter @inhuman.tools/arrival-mercury run check:gates"`. Подпуть `@inhuman.tools/arrival-mercury/front` не импортируется ни одним пакетом в `inhuman-saas`.

### 4-файловый re-export shim в `public-packages/arrival-mercury/src/`

#### 1. `public-packages/arrival-mercury/src/index.ts` (вход `.`)

```ts
export * from "@here.build/arrival-mercury";
```

#### 2. `public-packages/arrival-mercury/src/product/index.ts` (вход `./product`)

```ts
export * from "@here.build/arrival-mercury/product";
```

#### 3. `public-packages/arrival-mercury/src/circuit.ts` (вход `./circuit`)

```ts
export * from "@here.build/arrival-mercury/circuit";
```

#### 4. `public-packages/arrival-mercury/src/type-emit/index.ts` (вход `./type-emit`)

```ts
export * from "@here.build/arrival-mercury/type-emit";
```

### Обновление `public-packages/arrival-mercury/package.json`

Добавить зависимость:

```json
"dependencies": {
  "@here.build/arrival": "^0.12.0",
  "@here.build/arrival-mercury": "^0.12.0"
}
```

### Важная проверка совместимости (что уже есть в `@here.build/arrival-mercury`, а что пока legacy)

Сверено с [packages/arrival-mercury/src/index.ts](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-mercury/src/index.ts), [product.ts](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-mercury/src/product.ts), [circuit.ts](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-mercury/src/circuit.ts) и [type-emit.ts](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-mercury/src/type-emit.ts):

- **Переключаются сразу (1:1):**
  - `.`: `SchemeSemanticModel`, `compileSource`, `buildWireframe`, `validateProgram`, `scanOraclePrefix`, `emitTypes`, `encodeSchemeIdent`, `decodeSchemeIdent`, `initMercuryWasm`, `initMercuryWasmSync`, `isMercuryWasmReady`, `baseRosterManifest`
  - `./product`: `compileSource`, `CompileSourceOptions`, `CompileSourceResult`
  - `./circuit`: `buildWireframe`, `validateProgram`, `scanOraclePrefix`
  - `./type-emit`: `emitTypes`, `encodeSchemeIdent`, `decodeSchemeIdent` (покрывает `e2e/types/src/support/studio-roster.ts` и `saas/studio/src/workbench/trace/plane-host-harvest.ts` без единой правки)
- **Остаются временным legacy-реэкспортом до портирования соответствующих утилит в Rust/Wasm:**
  - В `cloud-cli`: `buildProject`, `emittedPackageJson`, `pipelinesDirClassifier`, `EJECT_TARGETS`, `ejectPipeline`
  - В `mcp-worker`: `circuitToSexpr`, `classify`, `defaultRegistry`, `desugar`, `extractProgram`, `fieldProv`, `parseSexprs`, `leafVerdicts`, `seal`, `witnessesFor`
  - В `studio`: `toWireframe`, `WireframeProjection`, `WireframeSideMaps` (заменяются на `buildWireframe` из `@here.build/arrival-mercury/circuit`), а также `classify`/`defaultRegistry`/`desugar`/`extractProgram`/`parseSexprs`
  - В `arrival-mercury-oracle`: `emitRegistryOf`, `narrowsMembersOf`, `phase1Rules`, `withRules`, `extractFacts`, `render`, `walk`

Если удалять старые исходники по частям, оставляйте в 4 файлах shim точечные `export { ... } from "./legacy/..."` только для перечисленных позиций выше, а все общие точки входа ведите через `export * from "@here.build/arrival-mercury*"`. Так shim не ломает ни `cloud-cli`, ни `mcp-worker`, ни `arrival-mercury-oracle`, и сразу переводит все вызовы `compileSource`, `SchemeSemanticModel`, `buildWireframe`, `validateProgram`, `scanOraclePrefix`, `emitTypes`, `encodeSchemeIdent`, `decodeSchemeIdent` на Rust/Wasm.

---

## 4. `vite.config.ts`, `SharedWorker` в `saas/studio` и проверка `workerd`

### Before / After diff: `saas/studio/vite.config.ts`

Сейчас в `../inhuman-saas/saas/studio/vite.config.ts` (строки 79-81) в `optimizeDeps` задан только `esbuildOptions`, без `exclude`. Без `exclude` Vite может попытаться пребандлить пакеты с `.wasm` (`new URL("../../wasm/arrival_engine_wasm_bg.wasm", import.meta.url)` из [engine-loader.ts](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/wasm-host/engine-loader.ts#L49)) и сломать резолв бинарника. Также стоит добавить `@here.build/arrival-mercury` в `resolve.dedupe` (строка 65) и `optimizeDeps.exclude`.

```diff
-  resolve: { dedupe: ["yjs", "@here.build/plexus", "mobx", "@here.build/arrival"] },
+  resolve: {
+    dedupe: ["yjs", "@here.build/plexus", "mobx", "@here.build/arrival", "@here.build/arrival-mercury"],
+  },
   build: { rollupOptions: { input: { index: "index.html" } } },
   optimizeDeps: {
+    exclude: ["@here.build/arrival", "@here.build/arrival-mercury"],
     esbuildOptions: { tsconfigRaw },
   },
```

Примечание: `server.headers` в `saas/studio/vite.config.ts:47-50` уже содержит `Cross-Origin-Opener-Policy: same-origin` и `Cross-Origin-Embedder-Policy: credentialless`, так что донастройка заголовков для Worker/Wasm не требуется.

### SharedWorker: `@here.build/arrival/worker` + `@here.build/arrival/client`

`saas/studio/src/workers/arrival-shared-worker.ts`:

```ts
import { attachArrivalSharedWorker } from "@here.build/arrival/worker";
import type { SharedWorkerScopeLike } from "@here.build/arrival/wasm-host";

attachArrivalSharedWorker(self as unknown as SharedWorkerScopeLike, {
  workerRealmId: 2,
});
```

`saas/studio/src/workbench/arrival-worker-client.ts`:

```ts
import { connectArrivalWorker, type ArrivalWorkerClient } from "@here.build/arrival/client";

let singleton: ArrivalWorkerClient | undefined;

export function getArrivalWorkerClient(): ArrivalWorkerClient {
  if (singleton !== undefined) return singleton;
  const worker = new SharedWorker(
    new URL("../workers/arrival-shared-worker.ts", import.meta.url),
    { type: "module", name: "arrival-engine" },
  );
  singleton = connectArrivalWorker(worker.port);
  return singleton;
}
```

Пример использования в Studio (одна сессия на вкладку, общий экземпляр Wasm-модуля на все вкладки):

```ts
const client = getArrivalWorkerClient();
const session = await client.createSession({
  realmId: 1,
  capabilities: [/* main-thread EnvCapability packs, пробрасываются reverse RPC */],
  extensions: [/* например FilePathExtension */],
});
const values = await session.exec("(+ (/ 1 3) (/ 2 3))");
const model = await client.createModel("(define x 42)");
const wireframe = await model.wireframe();
await model.dispose();
await session.dispose();
```

Сверено с [worker.ts](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/wasm-host/worker.ts#L301-L307) (`attachArrivalSharedWorker`), [client.ts](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/wasm-host/client.ts#L263-L444) (`connectArrivalWorker`) и тестом [rust-engine.e2e.test.ts](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/wasm-host/__tests__/rust-engine.e2e.test.ts#L343-L380). Обратите внимание: `worker.port` удовлетворяет `MessagePortLike`, а `client.dispose()` отписывает слушатель и сбрасывает `HostSlab`.

### Проверка `wrangler` для `workerd` (`saas/mcp-worker`)

Конфиги `../inhuman-saas/saas/mcp-worker/wrangler.toml` и `wrangler.workerd-test.toml` уже совместимы по дате и флагам с `packages/arrival/vitest.workerd.config.ts`:

- `compatibility_date = "2026-03-17"` (совпадает во всех трех файлах).
- `compatibility_flags = ["nodejs_compat"]` (совпадает во всех трех файлах).
- Durable Object `MCP_SESSION` (`class_name = "McpSessionDO"`) использует `new_sqlite_classes = ["McpSessionDO"]`.
- `engine-loader.ts` (строки 17-22) подгружает `node:fs` только динамически через `process.getBuiltinModule("node:fs")`, поэтому бандлер `wrangler` не падает на статическом импорте `node:fs`.

Для инициализации Wasm внутри Cloudflare Worker / Durable Object (где нет `fs.readFileSync`) используйте статический импорт `.wasm` и `initArrivalWasmSync` из `@here.build/arrival/wasm-host` (см. [engine-loader.ts](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/wasm-host/engine-loader.ts#L33-L40)):

```ts
import { initArrivalWasmSync } from "@here.build/arrival/wasm-host";
import arrivalWasm from "@here.build/arrival/wasm/arrival_engine_wasm_bg.wasm";

initArrivalWasmSync(arrivalWasm);
```

Замечание по экспорту: в [packages/arrival/package.json](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/package.json#L28-L106) бинарник лежит в `"files": ["dist", "wasm", ...]`, но отдельного поля `./wasm/arrival_engine_wasm_bg.wasm` в `"exports"` сейчас нет. Если `wrangler` ругнется на `ERR_PACKAGE_PATH_NOT_EXPORTED`, используйте относительный путь до `node_modules/@here.build/arrival/wasm/arrival_engine_wasm_bg.wasm` (или добавьте `"./wasm/*": "./wasm/*"` в `packages/arrival/package.json`) и прогоните:

```bash
pnpm --filter @here.build/arrival run workerd
```

---

## 5. Аудит `disposeRunContext`: `session-run-state.ts` и `evaluate.ts`

### `inhuman-saas/saas/mcp-worker`

1. `src/mcp-core/session-run-state.ts` (303 строки):
   - Это чистый слой данных и кодека (`SessionRunState`, `encodeSessionRunState`, `decodeSessionRunState`, `cacheValidFor`, `sessionConfigDigest`, `SessionRunCache`).
   - Он не создает `RunContext`, не вызывает `execState` и не владеет ресурсами. `disposeRunContext` здесь не нужен.
2. `src/mcp-core/DiscoveryTool.ts`:
   - Все точки создания `RunContext` закрыты корректно:
     - строка 156: `baseEnvSymbols()` вызывает `disposeRunContext(state.runCtx)` в `finally`.
     - строка 621: sessionless путь вызывает `disposeRunContext(runCtx)` в `finally`.
     - строки 811 и 940: `confirm-burst` вызывает `disposeRunContext(fireRunCtx)` в `finally`.
     - строки 974, 981, 986: `closeSession()` и `dispose()` освобождают все warm-рантаймы и `describeCtx`.
     - строка 1069: перед заменой warm-сессии вызывается `disposeRunContext(prior.runCtx)`.
     - строка 1101: фаза fold-replay вызывает `disposeRunContext(foldRunCtx)` в `finally`.
3. `src/mcp/discovery-run.ts`:
   - Строки 394, 487, 771 вызывают `disposeRunContext(first.runCtx)`.

Вывод по `mcp-worker`: утечек `RunContext` в `session-run-state.ts` и `DiscoveryTool.ts` нет. При переводе на `RustExecSession` пара `create`/`dispose` ложится на те же самые хуки (`closeSession`, `dispose`, `finally`), причем `RustExecSession` дополнительно реализует `[Symbol.dispose]()` (`using session = await RustExecSession.create(...)`).

### `inhuman-harness-public/packages-runtime/scheme-program/src/evaluate.ts`

Обнаружен пропуск очистки `RunContext` в `evaluateForms` (строки 329-483):

- Строки 356-360: `const rooted = await execState("", { capabilities, config, ... })` создает `RunContext` для корня `scope`, но `rooted.runCtx` нигде не передается в `disposeRunContext`.
- Строки 397-406: в цикле `for` вызывается `const state = await execState(item.form, { capabilities, config, scope, ... })` без передачи `runCtx: rooted.runCtx`, поэтому каждый вызов создает новый `RunContext` и никогда его не закрывает.
- Строки 475-482: в блоке `finally` вызываются только `timeout?.dispose()` и `trace?.clear()`.

Минимальный фикс:

```diff
-import { execState, type LexicalScope, type SchemeValue } from "@here.build/arrival";
+import { disposeRunContext, execState, type LexicalScope, type RunContext, type SchemeValue } from "@here.build/arrival";
@@
   let timeout: { readonly signal: AbortSignal; readonly dispose: () => void } | undefined;
   let signal: AbortSignal | undefined = shared?.signal;
+  let ownRunCtx: RunContext | undefined;
 
   try {
     let scope = shared?.scope;
     if (scope === undefined) {
       const setupSignal = shared?.signal ?? host.signal;
       const rooted = await execState("", {
         capabilities,
         config,
         ...(setupSignal != null ? { signal: setupSignal } : {}),
       });
+      ownRunCtx = rooted.runCtx;
       if (!canApplyProgramResults(host)) return { kind: "park" };
       scope = rooted.scope;
       if (shared !== undefined) shared.scope = scope;
     }
@@
         const state = await execState(item.form, {
           capabilities,
           config,
           scope,
+          ...(ownRunCtx != null ? { runCtx: ownRunCtx } : {}),
           signal,
```

И в `finally` (после `timeout?.dispose()`):

```diff
   } finally {
     timeout?.dispose();
+    if (ownRunCtx !== undefined) {
+      await disposeRunContext(ownRunCtx).catch(() => {});
+    }
     try {
       if (opts.trace === undefined) trace?.clear();
     } catch {
       /* mid-eval abort - next tick remints */
     }
   }
```

> [!WARNING]
> Если `shared !== undefined` и `scope` уже был создан в `source-load`, проследите, чтобы `source-body` либо получал `runCtx` через `SharedEval`, либо создавал свой временный `ownRunCtx` и закрывал его в `finally` (как в примере выше). Иначе ресурсы `capabilities` в `source-load` закроются раньше `source-body`.

---

## 6. Опционально: апгрейд `env-capability-decision-jev` на вероятностный `JevBool`

Сейчас в `../inhuman-harness-public/env-capabilities/env-capability-decision-jev/src/capability.ts` (строки 98-101, 141-147) `noulVote` сжимает число `answer.noul` в строку `"yes" | "no" | null`, теряя вероятность, альтернативы и возможность переживать гибернацию Durable Object через Σ-лог без повторного LLM-вызова.

Ниже рабочий шаблон, повторяющий протестированный контракт из [rust-engine.e2e.test.ts](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/wasm-host/__tests__/rust-engine.e2e.test.ts#L48-L88) и [rust-engine.e2e.test.ts](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/wasm-host/__tests__/rust-engine.e2e.test.ts#L183-L257):

```ts
import { EnvCapability } from "@here.build/arrival";
import { ABool } from "@here.build/arrival/reflect-internals";
import { ValueExtension } from "@here.build/arrival/wasm-host";
import { noul } from "@typesafe-ai/sdk";

export interface JevBoolMeta {
  readonly p: number;
  readonly confidence: number;
  readonly alternatives: readonly string[];
  readonly negated?: boolean;
}

export class JevBoolBox extends ABool {
  readonly meta: JevBoolMeta;

  constructor(value: boolean, meta: JevBoolMeta) {
    super(value);
    this.meta = meta;
  }

  get p(): number {
    return this.meta.p;
  }

  get confidence(): number {
    return this.meta.confidence;
  }

  get alternatives(): readonly string[] {
    return this.meta.alternatives;
  }

  get negated(): boolean {
    return Boolean(this.meta.negated);
  }
}

export const JevBool = ValueExtension.define<boolean, JevBoolMeta, JevBoolBox>(
  "jev/boolean@1",
  {
    base: ABool,
    facade: JevBoolBox,
    propagation: "probabilistic-bool",
    sigmaCodec: {
      encode: (meta) => ({
        p: meta.p,
        confidence: meta.confidence,
        alternatives: [...meta.alternatives],
        ...(meta.negated === undefined ? {} : { negated: meta.negated }),
      }),
      decode: (raw) => {
        if (typeof raw !== "object" || raw === null) {
          throw new TypeError("jev/boolean@1: invalid sigma payload");
        }
        const rec = raw as Record<string, unknown>;
        if (
          typeof rec.p !== "number" ||
          typeof rec.confidence !== "number" ||
          !Array.isArray(rec.alternatives)
        ) {
          throw new TypeError("jev/boolean@1: missing probabilistic metadata");
        }
        return {
          p: rec.p,
          confidence: rec.confidence,
          alternatives: rec.alternatives.map(String),
          ...(typeof rec.negated === "boolean" ? { negated: rec.negated } : {}),
        };
      },
    },
  },
);
```

Подключение в `jevDecideCapability` (возвращает `JevBool.mint(...)` для нового символа `decide/yesno-prob`, не ломая существующий контракт `decide/yesno`):

```ts
"decide/yesno-prob": symbol.rosetta`decide/yesno-prob: probabilistic boolean vote`(
  { input: [sz.string], output: [sz.dynamic] },
  async function (instructions) {
    const self = this as Self;
    const document = judgedDocument(self.configuration.document, instructions);
    const client = clientOf(self);
    const { answers } = await client.systemOne({
      state: document,
      questions: { vote: noul(instructions) },
    });
    const raw = answers.vote;
    if (!isRecord(raw) || typeof raw.noul !== "number" || !Number.isFinite(raw.noul)) {
      return false;
    }
    const p = raw.noul;
    return JevBool.mint(p >= 0.5, {
      p,
      confidence: Math.abs(p - 0.5) * 2,
      alternatives: ["yes", "no"],
    });
  },
),
```

Что происходит в Rust/Wasm и при гибернации Durable Object:
- `propagation: "probabilistic-bool"` заставляет движок пробрасывать `p`, `confidence`, `alternatives` через `(not vote)` (инвертируя `p` в `1 - p` и ставя `negated: true`) и возвращать `JevBoolBox` (`instanceof ABool` и `instanceof JevBool.Facade`).
- Перед гибернацией Durable Object хост сохраняет `const sigmaJson = session.exportSigmaJson();` в SQLite storage.
- После пробуждения новая сессия с `extensions: [JevBool]` вызывает `session.importSigmaJson(sigmaJson)` и `session.replayFromSigma(program, regionId)`: `jev/boolean@1` восстанавливается через `sigmaCodec.decode`, `liveCount === 0`, `extDegraded === false`, повторный запрос в `TypeSafeClient` не выполняется.

---

## Чек-лист проверки после миграции

```bash
# В монорепо arrival
pnpm --filter @here.build/arrival test -- rust-engine.e2e.test.ts
pnpm --filter @here.build/arrival run workerd

# В inhuman-harness-public
pnpm --filter @inhuman.tools/scheme-program test
pnpm --filter @inhuman.tools/env-capability-meta-reactivity test
pnpm --filter @inhuman.tools/env-capability-decision-jev test

# В inhuman-saas
pnpm --filter @inhuman.tools/arrival-mercury build
pnpm --filter @inhuman.tools/inhuman-studio typecheck
pnpm --filter @inhuman.tools/inhuman-mcp-worker test
```
