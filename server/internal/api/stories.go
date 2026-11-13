package api

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"net/http"
	"net/url"
	"strconv"

	"github.com/jackc/pgx/v5"
)

// Near a spot's limits (system spec, "Limits").
const (
	// MaxRadiusM: the farthest "near" reaches.
	MaxRadiusM = 2000
	// DefaultRadiusM: without a radius.
	DefaultRadiusM = 500
	// MaxPageSize: the most stories in one answer; DefaultPageSize without a limit.
	MaxPageSize     = 100
	DefaultPageSize = 50
)

// livePlaces: the live places once per query (the view works out every live story).
const livePlaces = `lp AS MATERIALIZED (SELECT * FROM read.live_places_v1)`

// storyJSON: a live story (s, a row of read.live_stories_v1) as clients get it, with its
// places' names and points (from lp), its segment as GeoJSON and its sources.
const storyJSON = `jsonb_build_object(
    'story_id', s.story_id, 'category', s.category, 'state', s.state, 'summary', s.summary,
    'first_seen', s.first_seen, 'last_updated', s.last_updated, 'expires_at', s.expires_at,
    'sources', s.sources, 'official', s.official, 'spread', s.spread,
    'places', coalesce((SELECT jsonb_agg(` + placeJSON + ` || jsonb_build_object('role', p.role)
                                         ORDER BY p.place_id, p.role)
                          FROM jsonb_to_recordset(s.places) AS p(place_id text, role text)
                          JOIN lp l ON l.place_id = p.place_id), '[]'::jsonb),
    'segment', ST_AsGeoJSON(s.segment, 6)::jsonb,
    'links', coalesce(s.links, '[]'::jsonb))`

// placeJSON: a live place (l) as clients get it.
const placeJSON = `jsonb_build_object(
    'place_id', l.place_id, 'kind', l.kind, 'name', l.name, 'address', l.address, 'radius_m', l.radius_m,
    'point', jsonb_build_array(round(ST_X(l.geom::geometry)::numeric, 6), round(ST_Y(l.geom::geometry)::numeric, 6)))`

// nearQuery is a checked "near a spot" request.
type nearQuery struct {
	lat, lng   float64
	radius     int
	categories []string
	limit      int
}

// parseNear checks a near-a-spot request's parameters.
func parseNear(q url.Values) (nearQuery, *badRequest) {
	n := nearQuery{radius: DefaultRadiusM}
	coordinate := func(name string, limit float64) (float64, *badRequest) {
		v, err := strconv.ParseFloat(q.Get(name), 64)
		if err != nil || math.IsNaN(v) || v < -limit || v > limit {
			return 0, &badRequest{CodeBadRequest, fmt.Sprintf("%s must be a number from %g to %g", name, -limit, limit)}
		}
		return v, nil
	}
	var bad *badRequest
	if n.lat, bad = coordinate("lat", 90); bad != nil {
		return n, bad
	}
	if n.lng, bad = coordinate("lng", 180); bad != nil {
		return n, bad
	}
	if r := q.Get("radius"); r != "" {
		radius, err := strconv.Atoi(r)
		if err != nil || radius < 1 || radius > MaxRadiusM {
			return n, &badRequest{CodeBadRequest, fmt.Sprintf("radius must be whole metres from 1 to %d", MaxRadiusM)}
		}
		n.radius = radius
	}
	if n.limit, bad = parseLimit(q); bad != nil {
		return n, bad
	}
	n.categories, bad = parseCategories(q)
	return n, bad
}

// near: GET /v1/near?lat=&lng=[&radius=m][&categories=a,b][&limit=n]. The live stories
// with a place within the radius (an area's distance is to its edge) or a segment passing
// within it, newest first, then nearest; each with its distance in metres.
func (s *server) near(w http.ResponseWriter, r *http.Request) {
	n, bad := parseNear(r.URL.Query())
	if bad != nil {
		writeError(w, s.log, http.StatusBadRequest, bad.code, bad.message)
		return
	}
	var categories any
	if n.categories != nil {
		categories = n.categories
	}
	ctx, cancel := context.WithTimeout(r.Context(), queryTimeout)
	defer cancel()
	rows, err := s.db.Query(ctx, `
WITH here AS (SELECT ST_SetSRID(ST_MakePoint($2, $1), 4326)::geography AS g),
`+livePlaces+`,
ls AS MATERIALIZED (SELECT * FROM read.live_stories_v1 WHERE $4::text[] IS NULL OR category = ANY($4)),
reach AS (
    SELECT s.story_id, greatest(ST_Distance(l.geom, here.g) - coalesce(l.radius_m, 0), 0) AS d
      FROM ls s, jsonb_to_recordset(s.places) AS p(place_id text, role text)
      JOIN lp l ON l.place_id = p.place_id, here
     WHERE ST_DWithin(l.geom, here.g, $3 + coalesce(l.radius_m, 0))
    UNION ALL
    SELECT s.story_id, ST_Distance(s.segment::geography, here.g)
      FROM ls s, here WHERE s.segment IS NOT NULL AND ST_DWithin(s.segment::geography, here.g, $3)),
hit AS (SELECT story_id, min(d) AS d FROM reach GROUP BY story_id)
SELECT `+storyJSON+` || jsonb_build_object('distance_m', round(h.d))
  FROM hit h JOIN ls s USING (story_id)
 ORDER BY s.last_updated DESC, h.d, s.story_id DESC
 LIMIT $5`, n.lat, n.lng, n.radius, categories, n.limit)
	if err != nil {
		s.unavailable(w, r, fmt.Errorf("near query: %w", err))
		return
	}
	list, err := collectJSON(rows)
	if err != nil {
		s.unavailable(w, r, fmt.Errorf("near rows: %w", err))
		return
	}
	writeJSON(w, s.log, http.StatusOK, map[string]any{"stories": list})
}

