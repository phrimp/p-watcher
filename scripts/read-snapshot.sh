#!/usr/bin/env bash
# The read-model snapshot (implementation plan, stage 3 "Real data"; docs/specs/server-go.md,
# "Snapshot"): the rows behind the read views, published ones only, as JSON lines, for the
# server's tests. Run through `make read-snapshot DATE=yyyymmdd` (psql inside the postgres
# container, as the superuser: it reads pipeline tables no part's role reads whole).
#
# Only what the views can show leaves, column by column:
# - published items: story, link title, url, label, time; the summary only for the item
#   a story shows it from (its first); source and trust for the table's own checks
# - stories: category, state, times, counts (their own summary never)
# - mentions that place a story (outcome place, not a reference): item, role, place
# - places those mentions name: kind, point, radius, name, address
# - hot areas and story changes, whole (cells, heat, times; story ids and kinds)
# - the published category list (pipeline.categories, behind read.categories_v1), whole
# Raw posts never leave: the loader stands in minimal inbox rows for the foreign keys, and
# fills the columns left out with neutral values. Everything is read in one repeatable-read
# transaction, so the counts in snapshot.yaml match the rows.
set -euo pipefail

out=${1:?usage: read-snapshot.sh OUT_DIR}
compose=${COMPOSE:-docker compose}
mkdir -p "$out"
work=$(mktemp)
trap 'rm -f -- "$work"' EXIT

$compose exec -T postgres psql -U postgres -d observe -X -v ON_ERROR_STOP=1 -At > "$work" <<'SQL'
BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;
\echo @@meta
SELECT to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"');
SELECT (SELECT count(*) FROM read.live_stories_v1) || ' ' || (SELECT count(*) FROM read.live_places_v1) || ' '
    || (SELECT count(*) FROM read.city_feed_v1) || ' ' || (SELECT count(*) FROM read.hot_areas_v1) || ' '
    || (SELECT count(*) FROM read.story_changes_v1);
\echo @@published_items
SELECT row_to_json(t)::text FROM (
    SELECT p.raw_item_id, p.story_id, p.source_id, p.trust, p.title, p.url, p.author_label, p.item_time,
           CASE WHEN p.raw_item_id = (SELECT f.raw_item_id FROM pipeline.published_items f WHERE f.story_id = p.story_id
                                       ORDER BY f.item_time, f.raw_item_id LIMIT 1)
                THEN p.summary ELSE '' END AS summary
      FROM pipeline.published_items p ORDER BY p.raw_item_id) t;
\echo @@stories
SELECT row_to_json(t)::text FROM (
    SELECT s.id, s.category, s.state, s.first_seen, s.last_seen, s.expires_at, s.items, s.sources, s.spread, s.official
      FROM pipeline.stories s
     WHERE EXISTS (SELECT 1 FROM pipeline.published_items p WHERE p.story_id = s.id) ORDER BY s.id) t;
\echo @@mentions
SELECT row_to_json(t)::text FROM (
    SELECT m.raw_item_id, m.ordinal, m.role, m.outcome, m.place_id
      FROM pipeline.mentions m JOIN pipeline.published_items p ON p.raw_item_id = m.raw_item_id
     WHERE m.outcome = 'place' AND m.role <> 'reference' ORDER BY m.raw_item_id, m.ordinal) t;
\echo @@places
SELECT row_to_json(t)::text FROM (
    SELECT pl.id, pl.kind, pl.geom, pl.radius_m, pl.name, pl.address
      FROM pipeline.places pl
     WHERE pl.id IN (SELECT m.place_id FROM pipeline.mentions m
                       JOIN pipeline.published_items p ON p.raw_item_id = m.raw_item_id
                      WHERE m.outcome = 'place' AND m.role <> 'reference')
     ORDER BY pl.id) t;
\echo @@hot_areas
SELECT row_to_json(t)::text FROM (SELECT * FROM pipeline.hot_areas ORDER BY cell_lat, cell_lon) t;
\echo @@story_changes
SELECT row_to_json(t)::text FROM (SELECT * FROM pipeline.story_changes ORDER BY id) t;
\echo @@categories
SELECT row_to_json(t)::text FROM (SELECT * FROM pipeline.categories ORDER BY position, id) t;
COMMIT;
SQL

# Split psql's output at the @@ markers: the first section is the capture time and counts.
awk -v out="$out" '
    /^@@/ { section = substr($0, 3); if (section != "meta") { file = out "/" section ".jsonl"; printf "" > file }; next }
    /^(BEGIN|COMMIT)$/ { next }
    section == "meta" { print > (out "/.meta"); next }
    { print > file }
' "$work"
{ read -r captured_at; read -r stories places feed hot changes; } < "$out/.meta"
rm -f -- "$out/.meta"
for f in "$out"/*.jsonl; do echo "$(basename "$f" .jsonl): $(wc -l < "$f") rows"; done

cat > "$out/snapshot.yaml" <<YAML
# The read-model snapshot (scripts/read-snapshot.sh). A loader shifts every time by
# (its now - captured_at), so the views give what they gave at capture.
captured_at: "$captured_at"
views_at_capture:
  live_stories: $stories
  live_places: $places
  city_feed: $feed
  hot_areas: $hot
  story_changes: $changes
YAML
cat "$out/snapshot.yaml"
