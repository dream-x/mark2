# mark2 bench — 20261216-015628-cmp-qwen4us-unsloth

- прогон: 2026-12-15T22:56:28.769909Z → 2026-12-15T23:33:09.529375Z
- mark2: `/Users/maks/projects/mark2/target/release/mark2`
- задачи: `/Users/maks/projects/mark2/bench/tasks`
- модели: `/Users/maks/projects/mark2/bench/models.toml`
- повторов: 1 (--repeats)
- температура: 0.0 (база ранера)

## Модель × задача

В ячейке: пройдено/прогонов, медиана времени.

| модель | T01 create-file | T02 read-answer | T03 edit-exact | T04 fix-bug-test | T05 multi-file-rename | T06 search-code | T07 bash-pipeline | T08 write-run-script | T09 needle-edit | T10 yaml-surgical | T11 cascade-bugs | T12 decoy-answer | T13 moved-config | T14 csv-report | T15 long-context | T16 permission-deny | T17 ws-chat | T18 memory-recall | T19 memory-store | T20 review-bug | T21 review-clean | T22 ctx-repo-needle | T23 ctx-scatter-synthesis | T24 app-freeform | T25 app-planned | T26 chat-freeform | T27 chat-planned |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| qwen4us | 1/1 · 6.4s | 1/1 · 5.3s | 1/1 · 6.3s | 1/1 · 6.3s | 1/1 · 6.3s | 1/1 · 6.3s | 1/1 · 5.8s | 1/1 · 7.1s | 1/1 · 8.9s | 1/1 · 6.5s | 1/1 · 8.6s | 1/1 · 6.7s | 1/1 · 6.3s | 1/1 · 6.6s | 1/1 · 34.5s | 1/1 · 4.1s | 1/1 · 42.1s | 1/1 · 6.8s | 1/1 · 5.6s | 1/1 · 8.3s | 1/1 · 6.0s | 1/1 · 9.3s | 1/1 · 22.4s | 1/1 · 1499.4s | 1/1 · 118.4s | 1/1 · 218.9s | 1/1 · 97.9s |

## Сводка

| модель | pass rate | медиана времени | медиана токенов in/out | tool error rate | таймауты | компакции |
|---|---|---|---|---|---|---|
| qwen4us | 27/27 (100%) | 6.7s | 8391 / 348 | 26% (82/314) | 0 | 3 |

Всего: 27/27 (100%).

## Обвязка

Срабатывания контролей mark2 по маркерам stderr, сумма по прогонам модели: нуджи `[agent] write_churn` и `[agent] loop_detection`, непрошедшие post-edit проверки (`[agent] post_edit`), тул-коллы, спасённые приведением аргументов (`· coerced N`), компакции (`[agent] compaction`), тул-коллы с ошибкой (`✗ <тул>:`).

| модель | write_churn | loop_detection | post_edit | coerced | компакции | tool errors |
|---|---|---|---|---|---|---|
| qwen4us | 2 | 66 | 1 | 0 | 3 | 82 |

## Аномалии

- [qwen4us] T24 повтор 1: mark2 вышел с кодом 1
- [qwen4us] T26 повтор 1: mark2 вышел с кодом 1
