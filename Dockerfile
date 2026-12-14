# Образ mark2: бинарь CLI/TUI и минимальное окружение для его тулов (bash,
# git, coreutils). Модель — снаружи: OpenAI-совместимый сервер по --base-url
# (с хоста — http://host.docker.internal:11434/v1 для ollama).
#
#   docker run --rm -it -v "$PWD:/work" ghcr.io/dream-x/mark2 \
#     -p --yolo --base-url http://host.docker.internal:11434/v1 \
#     --model qwen3.5:9b "Create hello.txt"

FROM rust:1.98-slim-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p mark2-cli \
    && install -Dm755 target/release/mark2 /out/mark2

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends bash ca-certificates git \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --uid 1000 mark2 \
    && install -d -o mark2 -g mark2 /home/mark2/.mark2
COPY --from=build /out/mark2 /usr/local/bin/mark2
COPY --chmod=755 deploy/mark2-entrypoint.sh /usr/local/bin/mark2-entrypoint
USER mark2
WORKDIR /work
ENTRYPOINT ["mark2"]
