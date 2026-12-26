FROM rust:1-bookworm AS builder
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p deskmesh

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=builder /src/target/release/deskmesh /usr/local/bin/deskmesh
LABEL io.modelcontextprotocol.server.name="io.github.Leonezz/deskmesh"
ENTRYPOINT ["deskmesh", "mcp", "--transport", "stdio"]
