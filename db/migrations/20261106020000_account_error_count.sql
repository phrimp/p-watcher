-- Account pool (ingestion spec, "Account pool"; user story 20): an account that fails
-- repeatedly for reasons other than an expired session or a rate limit cools down.
-- The pool counts those failures in a row here; a successful run resets it.

-- migrate:up

ALTER TABLE ingest.accounts
    ADD COLUMN consecutive_errors integer NOT NULL DEFAULT 0 CHECK (consecutive_errors >= 0);

-- migrate:down

ALTER TABLE ingest.accounts DROP COLUMN consecutive_errors;
