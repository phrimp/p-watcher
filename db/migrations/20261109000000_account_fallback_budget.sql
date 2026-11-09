-- Account pool (ingestion spec, "Account pool"): when Facebook warns an account (rate
-- limit, block, checkpoint), the account drops to a lower fallback budget for an hour
-- instead of stopping, then returns to its normal budget. A warning while already on the
-- fallback budget cools the account down as before.
-- fetch_runs records how many account requests each run made, so budgets can be sized
-- from real numbers.

-- migrate:up

ALTER TABLE ingest.accounts
    ADD COLUMN fallback_hourly_budget integer CHECK (fallback_hourly_budget > 0),
    ADD COLUMN fallback_until timestamptz,
    ADD CONSTRAINT accounts_fallback_below_budget
        CHECK (fallback_hourly_budget IS NULL OR fallback_hourly_budget < hourly_budget),
    ADD CONSTRAINT accounts_fallback_needs_budget
        CHECK (fallback_until IS NULL OR fallback_hourly_budget IS NOT NULL);

ALTER TABLE ingest.fetch_runs
    ADD COLUMN requests_used integer CHECK (requests_used >= 0);

-- migrate:down

ALTER TABLE ingest.fetch_runs DROP COLUMN requests_used;

ALTER TABLE ingest.accounts
    DROP CONSTRAINT accounts_fallback_needs_budget,
    DROP CONSTRAINT accounts_fallback_below_budget,
    DROP COLUMN fallback_until,
    DROP COLUMN fallback_hourly_budget;
