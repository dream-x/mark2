# mark2 bench — 20261120-145429-qwc-qwen4max-proj1

- прогон: 2026-11-20T11:54:29.278343Z → 2026-11-20T12:06:55.398732Z
- mark2: `/Users/maks/projects/mark2/bench/shims/mark2-qwc-shim.sh`
- задачи: `/Users/maks/projects/mark2/bench/tasks`
- модели: `/Users/maks/projects/mark2/bench/models.toml`
- повторов: 1 (--repeats)

## Модель × задача

В ячейке: пройдено/прогонов, медиана времени.

| модель | T25 app-planned | T26 chat-freeform | T27 chat-planned |
|---|---|---|---|
| qwen4max | 1/1 · 235.9s | 1/1 · 189.4s | 1/1 · 301.3s |

## Сводка

| модель | pass rate | медиана времени | медиана токенов in/out | tool error rate | таймауты | компакции |
|---|---|---|---|---|---|---|
| qwen4max | 3/3 (100%) | 235.9s | — | — | 0 | 0 |

Всего: 3/3 (100%).

## Обвязка

Срабатывания контролей mark2 по маркерам stderr, сумма по прогонам модели: нуджи `[agent] write_churn` и `[agent] loop_detection`, непрошедшие post-edit проверки (`[agent] post_edit`), тул-коллы, спасённые приведением аргументов (`· coerced N`), компакции (`[agent] compaction`), тул-коллы с ошибкой (`✗ <тул>:`).

| модель | write_churn | loop_detection | post_edit | coerced | компакции | tool errors |
|---|---|---|---|---|---|---|
| qwen4max | 0 | 0 | 0 | — | 0 | 0 |

## Аномалии

- [qwen4max] T25 повтор 1: сессия не записана
- [qwen4max] T26 повтор 1: сессия не записана
- [qwen4max] T27 повтор 1: сессия не записана
