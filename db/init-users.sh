#!/usr/bin/env bash
# Create or update the login users, one per part, each a member of its group role.
# Migrations create only the NOLOGIN group roles; passwords live in secret files.
set -euo pipefail

PGPASSWORD=$(cat /run/secrets/postgres_password)
export PGPASSWORD
ingest_pw=$(cat /run/secrets/observe_ingest_password)
pipeline_pw=$(cat /run/secrets/observe_pipeline_password)
server_pw=$(cat /run/secrets/observe_server_password)

psql -v ON_ERROR_STOP=1 -h postgres -U postgres -d observe \
  -v ingest_pw="$ingest_pw" \
  -v pipeline_pw="$pipeline_pw" \
  -v server_pw="$server_pw" <<'SQL'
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

GRANT CONNECT ON DATABASE observe TO observe_ingest, observe_pipeline, observe_server;
SQL
echo "login users ready in database observe"
