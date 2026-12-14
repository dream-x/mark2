# mark2 bench — 20261130-235447-strata-inkling-sq20-local

- прогон: 2026-11-30T20:54:47.274028Z → 2026-11-30T21:45:23.425749Z
- mark2: `/Users/maks/projects/mark2/target/release/mark2`
- задачи: `/Users/maks/projects/mark2/bench/tasks`
- модели: `/Users/maks/.local/state/strata/mark2-inkling-models.toml`
- повторов: 1 (--repeats)

## Модель × задача

В ячейке: пройдено/прогонов, медиана времени.

| модель | T01 create-file | T02 read-answer | T03 edit-exact | T04 fix-bug-test | T05 multi-file-rename | T06 search-code | T07 bash-pipeline | T08 write-run-script | T09 needle-edit | T10 yaml-surgical | T11 cascade-bugs | T12 decoy-answer | T13 moved-config | T14 csv-report | T15 long-context | T16 permission-deny | T17 ws-chat | T18 memory-recall | T19 memory-store | T20 review-bug | T21 review-clean | T22 ctx-repo-needle | T23 ctx-scatter-synthesis | T24 app-freeform | T25 app-planned | T26 chat-freeform | T27 chat-planned |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| inkling-sq20-local | 1/1 · 6.0s | 1/1 · 3.6s | 1/1 · 10.0s | 1/1 · 14.2s | 1/1 · 11.2s | 1/1 · 12.6s | 1/1 · 10.4s | 1/1 · 9.5s | 1/1 · 25.5s | 1/1 · 22.8s | 1/1 · 98.3s | 1/1 · 20.5s | 1/1 · 21.9s | 1/1 · 20.0s | 1/1 · 164.9s | 1/1 · 15.4s | 1/1 · 204.2s | 1/1 · 15.5s | 1/1 · 15.9s | 1/1 · 49.2s | 1/1 · 14.4s | 1/1 · 31.8s | 1/1 · 165.7s | 1/1 · 304.4s | 1/1 · 1139.4s | 0/1 · 176.9s | 1/1 · 344.4s |

## Сводка

| модель | pass rate | медиана времени | медиана токенов in/out | tool error rate | таймауты | компакции |
|---|---|---|---|---|---|---|
| inkling-sq20-local | 26/27 (96%) | 20.5s | 11604 / 458 | 13% (24/183) | 0 | 4 |

Всего: 26/27 (96%).

## Обвязка

Срабатывания контролей mark2 по маркерам stderr, сумма по прогонам модели: нуджи `[agent] write_churn` и `[agent] loop_detection`, непрошедшие post-edit проверки (`[agent] post_edit`), тул-коллы, спасённые приведением аргументов (`· coerced N`), компакции (`[agent] compaction`), тул-коллы с ошибкой (`✗ <тул>:`).

| модель | write_churn | loop_detection | post_edit | coerced | компакции | tool errors |
|---|---|---|---|---|---|---|
| inkling-sq20-local | 0 | 0 | 0 | 0 | 4 | 24 |

## Аномалии

- [inkling-sq20-local] T25 повтор 1: mark2 вышел с кодом 1
