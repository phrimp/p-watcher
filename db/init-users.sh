#!/usr/bin/env bash
# Create or update the login users, one per part, each a member of its group role.
# Migrations create only the NOLOGIN group roles; passwords live in secret files.
set -euo pipefail

# A login password is the secret file minus any trailing CR and LF: the same rule as
# observe.db.connect(), which reads these files on the client side. (The superuser's
# password follows the postgres image's own rule, trailing LF only, like every other script.)
login_password() { # file
  local value
  value=$(cat "$1" && printf x) || return 1
  value=${value%x}
  while [[ $value == *$'\n' || $value == *$'\r' ]]; do value=${value%?}; done
  printf '%s' "$value"
}

PGPASSWORD=$(cat /run/secrets/postgres_password)
export PGPASSWORD
ingest_pw=$(login_password /run/secrets/observe_ingest_password)
pipeline_pw=$(login_password /run/secrets/observe_pipeline_password)
server_pw=$(login_password /run/secrets/observe_server_password)
admin_pw=$(login_password /run/secrets/observe_admin_password)

psql -v ON_ERROR_STOP=1 -h postgres -U postgres -d observe \
  -v ingest_pw="$ingest_pw" \
  -v pipeline_pw="$pipeline_pw" \
  -v server_pw="$server_pw" \
  -v admin_pw="$admin_pw" <<'SQL'
SELECT format('CREATE ROLE %I LOGIN', u)
FROM unnest(ARRAY['observe_ingest', 'observe_pipeline', 'observe_server', 'observe_admin']) AS u
WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = u)
\gexec

ALTER ROLE observe_ingest   LOGIN PASSWORD :'ingest_pw';
ALTER ROLE observe_pipeline LOGIN PASSWORD :'pipeline_pw';
ALTER ROLE observe_server   LOGIN PASSWORD :'server_pw';
-- The people data's reader (docs/specs/categories.md): SELECT on the private schema only.
ALTER ROLE observe_admin    LOGIN PASSWORD :'admin_pw';

GRANT ingest_writer   TO observe_ingest;
GRANT pipeline_writer TO observe_pipeline;
GRANT read_reader     TO observe_server;
GRANT admin_reader    TO observe_admin;

GRANT CONNECT ON DATABASE observe TO observe_ingest, observe_pipeline, observe_server, observe_admin;
SQL
echo "login users ready in database observe"
