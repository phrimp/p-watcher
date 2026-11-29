#!/usr/bin/env bash
# The stack smoke test (docs/specs/containers.md, Testing Decisions). A clean, uniquely named
# stack with the real scheduler and real ticks, so it takes several minutes. Outcomes are read
# from the database. The feeds are recorded corpus RSS from a container on an internal
# network: nothing in the stack can reach the internet, Facebook or an outlet.
#
# Expected item counts are the recordings' <item> elements: vnexpress 60, tuoitre 50, thanhnien 50.
set -euo pipefail

cd "$(dirname "$0")/.."

suffix="$$-$(od -An -N3 -tx1 /dev/urandom | tr -d ' \n')"
project="observe-smoke-$suffix"
workdir=$(mktemp -d)
log="$workdir/compose.log"
config="$workdir/config"
mkdir "$config" "$workdir/facebook" "$workdir/threads" "$workdir/facebook_anon"

export OBSERVE_UID="${OBSERVE_UID:-$(id -u)}" OBSERVE_GID="${OBSERVE_GID:-$(id -g)}"
export OBSERVE_CONFIG_DIR="$config" OBSERVE_FACEBOOK_SECRETS_DIR="$workdir/facebook" OBSERVE_THREADS_SECRETS_DIR="$workdir/threads"
export OBSERVE_FACEBOOK_ANON_SECRETS_DIR="$workdir/facebook_anon"
# Its own image tag: a build in another worktree can't change what this run tests.
export OBSERVE_PYTHON_IMAGE="observe-python:smoke-$suffix"
compose=(docker compose -p "$project" -f compose.yaml -f compose.smoke.yaml)