// placeDetail: GET /v1/places/{id}. A live place and its live stories, newest first (at
// most MaxPageSize; `live_stories` counts them all), in one query: one moment of the read
// model, so the place and its stories always agree.
func (s *server) placeDetail(w http.ResponseWriter, r *http.Request) {
	ctx, cancel := context.WithTimeout(r.Context(), queryTimeout)
	defer cancel()
	var place, list json.RawMessage
	err := s.db.QueryRow(ctx, `WITH `+livePlaces+`,
ls AS MATERIALIZED (
    SELECT * FROM read.live_stories_v1 WHERE places @> jsonb_build_array(jsonb_build_object('place_id', $1::text)))
SELECT `+placeJSON+` || jsonb_build_object('live_stories', l.live_stories),
       coalesce((SELECT jsonb_agg(story ORDER BY last_updated DESC, story_id DESC)
                   FROM (SELECT `+storyJSON+` AS story, s.last_updated, s.story_id FROM ls s
                          ORDER BY s.last_updated DESC, s.story_id DESC LIMIT $2) x), '[]'::jsonb)
  FROM lp l WHERE l.place_id = $1`, r.PathValue("id"), MaxPageSize).Scan(&place, &list)
	if errors.Is(err, pgx.ErrNoRows) {
		writeError(w, s.log, http.StatusNotFound, CodeNotFound, "no live place with that id")
		return
	}
	if err != nil {
		s.unavailable(w, r, fmt.Errorf("place query: %w", err))
		return
	}
	writeJSON(w, s.log, http.StatusOK, map[string]any{"place": place, "stories": list})
}

// storyDetail: GET /v1/stories/{id}. A live story with its places, sources and history
// (its recorded changes, oldest first).
func (s *server) storyDetail(w http.ResponseWriter, r *http.Request) {
	id, err := strconv.ParseInt(r.PathValue("id"), 10, 64)
	if err != nil || id < 1 {
		writeError(w, s.log, http.StatusBadRequest, CodeBadRequest, "a story id is a positive whole number")
		return
	}
	ctx, cancel := context.WithTimeout(r.Context(), queryTimeout)
	defer cancel()
	var story, history json.RawMessage
	err = s.db.QueryRow(ctx, `WITH `+livePlaces+`
SELECT `+storyJSON+`,
       coalesce((SELECT jsonb_agg(jsonb_build_object('kind', c.kind, 'at', c.changed_at) ORDER BY c.changed_at, c.change_id)
                   FROM read.story_changes_v1 c WHERE c.story_id = s.story_id), '[]'::jsonb)
  FROM read.live_stories_v1 s WHERE s.story_id = $1`, id).Scan(&story, &history)
	if errors.Is(err, pgx.ErrNoRows) {
		writeError(w, s.log, http.StatusNotFound, CodeNotFound, "no live story with that id")
		return
	}
	if err != nil {
		s.unavailable(w, r, fmt.Errorf("story query: %w", err))
		return
	}
	writeJSON(w, s.log, http.StatusOK, map[string]any{"story": story, "history": history})
}

// parseLimit reads the optional page size (DefaultPageSize without one).
func parseLimit(q url.Values) (int, *badRequest) {
	l := q.Get("limit")
	if l == "" {
		return DefaultPageSize, nil
	}
	limit, err := strconv.Atoi(l)
	if err != nil || limit < 1 || limit > MaxPageSize {
		return 0, &badRequest{CodeBadRequest, fmt.Sprintf("limit must be from 1 to %d", MaxPageSize)}
	}
	return limit, nil
}

// collectJSON reads rows of one JSON column into a list (empty, never null).
func collectJSON(rows pgx.Rows) ([]json.RawMessage, error) {
	defer rows.Close()
	list := []json.RawMessage{}
	for rows.Next() {
		var item json.RawMessage
		if err := rows.Scan(&item); err != nil {
			return nil, err
		}
		list = append(list, item)
	}
	return list, rows.Err()
}
