-- Story assembler (pipeline spec, "Story assembler"; implementation plan slice 2.9).
-- stories: groups of canonical items about one happening, with what their members say
--   about it (counts, lifecycle), recomputed from the members whenever one joins or leaves.
-- story_items: each assembled item's story (or none: an item whose places are all outside
--   the city), and how it got there.
-- story_state(): the state at a time: a story past its expiry is closed (it was
--   resolving) or expired. The read model's views call it with now().
-- Remembered same-story judgements are rules of kind 'judgement' (task same_story).

-- migrate:up

CREATE TABLE pipeline.stories (
    id              bigserial PRIMARY KEY,
    -- the first member's category and summary
    category        text NOT NULL,
    summary         text NOT NULL,
    state           text NOT NULL CHECK (state IN ('emerging', 'confirmed', 'updating', 'resolving')),
    -- some member has a place in the city (site, segment or area); else a city-wide story
    placed          boolean NOT NULL,
    first_seen      timestamptz NOT NULL,
    last_seen       timestamptz NOT NULL,
    confirmed_at    timestamptz,
    resolving_since timestamptz,
    expires_at      timestamptz NOT NULL,
    items           integer NOT NULL CHECK (items >= 1),
    -- independent sources: distinct sources among the members (canonical items)
    sources         integer NOT NULL CHECK (sources >= 1),
    -- copies of the members (duplicate links)
    spread          integer NOT NULL CHECK (spread >= 0),
    official        boolean NOT NULL,
    stage_version   text NOT NULL,
    created_at      timestamptz NOT NULL,
    updated_at      timestamptz NOT NULL,
    CHECK (first_seen <= last_seen)
);
CREATE INDEX stories_expires_idx ON pipeline.stories (expires_at);

CREATE TABLE pipeline.story_items (
    raw_item_id   bigint PRIMARY KEY REFERENCES pipeline.item_states (raw_item_id),
    -- NULL: in no story (every place it names is outside the city)
    story_id      bigint REFERENCES pipeline.stories (id) ON DELETE CASCADE,
    -- the item's time (published, else fetched) and source, as the story counts them
    item_time     timestamptz NOT NULL,
    source_id     text NOT NULL,
    trust         text NOT NULL CHECK (trust IN ('official', 'outlet', 'community', 'unknown')),
    -- founded | text | judgement:<pair> | llm:<model>@same_story/<v> | human:<name> | not_in_city;
    -- founded|<who> when same_story said the best candidate was another story
    joined_by     text NOT NULL,
    -- the text similarity to the story it was compared with (none when it founded one alone)
    similarity    real CHECK (similarity BETWEEN 0 AND 1),
    stage_version text NOT NULL,
    assembled_at  timestamptz NOT NULL,
    CHECK ((story_id IS NULL) = (joined_by = 'not_in_city'))
);
CREATE INDEX story_items_story_idx ON pipeline.story_items (story_id);

CREATE FUNCTION pipeline.story_state(state text, expires_at timestamptz, at timestamptz)
RETURNS text LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE
        WHEN at < expires_at THEN state
        WHEN state = 'resolving' THEN 'closed'
        ELSE 'expired'
    END
$$;

-- migrate:down

DROP FUNCTION pipeline.story_state(text, timestamptz, timestamptz);
DROP TABLE pipeline.story_items;
DROP TABLE pipeline.stories;
