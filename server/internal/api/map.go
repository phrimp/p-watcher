package api

import (
	"context"
	"encoding/json"
	"fmt"
	"math"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"time"
)

// The map area's limits (system spec, "Limits"; docs/specs/server-go.md, "Map area").
const (
	// ClusterAboveKm2: a larger box gets grid clusters, never single places.
	ClusterAboveKm2 = 400.0
	// MaxAreaKm2: a larger box is refused (the whole city, with the 2025 merger, is about
	// 6,800 km²; a box of the city and its surroundings stays under this).
	MaxAreaKm2 = 25000.0
	// ClusterBelowZoom: at a lower zoom (when the client sends one) the answer is clusters.
	ClusterBelowZoom = 12
	// GridCells: clusters are an n × n grid over the box.
	GridCells = 8
	// StoriesPerPlace: a place's short story list, newest first (story_count has them all).
	StoriesPerPlace = 5
	// MaxPlaces: a places answer holds at most this many places (the newest first) and
	// says it was cut (`truncated`).
	MaxPlaces = 500
)

// categories are the read model's story categories (the understand task's).
var categories = [...]string{"incident", "traffic", "utilities", "notice", "weather", "infrastructure", "community", "other"}

// mapQuery is a checked map-area request.
type mapQuery struct {
	west, south, east, north float64
	categories               []string // nil: every category
	since                    *time.Time
	clusters                 bool
}

// parseMapQuery checks a map-area request's parameters; a mistake comes back as the
// client's error.
func parseMapQuery(q url.Values) (mapQuery, *badRequest) {
	var m mapQuery
	box, bad := parseBBox(q.Get("bbox"))
	if bad != nil {
		return m, bad
	}
	m.west, m.south, m.east, m.north = box[0], box[1], box[2], box[3]
	if area := areaKm2(m.west, m.south, m.east, m.north); area > MaxAreaKm2 {
		return m, &badRequest{CodeAreaTooLarge, fmt.Sprintf("the box is about %.0f km²; at most %.0f km²", area, MaxAreaKm2)}
	} else if area > ClusterAboveKm2 {
		m.clusters = true
	}
	if m.categories, bad = parseCategories(q); bad != nil {
		return m, bad
	}
	if s := q.Get("since"); s != "" {
		at, err := time.Parse(time.RFC3339, s)
		if err != nil {
			return m, &badRequest{CodeBadRequest,
				"since must be an RFC 3339 time, e.g. 2026-11-13T00:00:00Z (a + in an offset is written %2B in a URL)"}
		}
		m.since = &at
	}
	if z := q.Get("zoom"); z != "" {
		zoom, err := strconv.Atoi(z)
		if err != nil || zoom < 0 || zoom > 22 {
			return m, &badRequest{CodeBadRequest, "zoom must be a whole number from 0 to 22"}
		}
		if zoom < ClusterBelowZoom {
			m.clusters = true
		}
	}
	return m, nil
}

// parseBBox reads a box written west,south,east,north in degrees, edges in order and in
// range.
func parseBBox(raw string) ([4]float64, *badRequest) {
	var edges [4]float64
	parts := strings.Split(raw, ",")
	if len(parts) != 4 {
		return edges, &badRequest{CodeBadRequest, "bbox must be west,south,east,north in degrees"}
	}
	for i, p := range parts {
		v, err := strconv.ParseFloat(strings.TrimSpace(p), 64)
		if err != nil || math.IsNaN(v) || math.IsInf(v, 0) {
			return edges, &badRequest{CodeBadRequest, "bbox must be four numbers: west,south,east,north"}
		}
		edges[i] = v
	}
	west, south, east, north := edges[0], edges[1], edges[2], edges[3]
	if west >= east || south >= north || west < -180 || east > 180 || south < -90 || north > 90 {
		return edges, &badRequest{CodeBadRequest, "bbox edges out of order or out of range (west < east, south < north)"}
	}
	return edges, nil
}

// parseCategories reads the optional `categories` filter (nil: every category).
func parseCategories(q url.Values) ([]string, *badRequest) {
	c := q.Get("categories")
	if c == "" {
		return nil, nil
	}
	var names []string
	for _, name := range strings.Split(c, ",") {
		name = strings.TrimSpace(name)
		if !known(name) {
			return nil, &badRequest{CodeBadRequest,
				fmt.Sprintf("unknown category %q (%s)", name, strings.Join(categories[:], ", "))}
		}
		names = append(names, name)
	}
	return names, nil
}

// known: the category is one of the read model's.
func known(category string) bool {
	for _, c := range categories {
		if c == category {
			return true
		}
	}
	return false
}

