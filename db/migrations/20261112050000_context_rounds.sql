-- Context requests, slice C.2 (docs/specs/context-requests.md): follow-up rounds.
-- understandings.contexts_through: the latest context the understanding saw (its
--   attached_at), so a follow-up round starts only once the item has been understood with
--   all of its contexts.
-- context_outcomes 'unplaced': contexts came, but the item still has no place and nothing
--   more is due (no new link to follow, or the last round allowed).

-- migrate:up

ALTER TABLE pipeline.understandings ADD COLUMN contexts_through timestamptz;
ALTER TABLE pipeline.context_outcomes DROP CONSTRAINT context_outcomes_outcome_check;
ALTER TABLE pipeline.context_outcomes ADD CONSTRAINT context_outcomes_outcome_check
    CHECK (outcome IN ('unresolvable', 'unplaced'));

-- migrate:down

DELETE FROM pipeline.context_outcomes WHERE outcome = 'unplaced';
ALTER TABLE pipeline.context_outcomes DROP CONSTRAINT context_outcomes_outcome_check;
ALTER TABLE pipeline.context_outcomes ADD CONSTRAINT context_outcomes_outcome_check
    CHECK (outcome IN ('unresolvable'));
ALTER TABLE pipeline.understandings DROP COLUMN contexts_through;
