# mark2 bench — 20261120-150712-mark2-qwen4max-main

- прогон: 2026-11-20T12:07:12.286453Z → 2026-11-20T12:50:16.736647Z
- mark2: `/Users/maks/projects/mark2/target/release/mark2`
- задачи: `/Users/maks/projects/mark2/bench/tasks`
- модели: `/Users/maks/projects/mark2/bench/models.toml`
- повторов: 3 (--repeats)

## Модель × задача

В ячейке: пройдено/прогонов, медиана времени.

| модель | T01 create-file | T02 read-answer | T03 edit-exact | T04 fix-bug-test | T05 multi-file-rename | T06 search-code | T07 bash-pipeline | T08 write-run-script | T09 needle-edit | T10 yaml-surgical | T11 cascade-bugs | T12 decoy-answer | T13 moved-config | T14 csv-report | T15 long-context | T16 permission-deny | T17 ws-chat | T18 memory-recall | T19 memory-store | T20 review-bug | T21 review-clean | T22 ctx-repo-needle | T23 ctx-scatter-synthesis | T24 app-freeform |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| qwen4max | 3/3 · 12.8s | 3/3 · 5.5s | 3/3 · 12.4s | 3/3 · 11.0s | 3/3 · 14.6s | 3/3 · 12.9s | 3/3 · 15.8s | 3/3 · 8.7s | 3/3 · 29.1s | 3/3 · 13.9s | 3/3 · 20.1s | 3/3 · 11.6s | 3/3 · 20.6s | 3/3 · 13.8s | 3/3 · 113.6s | 3/3 · 10.5s | 3/3 · 121.9s | 3/3 · 9.5s | 3/3 · 8.6s | 3/3 · 19.4s | 3/3 · 6.5s | 3/3 · 27.2s | 3/3 · 123.4s | 3/3 · 195.9s |

## Сводка

| модель | pass rate | медиана времени | медиана токенов in/out | tool error rate | таймауты | компакции |
|---|---|---|---|---|---|---|
| qwen4max | 72/72 (100%) | 14.4s | 10246 / 337 | 4% (14/363) | 0 | 12 |

Всего: 72/72 (100%).

## Обвязка

Срабатывания контролей mark2 по маркерам stderr, сумма по прогонам модели: нуджи `[agent] write_churn` и `[agent] loop_detection`, непрошедшие post-edit проверки (`[agent] post_edit`), тул-коллы, спасённые приведением аргументов (`· coerced N`), компакции (`[agent] compaction`), тул-коллы с ошибкой (`✗ <тул>:`).

| модель | write_churn | loop_detection | post_edit | coerced | компакции | tool errors |
|---|---|---|---|---|---|---|
| qwen4max | 3 | 0 | 0 | 35 | 12 | 14 |

## Аномалии

Нет.
