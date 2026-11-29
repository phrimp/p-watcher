-- Story assembly by group (docs/specs/categories.md, "Story assembly, lifetimes and
-- publishing", "Metrics and backfill"; implementation plan slice K.4).
--
-- category_group(category): the group of a category id (`group/name`); an old bare id
--   (`traffic`, stored by a pipeline built before the groups) is news.
-- live_stories_at / read.live_stories_v1 / read.city_feed_v1: a story's group ("group",
--   last column). The server reads the group from the category id (K.7) and needs none;
--   it is there for other readers, and the columns before it are unchanged.
-- live_places_at / read.live_places_v1: newest_group (the group of newest_category) and
--   groups (the groups of the place's live stories, sorted), last. live_stories and
--   newest_category still count every published group: a client asking for some groups
--   works its own out from live_stories_v1 (as the server does).
-- source_quality_daily: per source and day, the items understood (or flagged by the gate)
--   in each group: news, whats_on, classified, flagged (last columns), and those waiting in
--   review with a current understanding (a same-story or place question). Items with no
--   understanding of their own (quarantined, copies, flagged copies, waiting to be
--   understood) count in none.

-- migrate:up

CREATE FUNCTION pipeline.category_group(category text) RETURNS text LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE WHEN strpos(category, '/') = 0 THEN 'news' ELSE split_part(category, '/', 1) END
$$;

DROP VIEW read.live_places_v1;
DROP VIEW read.city_feed_v1;
DROP VIEW read.live_stories_v1;
DROP FUNCTION pipeline.live_places_at(timestamptz);
DROP FUNCTION pipeline.live_stories_at(timestamptz);

-- Stories live at `at` with at least one published item.
CREATE FUNCTION pipeline.live_stories_at(at timestamptz)
RETURNS TABLE (
    story_id bigint, category text, state text, summary text, first_seen timestamptz,
    last_updated timestamptz, expires_at timestamptz, sources integer, official boolean,
    spread integer, places jsonb, segment geometry, links jsonb, city_wide boolean, "group" text
)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, public
AS $$
    SELECT s.id, s.category, pipeline.story_state(s.state, s.expires_at, at),
           (SELECT p.summary FROM pipeline.published_items p
             WHERE p.story_id = s.id ORDER BY p.item_time, p.raw_item_id LIMIT 1),
           s.first_seen, s.last_seen, s.expires_at, s.sources, s.official, s.spread,
           coalesce((SELECT jsonb_agg(x ORDER BY x->>'place_id', x->>'role')
                       FROM (SELECT DISTINCT jsonb_build_object('place_id', m.place_id, 'role', m.role) AS x
                               FROM pipeline.published_items p
                               JOIN pipeline.mentions m ON m.raw_item_id = p.raw_item_id
                              WHERE p.story_id = s.id AND m.outcome = 'place' AND m.role <> 'reference') d),
                    '[]'::jsonb),
           (SELECT ST_MakeLine(a.geom::geometry, b.geom::geometry)
              FROM pipeline.published_items p
              JOIN pipeline.mentions ma ON ma.raw_item_id = p.raw_item_id
                   AND ma.role = 'segment_start' AND ma.outcome = 'place'
              JOIN pipeline.mentions mb ON mb.raw_item_id = p.raw_item_id
                   AND mb.role = 'segment_end' AND mb.outcome = 'place'
              JOIN pipeline.places a ON a.id = ma.place_id
              JOIN pipeline.places b ON b.id = mb.place_id
             WHERE p.story_id = s.id
             ORDER BY p.item_time, p.raw_item_id, ma.ordinal, mb.ordinal LIMIT 1),
           (SELECT jsonb_agg(jsonb_build_object('title', p.title, 'url', p.url, 'label', p.author_label,
                                                'time', p.item_time)
                             ORDER BY p.item_time DESC, p.raw_item_id DESC)
              FROM pipeline.published_items p WHERE p.story_id = s.id),
           NOT EXISTS (SELECT 1 FROM pipeline.published_items p
                         JOIN pipeline.mentions m ON m.raw_item_id = p.raw_item_id
                        WHERE p.story_id = s.id AND m.outcome = 'place'
                          AND m.role IN ('site', 'segment_start', 'segment_end')),
           pipeline.category_group(s.category)
      FROM pipeline.stories s
     WHERE at < s.expires_at AND s.first_seen <= at
       AND EXISTS (SELECT 1 FROM pipeline.published_items p WHERE p.story_id = s.id)
$$;

-- Places with live stories at `at`.
CREATE FUNCTION pipeline.live_places_at(at timestamptz)
RETURNS TABLE (
    place_id text, kind text, geom geography, radius_m integer, name text, address text,
    live_stories bigint, newest_category text, newest_state text, newest_updated timestamptz,
    newest_group text, groups text[]
)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, public
AS $$
    WITH live AS (SELECT * FROM pipeline.live_stories_at(at)),
    placed AS (
        SELECT DISTINCT m.place_id, l.story_id, l.category, l.state, l.last_updated, l."group"
          FROM live l
          JOIN pipeline.published_items p ON p.story_id = l.story_id
          JOIN pipeline.mentions m ON m.raw_item_id = p.raw_item_id
               AND m.outcome = 'place' AND m.role <> 'reference'
    )
    SELECT pl.id, pl.kind, pl.geom, pl.radius_m, pl.name, pl.address,
           count(*), (array_agg(x.category ORDER BY x.last_updated DESC, x.story_id DESC))[1],
           (array_agg(x.state ORDER BY x.last_updated DESC, x.story_id DESC))[1],
           max(x.last_updated),
           (array_agg(x."group" ORDER BY x.last_updated DESC, x.story_id DESC))[1],
           array_agg(DISTINCT x."group" ORDER BY x."group")
      FROM placed x JOIN pipeline.places pl ON pl.id = x.place_id
     GROUP BY pl.id
$$;

DO $$
DECLARE f text;
BEGIN
    FOREACH f IN ARRAY ARRAY['live_stories_at', 'live_places_at'] LOOP
        EXECUTE format('ALTER FUNCTION pipeline.%I(timestamptz) OWNER TO pipeline_writer', f);
        EXECUTE format('REVOKE EXECUTE ON FUNCTION pipeline.%I(timestamptz) FROM PUBLIC', f);
        EXECUTE format('GRANT EXECUTE ON FUNCTION pipeline.%I(timestamptz) TO read_reader', f);
    END LOOP;
END $$;

CREATE VIEW read.live_stories_v1 AS
SELECT story_id, category, state, summary, first_seen, last_updated, expires_at, sources, official,
       spread, places, segment, links, "group"
  FROM pipeline.live_stories_at(now());
CREATE VIEW read.city_feed_v1 AS
SELECT story_id, category, state, summary, first_seen, last_updated, expires_at, sources, official,
       spread, places, segment, links, "group"
  FROM pipeline.live_stories_at(now()) WHERE city_wide;
CREATE VIEW read.live_places_v1 AS SELECT * FROM pipeline.live_places_at(now());

CREATE OR REPLACE VIEW pipeline.source_quality_daily AS
SELECT (r.first_seen_at AT TIME ZONE 'Asia/Ho_Chi_Minh')::date AS day,
       r.source_id,
       count(*) AS items,
       count(*) FILTER (WHERE q.accepted AND q.category IS NULL) AS accepted,
       count(*) FILTER (WHERE NOT q.accepted) AS quarantined,
       count(*) FILTER (WHERE 'ad' = ANY (q.reasons)) AS ad,
       count(*) FILTER (WHERE q.category IS NOT NULL OR 'spam' = ANY (q.reasons)) AS spam,
       count(*) FILTER (WHERE 'out_of_scope' = ANY (q.reasons)) AS out_of_scope,
       count(*) FILTER (WHERE 'stale' = ANY (q.reasons)) AS stale,
       count(*) FILTER (WHERE 'future_time' = ANY (q.reasons)) AS future_time,
       count(*) FILTER (WHERE 'too_short' = ANY (q.reasons)) AS too_short,
       count(*) FILTER (WHERE 'empty' = ANY (q.reasons)) AS empty,
       count(*) FILTER (WHERE g.grp = 'news') AS news,
       count(*) FILTER (WHERE g.grp = 'whats_on') AS whats_on,
       count(*) FILTER (WHERE g.grp = 'classified') AS classified,
       count(*) FILTER (WHERE g.grp = 'flagged') AS flagged
  FROM pipeline.quality_verdicts q
  JOIN pipeline.item_states s ON s.raw_item_id = q.raw_item_id
  JOIN ingest.raw_items r ON r.id = q.raw_item_id
  -- An item's own understanding, once it is past understanding (or flagged), or while it
  -- waits in review with a current one (a same-story or place question, not an understand
  -- question: a replay that sent it back keeps the old row until it is understood again).
  -- Copies are no item of their own: a flagged copy (decided by the duplicate detector)
  -- counts in no group, like any other copy.
  LEFT JOIN LATERAL (
      SELECT pipeline.category_group(u.category) AS grp FROM pipeline.understandings u
       WHERE u.raw_item_id = q.raw_item_id
         AND u.decided_by NOT LIKE 'dedupe:%'
         AND (s.state IN ('flagged', 'understood', 'resolved', 'assembled', 'published')
              OR (s.state = 'in_review'
                  AND NOT EXISTS (SELECT 1 FROM pipeline.review_queue rq
                                   WHERE rq.raw_item_id = q.raw_item_id AND rq.task = 'understand'
                                     AND rq.answered_at IS NULL AND rq.withdrawn_at IS NULL)))) g ON true
 WHERE s.state NOT IN ('new', 'normalized')
   AND NOT (s.state = 'dead' AND s.dead_stage IN ('normalize', 'gate'))
 GROUP BY 1, 2;

-- migrate:down

DROP VIEW pipeline.source_quality_daily;
CREATE VIEW pipeline.source_quality_daily AS
SELECT (r.first_seen_at AT TIME ZONE 'Asia/Ho_Chi_Minh')::date AS day,
       r.source_id,
       count(*) AS items,
       count(*) FILTER (WHERE q.accepted AND q.category IS NULL) AS accepted,
       count(*) FILTER (WHERE NOT q.accepted) AS quarantined,
       count(*) FILTER (WHERE 'ad' = ANY (q.reasons)) AS ad,
       count(*) FILTER (WHERE q.category IS NOT NULL OR 'spam' = ANY (q.reasons)) AS spam,
       count(*) FILTER (WHERE 'out_of_scope' = ANY (q.reasons)) AS out_of_scope,
       count(*) FILTER (WHERE 'stale' = ANY (q.reasons)) AS stale,
       count(*) FILTER (WHERE 'future_time' = ANY (q.reasons)) AS future_time,
       count(*) FILTER (WHERE 'too_short' = ANY (q.reasons)) AS too_short,
       count(*) FILTER (WHERE 'empty' = ANY (q.reasons)) AS empty
  FROM pipeline.quality_verdicts q
  JOIN pipeline.item_states s ON s.raw_item_id = q.raw_item_id
  JOIN ingest.raw_items r ON r.id = q.raw_item_id
 WHERE s.state NOT IN ('new', 'normalized')
   AND NOT (s.state = 'dead' AND s.dead_stage IN ('normalize', 'gate'))
 GROUP BY 1, 2;

DROP VIEW read.live_places_v1;
DROP VIEW read.city_feed_v1;
DROP VIEW read.live_stories_v1;
DROP FUNCTION pipeline.live_places_at(timestamptz);
DROP FUNCTION pipeline.live_stories_at(timestamptz);

CREATE FUNCTION pipeline.live_stories_at(at timestamptz)
RETURNS TABLE (
    story_id bigint, category text, state text, summary text, first_seen timestamptz,
    last_updated timestamptz, expires_at timestamptz, sources integer, official boolean,
    spread integer, places jsonb, segment geometry, links jsonb, city_wide boolean
)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, public
AS $$
    SELECT s.id, s.category, pipeline.story_state(s.state, s.expires_at, at),
           (SELECT p.summary FROM pipeline.published_items p
             WHERE p.story_id = s.id ORDER BY p.item_time, p.raw_item_id LIMIT 1),
           s.first_seen, s.last_seen, s.expires_at, s.sources, s.official, s.spread,
           coalesce((SELECT jsonb_agg(x ORDER BY x->>'place_id', x->>'role')
                       FROM (SELECT DISTINCT jsonb_build_object('place_id', m.place_id, 'role', m.role) AS x
                               FROM pipeline.published_items p
                               JOIN pipeline.mentions m ON m.raw_item_id = p.raw_item_id
                              WHERE p.story_id = s.id AND m.outcome = 'place' AND m.role <> 'reference') d),
                    '[]'::jsonb),
           (SELECT ST_MakeLine(a.geom::geometry, b.geom::geometry)
              FROM pipeline.published_items p
              JOIN pipeline.mentions ma ON ma.raw_item_id = p.raw_item_id
                   AND ma.role = 'segment_start' AND ma.outcome = 'place'
              JOIN pipeline.mentions mb ON mb.raw_item_id = p.raw_item_id
                   AND mb.role = 'segment_end' AND mb.outcome = 'place'
              JOIN pipeline.places a ON a.id = ma.place_id
              JOIN pipeline.places b ON b.id = mb.place_id
             WHERE p.story_id = s.id
             ORDER BY p.item_time, p.raw_item_id, ma.ordinal, mb.ordinal LIMIT 1),
           (SELECT jsonb_agg(jsonb_build_object('title', p.title, 'url', p.url, 'label', p.author_label,
                                                'time', p.item_time)
                             ORDER BY p.item_time DESC, p.raw_item_id DESC)
              FROM pipeline.published_items p WHERE p.story_id = s.id),
           NOT EXISTS (SELECT 1 FROM pipeline.published_items p
                         JOIN pipeline.mentions m ON m.raw_item_id = p.raw_item_id
                        WHERE p.story_id = s.id AND m.outcome = 'place'
                          AND m.role IN ('site', 'segment_start', 'segment_end'))
      FROM pipeline.stories s
     WHERE at < s.expires_at AND s.first_seen <= at
       AND EXISTS (SELECT 1 FROM pipeline.published_items p WHERE p.story_id = s.id)
$$;

CREATE FUNCTION pipeline.live_places_at(at timestamptz)
RETURNS TABLE (
    place_id text, kind text, geom geography, radius_m integer, name text, address text,
    live_stories bigint, newest_category text, newest_state text, newest_updated timestamptz
)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, public
AS $$
    WITH live AS (SELECT * FROM pipeline.live_stories_at(at)),
    placed AS (
        SELECT DISTINCT m.place_id, l.story_id, l.category, l.state, l.last_updated
          FROM live l
          JOIN pipeline.published_items p ON p.story_id = l.story_id
          JOIN pipeline.mentions m ON m.raw_item_id = p.raw_item_id
               AND m.outcome = 'place' AND m.role <> 'reference'
    )
    SELECT pl.id, pl.kind, pl.geom, pl.radius_m, pl.name, pl.address,
           count(*), (array_agg(x.category ORDER BY x.last_updated DESC, x.story_id DESC))[1],
           (array_agg(x.state ORDER BY x.last_updated DESC, x.story_id DESC))[1],
           max(x.last_updated)
      FROM placed x JOIN pipeline.places pl ON pl.id = x.place_id
     GROUP BY pl.id
$$;

DO $$
DECLARE f text;
BEGIN
    FOREACH f IN ARRAY ARRAY['live_stories_at', 'live_places_at'] LOOP
        EXECUTE format('ALTER FUNCTION pipeline.%I(timestamptz) OWNER TO pipeline_writer', f);
        EXECUTE format('REVOKE EXECUTE ON FUNCTION pipeline.%I(timestamptz) FROM PUBLIC', f);
        EXECUTE format('GRANT EXECUTE ON FUNCTION pipeline.%I(timestamptz) TO read_reader', f);
    END LOOP;
END $$;

CREATE VIEW read.live_stories_v1 AS
SELECT story_id, category, state, summary, first_seen, last_updated, expires_at, sources, official,
       spread, places, segment, links
  FROM pipeline.live_stories_at(now());
CREATE VIEW read.city_feed_v1 AS
SELECT story_id, category, state, summary, first_seen, last_updated, expires_at, sources, official,
       spread, places, segment, links
  FROM pipeline.live_stories_at(now()) WHERE city_wide;
CREATE VIEW read.live_places_v1 AS SELECT * FROM pipeline.live_places_at(now());

DROP FUNCTION pipeline.category_group(text);
