#!/usr/bin/env bash
# Database backups, run by the `backup` service (docs/specs/containers.md).
#
#   nightly             the service's command: a dump now if the last is over a day old, then
#                       one a night at OBSERVE_BACKUP_TIME_UTC. A failed dump is logged and
#                       retried hourly; the health check turns unhealthy once the newest
#                       dump is too old.
#   once                one dump now, then the retention sweep. Exits non-zero on failure.
#   list                the dumps, oldest first.
#   restore FILE [DB]   a dump into an empty or missing database (default: observe). First
#                       replays the roles saved with it, creating the ones the server lacks.
#                       Passwords are never saved: setting the login users' passwords is
#                       db-init's job, run afterwards (`make restore` does).
#
# Each dump observe-<time>.dump has its cluster's roles and memberships next to it, in
# observe-<time>.globals.sql (pg_dumpall --globals-only --no-role-passwords): the dump's
# owners and grants name them, and a brand-new server has none. Both are checked, and only
# then renamed into place, roles first, so an observe-*.dump always has its roles. Retention
# runs only after a good dump: backups that keep failing never eat the last good ones.
set -euo pipefail

BACKUP_DIR=/var/lib/observe/backups
RETENTION_MINUTES=$((14 * 24 * 60))
DAY_MINUTES=$((24 * 60))
BACKUP_TIME_UTC=${OBSERVE_BACKUP_TIME_UTC:-19:00}  # 02:00 in Ho Chi Minh City
RETRY_SECONDS=3600

PGPASSWORD=$(cat /run/secrets/postgres_password)
export PGPASSWORD PGHOST=postgres PGUSER=postgres
umask 077  # dumps hold raw items and account rows

log() { echo "backup: $*"; }
fail() { echo "backup: $*" >&2; return 1; }

globals_of() { echo "${1%.dump}.globals.sql"; } # dump file name

dump_once() {
  local name globals temp temp_globals
  name="observe-$(date -u +%Y%m%dT%H%M%SZ).dump"
  globals=$(globals_of "$name")
  temp="$BACKUP_DIR/.$name.$$.tmp"
  temp_globals="$BACKUP_DIR/.$globals.$$.tmp"
  # A failure must not leave a partial file behind, whatever the shell does next.
  if ! pg_dumpall --globals-only --no-role-passwords --file="$temp_globals"; then
    rm -f "$temp_globals"
    fail "pg_dumpall --globals-only failed; no dump written"
    return 1
  fi
  if ! grep -q '^CREATE ROLE ' "$temp_globals"; then
    rm -f "$temp_globals"
    fail "the roles dump holds no role; no dump written"
    return 1
  fi
  if ! pg_dump --format=custom --dbname=observe --file="$temp"; then
    rm -f "$temp" "$temp_globals"
    fail "pg_dump failed; no dump written"
    return 1
  fi
  if ! pg_restore --list "$temp" >/dev/null; then
    rm -f "$temp" "$temp_globals"
    fail "the dump does not read back; discarded"
    return 1
  fi
  if ! mv "$temp_globals" "$BACKUP_DIR/$globals"; then
    rm -f "$temp" "$temp_globals"
    fail "could not move the roles into place"
    return 1
  fi
  if ! mv "$temp" "$BACKUP_DIR/$name"; then
    rm -f "$temp"
    fail "could not move the dump into place"
    return 1
  fi
  log "wrote $name ($(stat -c %s "$BACKUP_DIR/$name") bytes) and $globals"
  sweep
}

# The saved roles, made safe to replay on a server that has some or all of them already:
# each CREATE ROLE runs only when the role is missing. The rest (ALTER ROLE attributes,
# memberships) can run again.
replay_globals() { # globals file
  sed -E 's/^CREATE ROLE (.+);$/SELECT $q$CREATE ROLE \1$q$ WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE quote_ident(rolname) = $q$\1$q$)\n\\gexec/' "$1" \
    | psql -v ON_ERROR_STOP=1 -q --single-transaction -d postgres
}

