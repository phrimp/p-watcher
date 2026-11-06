-- Ingest errors keep raw content only as long as raw payloads: retention nulls it after
-- 30 days and keeps the reason. An index lets ingest find an identical error already
-- recorded for the source (md5, since a reason can be longer than a btree entry allows).

-- migrate:up

ALTER TABLE ingest.ingest_errors ALTER COLUMN raw_content DROP NOT NULL;

CREATE INDEX ingest_errors_raw_content_retention_idx ON ingest.ingest_errors (created_at)
    WHERE raw_content IS NOT NULL;
CREATE INDEX ingest_errors_source_reason_idx ON ingest.ingest_errors (source_id, md5(reason));

-- migrate:down

DROP INDEX ingest.ingest_errors_source_reason_idx;
DROP INDEX ingest.ingest_errors_raw_content_retention_idx;
UPDATE ingest.ingest_errors SET raw_content = '' WHERE raw_content IS NULL;
ALTER TABLE ingest.ingest_errors ALTER COLUMN raw_content SET NOT NULL;
