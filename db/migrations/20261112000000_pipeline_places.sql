-- Place resolver (pipeline spec, "Place resolver"; implementation plan slice 2.8).
-- places: where mentions resolve to: a Places point (keyed by its Places id) or an area
--   (a ward, commune or district: keyed by its folded name; a circle for now).
-- places_cache: Places Text Search responses by query; empty answers expire after a day.
-- mentions: each understood mention's outcome: a place, not in the city, or unresolved.
-- Aliases are rules of kind 'alias' (task pick_candidate) in pipeline.rules.

-- migrate:up

CREATE TABLE pipeline.places (
    id          text PRIMARY KEY,
    kind        text NOT NULL CHECK (kind IN ('point', 'area')),
    geom        geography(Point, 4326) NOT NULL,
    -- areas: the circle's radius; points: none
    radius_m    integer CHECK ((kind = 'area') = (radius_m IS NOT NULL) AND (radius_m IS NULL OR radius_m > 0)),
    name        text NOT NULL,
    address     text NOT NULL DEFAULT '',
    types       text[] NOT NULL DEFAULT '{}',
    places_id   text,
    created_at  timestamptz NOT NULL,
    updated_at  timestamptz NOT NULL
);
CREATE INDEX places_geom_idx ON pipeline.places USING gist (geom);

CREATE TABLE pipeline.places_cache (
    query       text PRIMARY KEY,
    -- the request body sent (for the record) and the response's places
    request     jsonb NOT NULL,
    response    jsonb NOT NULL,
    fetched_at  timestamptz NOT NULL,
    -- NULL: kept (a non-empty answer)
    expires_at  timestamptz
);

CREATE TABLE pipeline.mentions (
    raw_item_id   bigint NOT NULL REFERENCES pipeline.item_states (raw_item_id),
    -- position in the understanding's mentions
    ordinal       integer NOT NULL CHECK (ordinal >= 0),
    place_text    text NOT NULL,
    role          text NOT NULL,
    district      text NOT NULL DEFAULT '',
    outcome       text NOT NULL CHECK (outcome IN ('place', 'not_in_city', 'unresolved')),
    place_id      text REFERENCES pipeline.places (id),
    -- why: alias:<rule id> | places:auto | places:none | llm:<model>@pick_candidate/<v> |
    -- human:<name> | reference | places_off | none
    decided_by    text NOT NULL,
    stage_version text NOT NULL,
    resolved_at   timestamptz NOT NULL,
    PRIMARY KEY (raw_item_id, ordinal),
    CHECK ((outcome = 'place') = (place_id IS NOT NULL))
);
CREATE INDEX mentions_place_idx ON pipeline.mentions (place_id);

-- migrate:down

DROP TABLE pipeline.mentions;
DROP TABLE pipeline.places_cache;
DROP TABLE pipeline.places;
