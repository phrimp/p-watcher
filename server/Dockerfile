# The Go data-access server's images (docs/specs/server-go.md, "Containers"). Build
# context: the repo root, filtered by server/Dockerfile.dockerignore (only server/ gets in).
# Targets: `dev` (toolchain and dbmate: tests and go.mod), `runtime` (the static binary on
# distroless, the default).

# Go 1.27.4 on Debian trixie, pinned by digest.
FROM golang:1.27-trixie@sha256:c47c3fda018d13d43a6bf5ebac3e5bba8a23a35782aa4faf531afaf47c64c39f AS toolchain
# Named volumes for the module and build caches start as copies of these folders: writable
# by whichever UID the stack runs as.
RUN mkdir -p /cache/gomod /cache/gobuild && chmod 1777 /cache /cache/gomod /cache/gobuild
ENV GOMODCACHE=/cache/gomod GOCACHE=/cache/gobuild GOFLAGS=-mod=readonly GOTOOLCHAIN=local
WORKDIR /src/server

FROM toolchain AS dev
# govulncheck: the Go vulnerability database checked against what the server calls.
RUN GOBIN=/usr/local/bin GOFLAGS=-mod=mod go install golang.org/x/vuln/cmd/govulncheck@v1.9.0
COPY --from=ghcr.io/amacneil/dbmate:2.26.0@sha256:a01a59fe617277caf1cb69249c4e51965521eb9181824161d1f80176c465e52f /usr/local/bin/dbmate /usr/local/bin/dbmate

FROM toolchain AS build
COPY server/ /src/server/
RUN --mount=type=cache,target=/cache/gomod --mount=type=cache,target=/cache/gobuild \
    CGO_ENABLED=0 go build -trimpath -ldflags="-s -w" -o /observe-server ./cmd/observe-server

# Distroless static (no libc, no shell), non-root, pinned by digest.
FROM gcr.io/distroless/static-debian13:nonroot@sha256:aafe993665bf6200db38a02c11a9351e782a84b6a45e7f33b6695638c88e3931 AS runtime
COPY --from=build /observe-server /usr/local/bin/observe-server
ENTRYPOINT ["/usr/local/bin/observe-server"]
CMD ["serve"]
