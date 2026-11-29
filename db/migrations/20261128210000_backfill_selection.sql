-- The categories backfill (docs/specs/categories.md, "Metrics and backfill", "Built so far
-- (slice K.5)"; implementation plan slice K.5): a replay, and a batch replay, may cover only
-- one part of a range.
-- llm_batches.selection / replays.selection: the backfill part (`ad_only`: quarantined for
--   ad alone, from the gate; `news_other`: understood as news/other, from understand;
--   `regroup`: understood outside news but assembled before the groups' rules, from the
--   duplicate detector); NULL: every item of the range, as before. `batch collect` replays
--   the same part it sent.

-- migrate:up

ALTER TABLE pipeline.llm_batches
    ADD COLUMN selection text CHECK (selection IN ('ad_only', 'news_other', 'regroup'));
ALTER TABLE pipeline.replays
    ADD COLUMN selection text CHECK (selection IN ('ad_only', 'news_other', 'regroup'));

-- migrate:down

-- A batch sent for a subset and not replayed yet is paid for, and `batch collect` needs its
-- selection to replay the right items: the rollback stops until it is collected (or the
-- batch is removed by hand, knowing its answers are lost). This is the step that removes
-- the column; the later migrations' down steps only narrow or drop checks on it.
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pipeline.llm_batches WHERE selection IS NOT NULL AND state <> 'replayed') THEN
        RAISE EXCEPTION 'a batch replay of a subset (backfill part or proposers) is not replayed yet: run observe-pipeline batch collect until it is, then roll back';
    END IF;
END $$;
ALTER TABLE pipeline.replays DROP COLUMN selection;
ALTER TABLE pipeline.llm_batches DROP COLUMN selection;
