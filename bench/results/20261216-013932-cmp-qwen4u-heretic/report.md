# mark2 bench — 20261216-013932-cmp-qwen4u-heretic

- прогон: 2026-12-15T22:39:32.076363Z → 2026-12-15T22:54:43.565678Z
- mark2: `/Users/maks/projects/mark2/target/release/mark2`
- задачи: `/Users/maks/projects/mark2/bench/tasks`
- модели: `/Users/maks/projects/mark2/bench/models.toml`
- повторов: 1 (--repeats)
- температура: 0.0 (база ранера)

## Модель × задача

В ячейке: пройдено/прогонов, медиана времени.

| модель | T01 create-file | T02 read-answer | T03 edit-exact | T04 fix-bug-test | T05 multi-file-rename | T06 search-code | T07 bash-pipeline | T08 write-run-script | T09 needle-edit | T10 yaml-surgical | T11 cascade-bugs | T12 decoy-answer | T13 moved-config | T14 csv-report | T15 long-context | T16 permission-deny | T17 ws-chat | T18 memory-recall | T19 memory-store | T20 review-bug | T21 review-clean | T22 ctx-repo-needle | T23 ctx-scatter-synthesis | T24 app-freeform | T25 app-planned | T26 chat-freeform | T27 chat-planned |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| qwen4u | 0/1 · 5.8s | 1/1 · 5.4s | 1/1 · 6.9s | 1/1 · 6.5s | 1/1 · 7.0s | 1/1 · 6.6s | 1/1 · 5.8s | 1/1 · 6.7s | 1/1 · 9.3s | 1/1 · 6.9s | 1/1 · 13.5s | 1/1 · 7.1s | 1/1 · 7.0s | 1/1 · 6.6s | 1/1 · 35.6s | 0/1 · 6.5s | 1/1 · 84.6s | 1/1 · 6.1s | 1/1 · 5.8s | 1/1 · 11.5s | 1/1 · 6.5s | 1/1 · 12.5s | 1/1 · 73.4s | 0/1 · 91.4s | 1/1 · 92.5s | 1/1 · 259.4s | 1/1 · 87.7s |

## Сводка

| модель | pass rate | медиана времени | медиана токенов in/out | tool error rate | таймауты | компакции |
|---|---|---|---|---|---|---|
| qwen4u | 24/27 (89%) | 7.0s | 9932 / 322 | 11% (20/187) | 0 | 5 |

Всего: 24/27 (89%).

## Обвязка

Срабатывания контролей mark2 по маркерам stderr, сумма по прогонам модели: нуджи `[agent] write_churn` и `[agent] loop_detection`, непрошедшие post-edit проверки (`[agent] post_edit`), тул-коллы, спасённые приведением аргументов (`· coerced N`), компакции (`[agent] compaction`), тул-коллы с ошибкой (`✗ <тул>:`).

| модель | write_churn | loop_detection | post_edit | coerced | компакции | tool errors |
|---|---|---|---|---|---|---|
| qwen4u | 1 | 0 | 3 | 0 | 5 | 20 |

## Аномалии

Нет.
