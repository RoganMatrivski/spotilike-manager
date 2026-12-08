FROM rust:1-trixie AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src src
RUN cargo build --release --locked

FROM debian:trixie-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ffmpeg \
 && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/spotilike-manager /usr/local/bin/
COPY scripts /app/scripts
ENV HOST=0.0.0.0 PORT=3000 LIBRARY_DIRS=/data/music,/data/downloads SCRIPTS_DIR=/app/scripts
# Same uid/gid as the rest of the spotilike stack, so rewritten files keep their owner.
USER 1001:1001
EXPOSE 3000
CMD ["spotilike-manager"]
