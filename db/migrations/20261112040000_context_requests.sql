-- Context requests (docs/specs/context-requests.md; implementation plan slice C.1).
-- Ingestion side:
--   raw_items.context_offers: the item's context offers from its platform module.
--   raw_items kinds: an 'article' item, and a parent on any context (a comment, an article
--     or a post a resolver fetched for an item); a comment always has one.
--   context_resolvers: the resolver catalog, written by cron sync from sources.yaml.
--   context_requests: the context request ledger, replacing the empty comment_requests.
-- Pipeline side:
--   context_targets: each target of an item's round and its fate.
--   item_contexts: contexts attached to items (from resolved answers).
--   context_outcomes: items settled as unplaced after their context came to nothing.

-- migrate:up

ALTER TABLE ingest.raw_items ADD COLUMN context_offers jsonb NOT NULL DEFAULT '[]'::jsonb
    CHECK (jsonb_typeof(context_offers) = 'array');
ALTER TABLE ingest.raw_items DROP CONSTRAINT raw_items_item_kind_check;
ALTER TABLE ingest.raw_items ADD CONSTRAINT raw_items_item_kind_check
    CHECK (item_kind IN ('post', 'comment', 'article'));
ALTER TABLE ingest.raw_items DROP CONSTRAINT raw_items_comment_has_parent;
ALTER TABLE ingest.raw_items ADD CONSTRAINT raw_items_comment_has_parent
    CHECK (item_kind <> 'comment' OR parent_external_id IS NOT NULL);

DROP TABLE ingest.comment_requests;

CREATE TABLE ingest.context_resolvers (
    id              text PRIMARY KEY,
    -- [{"post": ["facebook_page", ...]} | {"url": {"hosts": [...], "except": [...]}}]
    accepts         jsonb NOT NULL CHECK (jsonb_typeof(accepts) = 'array'),
    produces        text[] NOT NULL,
    -- the platform whose account pool it leases from; NULL: no account
    account_platform text,
    enabled         boolean NOT NULL,
    updated_at      timestamptz NOT NULL
);

CREATE TABLE ingest.context_requests (
    id             bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    raw_item_id    bigint NOT NULL REFERENCES ingest.raw_items (id),
    round          integer NOT NULL CHECK (round >= 0),
    resolver       text NOT NULL,
    -- [{"target": {...}, "produces": "...", "hint": {...}}]
    targets        jsonb NOT NULL CHECK (jsonb_typeof(targets) = 'array'),
    state          text NOT NULL DEFAULT 'open'
                   CHECK (state IN ('open', 'claimed', 'answered', 'acknowledged')),
    claimed_until  timestamptz,
    attempts       integer NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    last_error     text,
    requested_at   timestamptz NOT NULL,
    answered_at    timestamptz,
    -- {"outcome": "resolved" | "unresolvable", "contexts": [...], "targets": [...]}
    answer         jsonb,
    acknowledged_at timestamptz,
    UNIQUE (raw_item_id, round, resolver),
    CHECK ((state IN ('answered', 'acknowledged')) = (answer IS NOT NULL)),
    CHECK ((state = 'acknowledged') = (acknowledged_at IS NOT NULL)),
    CHECK (state <> 'claimed' OR claimed_until IS NOT NULL)
);
CREATE INDEX context_requests_open_idx ON ingest.context_requests (resolver, requested_at)
    WHERE state IN ('open', 'claimed');
CREATE INDEX context_requests_answered_idx ON ingest.context_requests (answered_at)
    WHERE state = 'answered';

-- The pipeline requests and acknowledges; ingestion (default privileges) claims and answers.
GRANT SELECT, INSERT ON ingest.context_requests TO pipeline_writer;
GRANT UPDATE (state, acknowledged_at) ON ingest.context_requests TO pipeline_writer;
GRANT SELECT ON ingest.context_resolvers TO pipeline_writer;
-- Ingestion only claims, retries and answers: no request of its own, none deleted.
REVOKE INSERT, DELETE ON ingest.context_requests FROM ingest_writer;

CREATE TABLE pipeline.context_targets (
    raw_item_id  bigint NOT NULL REFERENCES pipeline.item_states (raw_item_id),
    round        integer NOT NULL CHECK (round >= 0),
    -- the normalized target: {"post": {...}} or {"url": "..."}
    target       jsonb NOT NULL,
    produces     text NOT NULL,
    -- requested | no_resolver | not_in_policy | cap | too_old | below_hint
    fate         text NOT NULL,
    resolver     text,
    decided_at   timestamptz NOT NULL,
    PRIMARY KEY (raw_item_id, round, target, produces),
    CHECK ((fate = 'requested') = (resolver IS NOT NULL))
);

CREATE TABLE pipeline.item_contexts (
    raw_item_id         bigint NOT NULL REFERENCES pipeline.item_states (raw_item_id),
    context_raw_item_id bigint NOT NULL,
    -- comment | article | post
    kind                text NOT NULL,
    request_id          bigint NOT NULL,
    round               integer NOT NULL,
    attached_at         timestamptz NOT NULL,
    PRIMARY KEY (raw_item_id, context_raw_item_id)
);

CREATE TABLE pipeline.context_outcomes (
    raw_item_id bigint PRIMARY KEY REFERENCES pipeline.item_states (raw_item_id),
    -- unresolvable: the round's requests all came back with nothing
    outcome     text NOT NULL CHECK (outcome IN ('unresolvable')),
    -- each request's answer targets: [{"resolver", "target", "result", "reason"}]
    reasons     jsonb NOT NULL,
    settled_at  timestamptz NOT NULL
);

-- migrate:down

DROP TABLE pipeline.context_outcomes;
DROP TABLE pipeline.item_contexts;
DROP TABLE pipeline.context_targets;
DROP TABLE ingest.context_requests;
DROP TABLE ingest.context_resolvers;
CREATE TABLE ingest.comment_requests (
    id              bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    raw_item_id     bigint NOT NULL REFERENCES ingest.raw_items (id),
    requested_at    timestamptz NOT NULL DEFAULT now(),
    done_at         timestamptz,
    CHECK (done_at IS NULL OR done_at >= requested_at)
);
CREATE UNIQUE INDEX comment_requests_one_open_per_item
    ON ingest.comment_requests (raw_item_id) WHERE done_at IS NULL;
GRANT INSERT ON ingest.comment_requests TO pipeline_writer;
ALTER TABLE ingest.raw_items DROP CONSTRAINT raw_items_comment_has_parent;
ALTER TABLE ingest.raw_items ADD CONSTRAINT raw_items_comment_has_parent
    CHECK ((item_kind = 'comment') = (parent_external_id IS NOT NULL));
ALTER TABLE ingest.raw_items DROP CONSTRAINT raw_items_item_kind_check;
ALTER TABLE ingest.raw_items ADD CONSTRAINT raw_items_item_kind_check
    CHECK (item_kind IN ('post', 'comment'));
ALTER TABLE ingest.raw_items DROP COLUMN context_offers;
