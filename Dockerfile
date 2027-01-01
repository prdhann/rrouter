# Multi-stage Dockerfile for Railway / Docker deployment of rrouter (Riel Router).
# Builds embedded React/Vite/Tailwind UI and compiles a single static-asset Rust binary.

FROM node:22.14.0-bookworm-slim AS ui
WORKDIR /src/ui
COPY ui/package.json ui/package-lock.json ./
RUN npm ci
COPY ui/ ./
RUN npm run build

FROM rust:1.101.0-slim-bookworm AS build
WORKDIR /src
RUN apt-get update && apt-get install -y --no-install-recommends pkg-config build-essential && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates
COPY examples ./examples
COPY tools ./tools
COPY --from=ui /src/ui/dist ./ui/dist
RUN cargo build --release --locked -p rrouter

FROM debian:12.10-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
RUN useradd -m -u 10001 rrouter && mkdir -p /data && chown -R rrouter:rrouter /data
COPY --from=build /src/target/release/rrouter /usr/local/bin/rrouter
USER rrouter
ENV PORT=8080
ENV RROUTER_DB_PATH=/data/rrouter.db
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s CMD ["/usr/local/bin/rrouter", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/rrouter"]
CMD ["serve"]
