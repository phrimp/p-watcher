# The pipeline's images (docs/specs/pipeline-rust.md, "Containers"). Build context: the repo
# root, filtered by pipeline/Dockerfile.dockerignore (only pipeline/ gets in).
# Targets: `dev` (toolchain, rustfmt, clippy, cargo-deny, dbmate: tests and lock files),
# `runtime` (the release binary on distroless, the default).

# cargo-deny (dependency audit: advisories, licences, sources): the release archive, checked
# against the sha256 GitHub publishes for each 0.20.2 asset. Only the build arch's stage runs.
ARG TARGETARCH
FROM scratch AS cargo-deny-amd64
ADD --checksum=sha256:9f12ed4c49936e09b48bf862b595cde2fe64fcbd9d74dfacac6131ca824c8d5f \
    https://github.com/EmbarkStudios/cargo-deny/releases/download/0.20.2/cargo-deny-0.20.2-x86_64-unknown-linux-musl.tar.gz /cargo-deny.tar.gz
FROM scratch AS cargo-deny-arm64
ADD --checksum=sha256:995c82be0defc7a025cae49a2aa2644ce8245c9a3318fc4103907c6a285e8c7d \
    https://github.com/EmbarkStudios/cargo-deny/releases/download/0.20.2/cargo-deny-0.20.2-aarch64-unknown-linux-musl.tar.gz /cargo-deny.tar.gz
FROM cargo-deny-${TARGETARCH} AS cargo-deny

# rust 1.93.1 on Debian trixie, pinned by digest.
FROM rust:1.93-slim-trixie@sha256:c0a38f5662afdb298898da1d70b909af4bda4e0acff2dc52aea6360a9b9c6956 AS toolchain
RUN rustup component add rustfmt clippy
# Named volumes for the cargo registry and target dir start as copies of these folders:
# writable by whichever UID the stack runs as.
RUN mkdir -p /cache/cargo-home /cache/target && chmod 1777 /cache /cache/cargo-home /cache/target
WORKDIR /src/pipeline

FROM toolchain AS dev
COPY --from=ghcr.io/amacneil/dbmate:2.26.0@sha256:a01a59fe617277caf1cb69249c4e51965521eb9181824161d1f80176c465e52f /usr/local/bin/dbmate /usr/local/bin/dbmate
# git: cargo-deny clones the RustSec advisory database (cached in the cargo-home volume).
RUN apt-get update \
    && apt-get install -y --no-install-recommends git ca-certificates \
    && rm -rf /var/lib/apt/lists/*
RUN --mount=type=bind,from=cargo-deny,source=/cargo-deny.tar.gz,target=/tmp/cargo-deny.tar.gz \
    tar -xzf /tmp/cargo-deny.tar.gz -C /usr/local/bin --strip-components=1 --wildcards '*/cargo-deny' \
    && cargo-deny --version

FROM toolchain AS build
COPY pipeline/ /src/pipeline/
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/pipeline/target \
    cargo build --release --locked \
    && cp target/release/observe-pipeline /observe-pipeline

# Distroless with libc and CA certificates, non-root, pinned by digest.
FROM gcr.io/distroless/cc-debian13:nonroot@sha256:cc66d222f0a7ec996b78a99fe76a969bc80b539a5016ad866c14d1949bc6d0ab AS runtime
COPY --from=build /observe-pipeline /usr/local/bin/observe-pipeline
ENTRYPOINT ["/usr/local/bin/observe-pipeline"]
