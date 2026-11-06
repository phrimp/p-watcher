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

.PHONY: build up cron down db-migrate db-users db-reset psql test smoke lock

## Build the images.
build:
	$(COMPOSE) --profile tools build

## Build, start the stack, migrate the database, create the login users. The dev stack stops
## there, since the scheduler polls real sources: `make cron` starts it. STACK=base starts it too.
up: build
	$(COMPOSE) up -d --wait postgres
	$(COMPOSE) run --rm db-init
	$(if $(filter dev,$(STACK)),,$(COMPOSE) up -d --wait ingest-cron)

## Start the scheduler: real ticks, polling the sources in config/sources.yaml.
cron:
	$(COMPOSE) up -d --wait --build ingest-cron

## Stop the stack. Volumes are kept.
down:
	$(COMPOSE) down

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

## Run the tests in a throwaway stack with a unique name. One file: make test T=path
test:
	@project="observe-test-$$$$-$$(od -An -N3 -tx1 /dev/urandom | tr -d ' \n')"; \
	compose="docker compose -p $$project $(TEST_COMPOSE_FILES)"; \
	cleanup() { $$compose down -v --remove-orphans --timeout 5; }; \
	trap cleanup EXIT; trap 'exit 130' INT TERM; \
	$$compose run --rm --build test python -m pytest -q -p no:cacheprovider $(T)

## The stack smoke test: a clean stack, real scheduler ticks, recorded feeds. Several minutes.
smoke:
	@bash scripts/smoke.sh

## Regenerate the lock files from pyproject.toml, in a container.
LOCK_RUN = docker run --rm --user $(OBSERVE_UID):$(OBSERVE_GID) -e HOME=/tmp -v $(CURDIR):/src -w /src observe-lock-tools:local
lock:
	docker build --target lock-tools -t observe-lock-tools:local .
	$(LOCK_RUN) uv pip compile -q pyproject.toml -o requirements.lock
	$(LOCK_RUN) uv pip compile -q pyproject.toml --extra dev -c requirements.lock -o requirements-dev.lock
