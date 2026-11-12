-- Read model publisher (pipeline spec, "Read model publisher"; system spec, "Read model
-- views"; implementation plan slice 2.11).
-- published_items: what the publish stage lets out of each item, already scrubbed: the
--   summary with phones, plates and emails masked; the link title only for outlet and
--   official sources; the author label only for sources that aren't community.
-- story_changes: new / updated / removed, for incremental sync (expiries are added in
--   the view).
-- hot_areas.qualifying: whether the cell met the threshold at the last tick (hot) or is
--   only cooling.
-- pipeline.*_at(at): the views' rows with liveness, lifetimes and states computed at `at`
--   (over what is published now), so tests can ask about any moment; the read.*_v1 views
--   call them with now(). They run as pipeline_writer (SECURITY DEFINER, owner set below)
--   and only the server role (and the pipeline) may execute them: the server reads views,
--   never tables.
-- The walking skeleton's stub view leaves the read schema: it shows raw titles.

-- migrate:up

DROP VIEW read.pipeline_items_v0;
CREATE VIEW pipeline.items_published_v0 AS
SELECT r.id AS raw_item_id, r.source_id, r.url, r.title, r.published_at,
       s.stage_versions, s.updated_at AS published_by_pipeline_at
  FROM pipeline.item_states s
  JOIN ingest.raw_items r ON r.id = s.raw_item_id
 WHERE s.state = 'published';
COMMENT ON VIEW pipeline.items_published_v0 IS
    'Items that went through every stage (operators and tests). Raw titles: never in the read schema.';

CREATE TABLE pipeline.published_items (
    raw_item_id   bigint PRIMARY KEY REFERENCES pipeline.item_states (raw_item_id),
    story_id      bigint REFERENCES pipeline.stories (id) ON DELETE SET NULL,
    source_id     text NOT NULL,
    trust         text NOT NULL CHECK (trust IN ('official', 'outlet', 'community', 'unknown')),
    summary       text NOT NULL,
    title         text,
    url           text NOT NULL,
    author_label  text,
    item_time     timestamptz NOT NULL,
    stage_version text NOT NULL,
    published_at  timestamptz NOT NULL,
    CHECK (trust IN ('official', 'outlet') OR title IS NULL),
    CHECK (trust IN ('official', 'outlet') OR author_label IS NULL)
);
CREATE INDEX published_items_story_idx ON pipeline.published_items (story_id);

CREATE TABLE pipeline.story_changes (
    id         bigserial PRIMARY KEY,
    -- no foreign key: a removed story is gone
    story_id   bigint NOT NULL,
    kind       text NOT NULL CHECK (kind IN ('new', 'updated', 'removed')),
    changed_at timestamptz NOT NULL
);
CREATE INDEX story_changes_at_idx ON pipeline.story_changes (changed_at);

ALTER TABLE pipeline.hot_areas ADD COLUMN qualifying boolean NOT NULL DEFAULT true;

-- Stories live at `at` with at least one published item.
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

-- Places with live stories at `at`.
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

-- Hot areas at `at`: hot (met the threshold at the last tick) or cooling.
CREATE FUNCTION pipeline.hot_areas_at(at timestamptz)
RETURNS TABLE (cell geometry, heat double precision, state text, updated_at timestamptz)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, public
AS $$
    SELECT ST_MakeEnvelope(h.cell_lon * h.cell_degrees, h.cell_lat * h.cell_degrees,
                           (h.cell_lon + 1) * h.cell_degrees, (h.cell_lat + 1) * h.cell_degrees, 4326),
           h.heat, CASE WHEN h.qualifying THEN 'hot' ELSE 'cooling' END, h.updated_at
      FROM pipeline.hot_areas h
     WHERE h.hot_until > at
$$;

-- Changes in the 7 days up to `at`: recorded ones (with their id: the clients' cursor),
-- and expiries (removed; no id: clients compare expires_at with the time they last synced).
CREATE FUNCTION pipeline.story_changes_at(at timestamptz)
RETURNS TABLE (change_id bigint, story_id bigint, kind text, changed_at timestamptz)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, public
AS $$
    SELECT c.id, c.story_id, c.kind, c.changed_at FROM pipeline.story_changes c
     WHERE c.changed_at > at - interval '7 days' AND c.changed_at <= at
    UNION ALL
    SELECT NULL, s.id, 'removed', s.expires_at FROM pipeline.stories s
     WHERE s.expires_at > at - interval '7 days' AND s.expires_at <= at
       AND EXISTS (SELECT 1 FROM pipeline.published_items p WHERE p.story_id = s.id)
$$;

DO $$
DECLARE f text;
BEGIN
    FOREACH f IN ARRAY ARRAY['live_stories_at', 'live_places_at', 'hot_areas_at', 'story_changes_at'] LOOP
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
CREATE VIEW read.hot_areas_v1 AS SELECT * FROM pipeline.hot_areas_at(now());
CREATE VIEW read.story_changes_v1 AS SELECT * FROM pipeline.story_changes_at(now());

-- migrate:down

DROP VIEW read.story_changes_v1;
DROP VIEW read.hot_areas_v1;
DROP VIEW read.live_places_v1;
DROP VIEW read.city_feed_v1;
DROP VIEW read.live_stories_v1;
DROP FUNCTION pipeline.story_changes_at(timestamptz);
DROP FUNCTION pipeline.hot_areas_at(timestamptz);
DROP FUNCTION pipeline.live_places_at(timestamptz);
DROP FUNCTION pipeline.live_stories_at(timestamptz);
ALTER TABLE pipeline.hot_areas DROP COLUMN qualifying;
DROP TABLE pipeline.story_changes;
DROP TABLE pipeline.published_items;
DROP VIEW pipeline.items_published_v0;
CREATE VIEW read.pipeline_items_v0 AS
SELECT r.id AS raw_item_id, r.source_id, r.url, r.title, r.published_at,
       s.stage_versions, s.updated_at AS published_by_pipeline_at
  FROM pipeline.item_states s
  JOIN ingest.raw_items r ON r.id = s.raw_item_id
 WHERE s.state = 'published';
