-- Edited articles and posts (docs/specs/pipeline.md, "Story assembler"; ingestion story 31):
-- the newest assembled version of a post stands for it. It takes over the story of the
-- version before it; an earlier version leaves its story and its publication and stays in
-- story_items with no story, joined_by 'superseded'. A story-less member is now
-- 'not_in_city' or 'superseded'.

-- migrate:up

ALTER TABLE pipeline.story_items DROP CONSTRAINT story_items_check;
ALTER TABLE pipeline.story_items ADD CONSTRAINT story_items_check
    CHECK ((story_id IS NULL) = (joined_by IN ('not_in_city', 'superseded')));

-- migrate:down

-- Superseded versions lose their (story-less) membership: none is published, and a replay
-- from assemble puts each back.
DELETE FROM pipeline.story_items WHERE joined_by = 'superseded';
ALTER TABLE pipeline.story_items DROP CONSTRAINT story_items_check;
ALTER TABLE pipeline.story_items ADD CONSTRAINT story_items_check
    CHECK ((story_id IS NULL) = (joined_by = 'not_in_city'));