// areaKm2 is the box's area on the sphere, near enough for limits (a degree of latitude
// is 110.574 km, a degree of longitude 111.320 km times the cosine of the latitude).
func areaKm2(west, south, east, north float64) float64 {
	mid := (south + north) / 2 * math.Pi / 180
	return (east - west) * 111.320 * math.Cos(mid) * (north - south) * 110.574
}

// feature is a GeoJSON Feature: its geometry as PostGIS wrote it.
type feature struct {
	Type       string          `json:"type"`
	Geometry   json.RawMessage `json:"geometry"`
	Properties json.RawMessage `json:"properties"`
}

// featureCollection is the map's answer: GeoJSON, with the mode, the box asked about
// (`query_bbox`: GeoJSON's own `bbox` would claim the features' extent) and whether the
// places were cut at MaxPlaces.
type featureCollection struct {
	Type      string    `json:"type"`
	Mode      string    `json:"mode"`
	QueryBBox []float64 `json:"query_bbox"`
	Truncated bool      `json:"truncated"`
	Features  []feature `json:"features"`
}

// mapCTE: the box ($3–$6), the live stories that pass the filters ($1 categories, $2
// since), and each one's places (one row per place and story).
const mapCTE = `
WITH box AS (SELECT ST_MakeEnvelope($3, $4, $5, $6, 4326) AS g),
stories AS (
    SELECT story_id, category, state, summary, last_updated, expires_at, places, segment FROM read.live_stories_v1
     WHERE ($1::text[] IS NULL OR category = ANY($1)) AND ($2::timestamptz IS NULL OR last_updated >= $2)),
placed AS (
    SELECT DISTINCT p.place_id, s.story_id, s.category, s.state, s.summary, s.last_updated, s.expires_at
      FROM stories s, jsonb_to_recordset(s.places) AS p(place_id text, role text)),
-- A place in the box: its point inside it (a flat test, as the box is drawn), or, for an
-- area, its radius reaching into it.
inbox AS (
    SELECT l.* FROM read.live_places_v1 l, box
     WHERE ST_Intersects(l.geom::geometry, box.g)
        OR (l.radius_m IS NOT NULL AND ST_DWithin(l.geom, box.g::geography, l.radius_m)))`

// mapArea: GET /v1/map?bbox=w,s,e,n[&categories=a,b][&since=t][&zoom=z]. Places (points
// and areas) with their stories, and segment lines; or, for a large box or a low zoom,
// grid clusters with counts per category. One query each, so one moment of the read model.
func (s *server) mapArea(w http.ResponseWriter, r *http.Request) {
	m, bad := parseMapQuery(r.URL.Query())
	if bad != nil {
		writeError(w, s.log, http.StatusBadRequest, bad.code, bad.message)
		return
	}
	ctx, cancel := context.WithTimeout(r.Context(), queryTimeout)
	defer cancel()
	out := featureCollection{Type: "FeatureCollection", Mode: "places", QueryBBox: []float64{m.west, m.south, m.east, m.north}}
	var err error
	if m.clusters {
		out.Mode = "clusters"
		out.Features, err = s.clusters(ctx, m)
	} else {
		out.Features, out.Truncated, err = s.places(ctx, m)
	}
	if err != nil {
		s.unavailable(w, r, err)
		return
	}
	writeJSON(w, s.log, http.StatusOK, out)
}

// filters are the query's optional filters as parameters (NULL when absent).
func (m mapQuery) filters() (any, any) {
	var categories any
	if m.categories != nil {
		categories = m.categories
	}
	var since any
	if m.since != nil {
		since = *m.since
	}
	return categories, since
}

