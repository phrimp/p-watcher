SHELL := bash

# Files in the bind-mounted repo and host secrets stay owned by the host user.
export OBSERVE_UID ?= $(shell id -u)
export OBSERVE_GID ?= $(shell id -g)

# STACK=base runs without the dev overlay (needs secrets/db/, publishes no port).
STACK ?= dev
COMPOSE = docker compose -f compose.yaml $(if $(filter dev,$(STACK)),-f compose.dev.yaml)

# Private corpus for tests: mounted when present, its tests skip otherwise.
export CORPUS_LOCAL ?= $(CURDIR)/corpus-local
TEST_COMPOSE_FILES = -f compose.yaml -f compose.test.yaml \
	$(if $(wildcard $(CORPUS_LOCAL)/manifest.yaml),-f compose.corpus-local.yaml)

.PHONY: build up cron down ops db-migrate db-users db-reset psql backup-now backup-list restore pipeline-up pipeline test test-python test-rust rust-volumes rust-lock rust-fmt smoke ops-check lock

## Build the images.
build:
	$(COMPOSE) --profile tools build

## Build, start the stack, migrate the database, create the login users, start nightly backups.
## The dev stack stops there, since the scheduler polls real sources: `make cron` starts it,
## and `make pipeline-up` the pipeline. STACK=base starts both. Nothing waits on backup: its health needs a first dump, which
## can take a while on a big database; `docker compose ps` shows it once there.
up: build
	$(COMPOSE) up -d --wait postgres
	$(COMPOSE) run --rm db-init
	$(COMPOSE) up -d backup
	$(if $(filter dev,$(STACK)),,$(COMPOSE) up -d --wait ingest-cron pipeline)

## Start the scheduler: real ticks, polling the sources in config/sources.yaml.
cron:
	$(COMPOSE) up -d --wait --build ingest-cron

## Start the pipeline's stage workers (built from the working tree).
pipeline-up:
	$(COMPOSE) up -d --wait --build pipeline

## A pipeline operator command: make pipeline CMD="replay --stage understand --since ... --reason ..."
## The private corpus is added when it exists (llm eval's private golden items).
pipeline:
	$(COMPOSE) $(if $(wildcard $(CORPUS_LOCAL)/manifest.yaml),-f compose.ops-corpus-local.yaml) --profile tools run --rm --build pipeline-ops $(CMD)

## Stop the stack. Volumes are kept.
down:
	$(COMPOSE) down

## An operator command in the ops container: make ops CMD="observe-status"
ops:
	$(COMPOSE) --profile tools run --rm ops $(CMD)

## Apply new migrations to the running stack.
db-migrate:
	$(COMPOSE) run --rm migrate up

## Create or update the login users.
db-users:
	$(COMPOSE) run --rm db-init

## Drop and recreate the `observe` database, migrate, create the login users.
db-reset:
	$(COMPOSE) run --rm migrate drop
	$(COMPOSE) run --rm db-init

## A superuser psql on the `observe` database.
psql:
	$(COMPOSE) exec postgres psql -U postgres -d observe

## A database dump now, on top of the nightly ones. The backup service must be running.
backup-now:
	$(COMPOSE) exec backup /bin/bash /db/backup.sh once

## List the dumps in the backups volume.
backup-list:
	$(COMPOSE) run --rm --no-deps backup list

## Restore a dump into an empty or missing database: make restore DUMP=observe-....dump [DB=name]
## Into `observe`, it then applies newer migrations and sets the login users' passwords.
DB ?= observe
restore:
	$(COMPOSE) up -d --wait postgres
	$(COMPOSE) run --rm --no-deps backup restore $(DUMP) $(DB)
	$(if $(filter observe,$(DB)),$(COMPOSE) run --rm db-init)

## Run every test (Python and Rust), each in a throwaway stack with a unique name.
test: test-python test-rust

# Runs $(1) in a throwaway test stack, removed afterwards with its own volumes.
define in_test_stack
	@project="observe-test-$$$$-$$(od -An -N3 -tx1 /dev/urandom | tr -d ' \n')"; \
	compose="docker compose -p $$project $(TEST_COMPOSE_FILES)"; \
	cleanup() { $$compose down -v --remove-orphans --timeout 5; }; \
	trap cleanup EXIT; trap 'exit 130' INT TERM; \
	$(1)
endef

## The Python tests. One file: make test-python T=path
# compose.test.yaml declares the Rust cache volumes as external: they must exist for any test run.
test-python: rust-volumes
	$(call in_test_stack,$$compose run --rm --build test python -m pytest -q -p no:cacheprovider $(T))

## The Rust pipeline's format check, lints and tests. Some tests: make test-rust R=name_filter
test-rust: rust-volumes
	$(call in_test_stack,$$compose run --rm --build -e RUST_TEST_ARGS="$(R)" test-rust)

# The cargo registry and target dir: named volumes outside the test stacks, kept between runs.
rust-volumes:
	@docker volume inspect observe-rust-cargo-home >/dev/null 2>&1 || docker volume create observe-rust-cargo-home >/dev/null
	@docker volume inspect observe-rust-target >/dev/null 2>&1 || docker volume create observe-rust-target >/dev/null

# cargo in the rust dev image on the working tree's pipeline/ (writable): lock file, formatting.
RUST_RUN = docker run --rm --user $(OBSERVE_UID):$(OBSERVE_GID) -e HOME=/tmp -e CARGO_HOME=/cache/cargo-home \
	-v observe-rust-cargo-home:/cache/cargo-home -v $(CURDIR)/pipeline:/src/pipeline -w /src/pipeline \
	observe-rust-dev:local

## Regenerate pipeline/Cargo.lock from pipeline/Cargo.toml, in a container.
rust-lock: rust-volumes
	docker compose $(TEST_COMPOSE_FILES) build test-rust
	$(RUST_RUN) cargo generate-lockfile

## Format the Rust sources in place, in a container.
rust-fmt:
	docker compose $(TEST_COMPOSE_FILES) build test-rust
	$(RUST_RUN) cargo fmt

## The stack smoke test: a clean stack, real scheduler ticks, recorded feeds. Several minutes.
smoke:
	@bash scripts/smoke.sh

## Ops commands and backups through a throwaway stack: recorded feeds, about 3 minutes.
ops-check:
	@bash scripts/ops-check.sh

## Regenerate the lock files from pyproject.toml, in a container.
LOCK_RUN = docker run --rm --user $(OBSERVE_UID):$(OBSERVE_GID) -e HOME=/tmp -v $(CURDIR):/src -w /src observe-lock-tools:local
lock:
	docker build --target lock-tools -t observe-lock-tools:local .
	$(LOCK_RUN) uv pip compile -q pyproject.toml -o requirements.lock
	$(LOCK_RUN) uv pip compile -q pyproject.toml --extra dev -c requirements.lock -o requirements-dev.lock
