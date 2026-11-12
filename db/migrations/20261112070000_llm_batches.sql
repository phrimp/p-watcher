-- Batch replays (pipeline spec, "LLM adapter": batch replays; implementation plan slice
-- 2.13): a replay of understand whose LLM questions go through the Message Batches API
-- (half price, answers within hours) before the items are reset.
-- llm_batches: one per batch sent, with the replay it is for. States: submitted (sent,
--   answers not read yet) → answered (answers stored and their calls recorded) → replayed
--   (the range reset; the stage then uses the answers without a live call).
-- batch_requests: one per item asked: the question's hash (the request without the
--   refusal fallback, which batches don't take), the item's texts a place may be written
--   as (to check the answer as the stage does), and the API's result once read.
-- llm_calls.batch_id: the batch a call was answered in (its cost at the batch price).

-- migrate:up

CREATE TABLE pipeline.llm_batches (
    id            text PRIMARY KEY,
    task          text NOT NULL,
    model         text NOT NULL,
    prompt_version text NOT NULL,
    stage         text NOT NULL,
    source_id     text,
    since         timestamptz NOT NULL,
    until         timestamptz,
    reason        text NOT NULL,
    requests      integer NOT NULL CHECK (requests > 0),
    state         text NOT NULL CHECK (state IN ('submitted', 'answered', 'replayed')),
    submitted_at  timestamptz NOT NULL,
    answered_at   timestamptz,
    replayed_at   timestamptz,
    replayed_items bigint
);

CREATE TABLE pipeline.batch_requests (
    batch_id      text NOT NULL REFERENCES pipeline.llm_batches (id),
    raw_item_id   bigint NOT NULL REFERENCES pipeline.item_states (raw_item_id),
    request_hash  text NOT NULL,
    item_texts    jsonb NOT NULL,
    -- succeeded | errored | canceled | expired, once read
    result        text CHECK (result IN ('succeeded', 'errored', 'canceled', 'expired')),
    -- the message when succeeded
    response      jsonb,
    error         text,
    PRIMARY KEY (batch_id, raw_item_id)
);
CREATE INDEX batch_requests_item_idx ON pipeline.batch_requests (raw_item_id, request_hash);

ALTER TABLE pipeline.llm_calls ADD COLUMN batch_id text REFERENCES pipeline.llm_batches (id);

-- migrate:down

ALTER TABLE pipeline.llm_calls DROP COLUMN batch_id;
DROP TABLE pipeline.batch_requests;
DROP TABLE pipeline.llm_batches;
