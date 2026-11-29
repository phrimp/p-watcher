-- A replay's or a batch replay's subset fixes the stage it replays from (docs/specs/
-- categories.md, "Built so far (slice K.5)"; implementation plan slices K.5 and K.6):
-- ad_only from the gate, news_other from understand, regroup from the duplicate detector,
-- proposers:<group>/<slug> (K.6) from understand. No subset: any stage, as before.
-- Rows written before this one all came from the code that pairs them so.

-- migrate:up

ALTER TABLE pipeline.llm_batches ADD CONSTRAINT llm_batches_selection_stage_check CHECK (
    selection IS NULL
    OR (selection = 'ad_only' AND stage = 'gate')
    OR (selection = 'news_other' AND stage = 'understand')
    OR (selection = 'regroup' AND stage = 'dedupe')
    OR (selection LIKE 'proposers:%' AND stage = 'understand'));
ALTER TABLE pipeline.replays ADD CONSTRAINT replays_selection_stage_check CHECK (
    selection IS NULL
    OR (selection = 'ad_only' AND stage = 'gate')
    OR (selection = 'news_other' AND stage = 'understand')
    OR (selection = 'regroup' AND stage = 'dedupe')
    OR (selection LIKE 'proposers:%' AND stage = 'understand'));

-- migrate:down

ALTER TABLE pipeline.replays DROP CONSTRAINT replays_selection_stage_check;
ALTER TABLE pipeline.llm_batches DROP CONSTRAINT llm_batches_selection_stage_check;
