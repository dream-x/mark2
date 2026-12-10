FROM rust:1.98-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY bench ./bench
COPY prompts ./prompts
RUN cargo build --release --locked -p mark2-cli

FROM rust:1.98-bookworm
RUN useradd --create-home --uid 1000 agent && mkdir -p /workspace /home/agent/.mark2 && chown -R agent:agent /workspace /home/agent/.mark2
COPY --from=build /src/target/release/mark2 /usr/local/bin/mark2
COPY deploy/mark2-entrypoint.sh /usr/local/bin/mark2-entrypoint
ENV HOME=/home/agent
USER agent
WORKDIR /workspace
ENTRYPOINT ["mark2-entrypoint"]
