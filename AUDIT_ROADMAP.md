# Аудит и дорожная карта переделок Arrival (`AUDIT_ROADMAP`)

> Зафиксированный результат комплексного аудита репозитория `/Users/jabher/WebstormProjects/arrival`:
>
> - **Волна 0** (зачистка подтверждённого мёртвого кода) выполнена и верифицирована.
> - **8 параллельных субагентов** обследовали все подсистемы монорепо.
> - **Исходный срез (`14` наборов)**: `39/39` `positive:` зелёные, `72/72` `negative:` красные, `14` гипотез опровергнуты или уточнены.
> - **Текущий статус (`22` audit-файла в `13` пакетах, `246` тестов)**: **`246/246` зелёные (`0` RED)** — все подтверждённые баги из `P0` и `P1`–`P3` с audit-индикаторами закрыты; оставшиеся задачи в разделе 4 носят структурный / инфраструктурный характер (`PARTIAL` / `OPEN`).

---

## 0. Архитектурная граница: Novel Ideas vs «Велосипеды»

Прежде чем планировать удаления или замену подсистем на внешние пакеты, зафиксирована жёсткая граница между **оригинальной архитектурой Arrival (священная часть, не «велосипед»)** и **обычной инфраструктурой / багами реализации**:

### Что НЕ подлежит «упрощению под стандартные пакеты» (Core Arrival IP)

- **Двойное исполнение с провенансом и wireframe поверх value-боксов** (`scheme_repl`, маркировка входов/выходов, `arrival-provenance`, `groundingVerdict`, `uneval`).
- **Чистое R7RS-подмножество** без мутаций и первоклассных продолжений (запрет `set!`, `call/cc` и мутирующих структур с осознанными контрактами).
- **Clojure/Racket-диалектные допуски синтаксиса** (`[...]` векторы-списки, `{...}` словари, `:keywords` как ключи/аксессоры).
- **`Errors-as-Doors` и `symbol.notImplemented`** — образовательные ошибки-маршрутизаторы вместо молчаливых отказов.
- **`Symbol.toSExpr` и `EnvCapability`** — обратимое представление host-объектов и декларативное подключение способностей среды.
- **Scheme → virtual TS Type Lens** (`arrival-types-bridge`, `arrival-internals-types-prelude`, `arrival-lsp`) — проекция S-выражений в TypeScript-AST для диагностики и автодополнения без TypeScript-синтаксиса в исходнике.
- **Обратимый Sugarcoat-вид** (`arrival-sugarcoat`, `--sugar`, REPL lens) поверх канонического S-expression дерева.

### Что нужно чинить, удалять или выгружать в готовые решения

