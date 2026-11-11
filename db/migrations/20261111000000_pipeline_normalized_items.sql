-- Normalizer output (pipeline spec, "Normalizer"; implementation plan slice 2.2): one row
-- per item version, written by the normalize stage in the same transaction that moves the
-- item to 'normalized'. A replay overwrites it.

-- migrate:up

CREATE TABLE pipeline.normalized_items (
    raw_item_id   bigint PRIMARY KEY REFERENCES pipeline.item_states (raw_item_id),
    display_text  text NOT NULL,
    expanded_text text NOT NULL,
    folded_text   text NOT NULL,
    hashtags      text[] NOT NULL,
    emojis        text[] NOT NULL,
    -- [{phrase, new: [units], old: [units with "into"], old_districts: [...]}]
    admin_names   jsonb NOT NULL,
    -- future_time, stale, phone_number, licence_plate, very_short, not_vietnamese
    flags         text[] NOT NULL,
    stage_version text NOT NULL,
    normalized_at timestamptz NOT NULL
);

-- migrate:down

DROP TABLE pipeline.normalized_items;
