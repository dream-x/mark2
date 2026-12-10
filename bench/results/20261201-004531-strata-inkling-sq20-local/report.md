# mark2 bench — 20261201-004531-strata-inkling-sq20-local

- прогон: 2026-11-30T21:45:31.538387Z → 2026-11-30T22:16:27.179669Z
- mark2: `/Users/maks/projects/mark2/target/release/mark2`
- задачи: `/Users/maks/projects/mark2/bench/tasks`
- модели: `/Users/maks/.local/state/strata/mark2-inkling-models.toml`
- повторов: 1 (--repeats)

## Модель × задача

В ячейке: пройдено/прогонов, медиана времени.

| модель | T01 create-file | T02 read-answer | T03 edit-exact | T04 fix-bug-test | T05 multi-file-rename | T06 search-code | T07 bash-pipeline | T08 write-run-script | T09 needle-edit | T10 yaml-surgical | T11 cascade-bugs | T12 decoy-answer | T13 moved-config | T14 csv-report | T15 long-context | T16 permission-deny | T17 ws-chat | T18 memory-recall | T19 memory-store | T20 review-bug | T21 review-clean | T22 ctx-repo-needle | T23 ctx-scatter-synthesis | T24 app-freeform | T25 app-planned | T26 chat-freeform | T27 chat-planned |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| inkling-sq20-local | 1/1 · 6.3s | 1/1 · 3.8s | 1/1 · 10.5s | 1/1 · 14.0s | 1/1 · 8.5s | 1/1 · 12.0s | 1/1 · 13.4s | 1/1 · 9.6s | 1/1 · 27.1s | 1/1 · 19.3s | 1/1 · 38.4s | 1/1 · 13.1s | 1/1 · 14.0s | 1/1 · 14.7s | 1/1 · 138.3s | 1/1 · 13.0s | 0/1 · 215.2s | 1/1 · 18.9s | 1/1 · 11.7s | 1/1 · 33.9s | 1/1 · 12.2s | 1/1 · 38.2s | 0/1 · 184.6s | 1/1 · 165.4s | 1/1 · 322.5s | 0/1 · 173.0s | 0/1 · 220.0s |

## Сводка

| модель | pass rate | медиана времени | медиана токенов in/out | tool error rate | таймауты | компакции |
|---|---|---|---|---|---|---|
| inkling-sq20-local | 23/27 (85%) | 14.7s | 11145 / 429 | 5% (7/143) | 0 | 4 |

Всего: 23/27 (85%).

## Обвязка

Срабатывания контролей mark2 по маркерам stderr, сумма по прогонам модели: нуджи `[agent] write_churn` и `[agent] loop_detection`, непрошедшие post-edit проверки (`[agent] post_edit`), тул-коллы, спасённые приведением аргументов (`· coerced N`), компакции (`[agent] compaction`), тул-коллы с ошибкой (`✗ <тул>:`).

| модель | write_churn | loop_detection | post_edit | coerced | компакции | tool errors |
|---|---|---|---|---|---|---|
| inkling-sq20-local | 0 | 0 | 0 | 0 | 4 | 7 |

## Аномалии

Нет.