1. Несинхронные дубликаты одного и того же (15+ ручных лексеров/сканеров скобок/комментариев/строк, две несовместимые модели списков в `type-layer` vs `prelude`, три энкодера имён, пять AST duck-typer'ов).
2. Незавершённые/отклеенные подсистемы с `0` продакшен-потребителей (`type-layer/`, `provenance/replay*`, `provenance/store/*`, `sugarcoat/names.ts`, `resources.ts`).
3. Самописная криптография, кэши, парсеры, граф-роутинг, терминальная обвязка и клиентский рендер кода (`sha256Pure`, ручные LRU, `parse-jsonc`, `StreamLanguage`, `elkjs` `permutations()`, ручной RPC, `stripAnsi`/`wrapText`/`markdown.ts`, client-side CodeMirror в документации).
4. Обычные баги семантики, контрактов, провенанса и DX, подтверждённые красными тестами ниже.

---

## 1. Итоги зачистки мёртвого кода (Волна 0 — выполнено)

### Удалённые файлы

- `packages/arrival-lsp/scripts/spike-kwargs-completions.ts` (удалённый временный прототип в `arrival-lsp`).
- `packages/arrival/src/eval/LambdaContext.ts` (рудимент LIPS.js вместе со ссылками в [`membrane.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/membrane/membrane.ts) и [`call-function.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/eval/call-function.ts)).

### Очищенные рудименты LIPS.js, мёртвые символы, стили и зависимости

| Пакет / область                                                                                                                                    | Что удалено / исправлено                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| -------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| [`packages/arrival`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival)                                                               | `Syntax.Parameter` / `__defmacro__` в [`Syntax.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/eval/Syntax.ts); проверки `is_int` / `Syntax.Parameter` в [`guards.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/eval/guards.ts) и [`value-guards.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/values/value-guards.ts); `__doc__` / `__defmacro__` / `doc` / `dump` и `def.doc` в [`Macro.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/eval/Macro.ts) и `common/symbols/define-bake.ts`; недостижимый `a instanceof RegExp` в [`match.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/eval/syntax-rules/match.ts); `bracket` / `dot` / `_prev_char` / мёртвые строки `b_comment` / `get` / `set` в [`symbols.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/well-known/symbols.ts) и [`Lexer.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/reader/Lexer.ts); мёртвые LIPS-методы на `ANil`, `AString`, `ACharacter`, `AVector`, `ABytevector`, `APair`. |
| [`arrival-serializer`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-serializer/src/serializer.ts)                                | Мёртвые ветки `Values`, `InputPort`, `OutputPort`, `AInexact.imag`, out-of-range fallback `AExact`, хардкод `Stateful` / `Calculator`, дубли в `processItem`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| [`arrival-cli`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-cli)                                                                | `HIDE_CURSOR` / `SHOW_CURSOR` ([`ansi.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-cli/src/ansi.ts)); `ImageBlock` / `AudioBlock` / `ResourceBlock` / `isBinaryBlock` ([`content-block.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-cli/src/repl-model/content-block.ts)); мёртвый `sharp`-fallback ([`render.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-cli/src/__visual__/render.ts)) и devDependency `"sharp"` в [`package.json`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-cli/package.json).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| [`arrival-execution-graph`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-execution-graph)                                        | `projectProgress` ([`progress.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-execution-graph/src/progress.ts)), `portSubpath` ([`types.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-execution-graph/src/types.ts)), неиспользуемые `.eg-caption` / `.eg-mono` / `.eg-truncate` / `.eg-numeric` ([`styles.css`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-execution-graph/src/styles.css)).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| [`arrival-provenance`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-provenance)                                                  | `producerPluckFields` и `wireOpChains` ([`trace-to-lineage.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-provenance/src/analysis/trace-to-lineage.ts), [`analysis.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-provenance/src/analysis.ts)).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| [`arrival-sugarcoat`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-sugarcoat)                                                    | `PAIR_TAG`, `isPairNode`, `inflateKwargs`, `flattenKwargs` ([`sugarcoat-render.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-sugarcoat/src/sugarcoat-render.ts), [`index.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-sugarcoat/src/index.ts)).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| [`arrival-types-bridge`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-types-bridge)                                              | `CxrStep`, `decodeCxr`, `DEMAND_SOURCE_HEADS`, `DEMAND_OPAQUE_HEADS`, `emitTypedRequireFace`, `schemeIdentIsBareTs` и barrel ре-экспорты.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| [`arrival-lsp`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-lsp)                                                                | `tsLineStarts`, `schemeLineColToOffset`, `tsOffsetToLineCol`, `tsLineColToOffset`, `lineColToOffset` ([`span-map.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-lsp/src/span-map.ts)); `leafNamesFromPreludeFiles` ([`host-prelude.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-lsp/src/host-prelude.ts)); импорт `parseSexprs` в [`service-core.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-lsp/src/service-core.ts) переведён на `@here.build/arrival-types-bridge/front`; `@here.build/arrival-sugarcoat` перенесён в `devDependencies`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| [`arrival-internals-types-prelude`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-internals-types-prelude/src/prelude/types.d.ts) | Неиспользуемые типы `Unit`, `FieldKeys`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| [`arrival-codemirror`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-codemirror)                                                  | Тавтологичный `depth` в `scanCurlyBody` ([`scheme-sugarcoat.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-codemirror/src/scheme-sugarcoat.ts)); peerDependency `"react-dom"`; `src/**/*.stories.tsx` исключены в [`tsconfig.build.json`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-codemirror/tsconfig.build.json).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| [`arrival-modules`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-modules/src/handlebars/template-analyze.ts)                     | Инлайн `ValidationOk` / `ValidationErr`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| [`arrival-overridable-lens`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-overridable-lens/src/schema-fold.ts)                   | Удалён `isString`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| [`arrival-language-guide`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-language-guide/src/run-round.mts)                        | Удалён перезаписываемый дубликат цикла `last`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| [`docs/site`](file:///Users/jabher/WebstormProjects/arrival/docs/site) & [`turbo.json`](file:///Users/jabher/WebstormProjects/arrival/turbo.json)  | Удалён `@astrojs/markdown-remark` из `docs/site/package.json` и селектор `.sl-markdown-content .sl-heading-wrapper.level-h1` из [`site.css`](file:///Users/jabher/WebstormProjects/arrival/docs/site/src/styles/site.css); удалена мёртвая задача `"conformance"` из `turbo.json`; обновлён [`pnpm-lock.yaml`](file:///Users/jabher/WebstormProjects/arrival/pnpm-lock.yaml).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |

> **Примечание о состоянии git**: 3 незакоммиченных бампа версий в `package.json`, существовавших до Волны 0 (`arrival` `0.10.3 -> 0.10.4`, `arrival-provenance` `0.10.0 -> 0.10.1`, `arrival-execution-graph` `0.10.0 -> 0.10.1`), намеренно оставлены нетронутыми.

### Верификация Волны 0 и текущего состояния

- После Волны 0: `pnpm build && pnpm typecheck && pnpm lint && pnpm test` -> exit `0` (`@here.build/arrival:test`: `324` passed files | `1` skipped file; `6542` passed | `144` expected fail | `348` skipped | `47` todo).
- После создания и калибровки 14 audit-наборов:
  - `pnpm format && pnpm build && pnpm typecheck && pnpm lint` -> exit `0` (`30` / `30` Turbo tasks, `0` errors).
  - [`ledger/index.law.test.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/__tests__/ledger/index.law.test.ts) -> **`15` passed | `1` todo** (audit-тесты не нарушают дисциплину `it.fails` реестра).

---

## 2. Матрица кросс-валидации (13 пакетов × 22 файла `*.audit.test.ts*`)

Изначально `negative:` тесты в `*.audit.test.ts*` были написаны красными как живые индикаторы подтверждённых дефектов. После закрытия всех `72` исходных дефектов и добавленных регрессионных наборов все **`22` audit-файла (`246` тестов)** полностью зелёные.

### Сводная таблица всех 22 audit-файлов (актуальный прогон)

| Пакет                                                                                                                                                                       | Audit-файлы                                                                                                                                         |    Статус     |   Пройдено    |   RED   |
| --------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------- | :-----------: | :-----------: | :-----: |
| [`arrival`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/__tests__/audit)                                                                             | `contracts-stdlib-oracle`, `core-reader-eval`, `lexer-r7rs-core`, `lexical-forms-macros`, `p0-34-red-regression`, `polyglot-llm-doors` (`6` файлов) |     GREEN     |   `126/126`   |   `0`   |
| [`arrival-provenance`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-provenance/src/__tests__/audit)                                                       | `provenance`, `forest-regions-brackets` + `audit-regressions` (`3` файла)                                                                           |     GREEN     |    `16/16`    |   `0`   |
| [`arrival-serializer`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-serializer/src/__tests__/audit/serializer.audit.test.ts)                              | `serializer.audit.test.ts`                                                                                                                          |     GREEN     |    `14/14`    |   `0`   |
| [`arrival-modules`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-modules/src/__tests__/audit/modules.audit.test.ts)                                       | `modules.audit.test.ts`                                                                                                                             |     GREEN     |    `14/14`    |   `0`   |
| [`arrival-cli`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-cli/src/__tests__/audit/cli-repl.audit.test.tsx)                                             | `cli-repl.audit.test.tsx`                                                                                                                           |     GREEN     |    `13/13`    |   `0`   |
| [`arrival-lsp`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-lsp/src/__tests__/audit/lsp.audit.test.ts)                                                   | `lsp.audit.test.ts`                                                                                                                                 |     GREEN     |    `12/12`    |   `0`   |
| [`arrival-syntax`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-syntax/src/__tests__/audit)                                                               | `parse`, `macro-normalize` (`2` файла)                                                                                                              |     GREEN     |    `12/12`    |   `0`   |
| [`arrival-sugarcoat`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-sugarcoat/src/__tests__/audit/sugarcoat-char.audit.test.ts)                            | `sugarcoat-char.audit.test.ts`                                                                                                                      |     GREEN     |     `9/9`     |   `0`   |
| [`arrival-types-bridge`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-types-bridge/src/__tests__/audit)                                                   | `emit-drift`, `shadowing-cond-macros` (`2` файла)                                                                                                   |     GREEN     |     `9/9`     |   `0`   |
| [`arrival-execution-graph`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-execution-graph/src/__tests__/audit)                                             | `execution-graph`, `arrow-dataflow` + `audit-regressions` (`3` файла)                                                                               |     GREEN     |     `8/8`     |   `0`   |
| [`arrival-overridable-lens`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-overridable-lens/src/__tests__/audit/overridable-lens.audit.test.ts)            | `overridable-lens.audit.test.ts`                                                                                                                    |     GREEN     |     `5/5`     |   `0`   |
| [`arrival-codemirror`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-codemirror/src/__tests__/audit/editor.audit.test.ts)                                  | `editor.audit.test.ts`                                                                                                                              |     GREEN     |     `5/5`     |   `0`   |
| [`arrival-internals-types-prelude`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-internals-types-prelude/src/__tests__/audit/prelude-drift.audit.test.ts) | `prelude-drift.audit.test.ts`                                                                                                                       |     GREEN     |     `3/3`     |   `0`   |
| **ИТОГО**                                                                                                                                                                   | **13 пакетов (`22` audit-файла + `2` regression)**                                                                                                  | **ALL GREEN** | **`246/246`** | **`0`** |

### Карта покрытия по 8 направлениям аудита

| Субагент / Домен                                   | Подтверждённые красными тестами темы                                                                                                                                                                                                                                       | Структурный / статический аудит без RED-теста (выгрузка, производительность, CI/docs)                                                                                                                                                                                                                                                                                                                                                                                                                   |
| -------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **1. Core Reader, Values & Serializer**            | `AString[tf("map")]`, `syntax-rules` по `{...}`, `AKernelKeyword` shadowing, `cond =>`, `\a` / `\<newline>`, `#e1e-7`, `typeErrorMessage` `"a array"`, `arrival-serializer` (`context.symbol`, `context.string`, `maxTotalChars`, `"'hello'"`).                            | `AString.freeze()` V8 dict-deopt + мёртвый IIFE `String.prototype`; `reader/foldcase.ts` (1446 LOC -> `fold-case@1.0.0`); `ucs2decode` / `parseBigInt` / `Symbol.description`; `APair.mark_cycles` O(N^2); `isHostRuntimeBug` V8 regex; async `Parser` (~30 мест); `ASymbol` intern leak + `gensym` + phantom `RunContext`; `ErrorClass = "other"` x35; мёртвые поля `RosettaOptions` / `ParsedProgram`; недостающие ветки `serializer.ts` (`ADict`/`AVector`/`ABytevector`/`ACallable`).               |
| **2. Contracts, Stdlib & Oracle**                  | Потеря полей `symbol.keyword`/`define`/`macro`, `SYNTH_NAMES` (`:car`), sync `member`, `memq` `inputRest`, `guard` под `with-exception-handler`, `substring` provenance, `default-comparator` как 0-arg thunk, `srfi-189` `just?`, `oracle` `(]` и quoted `'(define ...)`. | `parse-json`/`detect-parse` фантомные подсказки; `string->list`/`list->string`/`string-map`/`chars`/`vector->list` provenance; `wrapLambdaArgs` ломает `(eq? p p)`; `srfi-95` `RegionScope`/`sort`, `srfi-43` индекс, `srfi-1` `[=]`, `srfi-13` `validateCriterion`; `oracle` Layer T stubs & O(N^2) rescan; `static-validation` (`arity-mismatch`, `buildReferenceGraph` экспортируемость, `StaticValidationError`); выгрузка `resources.ts`, `symbols/metadata.ts`, `ResolvingAmbient.__resolvers__`. |
| **3. Provenance Spine & Store/Replay**             | `:at` forwarding в `arrivalReflectCapability`, `ObservableEvalTrace` `exit()`/`clear()`, `sourceStringLiterals` (`\n` & `;` comment), `verdictLeafValues` по `AJSArray`, мутация caller `scope` & `trace` в `buildUneval`.                                                 | ~3184 LOC мёртвого `provenance/replay*` + `provenance/store/*` + поломка `MintRecord`/`q16-harness`; выгрузка `sha256Pure` -> `@noble/hashes/sha2`, `ReplayMemo` -> `lru-cache`, `store/emit.ts` -> `canonicalJson`, `writeForm` x3 & AST duck-typer x5 -> `arrival-serializer`; `--ir-lineage` G2; 4 открытых ledger gap'а; `wireframe/builder.ts:928` `!== nil`; `resolveReadIds` no-op; `ResultHandle` `AbortSignal`; `letrec*` в `trace-to-forest`/`regions`.                                       |
| **4. Type Lens, Types Bridge & Prelude**           | `_TEMPLATE.d.ts`, `sort.d.ts`, `@?`, фантомные/недостающие биндинги в `prelude` ↔ `BASE_ROSTER`, `[1 2 3]`, `{:a 1 :b 2}`, `let [a 1 b 2]`, `get-in`, `quasiquote`.                                                                                                        | `arrival/src/type-layer/` (1608 LOC, `0` prod callers, тянет `typescript`/`zod-to-ts`); две несовместимые модели списков; 16 `.replaceAll` хаков; крэш `printType(z.listAlike)`; пустой `rosettaTypesOf`; лишний `lexical-namer` граф в `emit.ts`; еще 5 багов `emit.ts` (8 фантомов Ramda, `set!` via `let`, `define/overridable`, `Buf` rollback, TDZ/scoping); `type guards` для `null?`/`just?`/`left?`.                                                                                            |
| **5. LSP, Sugarcoat, CodeMirror & Lexer**          | `(not (string? v))`, `(ask :model )`, `$dash$` на `let`, `CALLABLE_SIG`, `isFunctionTailSignature`, `#\;` / `#\"` / `#\(`, `#\|...\|#`, `#;`, `\|...\|`, `#(...)`, `(]`, `structural.ts` `#\a` & `{:a\|}`, `FORM_COMPLETIONS` `call/cc`/`set!`.                            | Единый `SchemeLexer` вместо 15+ сканеров; выгрузка `arrival-sugarcoat/src/names.ts` (477 LOC) и `param-hints.ts` (183 LOC); `narrowsMembers`; `getDefinitionAtPosition`; ручной RPC (`ls-client`/`ls-server` ~333 SLOC -> `comlink`/`birpc`); `@lezer/lr` вместо `StreamLanguage`; `SchemeEditor.tsx` ownership/value; `use-scheme-ide.ts` (8s timeout, 18 canaries, worker leak); `sugarcoatSurfaceLints = []`.                                                                                        |
| **6. Execution Graph, Modules & Overridable Lens** | `buildPlan` на `define/overridable`, `.yaml`/`.toml` vs `.json`, `TomlDate` `NoLensError`, Handlebars `#each`/`#with`, `handlebars/parse` `:info` leak, `define/overridable` 4-arg, `42`, dotted tail, `(s/object (s/string))`.                                            | Выгрузка `permutations()` & ~370 LOC bus routing в `layout.ts` на `elkjs@0.11.1`; `GraphView.tsx` preview -> `arrival-serializer`; sync `parseSexprs` в `dataflow.ts`; lexical shadowing `ask` в `progress.ts`/`capture.ts`; `[data-unplanned]` CSS; выгрузка `parse-jsonc.ts` -> `jsonc-parser` & LRU -> `lru-cache`; `session.dirStack` гонка; LSP `.yaml`/`.toml`; `overridable-lens` на `/reflect-internals` + CLI argv mapper.                                                                     |
| **7. CLI & Terminal Stack**                        | `,lens` vs `<Static>`, `?` help, exit code `2` vs `1`, `check (require)` bypass, `highlightScheme` `#\;`.                                                                                                                                                                  | Forward `Delete` (`key.delete`); `--version`; `ReplValidationEvent`; OSC 8 при `mode: "none"` в `markdown.ts`; выгрузка `parseConfigShape` -> `zod`, `markdown.ts` -> `marked`, `stripAnsi` -> `node:util`, `wrapText` -> `wrap-ansi`, Ink `usePaste`+`useCursor`+чистый `repl-editor.ts`; удаление `ARRIVAL_REPL=classic`, `curlyUnderline`, `@alcalzone/ansi-tokenize`, `ansi-to-svg` для `__visual__`.                                                                                               |
| **8. Docs, Language Guide & CI/Workspace**         | `score.mts:120-122` (`deepEqual(null, undefined)`).                                                                                                                                                                                                                        | Client CM6 в `docs/site` (~349 KB JS + 985 KB шрифтов) -> Expressive Code + Content Layer / Sätteri; 27 рассинхронизированных outlines + `**tests**` + `/Users/jabher/...` в `harness-case-study.md`; `arrival/docs/environments.md` §7/§10; `stripComments` / `tsconfig` / тесты в `arrival-language-guide`; `ci.yml` (`workerd`, `docs:build`, `check:doc-anchors`, Node 22); `docs.yml`; `dist/` & `.map`; `eslint.arrival.mjs` (67 отключённых правил).                                             |

---

## 3. Опровергнутые и уточнённые гипотезы (результат кросс-чека)

1. **`tslib` в `arrival-provenance` / `arrival-execution-graph`**: **не лишняя** — `@here.build/tsconfig` включает `importHelpers: true`, необходимый при компиляции приватных полей `#field`.
2. **`packages/arrival/src/reader/specials.ts` (`#(` / `#u8(`)**: **не мёртвый код** — таблица читается в `Lexer.rules` и `is_special()`.
3. **`ProgressCounters` / `StepValues` / `ProgressOptions` в `arrival-execution-graph/src/progress.ts`**: используются внутри модуля; мёртвым был только `projectProgress` (уже удалён в Волне 0).
4. **`@here.build/arrival-sugarcoat` в `arrival-lsp`**: не подлежит полному удалению — используется тестом `str-sugarcoat-prelude.test.ts` (в Волне 0 перенесён в `devDependencies`).
5. **`APair["arrival/tagless-final/of"]`, `AString["arrival/tagless-final/{empty,of}"]`**: **живые** — вызываются динамически через `tf("of")` / `tf("empty")` в `*-structure-algebra.test.ts`.
6. **`BAR_SYMBOL_MNEMONICS.a` (`packages/arrival/src/reader/parsing.ts:282`)**: там не пробел, а буквальный raw-байт `\x07` (BEL), который визуально отображается как пустота/пробел; в рантайме `(symbol->string '|\a|)` корректно возвращает `"\u0007"`. Проблема только в читаемости исходника (лучше заменить на `"\x07"`/`"\u0007"`).
7. **Простой `(guard (ex (else 'caught)) (raise 1))`**: работает корректно, так как `evalCond` останавливается на первом `else`. Реальные баги `guard` — обход `%current-handlers` под `with-exception-handler`, потеря `raise-continuable` и дублирующийся `(else (raise var))` в разворачиваемом AST.
8. **`case-lambda`, `cond-expand`, `syntax-error`**: уже оформлены как `symbol.notImplemented` двери в `env/r7rs/{control,syntax}.ts`; реально отсутствует / бросает `Unbound` только `define-record-type`.
9. **Приём векторов в `memq` в рантайме**: `memq` уже принимает векторы и `AJSArray`, потому что `z.pair` помечен `markSpineAdopting`. Сломана именно декларация контракта (`inputRest: z.pair` вместо фиксированных `input: [z.schemeValue, z.listAlike]`).
10. **`barfForward` для многоэлементного словаря `{:a| 1 :b 2}`**: при `kids.length > 1` срабатывает; регулярка `/[([]/` ломает именно одноэлементный `{:a|}` (и документацию с `#\a`).
11. **Сериализация строки `"hello"` без кавычек в `arrival-serializer`**: это намеренно закреплённое поведение (`r0-serializer-identity.pin.test.ts:35`, `serializer.test.ts:96`), менять его нельзя. Настоящие баги — превращение `"10n"` и `"'hello'"`, `:keyword` из `context.symbol`, неэкранированный `context.string` и невалидный Scheme при обрезке `maxTotalChars`.
12. **`docs/site` и `@astrojs/markdown-remark`**: пакет действительно можно не ставить при условии перехода с deprecated `remarkPlugins` на Sätteri `mdastPlugins` (Astro 7 по умолчанию использует Sätteri) или обработки в Content Layer loader; простое удаление `remarkPlugins` без переключения поломает сборку плагина примеров.
13. **Полная замена Ink REPL на `node:readline` или `@inkjs/ui`**: **отклонено** — ни один из них не поддерживает live-подсветку Scheme, многострочный ввод по балансу скобок и prefix-history. Верный путь — частичная выгрузка на хуки самого Ink (`usePaste`, `useCursor`) + чистый редьюсер ввода `repl-editor.ts`.
14. **`@here.build/quickdraw` в `arrival-cli/src/tints.ts`**: такой пакет в репозитории отсутствует; `tints.ts` использует `culori` и собственную модель Nayatani H-K (предметная математика CLI-палитры, а не заимствованный дубликат).

---

## 4. Пошаговый план переделок (проблема за проблемой, `P0 → P1 → P2 → P3`)

### Приоритет P0 — Корректность ядра, парсинга, контрактов и провенанса

#### P0-1. Единый лексер и полный R7RS-совместимый синтаксис в `arrival-syntax` — `[DONE]`

- **Файлы и символы**:
  - [`parse.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-syntax/src/parse.ts)
  - [`sugarcoat-read.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-sugarcoat/src/sugarcoat-read.ts) (`topFormSpans` и 7 сканеров без `#\`)
  - Дубликаты сканеров в `packages/arrival/src/oracle/scanner.ts`, `packages/arrival-lsp/src/service-core.ts`, `packages/arrival-codemirror/src/structural.ts`, `packages/arrival-cli/src/highlight.ts`, `packages/arrival-cli/src/sexpr-color.ts`, [`verdict.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-provenance/src/verdict.ts) (`sourceStringLiterals`).
- **Тест-индикатор**:
  - Все 5 `negative:` в [`parse.audit.test.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-syntax/src/__tests__/audit/parse.audit.test.ts) (`#|...|#`, `#;`, `|bar quoted|`, `#(1 2)`, `(]` mismatch).
  - Все 3 `negative:` в [`sugarcoat-char.audit.test.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-sugarcoat/src/__tests__/audit/sugarcoat-char.audit.test.ts) (`#\;`, `#\"`, `#\(`).
  - Косвенно разблокирует `#\;` в `cli-repl.audit.test.tsx`, `structural.ts` в `editor.audit.test.ts`, `(]` в `oracle`, `sourceStringLiterals` в `provenance.audit.test.ts`.
- **Impact Surface**: `arrival-syntax`, `arrival-sugarcoat`, `arrival-types-bridge`, `arrival-lsp`, `arrival-codemirror`, `arrival-cli`, `arrival-overridable-lens`, `arrival-provenance`, `arrival/oracle`.
- **Industry-Standard решение / Выгрузка кода**:
  - Написать один чистый sync `SchemeLexer` в `arrival-syntax` (с опциями `tolerant: boolean` для недозакрытых форм в IDE/CLI и `preserveCR: boolean`) и удалить **15+** самописных посимвольных циклов по всему монорепо (`topFormSpans`, сканеры в `lsp`, `cli`, `sugarcoat`, `oracle`, `provenance`).
- **План реализации и верификации**:
  1. Добавить токенизацию `#|...|#` (с вложенностью по R7RS), `#;`, `|...|`, `#(...)` / `#u8(...)`, корректный разбор `#\<char/name>` (включая `#\;`, `#\"`, `#\(`, `#\newline`) и проверку парности `(...)` / `[...]` / `{...}`.
  2. Перевести сканеры `sugarcoat-read.ts` на `SchemeLexer`, удалив ручные циклы.
  3. Прогнать `parse.audit.test.ts` + `sugarcoat-char.audit.test.ts` -> все `8` тестов (и все пакетные тесты) должны стать зелёными.
- **Оценка**: `L`

#### P0-2. Ядро `packages/arrival`: Reader, Evaluator, Macro, Values и Async Parser — `[DONE]`

- **Файлы и символы**:
  - [`AString.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/values/primitives/AString.ts) (строки 78–80 `tf("map")` vs `ACallable`; `freeze()` V8 dict-deopt; IIFE на `String.prototype`), [`APair.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/values/primitives/APair.ts) (`mark_cycles` O(N^2)), [`ASymbol.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/values/primitives/ASymbol.ts), `values/primitives/AInexact.ts`.
  - [`evaluator.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/eval/evaluator.ts) (`AKernelKeyword` fallback на строках 2761–2765; `cond`/`case` `=>` через `is_callable` на строках 1901, 2052, 2188; `normalizeBindings` на `[a 1]` теряет `location`; `stampUseSiteSpan` выход на `!(node instanceof APair)`).
  - [`match.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/eval/syntax-rules/match.ts) & `transcribe.ts` (пропуск `ADict` `{...}`).
  - [`parsing.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/reader/parsing.ts) (`parse_string` через `JSON.parse`, `ucs2decode`, `parseBigInt`, `#e` рационализация, literal `\x07` в `BAR_SYMBOL_MNEMONICS.a`), [`numeric.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/env/r7rs/numeric.ts) (`simplestInRange` уже есть!), `reader/foldcase.ts` (1446 LOC).
  - `typecheck.ts:91` (`"a array"`), `errors.ts:181-189` (`isHostRuntimeBug` V8 regex), `reader/Parser.ts` (async `parse` без реальной нужды, ~30 `await parse` вызовов).
- **Тест-индикатор**:
  - Все 7 `negative:` в [`core-reader-eval.audit.test.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/__tests__/audit/core-reader-eval.audit.test.ts).
- **Impact Surface**: Вся семантика ядра Arrival и все потребители `parse()` (включая `execution-graph`, `overridable-lens`, тесты).
- **Industry-Standard решение / Выгрузка кода**:
  - Удалить `reader/foldcase.ts` (1446 LOC, 1:1 таблица с 454 расхождениями от Unicode CaseFolding) и использовать уже установленный `fold-case@1.0.0` (как в `strings.ts`/`chars.ts`).
  - Заменить `ucs2decode` -> `[...s]`, `parseBigInt` -> `BigInt(prefix + digits)`, 7 копий regex на `Symbol.toString()` -> `sym.description`, ручной `floatToRational` -> существующий Stern-Brocot `simplestInRange` (`numeric.ts:619`), удаление `String.prototype` monkey-patch и `delete`+`defineProperty` в `AString.freeze()`.
- **План реализации и верификации**:
  1. Исправить порядок поиска в `evaluator.ts` (сначала лексический scope, затем `AKernelKeyword`), проверку `=>` с `is_callable` на `is_applyable`, сохранение `location` в `normalizeBindings` и рекурсию `ADict` в `syntax-rules` (`match`/`transcribe`).
  2. Переписать `AString[tf("map")]` с поддержкой `ACallable` (через `apply`), убрать `JSON.parse` из `parse_string` (добавив `\a`, `\<newline>`), починить `#e1e-7` через `simplestInRange` и грамматику `a`/`an` в `typecheck.ts`.
  3. Добавить `parseSync` / `parseSexprs` и перевести ~30 синхронных потребителей.
  4. Прогнать `core-reader-eval.audit.test.ts` + полный `packages/arrival` test suite.
- **Оценка**: `L`

#### P0-3. Исключения (`guard`), асинхронные компараторы, R7RS/SRFI stdlib и провенанс-хвосты — `[DONE]`

- **Файлы и символы**:
  - [`exceptions.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/env/r7rs/exceptions.ts) (`guard` компиляция в `try/catch` и дубль `(else (raise var))`), [`lists.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/env/r7rs/lists.ts) (sync `member`/`assoc`; `memq` `inputRest: z.pair`), [`strings.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/env/r7rs/strings.ts) (`string->list`, `list->string`, `string-map`, `substring`), `chars.ts`, `vectors.ts:211` (`vector->list`).
  - `ACallable.ts:307-334` (`wrapLambdaArgs` ломает `(eq? p p)` / `(eqv? g g)`), [`srfi-128.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/env/srfi/srfi-128.ts) (`default-comparator` должен быть значением, `ordering = #f`, doors), `srfi-95.ts` & `op-helpers.ts:201-220` (`RegionScope`, async comparator), `srfi-43.ts` (`i` arg vs SRFI-133), [`srfi-189.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/env/srfi/srfi-189.ts) (`just?`/`left?`/`right?`/`nothing?`), `srfi-1.ts` (`delete`/`delete-duplicates` `[=]`), `srfi-13.ts` (`validateCriterion`), `define-record-type` (`Unbound` вместо door).
  - [`builder.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/provenance/wireframe/builder.ts) (`cur !== nil` на строке 928!).
- **Тест-индикатор**:
  - 6 `negative:` в [`contracts-stdlib-oracle.audit.test.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/__tests__/audit/contracts-stdlib-oracle.audit.test.ts) (`member` lambda, `memq` contract, inner `guard`, `substring` provenance, `default-comparator`, `just?`).
- **Impact Surface**: Все пользовательские Scheme-программы, R7RS compatibility (`chibi`), provenance tracking на строках/списках, SRFI контракты.
- **План реализации и верификации**:
  1. Сделать `guard` через `%current-handlers` стек + `dynamic-wind` / переустановку обработчиков (и поддержкой `raise-continuable` в re-raise), убрать дубль `(else ...)`.
  2. Перевести `member`/`assoc`/`sort` на `await` компаратора (с открытием `RegionScope` в `deriveSortCompare`), поправить `memq` на `input: [z.schemeValue, z.listAlike]`, расставить `withInputProvenance` / `mintVerdict` на `substring`, `string->list`, `list->string`, `string-map`, `chars`, `vector->list`.
  3. Сделать `default-comparator` значением по SRFI-128 (сохранив или задепрекейтировав вызов), добавить проверку длины `cdr`/`cddr` в `srfi-189`, исправить `cur !== nil` в `builder.ts:928` и поставить `symbol.notImplemented` дверь на `define-record-type`.
  4. Прогнать `contracts-stdlib-oracle.audit.test.ts` и `chibi` compliance tests.
- **Оценка**: `L`

#### P0-4. Потеря полей в `common/symbols/*` и загрязнение `SYNTH_NAMES` / фантомных подсказок — `[DONE]`

- **Файлы и символы**:
  - `packages/arrival/src/common/symbols/{define,keyword,macro,sequence}.ts`, [`_bake.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/common/symbols/_bake.ts), `vocabulary.ts:204-229`, `rosetta.ts` (`validate`).
  - [`kwargs-rejection.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/common/kwargs-rejection.ts), `unbound-variable.ts:42,108,150-156`, [`ASymbol.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/values/primitives/ASymbol.ts) (строка 234).
- **Тест-индикатор**:
  - `negative:` для `symbol.keyword`, `symbol.define`, `symbol.macro` + `:bar` -> `:car` (`SYNTH_NAMES`) в [`contracts-stdlib-oracle.audit.test.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/__tests__/audit/contracts-stdlib-oracle.audit.test.ts).
- **Impact Surface**: Качество LLM tool error messages, `Errors-as-Doors`, `rosetta`/LSP метаданные контрактов (`emit`, `narrows`, `refPolicy`, `preludeOnly`, `requiresConfig`).
- **Industry-Standard решение / Выгрузка кода**:
  - Для нечёткого подбора ключей использовать один лёгкий helper (или уже существующую дистанцию без подмешивания глобальных `["car", "cdr"]` в чужие plain-record схемы); убрать мёртвый `validate` из `rosetta.ts` и фантомные подсказки несуществующих `parse-json`/`detect-parse`.
- **План реализации и верификации**:
  1. Пробросить `doc`, `metadata`, `emit`, `narrows`, `refPolicy`, `preludeOnly`, `requiresConfig` через `symbol.define` / `keyword` / `macro` / `sequence` в `contractOf(...)` и поправить `parseNameDoc` для `symbol.macro`.
  2. Исключить `SYNTH_NAMES = ["car", "cdr"]` из кандидатов `kwargs-rejection.ts` и убрать фантомные подсказки `parse-json`/`detect-parse`.
- **Оценка**: `S`

#### P0-5. Провенанс, Reflect Capability, Реактивность Trace и выгрузка ~3184 LOC мёртвого Replay/Store — `[PARTIAL — все 16 provenance audit-тестов зелёные; `packages/arrival/src/provenance/replay.ts`(~1563 LOC) и`store/\*` ещё остаются в дереве]`

- **Файлы и символы**:
  - [`reflect/capability.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-provenance/src/reflect/capability.ts) (строки 99–134 проглатывают `:at` и extra args через `z.dynamic`), `result-handle.ts:135,148,219,240` (теряется `AbortSignal`).
  - [`trace.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-provenance/src/trace.ts) (`ObservableEvalTrace` не тикает на `exit()` и `clear()` -> костыль `#revision` в `arrival-execution-graph/src/capture.ts`).
  - [`verdict.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-provenance/src/verdict.ts) (`sourceStringLiterals`, `verdictLeafValues` без `AJSArray`), [`uneval.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-provenance/src/analysis/uneval.ts) (игнорирует `opts.source`, мутирует `scope` и `trace`), `trace-to-forest.ts` / `trace-to-regions.ts` (`letrec*`).
  - `packages/arrival/src/provenance/slice.ts:263-269` (`resolveReadIds` no-op, вызывается в [`verdict.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-provenance/src/verdict.ts#L382)), `provenance/{replay,replay-walk,replay-memo,offload}` + `store/{fakes,aggregate,flush,tiering,hash,emit}` (~3184 LOC), `MintRecord` / `q16-harness.ts`, `--ir-lineage` (GATE G2) и 4 открытых ledger gaps.
- **Тест-индикатор**:
  - Все 6 `negative:` в [`provenance.audit.test.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-provenance/src/__tests__/audit/provenance.audit.test.ts).
- **Impact Surface**: Юридическая целостность provenance verdict, реактивность UI-графа (`execution-graph`), размер и чистота `packages/arrival`.
- **Industry-Standard решение / Выгрузка кода**:
  - Принять решение по ~3184 LOC `provenance/replay*` + `store/*` (живой replay всё равно сломан `MintRecord`/`q16-harness` и имеет `0` prod-потребителей): либо удалить/архивировать до фактической интеграции `--ir-lineage`, либо при оставлении заменить `sha256Pure` -> **`@noble/hashes/sha2`**, `ReplayMemo` -> **`lru-cache@11.5.2`** (уже в lockfile), ручной JSON-каноникализатор в `store/emit.ts`/`offload.ts` -> существующий `canonicalJson` (`run-cache.ts:76-109`), 420-строчный свич-дубликат `replay.ts`/`replay-walk.ts` свести в одну таблицу; `store/fakes.ts` вынести в тесты.
  - В `arrival-provenance` заменить 5 копий AST duck-typer'а и 3 самописных `writeForm` на **`@here.build/arrival-serializer`** + **`arrival-syntax`**.
- **План реализации и верификации**:
  1. Пробросить optional `:at` (`FieldPath`) в `circuit`/`grounded?`/`attest`, убрать `z.dynamic`, прокинуть `AbortSignal` в `ResultHandle`.
  2. Сделать `exit()` и `clear()` в `ObservableEvalTrace` полноценными MobX actions (сброс `#entriesBox` и `_entries`), убрав `#revision` в `arrival-execution-graph`.
  3. Заменить `sourceStringLiterals` на токен-сканер (без `;`-комментариев и с unescape `\n`), научить `verdictLeafValues` обходить `AJSArray`, изолировать `scope`/`trace` в `buildUneval` и добавить `letrec*`.
  4. Проверить `resolveReadIds` и выбрать путь для `replay`/`store` (~3184 LOC).
- **Оценка**: `L`

#### P0-6. Модули: паритет `.yaml`/`.toml` с `.json`, `TomlDate`, Handlebars nested validation & sealing — `[DONE]`

- **Файлы и символы**:
  - [`arrival-modules`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-modules/src): `ext-yaml.ts`, `ext-toml.ts` (нет `normalizeToJson`, `AJSArray`/`AJSObject` вместо `APair`/`ADict`), `loader-capability.ts` (гонка на `session.dirStack` при конкурентном `map require`), [`template-analyze.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-modules/src/handlebars/template-analyze.ts) (мёртвые `root`/`cursor` на строках 70–75, 187 и глобальный `Handlebars`), `handlebars/compile.ts` (утечка `:info`/`:render` на `CompiledTemplate` `TODO(@arrival.private)`), `parse-jsonc.ts` (111 LOC).
- **Тест-индикатор**:
  - Все 5 `negative:` в [`modules.audit.test.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-modules/src/__tests__/audit/modules.audit.test.ts).
- **Impact Surface**: Надёжность импорта конфигов `.yaml`/`.toml`, безопасность capability-мембраны шаблонов Handlebars, LSP резолвинг `require`.
- **Industry-Standard решение / Выгрузка кода**:
  - Заменить самописный `parse-jsonc.ts` (111 LOC) на **`jsonc-parser@3.3.1`** (уже в lockfile); ручной LRU в `handlebars/compile.ts` на **`lru-cache@11.5.2`** (уже в lockfile); локальный `Handlebars.create()` вместо глобального синглтона.
- **План реализации и верификации**:
  1. Добавить `normalizeToJson` в `.yaml`/`.toml` (преобразование `TomlDate` в ISO-строки, `APair`/`ADict` боксинг на уровне `.json`), заменить `session.dirStack` на immutable per-frame контекст.
  2. Починить `template-analyze.ts` (`cursor` при `#each` и `#with`) и запечатать `CompiledTemplate` брендированным непрозрачным handle'ом, запретив `:info`/`:render` снаружи.
  3. Выгрузить `parse-jsonc.ts` -> `jsonc-parser` и LRU -> `lru-cache`; обучить LSP `resolveRequireType` распознавать `.yaml`/`.toml`.
- **Оценка**: `M`

#### P0-7. Критичные контракты `arrival-serializer` — `[DONE]`

- **Файлы и символы**:
  - [`serializer.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-serializer/src/serializer.ts): строки 507–510 и 673–676 (`context.symbol` -> `:keyword`), 924–934 (`FORCE_QUOTED_STRING_MARKER`/`TAGGED_MARKER` без `escapeSchemeString`), 945 (`"10n"`), 949 (бэктики), 952 (`"'hello'"`), 1191–1194 (`maxTotalChars` жёсткий `.slice()` по строке), обработка `ADict`/`AVector`/`ABytevector`/`ACallable`.
- **Тест-индикатор**:
  - Все 4 `negative:` в [`serializer.audit.test.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-serializer/src/__tests__/audit/serializer.audit.test.ts) (при сохранении всех 4 `positive:` включая pinned `"hello world"` / `"hello"`!).
- **Impact Surface**: Каждое место, где результат или контекст сериализуется в парсибельный Scheme для LLM, IDE, `arrival-provenance` и `execution-graph`.
- **План реализации и верификации**:
  1. Исправить `context.symbol` (голый валидный символ вместо `:keyword` или `|...|` при спецсимволах).
  2. Пропускать `FORCE_QUOTED_STRING_MARKER`/`TAGGED_MARKER` через полный `escapeSchemeString`; в строковых эвристиках оставить только pinned идентификаторы без искажения `"10n"` и `"'hello'"`.
  3. Заменить строковый `.slice()` при `maxTotalChars` на структурную обрезку AST/списков перед рендерингом (с пометкой бюджетного маркера внутри закрытой скобки/словаря).
  4. Добавить прямую сериализацию `ADict`, `AVector`, `ABytevector`, `ACallable` без обратного аллоцирования через `toJS`.
- **Оценка**: `M`

---

### Приоритет P1 — Type Lens, LSP, CodeMirror, Overridable Lens & Execution Graph

#### P1-1. Единая типовая модель: Prelude ↔ Runtime Drift и выгрузка `arrival/src/type-layer` — `[PARTIAL — `\_TEMPLATE.d.ts`, `sort.d.ts`, `eqv?`, `cxr.d.ts`и удаление 12 фантомных builtins выполнены;`packages/arrival/src/type-layer/` ещё не удалён]`

- **Файлы и символы**:
  - `packages/arrival/src/type-layer/` (**1608 prod LOC**, `0` продакшен-вызовов в репо; тянет `typescript` и `zod-to-ts` вопреки контракту `emit/index.ts`; несовместимая модель `Cons<T>|null` против `T[]` в прелюде и LSP; падает `printType(z.listAlike)` на `z.custom`; неверный маппинг `z.symbol -> string`, `z.bigint -> number`; пустой `rosettaTypesOf(env)` в `env-registries.ts`).
  - `packages/arrival-internals-types-prelude`: `_TEMPLATE.d.ts` (`ArrShape`), `sort.d.ts`, `builtins/*.d.ts` (12 фантомных функций: `clone`, `flatten`, `max-by`, `split`, `replace`, `search`, `match`, `escape-regex`, `array?`, `function?`, `object?`, `regex?`; нет **176** не-`define` функций + `c[ad]+r` + **76** `symbol.define`; нет `@?`, `eqv?`, `cddr`, `SchemeValue`, type guards для `null?`/`empty?`/`just?`/`left?`).
- **Тест-индикатор**:
  - Все 2 `negative:` в [`prelude-drift.audit.test.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-internals-types-prelude/src/__tests__/audit/prelude-drift.audit.test.ts).
  - 3 `negative:` дрейфа в [`lsp.audit.test.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-lsp/src/__tests__/audit/lsp.audit.test.ts) (`(sort ... <)`, `(@? ...)`, `eqv?`/`cddr` + 16 фантомных completion-символов).
- **Industry-Standard решение / Выгрузка кода**:
  - Принять `T[]` единой несущей списков для type lens, свести `type-layer` (1608 LOC) до чистого генератора контрактов без runtime-зависимости от `typescript`/`zod-to-ts` или удалить мёртвую ветвь; завести авто-тест паритета «каждый builtin в прелюде ∈ `BASE_ROSTER` (или явный список синтаксиса), а `BASE_ROSTER` покрыт прелюдом».
- **План реализации и верификации**:
  1. Починить `sort.d.ts` (SRFI-95 булев предикат `(a: T, b: T) => boolean`), добавить `@?`, `eqv?`, `c[ad]+r`, недостающие 176+76 деклараций и `SchemeValue`, удалить 12 фантомных имён, обновить `_TEMPLATE.d.ts`.
  2. Добавить TypeScript type guards (`is ...`) для `null?`, `empty?`, `just?`, `left?` и выровнять `type-layer` / `env/` overrides.
- **Оценка**: `L`

#### P1-2. Эмиттер `arrival-types-bridge` и удаление лишнего прохода `@here.build/lexical-namer` — `[DONE (все audit-тесты `emit-drift`, `shadowing-cond-macros`, `(@? ...)`и`(not (string? v))` зелёные)]`

- **Файлы и символы**:
  - `packages/arrival-types-bridge/src/emit.ts`, `names.ts`, `scheme-scope.ts`, `packages/arrival-internals-types-prelude/src/builtins/*` (маппинг спецформ).
- **Тест-индикатор**:
  - Все 5 `negative:` в [`emit-drift.audit.test.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-types-bridge/src/__tests__/audit/emit-drift.audit.test.ts) (`[1 2 3]`, `{:a 1 :b 2}`, `let [a 1 b 2]`, `get-in`, `quasiquote`).
  - Плюс `negative:` `(not (string? v))` narrowing в [`lsp.audit.test.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-lsp/src/__tests__/audit/lsp.audit.test.ts).
- **Industry-Standard решение / Выгрузка кода**:
  - Убрать дорогой полный граф `@here.build/lexical-namer` на каждом вызове `emitTypes`: из всего результата используются лишь 2 булевых флага тени (`emit.ts:375,661`) — достаточно простого лексического стека имён.
- **План реализации и верификации**:
  1. Поддержать `[...]` литералы как массивы/кортежи, `{...}` как object literals, `[a 1 b 2]` биндинги в `let`/`let*`, рантайм-порядок аргументов `get-in`, опускание `quasiquote`/`unquote`, `@?`, `case`/`cond =>`/`do`/`while`/`try`, `define/overridable` с тегом схемы, TDZ в `let`, откат `Buf` при ошибке посреди формы и составное сужение `(not (string? v))`.
  2. Удалить 8 фантомных Ramda-имён и убрать возможность `set!` через `let` мутацию.
- **Оценка**: `L`

#### P1-3. Баги `arrival-lsp`, удаление дубликатов Sugarcoat и RPC offload — `[PARTIAL — все 12 LSP audit-тестов зелёные, `CALLABLE_SIG`заменён на Checker API;`ls-client.ts`/`ls-server.ts`и`arrival-sugarcoat/src/names.ts` ещё не выгружены]`

- **Файлы и символы**:
  - [`service-core.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-lsp/src/service-core.ts) (`narrowsMembers`, `findCursorRole` на `CallExpression`, `ctx.declaredNames` только для `define`, `CALLABLE_SIG = /=>/`, `getHeadReturnsArray`/`getSlotIsStringTyped` uncalled, `getDefinitionAtPosition` без `balancePrefix`), [`host-prelude.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-lsp/src/host-prelude.ts) (`isFunctionTailSignature`), `require-path.ts:95`, `ls-client.ts`/`ls-server.ts` (~333 SLOC ручного RPC).
  - [`arrival-sugarcoat/src/names.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-sugarcoat/src/names.ts) (**477 LOC**, `0` prod callers -> тянет `pluralize` + `lexical-namer`) и `param-hints.ts` (183 LOC дублирует LSP `provideInlayHints` без скоупинга).
- **Тест-индикатор**:
  - 4 оставшихся `negative:` в [`lsp.audit.test.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-lsp/src/__tests__/audit/lsp.audit.test.ts) (`(ask :model )`, `$dash$` на `let`, `list` `callable: true`, HOF `isFunctionTailSignature`).
- **Industry-Standard решение / Выгрузка кода**:
  - Заменить regex `CALLABLE_SIG = /=>/` на штатный TS Compiler API `checker.getSignaturesOfType(type, ts.SignatureKind.Call).length > 0`.
  - Заменить самописный RPC `ls-client.ts`/`ls-server.ts` (~333 SLOC) на **`comlink`** или **`birpc`**.
  - Удалить мёртвый `arrival-sugarcoat/src/names.ts` (477 LOC) и перевести hint'ы на `service.provideInlayHints` (удалив `param-hints.ts` 183 LOC и зависимость `pluralize`).
- **План реализации и верификации**:
  1. Пробросить `narrowsMembers`, исправить `findCursorRole` для kwargs-значений, регистрировать `let`/`lambda` имена в `declaredNames`, починить HOF-проверку `isFunctionTailSignature` и `checker.getSignaturesOfType`.
  2. Выгрузить RPC и удалить мёртвые 660 LOC из `arrival-sugarcoat`.
- **Оценка**: `M`

#### P1-4. `arrival-overridable-lens`: Статико-рантайм паритет и перенос на общие интерфейсы — `[DONE]`

- **Файлы и символы**:
  - [`packages/arrival-overridable-lens`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-overridable-lens/src): `schema-fold.ts`, `extract.ts`, интеграция с CLI argv mapper.
- **Тест-индикатор**:
  - Все 4 `negative:` в [`overridable-lens.audit.test.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-overridable-lens/src/__tests__/audit/overridable-lens.audit.test.ts) (`4-arg define/overridable`, числовой тег `42`, dotted tail, `(s/object (s/string))`).
- **План реализации и верификации**:
  1. Уйти от duck-typing + async `parse()` на `@here.build/arrival/reflect-internals` + sync `arrival-syntax` (после P0-1/P0-2).
  2. Выровнять все 6 расхождений с рантаймом: reject арности > 3 для `define/overridable`, reject не-списочных / dotted хвостов в `s/array`, отказ на числах/булевых тегах, строгая проверка `s/field` внутри `s/object` (и отказ `s/field` вне его), строковый `description`, запрет двойного `s/optional`.
  3. Дореализовать CLI argv mapper по контракту схем.
- **Оценка**: `M`

#### P1-5. `arrival-execution-graph`: Поддержка `define/overridable` и выгрузка ручной ELK-обвязки — `[PARTIAL — `define/overridable`и все 8 audit-тестов зелёные;`layout.ts`(1556 LOC с`permutations()`) ещё не выгружен на ELK]`

- **Файлы и символы**:
  - [`build-plan.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-execution-graph/src/build-plan.ts), `dataflow.ts` (async `parse`), `progress.ts` & `capture.ts` (идентичность `ask` по имени строки ломается при `(define (ask x) x)`), `GraphView.tsx:108-183` (ручной preview вместо `arrival-serializer`), CSS `[data-unplanned]`, `layout.ts` (1556 LOC: `elk.layered.* = INTERACTIVE`, ручной `(n!)^3` `permutations()` на 690–698 и ~370 LOC ручного bus routing).
- **Тест-индикатор**:
  - `negative:` `(define/overridable x (s/string) ...)` в [`execution-graph.audit.test.tsx`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-execution-graph/src/__tests__/audit/execution-graph.audit.test.tsx).
- **Industry-Standard решение / Выгрузка кода**:
  - Выгрузить ~370 LOC самописного bus routing и `permutations()` из `layout.ts` на штатные настройки **`elkjs@0.11.1`**: `mergeEdges`, `mergeHierarchyEdges`, `junctionPoints`, `FIXED_SIDE` + `CENTER`, `wrapping.strategy`, `NETWORK_SIMPLEX` + `considerModelOrder`, `laid.labels`.
  - Убрать полное исполнение `execState("(begin)")` в `vocabulary.ts` и заменить preview в `GraphView.tsx` на `@here.build/arrival-serializer`.
- **План реализации и верификации**:
  1. Добавить распознавание `define/overridable` в `build-plan.ts` (и довести `RenderPort.path` Phase-2, `[data-unplanned]` стиль и бейдж).
  2. Перейти на sync AST (`arrival-syntax`) в `dataflow.ts` и идентификацию `ask` по ссылке/символу, а не по строке `__name__`.
  3. Заменить самописный роутинг и `permutations()` в `layout.ts` на опции `elkjs@0.11.1` + проверить визуальные снэпшоты графа.
- **Оценка**: `L`

#### P1-6. `arrival-codemirror`: Переход с legacy `StreamLanguage` на `@lezer/lr` и починка `structural.ts` / IDE-хука — `[PARTIAL — все 5 `editor.audit.test.ts`зелёные;`scheme-sugarcoat.ts`всё ещё использует`StreamLanguage`]`

- **Файлы и символы**:
  - [`structural.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-codemirror/src/structural.ts) (блокировка команд при `/#[\\|]/`, `barfForward`/`spliceForm` regex `/[([]/` без `{}`, `strictDeleteFilter` без `{`/`}`), `FORM_COMPLETIONS` (предлагает 11 забаненных/нереализованных форм вроде `call/cc`, `set!`), `SchemeEditor.tsx:104-111` (сбрасывает `setSchemeIdeOpenPath(null)` без проверки владельца, игнорирует внешний `value` в режиме `"sugarcoat"`), `sugarcoatSurfaceLints = []`, `use-scheme-ide.ts` (8000ms зависание без хоста, 18 sync canaries на старте, 6 `console.info`, утечка `Worker`/`MessagePort`).
- **Тест-индикатор**:
  - Все 3 `negative:` в [`editor.audit.test.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-codemirror/src/__tests__/audit/editor.audit.test.ts).
- **Industry-Standard решение / Выгрузка кода**:
  - Заменить legacy `StreamLanguage` (который ломает `foldGutter: true` и автоотступы) на нормальную грамматику **`@lezer/lr`** с правильными узлами фолдинга, комментариев, `#\` литералов и `{}`/`[]`/`()`.
- **План реализации и верификации**:
  1. Убрать `/#[\\|]/` блок и поддержать `{`/`}` + `#\` в `structural.ts`, очистить `FORM_COMPLETIONS` от `Errors-as-Doors`/неподдерживаемых форм.
  2. Исправить `SchemeEditor.tsx` ownership и `use-scheme-ide.ts` lifecycle (отмена воркера при размонтировании, ленивые canary или проверка в dev, без `8000ms` таймаута).
  3. Перевести подсветку/фолдинг на `@lezer/lr`.
- **Оценка**: `L`

---

### Приоритет P2 — CLI UX, Выгрузка терминального стека, Oracle Layer T и гигиена ядра `arrival`

#### P2-1. Баги `arrival-cli`: `check (require)` bypass, `,lens`, `?` help, Exit Code `2`, Delete & Markdown — `[DONE (все CLI audit-тесты зелёные)]`

- **Файлы и символы**:
  - [`cli.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-cli/src/cli.ts) (строки 199–203: пропускает проверку любого файла с токеном `require`; неизвестный флаг -> exit `1` вместо `2`; нет `--version` при готовом `readOwnVersion()`), [`repl-ink.tsx`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-cli/src/repl-ink.tsx) (строка 495 `,lens` не перерисовывает `<Static>`, строка 416 `key.delete` стирает назад; нет двустороннего Sugarcoat-ввода), [`greeting.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-cli/src/greeting.ts) (`? for help` vs `Unbound symbol ?`), `repl-fold.ts:112` (`ReplValidationEvent` мёртв), `markdown.ts:42-44` (пишет OSC 8 при `mode === "none"`).
- **Тест-индикатор**:
  - 5 `negative:` CLI-тестов в [`cli-repl.audit.test.tsx`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-cli/src/__tests__/audit/cli-repl.audit.test.tsx) (`,lens`, `?`, `--nonexistent-flag` exit 2, `check (require ...)`, `highlightScheme` `#\;`).
- **План реализации и верификации**:
  1. Переместить историю REPL из неперерисовываемого Ink `<Static>` или поддержать версионированный перерендер истории при смене `,lens`; реализовать `,help` и `?` команду в REPL.
  2. Убрать глобальный skip проверки при наличии `require` в `cli.ts` (проверять с учётом известных локальных/json/yaml модулей вместо полного отключения `check`), вернуть exit code `2` для usage/unknown flags, подключить `--version` и поправить forward `Delete`.
  3. Исправить `highlightScheme` через `SchemeLexer` (P0-1) и убрать OSC 8 при `mode === "none"`.
- **Оценка**: `M`

#### P2-2. Выгрузка терминальной инфраструктуры в `arrival-cli` — `[OPEN]`

- **Файлы и символы**: `packages/arrival-cli/src/{config,markdown,ansi,wrap,repl-ink,painter,demo.tape,__visual__}` и `repl-interactive`.
- **Тест-индикатор**: Уменьшение поддерживаемого кода + визуальные/snapshot-тесты CLI без регрессий.
- **Industry-Standard решение / Выгрузка кода**:
  - `parseConfigShape` -> **`zod@4.5.4`** (уже установлен).
  - `markdown.ts` -> **`marked`** (+ компактный кастомный `Renderer` или `marked-terminal`).
  - Самописный `stripAnsi` -> **`node:util` `stripVTControlCharacters`**.
  - Самописный `wrapText` -> **`wrap-ansi@10.0.1`** (уже в lockfile).
  - Редактор Ink REPL: **НЕ** `node:readline`/`@inkjs/ui`, а частичная выгрузка на хуки Ink (**`usePaste` + `useCursor`**) + чистый функциональный редьюсер `repl-editor.ts` с сохранением live-подсветки, многострочного ввода и prefix-history.
  - Удалить legacy `ARRIVAL_REPL=classic` (`replInteractive` + `painter.ts`), неиспользуемый `curlyUnderline` + `@alcalzone/ansi-tokenize@0.3.0` (ломает colon-SGR `\x1b[4:3m` в `<Text>`), обновить `demo.tape` и рассмотреть **`ansi-to-svg`** для CI `__visual__`.
- **Оценка**: `M`

#### P2-3. `arrival/oracle` Layer T, Quoted Scope Leak и `static-validation` — `[DONE]`

- **Файлы и символы**:
  - [`scanner.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/oracle/scanner.ts) (O(N^2) prefix rescan, пропуск `(]` mismatch), [`sigma.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/oracle/sigma.ts) (не обходит `'quote`, поэтому `'(define fake-sym 1)` попадает в `validSymbols`), `oracle/env.ts:102` + `Layer T` stubs (`expectedType`/`produces`/`signatureOf`).
  - `static-validation/*` (`arity-mismatch` не реализован, `buildReferenceGraph` не экспортируется в `/lsp-internals`, `StaticValidationError extends Error` вместо `ArrivalError`).
- **Тест-индикатор**:
  - 2 `negative:` тестов `Audit 2.5` в [`contracts-stdlib-oracle.audit.test.ts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/src/__tests__/audit/contracts-stdlib-oracle.audit.test.ts) (`'(]'` and `'(define fake-sym 1)`).
- **План реализации и верификации**:
  1. Остановить сбор биндингов внутри `quote`/`'`/`quasiquote` в `sigma.ts` и заменить сканер скобок на инкрементальный стек из `SchemeLexer` (убрав O(N^2) rescan).
  2. Подключить реальный `arity-mismatch` и `Layer T`, отнаследовать `StaticValidationError` от `ArrivalError`, экспортировать `buildReferenceGraph` в `/lsp-internals`.
- **Оценка**: `M`

#### P2-4. Внутренняя гигиена `packages/arrival` и точечная выгрузка мелких модулей — `[PARTIAL — `resources.ts`удалён;`ASymbol`WeakRef и разметка`ErrorClass` не проводились]`

- **Файлы и символы**:
  - `@here.build/arrival/resources` (`0` импортов по репо -> заменить на стандартный TC39 **`Symbol.asyncDispose`** / `await using`).
  - `common/symbols/metadata.ts` (`0` prod callers) и `ResolvingAmbient.__resolvers__` (`0` prod callers) -> удалить.
  - `ErrorClass = "other"` (используется **35** раз в `arrival/src` + **25** подклассов вне `errors.ts` -> разметить явные доменные классы для `arrival-mercury-oracle`).
  - Утечка интернера `ASymbol` (глобальный `Map` растёт бесконечно без `WeakRef` + `FinalizationRegistry`; глобальный счётчик `gensym`), фантомные `RunContext`-параметры на `fromJs`/`coerceNumeric`/`consCell`/`APair.fromArray`, мёртвые поля `RosettaOptions.{returnEither,argProvenance}` и `ParsedProgram.{diagnostics,programHash}`.
- **План реализации и верификации**:
  1. Перевести cleanup ресурсов на `Symbol.asyncDispose` и удалить неиспользуемый subpath `/resources` + `metadata.ts` + `__resolvers__`.
  2. Перевести `ASymbol` таблицу интернирования на `WeakRef` + `FinalizationRegistry`, локализовать `gensym` в `RunContext`, подчистить фантомные параметры и доменные `ErrorClass` в `errors.ts`.
- **Оценка**: `M`

---

### Приоритет P3 — Документация, Language Guide и CI/Workspace Hygiene

#### P3-1. `docs/site` и `docs/site-draft`: Переезд подсветки на SSR Expressive Code и актуализация контента — `[OPEN]`

- **Файлы и символы**:
  - [`docs/site`](file:///Users/jabher/WebstormProjects/arrival/docs/site): `astro.config.mjs`, [`mount.mjs`](file:///Users/jabher/WebstormProjects/arrival/docs/site/scripts/mount.mjs), [`mounts.mjs`](file:///Users/jabher/WebstormProjects/arrival/docs/site/mounts.mjs), [`fix-ec-css.mjs`](file:///Users/jabher/WebstormProjects/arrival/docs/site/scripts/fix-ec-css.mjs), `src/scripts/scheme-samples.ts` (~349 KB client CM6 JS + 985 KB Monaspace, FOUC, хардкод `dark-plus` ломает `:root[data-theme="light"]`).
  - `docs/site-draft/embedding/harness-case-study.md:30-34` (5 локальных путей `/Users/jabher/...`, на документ ведёт ссылка из публичного [`README.md:64`](file:///Users/jabher/WebstormProjects/arrival/README.md#L64)), 27 русских outlines (`docs/site-draft/outlines/*` отстали от 34 английских страниц, Prettier превратил `__tests__` в `**tests**` в 3 файлах).
  - [`packages/arrival/docs/environments.md`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival/docs/environments.md) (§7/§10 про удалённые `degradation: "forbid"|"doors"`, `assembleEnv`, `lower()`).
- **Industry-Standard решение / Выгрузка кода**:
  - Заменить client-side CM6 на **SSR Starlight Expressive Code** (`sugarcoat.tmLanguage.json`, нормализованный с учётом светлой/тёмной темы).
  - Перенести генерацию `mount.mjs` (сейчас запускается дважды: `prebuild` + `astro.config.mjs` и маскирует `\u0000`) в штатный **Astro Content Layer loader** (`src/content.config.ts`), а обработку примеров — в Sätteri `mdastPlugins` (Astro 7 по умолчанию использует Sätteri!) вместо костыля `fix-ec-css.mjs`.
- **План реализации и верификации**:
  1. Убрать `/Users/jabher/...` пути из публично линкованного `harness-case-study.md` и починить `**tests**` + устаревшие §7/§10 `environments.md`; добавить `arrival-execution-graph` и `arrival/docs/numbers.md` в `README.md` / `mounts.mjs` (`generatedDirs` + `"language"`, `"capabilities"`).
  2. Перенести подсветку сниппетов на Expressive Code, удалить client CM6 + `fix-ec-css.mjs`.
- **Оценка**: `M`

#### P3-2. `arrival-language-guide`: Баг `score.mts`, сканер комментариев и гигиена пакета — `[PARTIAL — `deepEqual(null, undefined)`/ array-vs-object и`stripComments` (`lexScheme`) починены; `README.md`/`LICENSE.md`/локальный `vitest` suite ещё не добавлены]`

- **Файлы и символы**:
  - [`score.mts`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-language-guide/src/score.mts) (`deepEqual(null, undefined)` на строке 122 недостижим из-за ветки 120; `[1]` сравнивается равным `{"0": 1}`), `stripComments` (ломает `"Name=…;Age=…"` и не знает `#|...|#`), `@ts-expect-error TS5097` в `.mts`, отсутствие `README.md`, `LICENSE.md` и Vitest-набора.
- **Тест-индикатор**:
  - `negative:` `deepEqual(null, undefined)` в [`cli-repl.audit.test.tsx`](file:///Users/jabher/WebstormProjects/arrival/packages/arrival-cli/src/__tests__/audit/cli-repl.audit.test.tsx).
- **План реализации и верификации**:
  1. Исправить порядок проверок `null`/`undefined` и массив-vs-объект в `score.mts`.
  2. Перевести `stripComments` на `SchemeLexer` / токен-сканер, включить `allowImportingTsExtensions: true` (снять `@ts-expect-error TS5097`), добавить `README.md`, `LICENSE.md` и локальный `vitest` suite.
- **Оценка**: `S`

#### P3-3. CI/CD и Workspace-гигиена — `[OPEN]`

- **Файлы и символы**:
  - [`ci.yml`](file:///Users/jabher/WebstormProjects/arrival/.github/workflows/ci.yml) (пропущены `workerd` gate, `check:doc-anchors`, `docs:build` / `astro check`, матрица Node 22 для `--experimental-strip-types`).
  - [`docs.yml`](file:///Users/jabher/WebstormProjects/arrival/.github/workflows/docs.yml) (запускает `docs:build` без предварительного `pnpm build`).
  - 13 из 14 компилируемых пакетов (не чистят `dist/` перед сборкой и пакуют `.map` файлы; неконсистентные `exports` / `sideEffects` / отсутствие `engines`).
  - [`eslint.arrival.mjs`](file:///Users/jabher/WebstormProjects/arrival/eslint.arrival.mjs) (глобально отключено **67** правил, включая `unused-import`, `no-unnecessary-condition`, `security/*`, `promise/*`).
- **План реализации и верификации**:
  1. Добавить `pnpm build` в `docs.yml`; включить `workerd`, `check:doc-anchors`, `docs:build` и Node `22.18+` в `ci.yml`.
  2. Добавить очистку `dist/` (`rimraf`/`fs.rmSync`) и единый профиль `declarationMap`/`sourceMap`/`exports`/`sideEffects`/`engines` во все публичные пакеты.
  3. Провести целевой разбор 67 отключённых ESLint-правил, вернув критичные (`unused-imports`, `no-unnecessary-condition`, `promise/*`, `security/*`) с поэтапным закрытием предупреждений.
- **Оценка**: `M`
