-- Batch replays (pipeline spec, "LLM adapter": batch replays, "Built so far (slice
-- 2.13)"; implementation plan slice 2.13), after review: what a batch is collected and
-- capped with is kept from when it was sent.
-- price_share: the batch price share in force when sent (collecting needs no batch
--   section in llm.yaml then, nor the LLM on: a paid batch can always be read).
-- estimate_usd: its estimated cost, counted toward the day it was sent until its calls
--   are recorded (on that day too).
-- No batch had been sent when this was written: the columns are required from the start.

-- migrate:up

ALTER TABLE pipeline.llm_batches
    ADD COLUMN price_share double precision NOT NULL CHECK (price_share > 0 AND price_share <= 1),
    ADD COLUMN estimate_usd double precision NOT NULL CHECK (estimate_usd >= 0);

-- migrate:down

ALTER TABLE pipeline.llm_batches DROP COLUMN estimate_usd, DROP COLUMN price_share;
