# mark2 bench — 20261120-155016-mark2-qwen4max-proj1

- прогон: 2026-11-20T12:50:16.756003Z → 2026-11-20T13:00:58.821786Z
- mark2: `/Users/maks/projects/mark2/target/release/mark2`
- задачи: `/Users/maks/projects/mark2/bench/tasks`
- модели: `/Users/maks/projects/mark2/bench/models.toml`
- повторов: 1 (--repeats)

## Модель × задача

В ячейке: пройдено/прогонов, медиана времени.

| модель | T25 app-planned | T26 chat-freeform | T27 chat-planned |
|---|---|---|---|
| qwen4max | 1/1 · 213.6s | 1/1 · 157.3s | 1/1 · 250.6s |

## Сводка

| модель | pass rate | медиана времени | медиана токенов in/out | tool error rate | таймауты | компакции |
|---|---|---|---|---|---|---|
| qwen4max | 3/3 (100%) | 213.6s | 129078 / 9574 | 2% (1/50) | 0 | 0 |

Всего: 3/3 (100%).

## Обвязка

Срабатывания контролей mark2 по маркерам stderr, сумма по прогонам модели: нуджи `[agent] write_churn` и `[agent] loop_detection`, непрошедшие post-edit проверки (`[agent] post_edit`), тул-коллы, спасённые приведением аргументов (`· coerced N`), компакции (`[agent] compaction`), тул-коллы с ошибкой (`✗ <тул>:`).

| модель | write_churn | loop_detection | post_edit | coerced | компакции | tool errors |
|---|---|---|---|---|---|---|
| qwen4max | 0 | 0 | 0 | 19 | 0 | 1 |

## Аномалии

Нет.
