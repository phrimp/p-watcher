#!/usr/bin/env bash
# Create or update the DEV login users, one per part, each a member of its group role.
# Migrations create only the NOLOGIN group roles; never put these passwords in them.
# Passwords default to the user name (dev only); override with the env vars below.
#
#   DATABASE_INGEST_URL=postgres://observe_ingest:observe_ingest@localhost:54329/observe?sslmode=disable
#   DATABASE_PIPELINE_URL=postgres://observe_pipeline:observe_pipeline@localhost:54329/observe?sslmode=disable
#   DATABASE_SERVER_URL=postgres://observe_server:observe_server@localhost:54329/observe?sslmode=disable
set -euo pipefail

COMPOSE=${COMPOSE:-docker compose}
DB_NAME=${OBSERVE_DB_NAME:-observe}

# shellcheck disable=SC2086  # COMPOSE is intentionally word-split ("docker compose").
$COMPOSE exec -T postgres psql -v ON_ERROR_STOP=1 -U postgres -d "$DB_NAME" \
  -v ingest_pw="${OBSERVE_INGEST_PASSWORD:-observe_ingest}" \
  -v pipeline_pw="${OBSERVE_PIPELINE_PASSWORD:-observe_pipeline}" \
  -v server_pw="${OBSERVE_SERVER_PASSWORD:-observe_server}" \
  -v db_name="$DB_NAME" <<'SQL'
SELECT format('CREATE ROLE %I LOGIN', u)
FROM unnest(ARRAY['observe_ingest', 'observe_pipeline', 'observe_server']) AS u
WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = u)
\gexec

ALTER ROLE observe_ingest   LOGIN PASSWORD :'ingest_pw';
ALTER ROLE observe_pipeline LOGIN PASSWORD :'pipeline_pw';
ALTER ROLE observe_server   LOGIN PASSWORD :'server_pw';

GRANT ingest_writer   TO observe_ingest;
GRANT pipeline_writer TO observe_pipeline;
GRANT read_reader     TO observe_server;

GRANT CONNECT ON DATABASE :"db_name" TO observe_ingest, observe_pipeline, observe_server;
SQL
echo "dev login users ready in database $DB_NAME"
