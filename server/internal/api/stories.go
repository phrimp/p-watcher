package api

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"strconv"

	"github.com/jackc/pgx/v5"
)

// Page sizes (system spec, "Limits").
const (
	// MaxPageSize: the most stories in one answer; DefaultPageSize without a limit.
	MaxPageSize     = 100
	DefaultPageSize = 50
)

// livePlaces: the live places once per query (the view works out every live story).
const livePlaces = `lp AS MATERIALIZED (SELECT * FROM read.live_places_v1)`

// storyJSON: a live story (s, a row of read.live_stories_v1) as clients get it, with its
// category as a full id and its group, its places' names and points (from lp), its segment
// as GeoJSON and its sources.
var storyJSON = `jsonb_build_object(
    'story_id', s.story_id, 'category', ` + fullCategory("s.category") + `,
    'group', ` + groupOf(fullCategory("s.category")) + `, 'state', s.state,
    'summary', s.summary,
    'first_seen', s.first_seen, 'last_updated', s.last_updated, 'expires_at', s.expires_at,
    'sources', s.sources, 'official', s.official, 'spread', s.spread,
    'places', coalesce((SELECT jsonb_agg(` + placeJSON + ` || jsonb_build_object('role', p.role)
                                         ORDER BY p.place_id, p.role)
                          FROM jsonb_to_recordset(s.places) AS p(place_id text, role text)
                          JOIN lp l ON l.place_id = p.place_id), '[]'::jsonb),
    'segment', ST_AsGeoJSON(s.segment, 6)::jsonb,
    'links', coalesce(s.links, '[]'::jsonb))`

// placeJSON: a live place (l) as clients get it.
var placeJSON = `jsonb_build_object(
    'place_id', l.place_id, 'kind', l.kind, 'name', l.name, 'address', l.address, 'radius_m', l.radius_m,
    'point', jsonb_build_array(round(ST_X(l.geom::geometry)::numeric, 6), round(ST_Y(l.geom::geometry)::numeric, 6)))`

// placeDetail: GET /v1/places/{id}[?groups=a,b]. A live place and its live stories of the
// groups asked for (news without `groups`), newest first (at most MaxPageSize;
// `live_stories` counts them all), in one query: one moment of the read model, so the
// place and its stories always agree. A place with none of them is not found.
func (s *server) placeDetail(w http.ResponseWriter, r *http.Request) {
	ctx, cancel := context.WithTimeout(r.Context(), queryTimeout)
	defer cancel()
	sel, bad, err := s.parseSelection(ctx, r.URL.Query(), false)
	if err != nil {
		s.unavailable(w, r, err)
		return
	}
	if bad != nil {
		writeError(w, s.log, http.StatusBadRequest, bad.code, bad.message)
		return
	}
	groups, categories := sel.params()
	var place, list json.RawMessage
	err = s.db.QueryRow(ctx, `WITH `+livePlaces+`,
ls AS MATERIALIZED (
    SELECT * FROM read.live_stories_v1
     WHERE places @> jsonb_build_array(jsonb_build_object('place_id', $1::text))
       AND `+selected(fullCategory("category"), "$3", "$4")+`)
SELECT `+placeJSON+` || jsonb_build_object('live_stories', (SELECT count(*) FROM ls)),
       coalesce((SELECT jsonb_agg(story ORDER BY last_updated DESC, story_id DESC)
                   FROM (SELECT `+storyJSON+` AS story, s.last_updated, s.story_id FROM ls s
                          ORDER BY s.last_updated DESC, s.story_id DESC LIMIT $2) x), '[]'::jsonb)
  FROM lp l WHERE l.place_id = $1 AND EXISTS (SELECT 1 FROM ls)`,
		r.PathValue("id"), MaxPageSize, groups, categories).Scan(&place, &list)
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

// storyDetail: GET /v1/stories/{id}. A live story of a published group (any of them: no
// `groups` here), with its places, sources and history (its recorded changes, oldest
// first). A story of another group (`flagged`, which the pipeline never publishes) is not
// found, as a defence.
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
  FROM read.live_stories_v1 s
 WHERE s.story_id = $1 AND `+groupOf(fullCategory("s.category"))+` = ANY($2::text[])`,
		id, publishedGroups[:]).Scan(&story, &history)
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
