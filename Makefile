COMPOSE ?= docker compose
PYTHON ?= .venv/bin/python
DBMATE = $(COMPOSE) --profile tools run --rm dbmate

.PHONY: db-up db-down db-migrate db-reset db-users test

## Start the local Postgres + PostGIS and wait until it is healthy.
db-up:
	$(COMPOSE) up -d --wait postgres

## Stop it and delete its data volume.
db-down:
	$(COMPOSE) down -v

## Create the dev database `observe` if missing and apply all migrations.
db-migrate:
	$(DBMATE) up

## Drop and recreate the dev database, then migrate.
db-reset:
	$(DBMATE) drop
	$(DBMATE) up

## Create/update the dev login users (observe_ingest, observe_pipeline, observe_server).
db-users:
	COMPOSE="$(COMPOSE)" scripts/db-dev-users.sh

## Run the test suite (needs `make db-up` for database tests).
test:
	PYTHONPATH=$(CURDIR) $(PYTHON) -m pytest -q
