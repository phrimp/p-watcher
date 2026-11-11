-- Quality gate (pipeline spec, "Quality gate"; implementation plan slice 2.3): one verdict
-- per item version, written in the transaction that moves the item to 'accepted' or
-- 'quarantined'. Quarantined items stay stored; a replay from the gate releases them.
-- source_quality_daily: per-source daily figures (Ho Chi Minh City days, by when the
-- inbox first saw the item), over items whose verdict is current: past the gate, not sent
-- back before it by a replay (their old verdict stays until they are gated again).

-- migrate:up

CREATE TABLE pipeline.quality_verdicts (
    raw_item_id   bigint PRIMARY KEY REFERENCES pipeline.item_states (raw_item_id),
    accepted      boolean NOT NULL,
    score         real CHECK (score BETWEEN 0 AND 1),
    -- ad, empty, too_short, stale, future_time, spam, out_of_scope
    reasons       text[] NOT NULL,
    ad_signals    text[] NOT NULL,
    spam          text[] NOT NULL,
    stage_version text NOT NULL,
    assessed_at   timestamptz NOT NULL,
    CHECK (accepted = (score IS NOT NULL)),
    CHECK (accepted = (cardinality(reasons) = 0))
);

CREATE VIEW pipeline.source_quality_daily AS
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

-- migrate:down

DROP VIEW pipeline.source_quality_daily;
DROP TABLE pipeline.quality_verdicts;
