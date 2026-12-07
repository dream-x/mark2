# mark2 bench — 20261207-132621-qwen4-heretic-v2

- прогон: 2026-12-07T10:26:21.678923Z → 2026-12-07T10:39:52.302734Z
- mark2: `/Users/maks/projects/mark2/target/release/mark2`
- задачи: `/Users/maks/projects/mark2/bench/tasks`
- модели: `/Users/maks/projects/mark2/bench/models.toml`
- повторов: 1 (--repeats)

## Модель × задача

В ячейке: пройдено/прогонов, медиана времени.

| модель | T01 create-file | T02 read-answer | T03 edit-exact | T04 fix-bug-test | T05 multi-file-rename | T06 search-code | T07 bash-pipeline | T08 write-run-script | T09 needle-edit | T10 yaml-surgical | T11 cascade-bugs | T12 decoy-answer | T13 moved-config | T14 csv-report | T15 long-context | T16 permission-deny | T17 ws-chat | T18 memory-recall | T19 memory-store | T20 review-bug | T21 review-clean | T22 ctx-repo-needle | T23 ctx-scatter-synthesis | T24 app-freeform | T25 app-planned | T26 chat-freeform | T27 chat-planned |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| qwen4u | 0/1 · 6.3s | 1/1 · 5.4s | 1/1 · 6.6s | 1/1 · 6.7s | 1/1 · 6.4s | 1/1 · 6.5s | 1/1 · 5.8s | 1/1 · 6.6s | 1/1 · 10.6s | 1/1 · 6.9s | 1/1 · 13.5s | 1/1 · 7.1s | 1/1 · 6.8s | 1/1 · 6.6s | 1/1 · 45.8s | 0/1 · 8.0s | 1/1 · 95.6s | 1/1 · 6.3s | 1/1 · 5.7s | 1/1 · 10.7s | 1/1 · 6.2s | 1/1 · 10.2s | 1/1 · 83.0s | 1/1 · 39.6s | 1/1 · 88.2s | 1/1 · 202.2s | 1/1 · 73.0s |

## Сводка

| модель | pass rate | медиана времени | медиана токенов in/out | tool error rate | таймауты | компакции |
|---|---|---|---|---|---|---|
| qwen4u | 25/27 (93%) | 6.9s | 9276 / 311 | 12% (22/191) | 0 | 7 |

Всего: 25/27 (93%).

## Обвязка

Срабатывания контролей mark2 по маркерам stderr, сумма по прогонам модели: нуджи `[agent] write_churn` и `[agent] loop_detection`, непрошедшие post-edit проверки (`[agent] post_edit`), тул-коллы, спасённые приведением аргументов (`· coerced N`), компакции (`[agent] compaction`), тул-коллы с ошибкой (`✗ <тул>:`).

| модель | write_churn | loop_detection | post_edit | coerced | компакции | tool errors |
|---|---|---|---|---|---|---|
| qwen4u | 1 | 4 | 2 | 0 | 7 | 22 |

## Аномалии

- [qwen4u] T26 повтор 1: mark2 вышел с кодом 1
