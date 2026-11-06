# Targets: `runtime` (default) and `dev` (runtime contents + pytest, git, dbmate).
# Layers holding dependencies come before the source, so a code change rebuilds little.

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

FROM deps AS app
COPY pyproject.toml /tmp/src/pyproject.toml
COPY observe /tmp/src/observe
RUN pip install --no-deps /tmp/src

FROM deps AS dev
COPY requirements-dev.lock /tmp/requirements-dev.lock
RUN pip install --no-deps -r /tmp/requirements-dev.lock && pip check
COPY --from=ghcr.io/amacneil/dbmate:2.26.0 /usr/local/bin/dbmate /usr/local/bin/dbmate
COPY pyproject.toml /tmp/src/pyproject.toml
COPY observe /tmp/src/observe
RUN pip install --no-deps /tmp/src && rm -rf /tmp/src
USER observe

FROM base AS runtime
COPY --from=app /opt/venv /opt/venv
USER observe
