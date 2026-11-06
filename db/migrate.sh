#!/bin/sh
# Runs dbmate on the `observe` database (creating it if missing). Arguments: dbmate's.
set -eu
password=$(cat /run/secrets/postgres_password)
DATABASE_URL="postgres://postgres:${password}@postgres:5432/observe?sslmode=disable"
export DATABASE_URL
exec dbmate "$@"
