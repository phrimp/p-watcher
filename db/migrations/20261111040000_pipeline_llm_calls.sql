-- LLM adapter (pipeline spec, "LLM adapter (Claude API)"; implementation plan slice 2.6):
-- one row per call to the Claude API, for cost, the daily spend cap and the audit trail.
-- item_states.transient_failures: failures of an outside service (the API down, rate
-- limits, timeouts) that don't count toward an item's 3 attempts; past a limit the item
-- is dead anyway, so one that always times out can't be retried forever.
-- examples.confidence: the confidence an LLM gave its answer (none for a person's), so a
-- replay can reuse the answer of the same model and prompt instead of paying again.

-- migrate:up

ALTER TABLE pipeline.item_states
    ADD COLUMN transient_failures integer NOT NULL DEFAULT 0 CHECK (transient_failures >= 0);

ALTER TABLE pipeline.examples
    ADD COLUMN confidence double precision CHECK (confidence >= 0 AND confidence <= 1);

CREATE TABLE pipeline.llm_calls (
    id               bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    task             text NOT NULL,
    raw_item_id      bigint REFERENCES pipeline.item_states (raw_item_id),
    -- the model asked, and the one that answered (a refusal fallback may differ)
    model            text NOT NULL,
    answered_by      text,
    prompt_version   text NOT NULL,
    -- hash of the LLM settings in force
    settings_hash    text NOT NULL,
    input_tokens     integer NOT NULL DEFAULT 0 CHECK (input_tokens >= 0),
    output_tokens    integer NOT NULL DEFAULT 0 CHECK (output_tokens >= 0),
    cache_read_tokens  integer NOT NULL DEFAULT 0 CHECK (cache_read_tokens >= 0),
    cache_write_tokens integer NOT NULL DEFAULT 0 CHECK (cache_write_tokens >= 0),
    cost_usd         double precision NOT NULL DEFAULT 0 CHECK (cost_usd >= 0),
    latency_ms       integer NOT NULL CHECK (latency_ms >= 0),
    stop_reason      text,
    -- ok | unsure | invalid | refused | error
    outcome          text NOT NULL CHECK (outcome IN ('ok', 'unsure', 'invalid', 'refused', 'error')),
    request_id       text,
    error            text,
    called_at        timestamptz NOT NULL
);
CREATE INDEX llm_calls_day_idx ON pipeline.llm_calls (called_at);

-- migrate:down

DROP TABLE pipeline.llm_calls;
ALTER TABLE pipeline.examples DROP COLUMN confidence;
ALTER TABLE pipeline.item_states DROP COLUMN transient_failures;
