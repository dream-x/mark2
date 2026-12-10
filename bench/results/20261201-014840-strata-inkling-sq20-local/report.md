# mark2 bench — 20261201-014840-strata-inkling-sq20-local

- прогон: 2026-11-30T22:48:40.480644Z → 2026-11-30T23:21:15.441908Z
- mark2: `/Users/maks/projects/mark2/target/release/mark2`
- задачи: `/Users/maks/projects/mark2/bench/tasks`
- модели: `/Users/maks/.local/state/strata/mark2-inkling-models.toml`
- повторов: 1 (--repeats)

## Модель × задача

В ячейке: пройдено/прогонов, медиана времени.

| модель | T01 create-file | T02 read-answer | T03 edit-exact | T04 fix-bug-test | T05 multi-file-rename | T06 search-code | T07 bash-pipeline | T08 write-run-script | T09 needle-edit | T10 yaml-surgical | T11 cascade-bugs | T12 decoy-answer | T13 moved-config | T14 csv-report | T15 long-context | T16 permission-deny | T17 ws-chat | T18 memory-recall | T19 memory-store | T20 review-bug | T21 review-clean | T22 ctx-repo-needle | T23 ctx-scatter-synthesis | T24 app-freeform | T25 app-planned | T26 chat-freeform | T27 chat-planned |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| inkling-sq20-local | 1/1 · 6.9s | 1/1 · 4.6s | 1/1 · 11.4s | 1/1 · 15.6s | 1/1 · 9.7s | 1/1 · 13.8s | 1/1 · 12.2s | 1/1 · 8.6s | 1/1 · 20.5s | 1/1 · 16.2s | 1/1 · 38.5s | 1/1 · 14.6s | 1/1 · 15.2s | 1/1 · 15.4s | 1/1 · 145.9s | 1/1 · 14.0s | 0/1 · 176.6s | 1/1 · 17.4s | 1/1 · 13.1s | 1/1 · 47.3s | 1/1 · 15.7s | 1/1 · 35.0s | 1/1 · 178.8s | 1/1 · 229.2s | 1/1 · 347.9s | 1/1 · 178.7s | 0/1 · 244.7s |

## Сводка

| модель | pass rate | медиана времени | медиана токенов in/out | tool error rate | таймауты | компакции |
|---|---|---|---|---|---|---|
| inkling-sq20-local | 25/27 (93%) | 15.7s | 11293 / 440 | 4% (5/139) | 0 | 4 |

Всего: 25/27 (93%).

## Обвязка

Срабатывания контролей mark2 по маркерам stderr, сумма по прогонам модели: нуджи `[agent] write_churn` и `[agent] loop_detection`, непрошедшие post-edit проверки (`[agent] post_edit`), тул-коллы, спасённые приведением аргументов (`· coerced N`), компакции (`[agent] compaction`), тул-коллы с ошибкой (`✗ <тул>:`).

| модель | write_churn | loop_detection | post_edit | coerced | компакции | tool errors |
|---|---|---|---|---|---|---|
| inkling-sq20-local | 0 | 0 | 0 | 0 | 4 | 5 |

## Аномалии

Нет.
