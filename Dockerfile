# syntax=docker/dockerfile:1
# One image for amd64 and arm64. The compiler always runs on the build machine
# and cross-compiles, because emulating it takes hours.
FROM --platform=$BUILDPLATFORM rust:1-trixie AS build
ARG TARGETARCH
WORKDIR /src
COPY docker/build.sh /usr/local/bin/build
RUN build prepare
COPY Cargo.toml Cargo.lock LICENSE ./
COPY crates/core crates/core
COPY crates/server crates/server
# The built interface is committed, and is compiled into the binary.
COPY ui/dist ui/dist
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,id=target-$TARGETARCH,target=/src/target \
    build compile

# No shell and no package manager; the user is 65532.
FROM gcr.io/distroless/cc-debian13:nonroot
LABEL org.opencontainers.image.title="evolution-rust" \
      org.opencontainers.image.description="Self-hosted WhatsApp server: inbox, automations, campaigns, REST and MCP" \
      org.opencontainers.image.licenses="MIT"
COPY --from=build /out/evolution-server /usr/local/bin/evolution-server
COPY --from=build /out/licenses /licenses
COPY --from=build --chown=65532:65532 /out/data /data
ENV BIND_ADDR=0.0.0.0:8080 \
    DATABASE_URL=sqlite:/data/evolution.db?mode=rwc \
    WHATSAPP_ENGINE=whatsapp-rust \
    WHATSAPP_RUST_LIVE=1 \
    WHATSAPP_RUST_STORE_DIR=/data/sessions \
    RUST_LOG=info
WORKDIR /data
VOLUME /data
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s \
    CMD ["/usr/local/bin/evolution-server", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/evolution-server"]