sweep() {
  local old
  # Partial files older than a day are from a dump killed mid-way.
  find "$BACKUP_DIR" -maxdepth 1 -name '.observe-*.tmp' -mmin +"$DAY_MINUTES" -delete
  while IFS= read -r old; do
    rm -- "$old"
    log "removed $(basename "$old"), past the 14-day retention"
  done < <(find "$BACKUP_DIR" -maxdepth 1 \( -name 'observe-*.dump' -o -name 'observe-*.globals.sql' \) \
             -mmin +"$RETENTION_MINUTES")
}

pause() {
  # In the background so SIGTERM is handled at once: this is PID 1.
  sleep "$1" &
  wait $!
}

dump_until_it_works() {
  until dump_once; do
    log "retrying in ${RETRY_SECONDS}s"
    pause "$RETRY_SECONDS"
  done
}

seconds_until_next_run() {
  local now next
  now=$(date -u +%s)
  next=$(date -u -d "today $BACKUP_TIME_UTC" +%s)
  [ "$next" -gt "$now" ] || next=$((next + 86400))
  echo $((next - now))
}

nightly() {
  trap 'log "stopping"; exit 0' TERM INT
  if [ -z "$(find "$BACKUP_DIR" -maxdepth 1 -name 'observe-*.dump' -mmin -"$DAY_MINUTES")" ]; then
    log "no dump from the last day: dumping now"
    dump_until_it_works
  fi
  while :; do
    pause "$(seconds_until_next_run)"
    dump_until_it_works
  done
}

is_empty() { # database
  local objects
  objects=$(psql -v ON_ERROR_STOP=1 -d "$1" -Atc "
    SELECT (SELECT count(*) FROM pg_namespace
             WHERE nspname !~ '^pg_' AND nspname NOT IN ('public', 'information_schema'))
         + (SELECT count(*) FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
             WHERE n.nspname = 'public')") || { fail "could not inspect database $1"; return 2; }
  [ "$objects" = 0 ]
}

restore() {
  local file=${1:-} database=${2:-observe} exists globals code=0
  [ -n "$file" ] || { fail "restore needs a dump's file name; 'list' shows them"; return 2; }
  [[ "$file" != */* && -f "$BACKUP_DIR/$file" ]] \
    || { fail "no dump named '$file' in $BACKUP_DIR; 'list' shows them"; return 2; }
  [[ "$database" =~ ^[a-z_][a-z0-9_]*$ ]] || { fail "not a plain database name: '$database'"; return 2; }

  exists=$(psql -v ON_ERROR_STOP=1 -d postgres -Atc \
    "SELECT count(*) FROM pg_database WHERE datname = '$database'") \
    || { fail "could not reach the database server"; return 1; }
  if [ "$exists" = 0 ]; then
    createdb --template=template0 "$database" || { fail "could not create database $database"; return 1; }
  else
    is_empty "$database" || code=$?
    [ "$code" = 0 ] || {
      [ "$code" = 2 ] || fail "database $database is not empty; restore into an empty one, or a new name with DB=..."
      return 1
    }
  fi

  # The dump's owners and grants name these roles.
  globals=$(globals_of "$file")
  if [ -f "$BACKUP_DIR/$globals" ]; then
    replay_globals "$BACKUP_DIR/$globals" || { fail "could not replay the roles in $globals"; return 1; }
    log "replayed the roles in $globals"
  else
    log "no $globals next to $file (made before roles were saved): the server must have its roles already"
  fi
  pg_restore --exit-on-error --single-transaction --dbname="$database" "$BACKUP_DIR/$file" \
    || { fail "restore of $file failed; database $database was left unchanged"; return 1; }
  log "restored $file into database $database"
}

command=${1:-nightly}
[ $# -eq 0 ] || shift
case "$command" in
  nightly) nightly ;;
  once) dump_once ;;
  list) ls -ltr --time-style=long-iso "$BACKUP_DIR" ;;
  restore) restore "$@" ;;
  *) fail "unknown command '$command': nightly, once, list or restore FILE [DB]" ;;
esac
