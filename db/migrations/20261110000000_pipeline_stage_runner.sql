-- Pipeline stage runner (pipeline spec, "Stage runner"; implementation plan slice 2.1).
--
-- One row per inbox item version (ingest.raw_items row): its stage state, retry
-- bookkeeping, the version of each stage that handled it, and why it died if it did.
-- A failing item keeps its input state while it waits for a retry (attempts > 0,
-- retry_at set); after 3 failed attempts it is 'dead', with the stage that gave up.
-- Replays reset ranges back to a stage's input state and are logged in replays.
-- read.pipeline_items_v0 is the walking skeleton's stub view; the read model views of
-- slice 2.11 replace it.

-- migrate:up

CREATE TABLE pipeline.item_states (
    raw_item_id    bigint PRIMARY KEY REFERENCES ingest.raw_items (id),
    state          text NOT NULL CHECK (state IN (
                       'new', 'normalized', 'accepted', 'quarantined', 'canonical',
                       'duplicate', 'understood', 'resolved', 'assembled', 'published',
                       'dead')),
    attempts       integer NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    retry_at       timestamptz,
    last_error     text,
    dead_stage     text,
    -- {"<stage name>": "<stage version>"} for every stage that advanced the item
    stage_versions jsonb NOT NULL DEFAULT '{}'::jsonb,
    updated_at     timestamptz NOT NULL,
    CHECK ((state = 'dead') = (dead_stage IS NOT NULL))
);
-- Claiming: the next item in a stage's input state, oldest inbox row first.
CREATE INDEX item_states_claim_idx ON pipeline.item_states (state, raw_item_id);

-- Intake progress: one row, when the last intake started. The next intake looks at inbox
-- rows first seen since then (minus a margin for ingest transactions still open at that
-- time), so it stays cheap and still catches up after any outage. No row: never run, so
-- the first intake takes in the whole inbox.
CREATE TABLE pipeline.intake (
    singleton       boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    last_started_at timestamptz NOT NULL
);

CREATE TABLE pipeline.replays (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    stage       text NOT NULL,
    source_id   text,  -- NULL: every source
    since       timestamptz NOT NULL,
    until       timestamptz,
    reason      text NOT NULL CHECK (reason <> ''),
    items       bigint NOT NULL CHECK (items >= 0),
    replayed_at timestamptz NOT NULL
);

-- The pipeline refuses to start on a database behind the migrations it was built for.
GRANT SELECT ON public.schema_migrations TO pipeline_writer;

CREATE VIEW read.pipeline_items_v0 AS
SELECT r.id AS raw_item_id, r.source_id, r.url, r.title, r.published_at,
       s.stage_versions, s.updated_at AS published_by_pipeline_at
  FROM pipeline.item_states s
  JOIN ingest.raw_items r ON r.id = s.raw_item_id
 WHERE s.state = 'published';
COMMENT ON VIEW read.pipeline_items_v0 IS
    'Walking-skeleton stub (slice 2.1): items that went through every stage. Replaced by the read model views in slice 2.11.';

-- migrate:down

DROP VIEW read.pipeline_items_v0;
REVOKE SELECT ON public.schema_migrations FROM pipeline_writer;
DROP TABLE pipeline.replays;
DROP TABLE pipeline.intake;
DROP TABLE pipeline.item_states;
