#!/usr/bin/env bash
# Ops commands and backups, through a clean, uniquely named base stack (docs/specs/containers.md,
# C5). Everything goes through `compose run ops` or the `backup` service; outcomes are read from
# the database and the commands' output. The feed is recorded corpus RSS on an internal network:
# nothing in the stack can reach the internet, Facebook or an outlet. The cookie file is invented.
#
# The expected 60 items are the vnexpress recording's <item> elements.
set -euo pipefail

cd "$(dirname "$0")/.."

suffix="$$-$(od -An -N3 -tx1 /dev/urandom | tr -d ' \n')"
project="observe-ops-check-$suffix"
workdir=$(mktemp -d)
log="$workdir/compose.log"
config="$workdir/config"
facebook="$workdir/facebook"
threads="$workdir/threads"
facebook_anon="$workdir/facebook_anon"
db_secrets="$workdir/db-secrets"
mkdir "$config" "$facebook" "$threads" "$facebook_anon" "$db_secrets"
# The dev passwords, the ingest one saved by a Windows editor: init-users.sh and the Python
# connection must read it the same way (trailing CR and LF stripped), or no job can log in.
cp db/dev-secrets/* "$db_secrets/"
printf '%s\r\n' "$(cat db/dev-secrets/observe_ingest_password)" >"$db_secrets/observe_ingest_password"

export OBSERVE_UID="${OBSERVE_UID:-$(id -u)}" OBSERVE_GID="${OBSERVE_GID:-$(id -g)}"
export OBSERVE_CONFIG_DIR="$config" OBSERVE_FACEBOOK_SECRETS_DIR="$facebook" OBSERVE_THREADS_SECRETS_DIR="$threads"
export OBSERVE_FACEBOOK_ANON_SECRETS_DIR="$facebook_anon"
export OBSERVE_CHECK_SECRETS_DIR="$db_secrets"
# Its own image tag: a build in another worktree can't change what this run tests.
export OBSERVE_PYTHON_IMAGE="observe-python:ops-check-$suffix"
compose=(docker compose -p "$project" -f compose.yaml -f compose.smoke.yaml)
ops=("${compose[@]}" --profile tools run --rm -T ops)
backup=("${compose[@]}" exec -T backup /bin/bash /db/backup.sh)
BACKUPS=/var/lib/observe/backups
LOCKS=/var/lib/observe/job-locks
VNE=rss.vnexpress.thoi-su

failed=1
cleanup() {
  local code=$?
  if [ "$failed" = 1 ]; then
    echo "--- ops-check FAILED; last compose output ---"
    tail -n 30 "$log" || echo "ops-check: no compose output"
    "${compose[@]}" logs --no-color --tail 20 backup || echo "ops-check: could not read the logs"
  fi
  "${compose[@]}" --profile tools down -v --remove-orphans --timeout 5 >>"$log" 2>&1 \
    || echo "ops-check: 'compose down' failed for project $project, remove it by hand" >&2
  docker image rm "$OBSERVE_PYTHON_IMAGE" >>"$log" 2>&1 \
    || echo "ops-check: could not remove image $OBSERVE_PYTHON_IMAGE" >&2
  rm -rf "$workdir"
  exit "$code"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

started=$SECONDS
say() { printf '[%4ds] %s\n' "$((SECONDS - started))" "$*"; }
ok() { say "PASS $*"; }
fail() { say "FAIL $*"; exit 1; }
expect() { # what, expected, actual
  [ "$2" = "$3" ] || fail "$1: expected '$2', got '$3'"
  ok "$1 = $3"
}
contains() { # what, needle, text
  grep -qF -- "$2" <<<"$3" || fail "$1: no '$2' in: $3"
  ok "$1"
}

sql() { "${compose[@]}" exec -T postgres psql -U postgres -d "${2:-observe}" -v ON_ERROR_STOP=1 -Atc "$1" </dev/null; }
# Every user table with its row count, and a hash of the inbox's content.
fingerprint() { # database
  local table tables
  tables=$(sql "SELECT schemaname || '.' || tablename FROM pg_tables
                WHERE schemaname IN ('ingest', 'pipeline', 'read', 'public')
                ORDER BY 1" "$1")
  for table in $tables; do
    echo "$table $(sql "SELECT count(*) FROM $table" "$1")"
  done
  echo "inbox-hash $(sql "SELECT md5(string_agg(content_hash || payload::text, ',' ORDER BY id)) FROM ingest.raw_items" "$1")"
}
# Holds a source's lock until told to let go: marks a file once held, stops when another appears.
HOLD='
import sys, time
from pathlib import Path
from observe.ingest.locks import default_lock_dir, source_lock
with source_lock(default_lock_dir(), sys.argv[1]) as held:
    assert held, "the lock is already held"
    Path(sys.argv[2]).touch()
    while not Path(sys.argv[3]).exists():
        time.sleep(0.2)
'
wait_for_file() { # path, in ingest-cron
  local tries=0
  until "${compose[@]}" exec -T ingest-cron test -e "$1"; do
    tries=$((tries + 1))
    [ "$tries" -lt 30 ] || fail "the lock holder did not start"
    sleep 1
  done
}
touch_file() { "${compose[@]}" exec -T ingest-cron touch "$1"; }
holder_marks() { "${compose[@]}" exec -T ingest-cron rm -f "$LOCKS/$1.held" "$LOCKS/$1.release"; }

cat >"$config/sources.yaml" <<EOF
sources:
  - id: $VNE
    label: VnExpress
    platform: rss
    ref: http://feed:8000/vnexpress-thoi-su-20261106.xml
    interval_minutes: 720
    enabled: true
    trust: outlet
EOF

say "project $project: building images"
"${compose[@]}" --profile tools build ingest-cron ops >"$log" 2>&1 || fail "image build"

say "0. ops on a stack nothing else has started"
# ops brings up the database, migrations and login users itself. No cron sync has run yet,
# so there is no accepted copy of sources.yaml: status reads the live file and says so.
output=$("${ops[@]}" observe-status 2>>"$log") || fail "status on a fresh stack: $output"
contains "status before any cron sync names the live file" "no accepted copy" "$(head -1 <<<"$output")"
contains "and lists the source" "$VNE" "$output"

# The nightly time an hour ago: no clock dump while the stack starts. Containers run in UTC.
export OBSERVE_BACKUP_TIME_UTC=$(date -u -d '-1 hour' +%H:%M)
"${compose[@]}" up -d --wait ingest-cron backup >>"$log" 2>&1 || fail "stack did not come up"
ok "ingest-cron and backup are healthy"
expect "dumps made at first start" 1 \
  "$("${compose[@]}" exec -T backup find "$BACKUPS" -maxdepth 1 -name 'observe-*.dump' | wc -l)"
# Now the stack is up, the nightly dump comes due at least 3 minutes from now (the time is
# whole minutes): step 6 sees it fire.
backup_due=$(( $(date -u -d '+4 minutes' +%s) / 60 * 60 ))
export OBSERVE_BACKUP_TIME_UTC=$(date -u -d "@$backup_due" +%H:%M)
"${compose[@]}" up -d --wait --no-deps backup >>"$log" 2>&1 || fail "restart backup with its new time"
ok "backup restarted with its nightly time at $OBSERVE_BACKUP_TIME_UTC UTC"

say "1. a manual job, verbose"
output=$("${ops[@]}" observe-job -v --force "$VNE" 2>>"$log") || fail "manual job: $output"
expect "inbox rows from the manual job" 60 "$(sql "SELECT count(*) FROM ingest.raw_items WHERE source_id = '$VNE'")"
expect "its fetch run" "ok|60" "$(sql "SELECT outcome, items_new FROM ingest.fetch_runs WHERE source_id = '$VNE'")"

say "2. status"
output=$("${ops[@]}" observe-status 2>>"$log") || fail "status: $output"
contains "status lists the source with its 24-hour runs" "runs_24h: ok=1" "$output"
contains "status has an accounts section" "(none)" "$output"

say "2b. a broken sources.yaml doesn't break ops"
cp "$config/sources.yaml" "$workdir/sources.good.yaml"
printf 'sources:\n  - id: [unclosed\n' >"$config/sources.yaml"
output=$("${ops[@]}" observe-status 2>>"$log") || fail "status with a broken live file: $output"
contains "status names the broken file at the top" "does not load" "$(head -1 <<<"$output")"
contains "and still reports the accepted sources" "$VNE" "$output"
output=$("${ops[@]}" observe-replay --source "$VNE" --since 2026-01-01 2>>"$log") \
  || fail "replay with a broken live file: $output"
contains "replay reads the accepted copy" "replayed=60" "$output"
if output=$("${ops[@]}" touch /var/lib/observe/cron-state/probe 2>&1); then
  fail "ops could write to cron-state"
fi
ok "ops can't write to cron-state"
cp "$workdir/sources.good.yaml" "$config/sources.yaml"

say "3. replay"
output=$("${ops[@]}" observe-replay --source "$VNE" --since 2026-01-01 2>>"$log") || fail "replay: $output"
contains "replay re-reads the stored payloads" "replayed=60 new=0 versioned=0" "$output"

say "4. replay and jobs share a lock through the job-locks volume"
holder_marks cron
"${compose[@]}" exec -d -T ingest-cron python -c "$HOLD" "$VNE" "$LOCKS/cron.held" "$LOCKS/cron.release" >>"$log" 2>&1
wait_for_file "$LOCKS/cron.held"
if output=$("${ops[@]}" observe-replay --source "$VNE" --since 2026-01-01 2>&1); then
  fail "replay ran while a holder in ingest-cron had the lock: $output"
fi
contains "ops replay is refused while ingest-cron holds the lock" "a job for this source is running" "$output"
touch_file "$LOCKS/cron.release"

holder_marks ops
"${compose[@]}" --profile tools run -d --rm -T ops python -c "$HOLD" "$VNE" "$LOCKS/ops.held" "$LOCKS/ops.release" >>"$log" 2>&1
wait_for_file "$LOCKS/ops.held"
"${compose[@]}" exec -T ingest-cron observe-job --force "$VNE" >>"$log" 2>&1 || true  # judged by its fetch run
touch_file "$LOCKS/ops.release"
expect "a cron-side job while ops holds the lock" 1 \
  "$(sql "SELECT count(*) FROM ingest.fetch_runs WHERE source_id = '$VNE' AND outcome = 'skipped_locked'")"

say "5. account registration"
printf '[{"name": "c_user", "value": "invented"}]\n' >"$facebook/burner-1.json"
chmod 600 "$facebook/burner-1.json"
register=(observe-register-account --label burner-1 --hourly-budget 40)
if output=$("${ops[@]}" "${register[@]}" --credentials /tmp/burner-1.json 2>&1); then
  fail "a path outside /secrets/facebook was accepted: $output"
fi
contains "a path outside the folder is refused" "is not inside" "$output"
if output=$("${ops[@]}" "${register[@]}" --credentials /secrets/facebook/missing.json 2>&1); then
  fail "a missing file was accepted: $output"
fi
contains "a missing file is refused" "cannot read" "$output"
expect "accounts after the refusals" 0 "$(sql 'SELECT count(*) FROM ingest.accounts')"

output=$("${ops[@]}" "${register[@]}" --credentials /secrets/facebook/burner-1.json 2>>"$log") || fail "register: $output"
expect "the account" "facebook_page|burner-1|/secrets/facebook/burner-1.json|active|40" \
  "$(sql 'SELECT platform, label, credential_ref, state, hourly_budget FROM ingest.accounts')"
"${compose[@]}" exec -T ingest-cron test -r /secrets/facebook/burner-1.json \
  || fail "ingest-cron can't read the registered file"
ok "ingest-cron reads the file at the registered path"

# What the pool does on a job's exit 2, written directly: no job may run against Facebook here.
sql "UPDATE ingest.accounts SET state = 'dead', last_error = 'session expired'" >/dev/null
contains "status shows it dead" "dead" "$("${ops[@]}" observe-status 2>>"$log")"
output=$("${ops[@]}" "${register[@]}" --credentials /secrets/facebook/burner-1.json 2>>"$log") || fail "re-register: $output"
expect "re-registering revives it" "active|" "$(sql 'SELECT state, last_error FROM ingest.accounts')"
expect "and adds no second account" 1 "$(sql 'SELECT count(*) FROM ingest.accounts')"

# The Threads egress identity: its own folder, mounted into both containers.
printf '{"egress": "direct"}\n' >"$threads/egress-default.json"
output=$("${ops[@]}" observe-register-account --platform threads --label egress-default --hourly-budget 60 \
  --credentials /secrets/threads/egress-default.json 2>>"$log") || fail "register the egress: $output"
expect "the egress account" "threads|egress-default|active|60" \
  "$(sql "SELECT platform, label, state, hourly_budget FROM ingest.accounts WHERE platform = 'threads'")"
"${compose[@]}" exec -T ingest-cron test -r /secrets/threads/egress-default.json \
  || fail "ingest-cron can't read the egress file"
ok "ingest-cron reads the egress file"

say "6. the nightly dump fires at its time; retention"
until [ "$("${compose[@]}" exec -T backup find "$BACKUPS" -maxdepth 1 -name 'observe-*.dump' </dev/null | wc -l)" -ge 2 ]; do
  [ "$(date -u +%s)" -lt $((backup_due + 120)) ] || fail "no dump at $OBSERVE_BACKUP_TIME_UTC UTC"
  sleep 3
done
ok "the service dumped again at $OBSERVE_BACKUP_TIME_UTC UTC, with nobody asking"
"${compose[@]}" exec -T backup sh -c "touch -d '15 days ago' $BACKUPS/observe-past-retention.dump \
    $BACKUPS/observe-past-retention.globals.sql
  touch -d '13 days ago' $BACKUPS/observe-within-retention.dump"
"${backup[@]}" once >>"$log" 2>&1 || fail "a dump on demand"
listing=$("${compose[@]}" exec -T backup ls -A "$BACKUPS")
if grep -q past-retention <<<"$listing"; then fail "a 15-day-old dump or its roles survived: $listing"; fi
contains "a 13-day-old dump is kept" within-retention "$listing"
if grep -q '\.tmp$' <<<"$listing"; then fail "a temporary file is left: $listing"; fi
expect "dump and roles file mode" 600 \
  "$("${compose[@]}" exec -T backup sh -c "stat -c %a $BACKUPS/observe-2*.dump $BACKUPS/observe-2*.globals.sql | sort -u")"
expect "every dump has its roles next to it" \
  "$("${compose[@]}" exec -T backup sh -c "cd $BACKUPS && ls observe-2*.dump | sed 's/\.dump\$//'")" \
  "$("${compose[@]}" exec -T backup sh -c "cd $BACKUPS && ls observe-2*.globals.sql | sed 's/\.globals\.sql\$//'")"
"${compose[@]}" exec -T backup rm "$BACKUPS/observe-within-retention.dump"

say "7. restore into an empty database, on the same server"
"${compose[@]}" stop --timeout 60 ingest-cron >>"$log" 2>&1 || fail "stop ingest-cron"
"${backup[@]}" once >>"$log" 2>&1 || fail "the dump to restore"
dump=$("${compose[@]}" exec -T backup sh -c "ls -t $BACKUPS | grep '^observe-2.*[.]dump$' | head -1")
before=$(fingerprint observe)
say "source database:"; sed 's/^/         /' <<<"$before"
[ "$(grep -c ' [1-9]' <<<"$before")" -ge 4 ] || fail "the database to back up looks empty: $before"
"${compose[@]}" exec -T backup /bin/bash /db/backup.sh restore "$dump" observe_restored >>"$log" 2>&1 \
  || fail "restore into a new database"
expect "row counts and inbox hash in the restored database" "$before" "$(fingerprint observe_restored)"
if output=$("${backup[@]}" restore "$dump" observe_restored 2>&1); then
  fail "a restore over a non-empty database ran: $output"
fi
contains "a restore over a non-empty database is refused" "is not empty" "$output"
if output=$("${backup[@]}" restore "$dump" observe 2>&1); then
  fail "a restore over the live database ran: $output"
fi
expect "the live database is untouched" "$before" "$(fingerprint observe)"

say "8. disaster: a brand-new server, no roles, then the dump"
"${compose[@]}" stop --timeout 60 backup >>"$log" 2>&1 || fail "stop backup"
"${compose[@]}" rm -sfv postgres >>"$log" 2>&1 || fail "remove postgres"
"${compose[@]}" up -d --wait --no-deps postgres >>"$log" 2>&1 || fail "start a new postgres"
expect "login roles on the new server" 0 "$(sql "SELECT count(*) FROM pg_roles WHERE rolname LIKE 'observe_%'" postgres)"
"${compose[@]}" run --rm --no-deps -T backup restore "$dump" observe >>"$log" 2>&1 || fail "restore onto the new server"
expect "group roles and login roles, with memberships, replayed from the saved roles" \
  "ingest_writer|observe_ingest" \
  "$(sql "SELECT g.rolname || '|' || m.rolname FROM pg_auth_members a
          JOIN pg_roles g ON g.oid = a.roleid JOIN pg_roles m ON m.oid = a.member
          WHERE m.rolname = 'observe_ingest'" postgres)"
"${compose[@]}" run --rm -T db-init >>"$log" 2>&1 || fail "db-init after the restore"
expect "row counts and inbox hash after the disaster restore" "$before" "$(fingerprint observe)"

output=$("${ops[@]}" observe-status 2>>"$log") || fail "status after the restore: $output"
contains "the restored stack answers status as the ingest login" "facebook_page/burner-1" "$output"
output=$("${ops[@]}" observe-job -v --force "$VNE" 2>>"$log") || fail "a job after the restore: $output"
expect "a job after the restore finds nothing new" "ok|0" \
  "$(sql "SELECT outcome, items_new FROM ingest.fetch_runs WHERE source_id = '$VNE' ORDER BY id DESC LIMIT 1")"

failed=0
say "ops-check PASSED"
