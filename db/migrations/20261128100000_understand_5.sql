-- understand/5 (docs/specs/categories.md, "The understand answer", "Proposals and
-- approval"; implementation plan slice K.3).
--
-- understandings.proposed_category: the category an answer proposes when it files the item
--   under its group's `other` because nothing in the list fits: {slug, label_vi, label_en},
--   or null. Kept per item for `pipeline categories proposals` (K.6). The group is the
--   category's (`group/name`) and isn't stored twice.

-- migrate:up

ALTER TABLE pipeline.understandings
    ADD COLUMN proposed_category jsonb CHECK (proposed_category IS NULL OR (
        jsonb_typeof(proposed_category) = 'object'
        AND category LIKE '%/other'
        AND proposed_category ? 'slug' AND proposed_category ? 'label_vi' AND proposed_category ? 'label_en'));

-- migrate:down

ALTER TABLE pipeline.understandings DROP COLUMN proposed_category;