failed=1
cleanup() {
  local code=$?
  if [ "$failed" = 1 ]; then
    echo "--- smoke FAILED; last ingest-cron logs ---"
    "${compose[@]}" logs --no-color --tail 40 ingest-cron || echo "smoke: could not read the logs"
    echo "--- last compose output ($log) ---"
    tail -n 20 "$log" || echo "smoke: no compose output"
  fi
  "${compose[@]}" down -v --remove-orphans --timeout 5 >>"$log" 2>&1 \
    || echo "smoke: 'compose down' failed for project $project, remove it by hand" >&2
  docker image rm "$OBSERVE_PYTHON_IMAGE" >>"$log" 2>&1 \
    || echo "smoke: could not remove image $OBSERVE_PYTHON_IMAGE" >&2
  rm -rf "$workdir"
  exit "$code"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

started=$SECONDS
say() { printf '[%4ds] %s\n' "$((SECONDS - started))" "$*"; }
ok() { say "PASS $*"; }
fail() { say "FAIL $*"; exit 1; }

sql() { "${compose[@]}" exec -T postgres psql -U postgres -d observe -v ON_ERROR_STOP=1 -Atc "$1"; }
expect() { # what, expected, actual
  [ "$2" = "$3" ] || fail "$1: expected $2, got $3"
  ok "$1 = $3"
}
wait_for() { # seconds, what, shell condition; prints how long it took
  local limit=$1 what=$2 condition=$3 begin=$SECONDS
  until eval "$condition"; do
    [ $((SECONDS - begin)) -lt "$limit" ] || fail "$what (not within ${limit}s)"
    sleep 3
  done
  ok "$what (after $((SECONDS - begin))s)"
}

# Editors replace files by rename, so that is what the edits here do too.
write_sources() { # one "<id> <recording> <label>" per argument
  local entry id file label
  {
    echo "sources:"
    for entry in "$@"; do
      read -r id file label <<<"$entry"
      printf '  - id: %s\n    label: %s\n    platform: rss\n    ref: http://feed:8000/%s\n' "$id" "$label" "$file"
      printf '    interval_minutes: 1\n    enabled: true\n    trust: outlet\n'
    done
  } >"$config/.sources.new"
  mv "$config/.sources.new" "$config/sources.yaml"
}
write_invalid() {
  printf 'sources: [\n' >"$config/.sources.new"
  mv "$config/.sources.new" "$config/sources.yaml"
}

VNE="rss.vnexpress.thoi-su vnexpress-thoi-su-20261106.xml VnExpress"
TT="rss.tuoitre.thoi-su tuoitre-thoi-su-20261106.xml TuoiTre"
TN="rss.thanhnien.thoi-su thanhnien-thoi-su-20261106.xml ThanhNien"

inbox() { sql "SELECT count(*) FROM ingest.raw_items WHERE source_id = '$1'"; }
ok_runs_since() { # source, timestamp
  sql "SELECT count(*) FROM ingest.fetch_runs WHERE source_id = '$1' AND outcome = 'ok' AND started_at > '$2'"
}
rejections() { "${compose[@]}" logs --no-color ingest-cron | grep -c 'not valid YAML' || true; }
container_started_at() { docker inspect -f '{{.State.StartedAt}}' "$("${compose[@]}" ps -q ingest-cron)"; }

say "project $project: building images"
"${compose[@]}" build ingest-cron >"$log" 2>&1 || fail "image build"

say "1. first start with an invalid sources.yaml: the container comes up on the sync line alone"
write_invalid
"${compose[@]}" up -d --wait ingest-cron >>"$log" 2>&1 || fail "stack did not come up"
ok "the stack is up, ingest-cron healthy"
expect "ports the database publishes" "" "$(docker port "$("${compose[@]}" ps -q postgres)")"
if "${compose[@]}" exec -T ingest-cron python -c "
import socket
socket.create_connection(('1.1.1.1', 443), timeout=5)" >/dev/null 2>&1; then
  fail "a container reached the internet; the stack must not be able to"
fi
ok "no route to the internet from ingest-cron"
wait_for 90 "the scheduler runs cron sync, which rejects the file" '[ "$(rejections)" -ge 2 ]'
expect "fetch runs while the file is invalid" 0 "$(sql 'SELECT count(*) FROM ingest.fetch_runs')"

say "2. fixing the file brings the schedule up, with no restart; a real tick fetches the feed"
write_sources "$VNE"
wait_for 150 "vnexpress has an ok fetch run" '[ "$(sql "SELECT count(*) FROM ingest.fetch_runs WHERE source_id = '"'"'rss.vnexpress.thoi-su'"'"' AND outcome = '"'"'ok'"'"'")" -ge 1 ]'
expect "vnexpress inbox rows" 60 "$(inbox rss.vnexpress.thoi-su)"
expect "vnexpress first run" "60|60|0" \
  "$(sql "SELECT items_seen, items_new, items_invalid FROM ingest.fetch_runs WHERE source_id = 'rss.vnexpress.thoi-su' ORDER BY id LIMIT 1")"

say "3. editing sources.yaml changes the running schedule"
write_sources "$VNE" "$TT"
wait_for 150 "tuoitre, a new source, has an ok fetch run" '[ "$(sql "SELECT count(*) FROM ingest.fetch_runs WHERE source_id = '"'"'rss.tuoitre.thoi-su'"'"' AND outcome = '"'"'ok'"'"'")" -ge 1 ]'
expect "tuoitre inbox rows" 50 "$(inbox rss.tuoitre.thoi-su)"

say "4. an invalid edit leaves the running schedule alone: jobs keep polling"
before=$(rejections)
scheduler_started=$(container_started_at)
write_invalid
broken_at=$(sql "SELECT now() + interval '60 seconds'")  # by then cron sync has seen the file
wait_for 90 "cron sync reports the invalid file" '[ "$(rejections)" -gt "$before" ]'
wait_for 150 "both sources have ok runs after the file went bad" \
  '[ "$(ok_runs_since rss.vnexpress.thoi-su "$broken_at")" -ge 1 ] && [ "$(ok_runs_since rss.tuoitre.thoi-su "$broken_at")" -ge 1 ]'
expect "scheduler container not restarted" "$scheduler_started" "$(container_started_at)"

say "5. restart while the file is still invalid: sources continue from their stored state"
"${compose[@]}" stop ingest-cron >>"$log" 2>&1 || fail "stop ingest-cron"
stopped_at=$(sql "SELECT now()")
stored_due=$(sql "SELECT next_due_at FROM ingest.source_state WHERE source_id = 'rss.vnexpress.thoi-su'")
"${compose[@]}" start ingest-cron >>"$log" 2>&1 || fail "start ingest-cron"
wait_for 150 "both sources have ok runs after the restart" \
  '[ "$(ok_runs_since rss.vnexpress.thoi-su "$stopped_at")" -ge 1 ] && [ "$(ok_runs_since rss.tuoitre.thoi-su "$stopped_at")" -ge 1 ]'
expect "vnexpress runs started before its stored next due time" 0 \
  "$(sql "SELECT count(*) FROM ingest.fetch_runs WHERE source_id = 'rss.vnexpress.thoi-su' AND started_at > '$stopped_at' AND started_at < '$stored_due'")"
expect "items the restarted jobs treated as new" 0 \
  "$(sql "SELECT coalesce(sum(items_new), 0) FROM ingest.fetch_runs WHERE started_at > '$stopped_at'")"
expect "vnexpress inbox rows after the restart" 60 "$(inbox rss.vnexpress.thoi-su)"
expect "tuoitre inbox rows after the restart" 50 "$(inbox rss.tuoitre.thoi-su)"

say "6. fixing the file after the restart reloads the schedule again"
write_sources "$VNE" "$TT" "$TN"
wait_for 150 "thanhnien, a new source, has an ok fetch run" '[ "$(sql "SELECT count(*) FROM ingest.fetch_runs WHERE source_id = '"'"'rss.thanhnien.thoi-su'"'"' AND outcome = '"'"'ok'"'"'")" -ge 1 ]'
expect "thanhnien inbox rows" 50 "$(inbox rss.thanhnien.thoi-su)"

say "7. the whole run"
expect "finished runs with an outcome other than ok" 0 \
  "$(sql "SELECT count(*) FROM ingest.fetch_runs WHERE finished_at IS NOT NULL AND outcome <> 'ok'")"
expect "sources with consecutive failures" 0 \
  "$(sql "SELECT count(*) FROM ingest.source_state WHERE consecutive_failures <> 0")"
wait_for 60 "ingest-cron reports healthy" \
  '[ "$(docker inspect -f "{{.State.Health.Status}}" "$("${compose[@]}" ps -q ingest-cron)")" = healthy ]'
say "runs per source: $(sql "SELECT string_agg(source_id || '=' || n, ' ' ORDER BY source_id) FROM (SELECT source_id, count(*) n FROM ingest.fetch_runs GROUP BY source_id) r")"

failed=0
say "smoke PASSED"
