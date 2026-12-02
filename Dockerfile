# syntax=docker/dockerfile:1
# Images for the API and the migrator. Build:
#   docker build --target api      -t subscription-management-rs:latest .
#   docker build --target migrator -t subscription-management-rs-migrator:latest .
# (podman works too). The probe below is also declared in compose.yaml, because podman's default OCI image format
# drops HEALTHCHECK.

# ---- build: one release build of both binaries (protoc is vendored, TLS is aws-lc-rs: no system packages) ----
FROM docker.io/library/rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock build.rs ./
COPY proto/ proto/
COPY migrations/ migrations/
COPY src/ src/
COPY tests/ tests/
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked --bins \
 && mkdir /out \
 && cp target/release/subscription-api target/release/migrator /out/

# ---- runtime base: distroless (glibc, CA certificates; no shell, no package manager); runs as `nonroot` ----
FROM gcr.io/distroless/cc-debian12:nonroot AS runtime-base
WORKDIR /app

FROM runtime-base AS migrator
COPY --from=build /out/migrator ./
ENTRYPOINT ["/app/migrator"]

FROM runtime-base AS api
ENV ASPNETCORE_HTTP_PORTS=8080
EXPOSE 8080
COPY --from=build /out/subscription-api ./
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD ["/app/subscription-api", "healthcheck"]
ENTRYPOINT ["/app/subscription-api"]
