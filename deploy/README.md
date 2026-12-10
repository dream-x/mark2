# Локальный стенд mark2

Compose поднимает OpenTelemetry Collector, Jaeger, Prometheus и Grafana. CLI запускается на одну задачу или интерактивную TUI-сессию. На Mac Strata запускается на хосте и использует Metal.

## Запуск

Установите [Strata для Apple Silicon](https://github.com/Niko1221/Strata/blob/v0.2.23/docs/MAC.md) с моделью Qwen3.8-Flash-Next UD-IQ4_XS v3.1 и запустите сервер на `127.0.0.1:8094`. Для исходного релиза Strata команда выглядит так:

```sh
./setup.sh --model UD-IQ4_XS-v31 --vision no --context 32768 --port 8094 --no-browser
```

Проверьте, что `curl http://127.0.0.1:8094/v1/models` возвращает `qwen3.8-flash-next-unsloth-ud-iq4_xs-v31`. Следующие команды выполняйте из корня mark2.

```sh
docker compose up -d
docker compose build mark2
docker compose run --rm mark2 -p 'Кратко опиши проект'
docker compose run --rm mark2
```

В Podman Machine на macOS с установленным standalone Compose используйте команду ниже вместо `docker compose`. Дополнительный файл сопоставляет пользователя контейнера с владельцем файлов проекта.

```sh
DOCKER_CONTEXT=podman docker-compose -f compose.yaml -f deploy/compose.podman.yaml run --rm mark2
```

По умолчанию агенту виден текущий репозиторий в `/workspace`. Укажите другой каталог, сервер и идентификатор модели через окружение. Для Docker Engine на Linux задайте доступный из контейнера адрес сервера через `MARK2_BASE_URL`. Права на запись в bind mount нужны пользователю контейнера (UID 1000).

```sh
MARK2_WORKSPACE="$HOME/projects/my-project" \
MARK2_BASE_URL=http://host.docker.internal:8080/v1 MARK2_MODEL=my-model \
docker compose run --rm mark2
```

## Просмотр результата

- [Grafana](http://localhost:3000/d/mark2-overview) показывает накопительное число операций, ошибки и p95 длительности за пять минут. Метрики появляются после завершения операции и очередного опроса Prometheus. Для p95 нужны наблюдения в выбранном интервале.
- [Jaeger](http://localhost:16686) показывает сервис `mark2`. Выберите сессию и разверните ход. Запросы модели и вызовы инструментов отображаются отдельно. Под вызовом записи или редактирования появляется `mark2.post_edit`, если настроен `[agent] post_edit_command`. Его можно задать в доверенном пользовательском конфиге контейнера, подключив свой TOML по пути `/home/agent/.config/mark2/config.toml:ro`.
- [Prometheus](http://localhost:9090) хранит метрики, полученные Collector из спанов. Например, `sum by (span_name, status_code) (mark2_calls_total)` показывает тип операции и результат.
- Метка `session.id` у корневого спана соответствует идентификатору сессии JSONL. Для модели экспортируются счётчики входных и выходных токенов. Аргументы инструментов, тексты запросов и ответов, содержимое файлов и вывод команд в набор атрибутов не входят.

Локальный бинарник тоже может отправлять трейсы в этот стек:

```sh
OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318 \
cargo run -q -p mark2-cli -- -p --base-url http://127.0.0.1:8094/v1 --model qwen3.8-flash-next-unsloth-ud-iq4_xs-v31 'Ответь OK'
```

Экспорт включается при заданном `OTEL_EXPORTER_OTLP_ENDPOINT` (базовый URL) или `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` (полный URL с `/v1/traces`). Транспорт — OTLP по HTTP. `OTEL_SDK_DISABLED=true` отключает экспорт. Настройка `RUST_LOG` управляет консольным логом независимо.

Порты интерфейсов привязаны к loopback. Их можно изменить через `MARK2_GRAFANA_PORT`, `MARK2_JAEGER_PORT`, `MARK2_PROMETHEUS_PORT` и `MARK2_OTLP_PORT`. Команда `docker compose down` останавливает стенд. Именованные тома содержат сессии mark2, данные Grafana, метрики и трейсы. Срок хранения трейсов в Jaeger — семь дней.
