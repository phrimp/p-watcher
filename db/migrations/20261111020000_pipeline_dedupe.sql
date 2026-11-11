-- Duplicate detector (pipeline spec, "Duplicate detector"; implementation plan slice 2.4).
--
-- dedupe_fingerprints: every item the dedupe stage saw, with its shingle hashes; only
-- canonical ones are searched, through dedupe_bands (MinHash band hashes, LSH lookup).
-- duplicate_links: a copy → the canonical item it repeats. Copies stop at 'duplicate'
-- (they skip understanding and place resolution) and count as spread, never as an
-- independent source.

-- migrate:up

CREATE TABLE pipeline.dedupe_fingerprints (
    raw_item_id   bigint PRIMARY KEY REFERENCES pipeline.item_states (raw_item_id),
    canonical     boolean NOT NULL,
    shingles      bigint[] NOT NULL,
    source_id     text NOT NULL,
    external_id   text NOT NULL,
    first_seen_at timestamptz NOT NULL,
    stage_version text NOT NULL
);
CREATE INDEX dedupe_fingerprints_window_idx ON pipeline.dedupe_fingerprints (first_seen_at) WHERE canonical;

CREATE TABLE pipeline.dedupe_bands (
    raw_item_id bigint NOT NULL REFERENCES pipeline.dedupe_fingerprints (raw_item_id) ON DELETE CASCADE,
    band        smallint NOT NULL,
    hash        bigint NOT NULL,
    PRIMARY KEY (raw_item_id, band)
);
CREATE INDEX dedupe_bands_lookup_idx ON pipeline.dedupe_bands (band, hash);

CREATE TABLE pipeline.duplicate_links (
    raw_item_id           bigint PRIMARY KEY REFERENCES pipeline.item_states (raw_item_id),
    canonical_raw_item_id bigint NOT NULL REFERENCES pipeline.item_states (raw_item_id),
    similarity            real NOT NULL CHECK (similarity BETWEEN 0 AND 1),
    stage_version         text NOT NULL,
    linked_at             timestamptz NOT NULL,
    CHECK (raw_item_id <> canonical_raw_item_id)
);
CREATE INDEX duplicate_links_canonical_idx ON pipeline.duplicate_links (canonical_raw_item_id);

-- migrate:down

DROP TABLE pipeline.duplicate_links;
DROP TABLE pipeline.dedupe_bands;
DROP TABLE pipeline.dedupe_fingerprints;
