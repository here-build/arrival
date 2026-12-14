---
title: "Provenance and cache contracts"
description: "Черновой план страницы документации Arrival"
sidebar:
  order: 5
  badge:
    text: Draft
    variant: caution
---

> Редакционный черновик. Требует подготовки и проверки примеров перед публикацией.

## Задача страницы

Правильно объявлять поведение внешних функций.

## План содержания

- Входные и выходные кодеки — исполняемый контракт.
- Вывод provenance из осей контракта: `effectful` (по умолчанию `true`), `z.pipe(...)` и `output: []` (`source` / `pipe` / `mixed` / `void`-`sink`); опции коллбэков на `z.lambda` / `z.procedure` (`parallelizing`, `outOfTime`, `effectful`).
- Независимость осей provenance (`SymbolProvenanceMeta`) и `cacheClass`.
- queries/effects и требования к сериализуемости.
- Возвращающий значение эффект не объявлять void sink.
- Типы и метаданные для tooling выводятся из деклараций там, где поддержаны.

## Пример для подготовки

Источник записей, чистое преобразование и запись без результата; отдельная таблица record/replay для выбранных контрактов.

## Источники для проверки

- [packages/arrival/docs/writing-capabilities.md](https://github.com/here-build/arrival/blob/main/packages/arrival/docs/writing-capabilities.md)
- [packages/arrival/docs/environments.md](https://github.com/here-build/arrival/blob/main/packages/arrival/docs/environments.md)