// places: the box's places (newest story first, at most MaxPlaces) with their newest
// StoriesPerPlace stories, then its segments; and whether places were cut.
func (s *server) places(ctx context.Context, m mapQuery) ([]feature, bool, error) {
	categories, since := m.filters()
	rows, err := s.db.Query(ctx, mapCTE+`,
place AS (
    SELECT max(x.last_updated) AS newest, l.place_id AS id, ST_AsGeoJSON(l.geom::geometry, 6) AS geometry,
           jsonb_build_object('type', 'place', 'place_id', l.place_id, 'kind', l.kind, 'radius_m', l.radius_m,
               'name', l.name, 'address', l.address, 'story_count', count(*),
               'stories', to_jsonb((array_agg(jsonb_build_object('story_id', x.story_id, 'category', x.category,
                                       'state', x.state, 'summary', x.summary, 'last_updated', x.last_updated,
                                       'expires_at', x.expires_at)
                                   ORDER BY x.last_updated DESC, x.story_id DESC))[1:$7])) AS properties
      FROM inbox l JOIN placed x ON x.place_id = l.place_id
     GROUP BY l.place_id, l.kind, l.geom, l.radius_m, l.name, l.address
     ORDER BY newest DESC, id LIMIT $8),
segment AS (
    SELECT s.last_updated AS newest, s.story_id::text AS id, ST_AsGeoJSON(s.segment, 6) AS geometry,
           jsonb_build_object('type', 'segment', 'story_id', s.story_id, 'category', s.category,
               'state', s.state, 'summary', s.summary, 'last_updated', s.last_updated,
               'expires_at', s.expires_at) AS properties
      FROM stories s, box WHERE s.segment IS NOT NULL AND ST_Intersects(s.segment, box.g))
SELECT part, geometry, properties
  FROM (SELECT 0 AS part, newest, id, geometry, properties FROM place
        UNION ALL
        SELECT 1, newest, id, geometry, properties FROM segment) u
 ORDER BY part, newest DESC, id`,
		categories, since, m.west, m.south, m.east, m.north, StoriesPerPlace, MaxPlaces+1)
	if err != nil {
		return nil, false, fmt.Errorf("map places query: %w", err)
	}
	defer rows.Close()
	features := []feature{}
	places, truncated := 0, false
	for rows.Next() {
		var (
			part                 int32
			geometry, properties string
		)
		if err := rows.Scan(&part, &geometry, &properties); err != nil {
			return nil, false, fmt.Errorf("map places row: %w", err)
		}
		if part == 0 {
			if places++; places > MaxPlaces {
				truncated = true
				continue
			}
		}
		features = append(features, feature{Type: "Feature", Geometry: json.RawMessage(geometry),
			Properties: json.RawMessage(properties)})
	}
	if err := rows.Err(); err != nil {
		return nil, false, fmt.Errorf("map places rows: %w", err)
	}
	return features, truncated, nil
}

// clusters: the places whose point is in the box, by grid cell (GridCells × GridCells over
// the box); each cell's point is its places' mean, with how many places and distinct
// stories it holds, and the stories per category.
func (s *server) clusters(ctx context.Context, m mapQuery) ([]feature, error) {
	categories, since := m.filters()
	rows, err := s.db.Query(ctx, mapCTE+`,
member AS (
    SELECT least(floor((ST_X(i.geom::geometry) - $3) / (($5 - $3) / $7)), $7 - 1)::int AS cx,
           least(floor((ST_Y(i.geom::geometry) - $4) / (($6 - $4) / $7)), $7 - 1)::int AS cy,
           i.place_id, ST_X(i.geom::geometry) AS lng, ST_Y(i.geom::geometry) AS lat, x.story_id, x.category
      FROM inbox i JOIN placed x USING (place_id), box
     WHERE ST_Intersects(i.geom::geometry, box.g)),
cell AS (
    SELECT cx, cy, count(DISTINCT place_id) AS places, count(DISTINCT story_id) AS stories FROM member GROUP BY cx, cy),
point AS (
    SELECT cx, cy, avg(lng) AS lng, avg(lat) AS lat FROM (SELECT DISTINCT cx, cy, place_id, lng, lat FROM member) d
     GROUP BY cx, cy),
per_category AS (
    SELECT cx, cy, jsonb_object_agg(category, n) AS categories
      FROM (SELECT cx, cy, category, count(DISTINCT story_id) AS n FROM member GROUP BY cx, cy, category) c
     GROUP BY cx, cy)
SELECT ST_AsGeoJSON(ST_MakePoint(p.lng, p.lat), 6),
       jsonb_build_object('type', 'cluster', 'places', c.places, 'stories', c.stories, 'categories', k.categories)
  FROM cell c JOIN point p USING (cx, cy) JOIN per_category k USING (cx, cy)
 ORDER BY c.cy, c.cx`,
		categories, since, m.west, m.south, m.east, m.north, GridCells)
	if err != nil {
		return nil, fmt.Errorf("map clusters query: %w", err)
	}
	defer rows.Close()
	features := []feature{}
	for rows.Next() {
		var geometry, properties string
		if err := rows.Scan(&geometry, &properties); err != nil {
			return nil, fmt.Errorf("map clusters row: %w", err)
		}
		features = append(features, feature{Type: "Feature", Geometry: json.RawMessage(geometry),
			Properties: json.RawMessage(properties)})
	}
	if err := rows.Err(); err != nil {
		return nil, fmt.Errorf("map clusters rows: %w", err)
	}
	return features, nil
}
