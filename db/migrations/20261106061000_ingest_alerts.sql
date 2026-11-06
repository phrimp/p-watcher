-- Alerts (ingestion spec, "Status"; user story 26): a source with 3 failed runs in a
-- row, or an account whose session expired (dead). One row per alert episode: raised
-- when the condition starts, cleared when it ends, so the alert line is logged once
-- instead of on every run. ingest_writer gets DML through the foundation's defaults.

-- migrate:up

CREATE TABLE ingest.alerts (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind        text NOT NULL CHECK (kind IN ('source_failing', 'account_dead')),
    -- The source id, or the account as "<platform>/<label>".
    subject     text NOT NULL,
    raised_at   timestamptz NOT NULL,
    cleared_at  timestamptz,
    detail      text NOT NULL,
    CHECK (cleared_at IS NULL OR cleared_at >= raised_at)
);

-- At most one open alert per condition, so concurrent jobs raise it once.
CREATE UNIQUE INDEX alerts_one_open_per_subject
    ON ingest.alerts (kind, subject) WHERE cleared_at IS NULL;

-- migrate:down

DROP TABLE ingest.alerts;
