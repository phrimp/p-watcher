-- The learning loop (pipeline spec, "Decision engine": learner, validator, shadow,
-- approval, audit; implementation plan slice 2.12).
-- rule_audits: a rule's output next to the fallback's (the LLM's or a person's) for one
--   item: 'shadow' while the rule is on trial, 'audit' for a sample of an active rule's
--   items. Agreement and precision are counted from it.
-- rule_events: every change of a rule's state, with why (proposed, validated, rejected,
--   approved, demoted, retired).

-- migrate:up

CREATE TABLE pipeline.rule_audits (
    id             bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    rule_id        text NOT NULL REFERENCES pipeline.rules (id),
    rule_version   integer NOT NULL,
    raw_item_id    bigint NOT NULL REFERENCES pipeline.item_states (raw_item_id),
    kind           text NOT NULL CHECK (kind IN ('shadow', 'audit')),
    agreed         boolean NOT NULL,
    rule_output    jsonb NOT NULL,
    fallback_output jsonb NOT NULL,
    -- who gave the fallback answer: llm:<model>@<prompt> or human:<name>
    decided_by     text NOT NULL,
    audited_at     timestamptz NOT NULL,
    UNIQUE (rule_id, rule_version, raw_item_id, kind)
);
CREATE INDEX rule_audits_rule_idx ON pipeline.rule_audits (rule_id, kind, audited_at);

CREATE TABLE pipeline.rule_events (
    id        bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    rule_id   text NOT NULL,
    event     text NOT NULL CHECK (event IN ('proposed', 'validated', 'rejected', 'approved', 'demoted', 'retired')),
    detail    jsonb NOT NULL DEFAULT '{}'::jsonb,
    at        timestamptz NOT NULL
);
CREATE INDEX rule_events_rule_idx ON pipeline.rule_events (rule_id, at);

-- migrate:down

DROP TABLE pipeline.rule_events;
DROP TABLE pipeline.rule_audits;
