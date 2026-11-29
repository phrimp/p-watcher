-- Flagged items and people data (docs/specs/categories.md, "Quality gate", "People and
-- contacts (private schema)"; implementation plan slice K.2).
--
-- A new item state, 'flagged': an item a spam pattern matched, accepted as a `flagged/*`
--   category by the gate; it goes no further (no duplicate detector, no understanding, never
--   published).
-- quality_verdicts.category: that category (the verdict is accepted, with no reasons).
--   source_quality_daily: `accepted` no longer counts flagged items; `spam` counts the items
--   settled by spam patterns (flagged now, or quarantined as `spam` by an older gate).
--
-- The private schema holds the people and contacts an item names, with their real values.
-- Kept forever; included in backups (the whole database is dumped).
--   item_people: one row per person in the answer that decided the item version (its index
--     in the answer, name, role), with the answer's source and decision reference.
--   item_contacts: the contacts, each of a person or of none (the gate's regex contacts),
--     the value normalised (phones as +84…, emails and handles in lower case).
-- Roles:
--   admin_reader (NOLOGIN; the login observe_admin is a member): SELECT on private.
--   private_writer (NOLOGIN, nobody's member): owns private.replace_item_people, a
--     SECURITY DEFINER function, and has the rights it needs (SELECT, INSERT, DELETE).
--   pipeline_writer: EXECUTE on that function only. It replaces an item version's rows as
--     a whole but can read nothing back: a DELETE with a WHERE needs SELECT, which would
--     let it read the rows, so it gets no table rights at all.
--   read_reader, ingest_writer: nothing.

-- migrate:up

DO $$
DECLARE
    r text;
BEGIN
    FOREACH r IN ARRAY ARRAY['admin_reader', 'private_writer'] LOOP
        IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = r) THEN
            EXECUTE format('CREATE ROLE %I NOLOGIN', r);
        END IF;
    END LOOP;
END
$$;

ALTER TABLE pipeline.item_states DROP CONSTRAINT item_states_state_check;
ALTER TABLE pipeline.item_states ADD CONSTRAINT item_states_state_check CHECK (state IN (
    'new', 'normalized', 'accepted', 'quarantined', 'flagged', 'canonical', 'duplicate',
    'in_review', 'understood', 'resolved', 'assembled', 'published', 'dead'));

ALTER TABLE pipeline.quality_verdicts
    ADD COLUMN category text CHECK (category IS NULL OR (accepted AND category LIKE 'flagged/%'));

CREATE OR REPLACE VIEW pipeline.source_quality_daily AS
SELECT (r.first_seen_at AT TIME ZONE 'Asia/Ho_Chi_Minh')::date AS day,
       r.source_id,
       count(*) AS items,
       count(*) FILTER (WHERE q.accepted AND q.category IS NULL) AS accepted,
       count(*) FILTER (WHERE NOT q.accepted) AS quarantined,
       count(*) FILTER (WHERE 'ad' = ANY (q.reasons)) AS ad,
       count(*) FILTER (WHERE q.category IS NOT NULL OR 'spam' = ANY (q.reasons)) AS spam,
       count(*) FILTER (WHERE 'out_of_scope' = ANY (q.reasons)) AS out_of_scope,
       count(*) FILTER (WHERE 'stale' = ANY (q.reasons)) AS stale,
       count(*) FILTER (WHERE 'future_time' = ANY (q.reasons)) AS future_time,
       count(*) FILTER (WHERE 'too_short' = ANY (q.reasons)) AS too_short,
       count(*) FILTER (WHERE 'empty' = ANY (q.reasons)) AS empty
  FROM pipeline.quality_verdicts q
  JOIN pipeline.item_states s ON s.raw_item_id = q.raw_item_id
  JOIN ingest.raw_items r ON r.id = q.raw_item_id
 WHERE s.state NOT IN ('new', 'normalized')
   AND NOT (s.state = 'dead' AND s.dead_stage IN ('normalize', 'gate'))
 GROUP BY 1, 2;

CREATE SCHEMA private;

CREATE TABLE private.item_people (
    raw_item_id bigint NOT NULL REFERENCES pipeline.item_states (raw_item_id),
    -- the person's index in the answer's people
    position    integer NOT NULL CHECK (position >= 0),
    -- empty: contacts with no clear owner
    name        text NOT NULL,
    role        text NOT NULL CHECK (role IN ('seller', 'landlord', 'employer', 'recruiter', 'organizer',
                                              'service_provider', 'scammer_suspect', 'other')),
    source      text NOT NULL CHECK (source IN ('llm', 'rule', 'review', 'gate_regex')),
    -- what decided: "llm:<model>@<prompt>", "rule:<id>@<version>", "human:<name>", "gate:<pattern>@<version>"
    decision    text NOT NULL,
    written_at  timestamptz NOT NULL,
    PRIMARY KEY (raw_item_id, position)
);

CREATE TABLE private.item_contacts (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    raw_item_id bigint NOT NULL REFERENCES pipeline.item_states (raw_item_id),
    -- item_people.position; NULL: no person (the gate's regex contacts)
    person      integer,
    kind        text NOT NULL CHECK (kind IN ('phone', 'zalo', 'facebook', 'telegram', 'email', 'url')),
    value       text NOT NULL CHECK (value <> ''),
    source      text NOT NULL CHECK (source IN ('llm', 'rule', 'review', 'gate_regex')),
    decision    text NOT NULL,
    written_at  timestamptz NOT NULL,
    FOREIGN KEY (raw_item_id, person) REFERENCES private.item_people (raw_item_id, position)
);
CREATE INDEX item_contacts_item_idx ON private.item_contacts (raw_item_id);

-- Replaces every row of an item version: people [{name, role}] (their index is their
-- position) and contacts [{person, kind, value}], values already real and normalised.
CREATE FUNCTION private.replace_item_people(
    p_raw_item_id bigint, p_source text, p_decision text, p_written_at timestamptz,
    p_people jsonb, p_contacts jsonb
) RETURNS void
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    DELETE FROM private.item_contacts WHERE raw_item_id = p_raw_item_id;
    DELETE FROM private.item_people WHERE raw_item_id = p_raw_item_id;
    INSERT INTO private.item_people (raw_item_id, position, name, role, source, decision, written_at)
    SELECT p_raw_item_id, (e.ord - 1)::integer, e.person->>'name', e.person->>'role',
           p_source, p_decision, p_written_at
      FROM jsonb_array_elements(coalesce(p_people, '[]'::jsonb)) WITH ORDINALITY AS e(person, ord);
    INSERT INTO private.item_contacts (raw_item_id, person, kind, value, source, decision, written_at)
    SELECT p_raw_item_id, (c->>'person')::integer, c->>'kind', c->>'value',
           p_source, p_decision, p_written_at
      FROM jsonb_array_elements(coalesce(p_contacts, '[]'::jsonb)) AS c;
END
$$;

-- How many people and contacts are stored: counts only, never a value (ops status).
CREATE FUNCTION private.counts(OUT people bigint, OUT contacts bigint)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    SELECT (SELECT count(*) FROM private.item_people), (SELECT count(*) FROM private.item_contacts)
$$;

GRANT USAGE ON SCHEMA private TO admin_reader, private_writer, pipeline_writer;
GRANT SELECT ON private.item_people, private.item_contacts TO admin_reader;
GRANT SELECT, INSERT, DELETE ON private.item_people, private.item_contacts TO private_writer;
GRANT USAGE ON SEQUENCE private.item_contacts_id_seq TO private_writer;
ALTER FUNCTION private.replace_item_people(bigint, text, text, timestamptz, jsonb, jsonb) OWNER TO private_writer;
ALTER FUNCTION private.counts() OWNER TO private_writer;
REVOKE ALL ON FUNCTION private.replace_item_people(bigint, text, text, timestamptz, jsonb, jsonb) FROM PUBLIC;
REVOKE ALL ON FUNCTION private.counts() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION private.replace_item_people(bigint, text, text, timestamptz, jsonb, jsonb)
    TO pipeline_writer;
GRANT EXECUTE ON FUNCTION private.counts() TO pipeline_writer, admin_reader;

-- migrate:down

DROP SCHEMA private CASCADE;
-- admin_reader and private_writer are kept: roles are cluster-wide, and other databases in
-- the cluster may still hold grants to them.

-- Flagged items go back to what the older gate made of them: quarantined as spam. Only
-- `spam` is set as their reason: other reasons the older gate would also have given (an ad's
-- signals, say) aren't worked out again here; a replay from the gate after the rollback
-- does that.
DELETE FROM pipeline.understandings u
 USING pipeline.quality_verdicts q
 WHERE q.raw_item_id = u.raw_item_id AND q.category IS NOT NULL AND u.decided_by LIKE 'gate:%';
UPDATE pipeline.quality_verdicts SET accepted = false, score = NULL, reasons = ARRAY['spam']
 WHERE category IS NOT NULL;
UPDATE pipeline.item_states SET state = 'quarantined' WHERE state = 'flagged';

CREATE OR REPLACE VIEW pipeline.source_quality_daily AS
SELECT (r.first_seen_at AT TIME ZONE 'Asia/Ho_Chi_Minh')::date AS day,
       r.source_id,
       count(*) AS items,
       count(*) FILTER (WHERE q.accepted) AS accepted,
       count(*) FILTER (WHERE NOT q.accepted) AS quarantined,
       count(*) FILTER (WHERE 'ad' = ANY (q.reasons)) AS ad,
       count(*) FILTER (WHERE 'spam' = ANY (q.reasons)) AS spam,
       count(*) FILTER (WHERE 'out_of_scope' = ANY (q.reasons)) AS out_of_scope,
       count(*) FILTER (WHERE 'stale' = ANY (q.reasons)) AS stale,
       count(*) FILTER (WHERE 'future_time' = ANY (q.reasons)) AS future_time,
       count(*) FILTER (WHERE 'too_short' = ANY (q.reasons)) AS too_short,
       count(*) FILTER (WHERE 'empty' = ANY (q.reasons)) AS empty
  FROM pipeline.quality_verdicts q
  JOIN pipeline.item_states s ON s.raw_item_id = q.raw_item_id
  JOIN ingest.raw_items r ON r.id = q.raw_item_id
 WHERE s.state NOT IN ('new', 'normalized')
   AND NOT (s.state = 'dead' AND s.dead_stage IN ('normalize', 'gate'))
 GROUP BY 1, 2;

ALTER TABLE pipeline.quality_verdicts DROP COLUMN category;

ALTER TABLE pipeline.item_states DROP CONSTRAINT item_states_state_check;
ALTER TABLE pipeline.item_states ADD CONSTRAINT item_states_state_check CHECK (state IN (
    'new', 'normalized', 'accepted', 'quarantined', 'canonical', 'duplicate', 'in_review',
    'understood', 'resolved', 'assembled', 'published', 'dead'));
