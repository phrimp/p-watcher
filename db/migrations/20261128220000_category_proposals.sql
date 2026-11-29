-- Category proposals reviewed by the operator (docs/specs/categories.md, "Proposals and
-- approval", "Built so far (slice K.6)"; implementation plan slice K.6).
--
-- category_proposals: what the operator decided about a proposed category (`group/slug`, as
--   understandings.proposed_category names it within the item's group):
--   - approved: written into config/categories.yaml; its proposers replayed from understand;
--   - merged: its proposers go into `into_category`, an existing category of the same group
--     (`--into`); the understand stage files any answer proposing it there;
--   - rejected: only recorded, so it isn't listed again.
--   A later decision about the same proposal replaces the earlier one. `items`: how many
--   items proposed it when decided.
-- replays.selection / llm_batches.selection: also `proposers:<group>/<slug>`, the items
--   that proposed a category, replayed from understand when it is approved or merged.

-- migrate:up

CREATE TABLE pipeline.category_proposals (
    category      text PRIMARY KEY CHECK (category ~ '^(news|whats_on|classified|flagged)/[a-z][a-z0-9_]*$'
                                          AND category NOT LIKE '%/other'),
    decision      text NOT NULL CHECK (decision IN ('approved', 'merged', 'rejected')),
    into_category text CHECK ((decision = 'merged') = (into_category IS NOT NULL)
                              AND split_part(into_category, '/', 1) = split_part(category, '/', 1)
                              AND into_category <> category),
    items         integer NOT NULL CHECK (items >= 0),
    decided_at    timestamptz NOT NULL
);

ALTER TABLE pipeline.llm_batches DROP CONSTRAINT llm_batches_selection_check;
ALTER TABLE pipeline.llm_batches ADD CONSTRAINT llm_batches_selection_check
    CHECK (selection IN ('ad_only', 'news_other', 'regroup')
           OR selection ~ '^proposers:(news|whats_on|classified|flagged)/[a-z][a-z0-9_]*$');
ALTER TABLE pipeline.replays DROP CONSTRAINT replays_selection_check;
ALTER TABLE pipeline.replays ADD CONSTRAINT replays_selection_check
    CHECK (selection IN ('ad_only', 'news_other', 'regroup')
           OR selection ~ '^proposers:(news|whats_on|classified|flagged)/[a-z][a-z0-9_]*$');

-- migrate:down

-- The replay log's proposers' rows go; a batch sent for proposers stops the rollback (its
-- answers are paid for: collect it first, or remove it by hand).
DELETE FROM pipeline.replays WHERE selection LIKE 'proposers:%';
ALTER TABLE pipeline.replays DROP CONSTRAINT replays_selection_check;
ALTER TABLE pipeline.replays ADD CONSTRAINT replays_selection_check
    CHECK (selection IN ('ad_only', 'news_other', 'regroup'));
ALTER TABLE pipeline.llm_batches DROP CONSTRAINT llm_batches_selection_check;
ALTER TABLE pipeline.llm_batches ADD CONSTRAINT llm_batches_selection_check
    CHECK (selection IN ('ad_only', 'news_other', 'regroup'));
DROP TABLE pipeline.category_proposals;
