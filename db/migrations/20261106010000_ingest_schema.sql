-- Ingest schema (ingestion spec, "Schema"): the inbox, ingest errors, source state,
-- the account pool and its leases, fetch runs and the comment-request queue.
--
-- ingest_writer gets full DML on every table here through the foundation's default
-- privileges. pipeline_writer gets only the per-table rights the system spec allows:
-- read the inbox, set source_state.hot_until, insert comment_requests.
-- The pipeline tracks item lifecycle in its own schema; the inbox has no status column.

-- migrate:up

-- The inbox: one row per item version.
CREATE TABLE ingest.raw_items (
    id                      bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    schema_version          integer NOT NULL CHECK (schema_version >= 1),
    source_id               text NOT NULL,
    item_kind               text NOT NULL CHECK (item_kind IN ('post', 'comment')),
    external_id             text NOT NULL,
    parent_external_id      text,
    url                     text NOT NULL,
    title                   text,
    text                    text,
    published_at            timestamptz,
    published_at_estimated  boolean NOT NULL DEFAULT false,
    author_label            text,
    engagement              jsonb NOT NULL DEFAULT '{}'::jsonb
                            CHECK (jsonb_typeof(engagement) = 'object'),
    media_urls              text[] NOT NULL DEFAULT '{}',
    fetched_at              timestamptz NOT NULL,
    -- Nulled by the 30-day retention job; the envelope stays.
    payload                 jsonb,
    -- Hash of title + text: a change makes a new version.
    content_hash            text NOT NULL,
    version                 integer NOT NULL CHECK (version >= 1),
    first_seen_at           timestamptz NOT NULL DEFAULT now(),
    -- A comment always names its parent post; a post never has one.
    CONSTRAINT raw_items_comment_has_parent
        CHECK ((item_kind = 'comment') = (parent_external_id IS NOT NULL)),
    CONSTRAINT raw_items_source_item_content_key
        UNIQUE (source_id, external_id, content_hash),
    CONSTRAINT raw_items_source_item_version_key
        UNIQUE (source_id, external_id, version)
);

-- The pipeline finds versions it hasn't seen by scanning a recent window.
CREATE INDEX raw_items_first_seen_idx ON ingest.raw_items (first_seen_at, id);
-- Comments looked up by their parent post.
CREATE INDEX raw_items_parent_idx ON ingest.raw_items (source_id, parent_external_id)
    WHERE parent_external_id IS NOT NULL;
-- Payload retention: rows still holding a payload, oldest first.
CREATE INDEX raw_items_payload_retention_idx ON ingest.raw_items (first_seen_at)
    WHERE payload IS NOT NULL;

CREATE TABLE ingest.source_state (
    source_id               text PRIMARY KEY,
    next_due_at             timestamptz,
    cursor                  text,
    last_run_at             timestamptz,
    last_success_at         timestamptz,
    consecutive_failures    integer NOT NULL DEFAULT 0 CHECK (consecutive_failures >= 0),
    -- Written by the pipeline's signals module; the job runner only reads it.
    hot_until               timestamptz
);

CREATE TABLE ingest.fetch_runs (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    source_id       text NOT NULL,
    started_at      timestamptz NOT NULL,
    finished_at     timestamptz,
    exit_code       integer,
    outcome         text CHECK (outcome IN
                        ('ok', 'partial', 'failed', 'skipped_locked', 'skipped_no_account')),
    items_seen      integer NOT NULL DEFAULT 0 CHECK (items_seen >= 0),
    items_new       integer NOT NULL DEFAULT 0 CHECK (items_new >= 0),
    items_versioned integer NOT NULL DEFAULT 0 CHECK (items_versioned >= 0),
    items_invalid   integer NOT NULL DEFAULT 0 CHECK (items_invalid >= 0),
    error           text,
    CHECK (finished_at IS NULL OR finished_at >= started_at),
    -- A finished run always has an outcome.
    CHECK ((finished_at IS NULL) = (outcome IS NULL))
);

-- Status: latest runs per source.
CREATE INDEX fetch_runs_source_started_idx ON ingest.fetch_runs (source_id, started_at DESC);

CREATE TABLE ingest.ingest_errors (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- Null when the error came from a replay rather than a fetch run.
    run_id      bigint REFERENCES ingest.fetch_runs (id),
    source_id   text NOT NULL,
    raw_content text NOT NULL,
    reason      text NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX ingest_errors_source_created_idx ON ingest.ingest_errors (source_id, created_at);
CREATE INDEX ingest_errors_run_idx ON ingest.ingest_errors (run_id);

CREATE TABLE ingest.accounts (
    id                  bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    platform            text NOT NULL,
    label               text NOT NULL,
    -- A path into the git-ignored secrets folder, never the credential itself.
    credential_ref      text NOT NULL,
    state               text NOT NULL DEFAULT 'active'
                        CHECK (state IN ('active', 'cooling', 'dead')),
    cooling_until       timestamptz,
    hourly_budget       integer NOT NULL CHECK (hourly_budget > 0),
    hour_window_start   timestamptz,
    requests_this_hour  integer NOT NULL DEFAULT 0 CHECK (requests_this_hour >= 0),
    last_ok_at          timestamptz,
    last_error          text,
    UNIQUE (platform, label),
    CHECK (state <> 'cooling' OR cooling_until IS NOT NULL)
);

-- Leasing: candidate accounts per platform, claimed with FOR UPDATE SKIP LOCKED.
CREATE INDEX accounts_lease_candidates_idx ON ingest.accounts (platform, id)
    WHERE state <> 'dead';

CREATE TABLE ingest.account_leases (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    account_id  bigint NOT NULL REFERENCES ingest.accounts (id),
    source_id   text NOT NULL,
    leased_at   timestamptz NOT NULL DEFAULT now(),
    expires_at  timestamptz NOT NULL,
    released_at timestamptz,
    CHECK (expires_at > leased_at),
    CHECK (released_at IS NULL OR released_at >= leased_at)
);

-- At most one open lease per account, so two jobs never hold the same account.
CREATE UNIQUE INDEX account_leases_one_open_per_account
    ON ingest.account_leases (account_id) WHERE released_at IS NULL;

CREATE TABLE ingest.comment_requests (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    raw_item_id     bigint NOT NULL REFERENCES ingest.raw_items (id),
    requested_at    timestamptz NOT NULL DEFAULT now(),
    done_at         timestamptz,
    CHECK (done_at IS NULL OR done_at >= requested_at)
);

-- At most one open request per item; also the comment sources' queue scan.
CREATE UNIQUE INDEX comment_requests_one_open_per_item
    ON ingest.comment_requests (raw_item_id) WHERE done_at IS NULL;

-- pipeline_writer: the inbox read, and the two signals it may write back.
GRANT SELECT ON ingest.raw_items TO pipeline_writer;
-- source_id is readable so the UPDATE can target a source.
GRANT SELECT (source_id), UPDATE (hot_until) ON ingest.source_state TO pipeline_writer;
GRANT INSERT ON ingest.comment_requests TO pipeline_writer;

-- migrate:down

DROP TABLE ingest.comment_requests;
DROP TABLE ingest.account_leases;
DROP TABLE ingest.accounts;
DROP TABLE ingest.ingest_errors;
DROP TABLE ingest.fetch_runs;
DROP TABLE ingest.source_state;
DROP TABLE ingest.raw_items;
