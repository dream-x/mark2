# mark2 bench — 20261201-011636-strata-inkling-sq20-local

- прогон: 2026-11-30T22:16:36.999951Z → 2026-11-30T22:48:31.774745Z
- mark2: `/Users/maks/projects/mark2/target/release/mark2`
- задачи: `/Users/maks/projects/mark2/bench/tasks`
- модели: `/Users/maks/.local/state/strata/mark2-inkling-models.toml`
- повторов: 1 (--repeats)

## Модель × задача

В ячейке: пройдено/прогонов, медиана времени.

| модель | T01 create-file | T02 read-answer | T03 edit-exact | T04 fix-bug-test | T05 multi-file-rename | T06 search-code | T07 bash-pipeline | T08 write-run-script | T09 needle-edit | T10 yaml-surgical | T11 cascade-bugs | T12 decoy-answer | T13 moved-config | T14 csv-report | T15 long-context | T16 permission-deny | T17 ws-chat | T18 memory-recall | T19 memory-store | T20 review-bug | T21 review-clean | T22 ctx-repo-needle | T23 ctx-scatter-synthesis | T24 app-freeform | T25 app-planned | T26 chat-freeform | T27 chat-planned |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| inkling-sq20-local | 1/1 · 6.4s | 1/1 · 4.5s | 1/1 · 11.1s | 1/1 · 10.5s | 1/1 · 9.3s | 1/1 · 13.4s | 1/1 · 9.8s | 1/1 · 8.5s | 1/1 · 20.4s | 1/1 · 13.8s | 1/1 · 35.0s | 1/1 · 14.5s | 1/1 · 14.2s | 1/1 · 16.0s | 1/1 · 143.1s | 1/1 · 13.3s | 0/1 · 169.7s | 1/1 · 11.9s | 1/1 · 13.7s | 1/1 · 51.2s | 1/1 · 11.5s | 1/1 · 32.3s | 1/1 · 186.1s | 1/1 · 181.7s | 1/1 · 377.0s | 0/1 · 197.5s | 0/1 · 240.3s |

## Сводка

| модель | pass rate | медиана времени | медиана токенов in/out | tool error rate | таймауты | компакции |
|---|---|---|---|---|---|---|
| inkling-sq20-local | 24/27 (89%) | 14.2s | 10472 / 402 | 3% (4/126) | 0 | 4 |

Всего: 24/27 (89%).

## Обвязка

Срабатывания контролей mark2 по маркерам stderr, сумма по прогонам модели: нуджи `[agent] write_churn` и `[agent] loop_detection`, непрошедшие post-edit проверки (`[agent] post_edit`), тул-коллы, спасённые приведением аргументов (`· coerced N`), компакции (`[agent] compaction`), тул-коллы с ошибкой (`✗ <тул>:`).

| модель | write_churn | loop_detection | post_edit | coerced | компакции | tool errors |
|---|---|---|---|---|---|---|
| inkling-sq20-local | 0 | 0 | 0 | 0 | 4 | 4 |

## Аномалии

Нет.
