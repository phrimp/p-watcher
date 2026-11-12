-- Signals (pipeline spec, "Signals"; implementation plan slice 2.10).
-- hot_areas: the grid cells that are or were hot. A cell is hot while hot_until is in the
-- future: extended each tick it meets the threshold (and is among the hottest max_hot), so
-- it cools off cooling_minutes after it last did.

-- migrate:up

CREATE TABLE pipeline.hot_areas (
    -- the cell: floor(latitude / cell_degrees), floor(longitude / cell_degrees)
    cell_lat     integer NOT NULL,
    cell_lon     integer NOT NULL,
    cell_degrees double precision NOT NULL CHECK (cell_degrees > 0),
    -- the cell's figures at the last tick it was hot
    heat         double precision NOT NULL CHECK (heat >= 0),
    sources      integer NOT NULL CHECK (sources >= 0),
    -- when this hot spell started, when the cell last met the threshold, until when it is hot
    hot_since    timestamptz NOT NULL,
    last_hot_at  timestamptz NOT NULL,
    hot_until    timestamptz NOT NULL,
    updated_at   timestamptz NOT NULL,
    PRIMARY KEY (cell_lat, cell_lon)
);
CREATE INDEX hot_areas_until_idx ON pipeline.hot_areas (hot_until);

-- migrate:down

DROP TABLE pipeline.hot_areas;
