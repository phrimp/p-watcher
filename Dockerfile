# Targets: `runtime` (default) and `dev` (runtime contents + pytest, git, dbmate).
# Layers holding dependencies come before the source, so a code change rebuilds little.

# supercronic, the scheduler in the cron container. ADD --checksum fails the build on any
# other bytes. The sha256 values are of the v0.2.51 release binaries, whose sha1 was checked
# against the release notes. Only the stage for the build's architecture runs.
ARG TARGETARCH
FROM scratch AS supercronic-amd64
ADD --checksum=sha256:cc232108374e8e2b537045f2d5eaa1229f619db314c3ba6a14d38b35dc0aa123 --chmod=755 \
    https://github.com/aptible/supercronic/releases/download/v0.2.51/supercronic-linux-amd64 /supercronic
FROM scratch AS supercronic-arm64
ADD --checksum=sha256:4ae22576a78223d8ccdf5f3b3660a5cbb5288416bf0ca96afc4a36d195932b94 --chmod=755 \
    https://github.com/aptible/supercronic/releases/download/v0.2.51/supercronic-linux-arm64 /supercronic
FROM supercronic-${TARGETARCH} AS supercronic

FROM python:3.14.8-slim-trixie AS base
ENV PATH=/opt/venv/bin:$PATH PYTHONUNBUFFERED=1 PIP_DISABLE_PIP_VERSION_CHECK=1
RUN groupadd --gid 1000 observe \
    && useradd --uid 1000 --gid 1000 --create-home observe
WORKDIR /app

# Tools to regenerate the lock files: see `make lock`.
FROM base AS lock-tools
RUN apt-get update \
    && apt-get install -y --no-install-recommends git \
    && rm -rf /var/lib/apt/lists/* \
    && pip install uv==0.13.7

# Locked dependencies. git is here only for the pinned facebook-gql-scraper commit.
FROM base AS deps
RUN apt-get update \
    && apt-get install -y --no-install-recommends git \
    && rm -rf /var/lib/apt/lists/* \
    && python -m venv /opt/venv
COPY requirements.lock /tmp/requirements.lock
RUN pip install --no-deps -r /tmp/requirements.lock && pip check
# The vendored Threads scraper's curl_cffi (and its cffi), apart so it can be checked by hash:
# requirements.lock can't carry hashes (a git pin), and pip's hash mode is all-or-nothing.
# Wheels only: no build step runs code from an sdist. Its certifi line is the same version as
# requirements.lock's, already installed above, so pip skips it: that one is not hash-checked.
COPY requirements-threads.lock /tmp/requirements-threads.lock
RUN pip install --no-deps --require-hashes --only-binary :all: -r /tmp/requirements-threads.lock && pip check

FROM deps AS app
COPY pyproject.toml /tmp/src/pyproject.toml
COPY observe /tmp/src/observe
RUN pip install --no-deps /tmp/src

FROM deps AS dev
COPY requirements-dev.lock /tmp/requirements-dev.lock
RUN pip install --no-deps -r /tmp/requirements-dev.lock && pip check
COPY --from=ghcr.io/amacneil/dbmate:2.26.0@sha256:a01a59fe617277caf1cb69249c4e51965521eb9181824161d1f80176c465e52f /usr/local/bin/dbmate /usr/local/bin/dbmate
COPY pyproject.toml /tmp/src/pyproject.toml
COPY observe /tmp/src/observe
RUN pip install --no-deps /tmp/src && rm -rf /tmp/src
USER observe

FROM base AS runtime
COPY --from=app /opt/venv /opt/venv
COPY --from=supercronic /supercronic /usr/local/bin/supercronic
USER observe
