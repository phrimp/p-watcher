-- Facebook anonymous mode (docs/specs/facebook-anonymous.md, "Recording attempts"): a job
-- runs its scraper or resolver once per attempt, on the pool it leased from. Attempt 1 leases
-- from the spec's pool; attempt 2 from its fallback pool, only after attempt 1 exits 3 or found
-- nothing available. Every source job and context job writes one row per attempt, jobs
-- without a fallback pool or an account too (one row), so the history reads the same for
-- every platform. fetch_runs keeps the run's outcome and its total requests_used.

-- migrate:up

CREATE TABLE ingest.fetch_attempts (
    run_id          bigint NOT NULL REFERENCES ingest.fetch_runs (id) ON DELETE CASCADE,
    attempt         smallint NOT NULL CHECK (attempt IN (1, 2)),
    -- The account pool leased from; null for a job that needs no account.
    pool            text,
    -- Null when the attempt had no account: skipped (skipped_reason) or none needed.
    account_id      bigint REFERENCES ingest.accounts (id),
    -- Why no account was leased (none registered, cooling, out of budget, dead, in use).
    skipped_reason  text,
    exit_code       integer,
    requests_used   integer CHECK (requests_used >= 0),
    items_seen      integer NOT NULL DEFAULT 0 CHECK (items_seen >= 0),
    error           text,
    PRIMARY KEY (run_id, attempt),
    CHECK (account_id IS NULL OR skipped_reason IS NULL),
    CHECK (skipped_reason IS NULL OR pool IS NOT NULL)
);

-- Status: attempts per pool over the last 24 hours.
CREATE INDEX fetch_attempts_pool_idx ON ingest.fetch_attempts (pool, attempt);

-- migrate:down

DROP TABLE ingest.fetch_attempts;
