-- Decision engine core (pipeline spec, "Decision engine"; implementation plan slice 2.5).
--
-- rules: declarative rules the engine interprets (never executed as code), per task and
--   scope (source, platform or global), with their lifecycle state and provenance.
-- examples: every fallback decision (human review now, the LLM from slice 2.6), kept as
--   labelled data for learning rules.
-- review_queue: items waiting for a person; answering one stores an example and sends the
--   item back to its stage, which then uses the answer.
-- understandings: the understand task's output per item version.
-- A new item state, 'in_review': an item the understand stage sent to the review queue.

-- migrate:up

ALTER TABLE pipeline.item_states DROP CONSTRAINT item_states_state_check;
ALTER TABLE pipeline.item_states ADD CONSTRAINT item_states_state_check CHECK (state IN (
    'new', 'normalized', 'accepted', 'quarantined', 'canonical', 'duplicate', 'in_review',
    'understood', 'resolved', 'assembled', 'published', 'dead'));

CREATE TABLE pipeline.rules (
    id            text PRIMARY KEY,
    task          text NOT NULL CHECK (task IN ('understand', 'pick_candidate', 'same_story')),
    kind          text NOT NULL CHECK (kind IN ('template', 'alias', 'judgement')),
    scope_kind    text NOT NULL CHECK (scope_kind IN ('source', 'platform', 'global')),
    scope_value   text,
    match         jsonb NOT NULL,
    extract       jsonb NOT NULL DEFAULT '{}'::jsonb,
    output        jsonb NOT NULL,
    -- double precision, so a rule at exactly the task's threshold reaches it
    confidence    double precision NOT NULL CHECK (confidence BETWEEN 0 AND 1),
    state         text NOT NULL CHECK (state IN ('candidate', 'shadow', 'active', 'retired')),
    -- {"author": "human:<file>" | "<model id>", "examples": [ids], ...}
    provenance    jsonb NOT NULL,
    version       integer NOT NULL CHECK (version >= 1),
    applied       integer NOT NULL DEFAULT 0,
    audited       integer NOT NULL DEFAULT 0,
    agreed        integer NOT NULL DEFAULT 0,
    created_at    timestamptz NOT NULL,
    updated_at    timestamptz NOT NULL,
    approved_at   timestamptz,
    retired_at    timestamptz,
    CHECK ((scope_kind = 'global') = (scope_value IS NULL))
);
CREATE INDEX rules_routing_idx ON pipeline.rules (task, state);

CREATE TABLE pipeline.examples (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    task        text NOT NULL,
    raw_item_id bigint NOT NULL REFERENCES pipeline.item_states (raw_item_id),
    signature   text NOT NULL,
    output      jsonb NOT NULL,
    -- "human:<name>", later "llm:<model>@<prompt version>"
    decided_by  text NOT NULL,
    created_at  timestamptz NOT NULL
);
CREATE INDEX examples_item_idx ON pipeline.examples (task, raw_item_id, created_at DESC);
CREATE INDEX examples_signature_idx ON pipeline.examples (task, signature);

CREATE TABLE pipeline.review_queue (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    task        text NOT NULL,
    raw_item_id bigint NOT NULL REFERENCES pipeline.item_states (raw_item_id),
    signature   text NOT NULL,
    -- what the reviewer sees: source, title, text, the normalizer's findings
    input       jsonb NOT NULL,
    -- no_rule; later unsure, invalid, refused, budget, no_llm
    reason      text NOT NULL,
    suggestion  jsonb,
    created_at  timestamptz NOT NULL,
    answered_at timestamptz,
    answer      jsonb,
    answered_by text,
    -- Closed without an answer: something else decided the item (a rule, after a replay).
    withdrawn_at timestamptz,
    CHECK ((answered_at IS NULL) = (answer IS NULL) AND (answer IS NULL) = (answered_by IS NULL)),
    CHECK (answered_at IS NULL OR withdrawn_at IS NULL)
);
-- At most one open question per item and task.
CREATE UNIQUE INDEX review_queue_open_idx ON pipeline.review_queue (task, raw_item_id)
    WHERE answered_at IS NULL AND withdrawn_at IS NULL;

CREATE TABLE pipeline.understandings (
    raw_item_id    bigint PRIMARY KEY REFERENCES pipeline.item_states (raw_item_id),
    category       text NOT NULL,
    summary        text NOT NULL,
    mentions       jsonb NOT NULL,
    status         text NOT NULL,
    needs_location boolean NOT NULL,
    -- "rule:<id>@<version>" or the example's decided_by
    decided_by     text NOT NULL,
    confidence     real NOT NULL CHECK (confidence BETWEEN 0 AND 1),
    signature      text NOT NULL,
    stage_version  text NOT NULL,
    understood_at  timestamptz NOT NULL
);

-- migrate:down

DROP TABLE pipeline.understandings;
DROP TABLE pipeline.review_queue;
DROP TABLE pipeline.examples;
DROP TABLE pipeline.rules;
ALTER TABLE pipeline.item_states DROP CONSTRAINT item_states_state_check;
ALTER TABLE pipeline.item_states ADD CONSTRAINT item_states_state_check CHECK (state IN (
    'new', 'normalized', 'accepted', 'quarantined', 'canonical', 'duplicate', 'understood',
    'resolved', 'assembled', 'published', 'dead'));
