package api

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"time"
)

// cursorVersion starts every feed cursor, so its format can change without old cursors
// being misread.
const cursorVersion = "v1"

// feedCursor is where a feed page ended: the last story's update time and id (the feed's
// order, newest first). Clients get it opaque.
type feedCursor struct {
	lastUpdated time.Time
	storyID     int64
}

// cursorFloor and cursorCeiling bound a cursor's time: a story's update time is in this
// century, and anything outside is no cursor this server gave (and would overflow Postgres'
// timestamps, or pgx's encoding of them).
var (
	cursorFloor   = time.Date(2000, 1, 1, 0, 0, 0, 0, time.UTC)
	cursorCeiling = time.Date(2100, 1, 1, 0, 0, 0, 0, time.UTC)
)

// String is the cursor as clients get it: base64url of "v1:<unix micros>:<story id>".
func (c feedCursor) String() string {
	raw := fmt.Sprintf("%s:%d:%d", cursorVersion, c.lastUpdated.UnixMicro(), c.storyID)
	return base64.RawURLEncoding.EncodeToString([]byte(raw))
}

// parseCursor reads a cursor this server gave; anything else is the client's mistake.
func parseCursor(s string) (feedCursor, *badRequest) {
	bad := &badRequest{CodeBadRequest, "cursor is not one this server gave"}
	raw, err := base64.RawURLEncoding.DecodeString(s)
	if err != nil {
		return feedCursor{}, bad
	}
	parts := strings.Split(string(raw), ":")
	if len(parts) != 3 || parts[0] != cursorVersion {
		return feedCursor{}, bad
	}
	micros, err1 := strconv.ParseInt(parts[1], 10, 64)
	id, err2 := strconv.ParseInt(parts[2], 10, 64)
	if err1 != nil || err2 != nil || id < 1 ||
		micros < cursorFloor.UnixMicro() || micros >= cursorCeiling.UnixMicro() {
		return feedCursor{}, bad
	}
	return feedCursor{lastUpdated: time.UnixMicro(micros).UTC(), storyID: id}, nil
}

// feedQuery is a checked city-feed request.
type feedQuery struct {
	after *feedCursor
	limit int
}

// parseFeed checks a city-feed request's parameters (the selection's are checked by the
// handler, against the read model).
func parseFeed(q url.Values) (feedQuery, *badRequest) {
	var f feedQuery
	var bad *badRequest
	if f.limit, bad = parseLimit(q); bad != nil {
		return f, bad
	}
	if c := q.Get("cursor"); c != "" {
		cursor, bad := parseCursor(c)
		if bad != nil {
			return f, bad
		}
		f.after = &cursor
	}
	return f, nil
}

// feed: GET /v1/feed[?groups=a,b][&categories=g/a,g/b][&cursor=c][&limit=n]. The city feed
// (live stories with no site or segment) of the selection (news without one), newest first,
// a page at a time: `next_cursor` (null on the last page) gives the next. Paging is by position (update time and id), so each story
// comes once while the feed doesn't change; a story updated meanwhile moves to the top,
// which "changes since" (3.5) tells clients about.
func (s *server) feed(w http.ResponseWriter, r *http.Request) {
	f, bad := parseFeed(r.URL.Query())
	if bad != nil {
		writeError(w, s.log, http.StatusBadRequest, bad.code, bad.message)
		return
	}
	ctx, cancel := context.WithTimeout(r.Context(), queryTimeout)
	defer cancel()
	sel, bad, err := s.parseSelection(ctx, r.URL.Query(), true)
	if err != nil {
		s.unavailable(w, r, err)
		return
	}
	if bad != nil {
		writeError(w, s.log, http.StatusBadRequest, bad.code, bad.message)
		return
	}
	groups, categories := sel.params()
	var afterTime, afterID any
	if f.after != nil {
		afterTime, afterID = f.after.lastUpdated, f.after.storyID
	}
	rows, err := s.db.Query(ctx, `WITH `+livePlaces+`
SELECT `+storyJSON+`, s.last_updated, s.story_id
  FROM read.city_feed_v1 s
 WHERE `+selected(fullCategory("s.category"), "$1", "$5")+`
   AND ($2::timestamptz IS NULL OR (s.last_updated, s.story_id) < ($2::timestamptz, $3::bigint))
 ORDER BY s.last_updated DESC, s.story_id DESC
 LIMIT $4`, groups, afterTime, afterID, f.limit+1, categories)
	if err != nil {
		s.unavailable(w, r, fmt.Errorf("feed query: %w", err))
		return
	}
	defer rows.Close()
	list := []json.RawMessage{}
	var next *string
	var last feedCursor
	for rows.Next() {
		var story json.RawMessage
		var at time.Time
		var id int64
		if err := rows.Scan(&story, &at, &id); err != nil {
			s.unavailable(w, r, fmt.Errorf("feed row: %w", err))
			return
		}
		if len(list) == f.limit {
			// One more than the page: there is a next page, from the page's last story.
			cursor := last.String()
			next = &cursor
			break
		}
		list = append(list, story)
		last = feedCursor{lastUpdated: at, storyID: id}
	}
	if err := rows.Err(); err != nil {
		s.unavailable(w, r, fmt.Errorf("feed rows: %w", err))
		return
	}
	sel.mark(w)
	writeJSON(w, s.log, http.StatusOK, map[string]any{"stories": list, "next_cursor": next})
}

// hotAreasCollection is the hot areas' answer: GeoJSON, with the box asked about when
// one was given.
type hotAreasCollection struct {
	Type      string    `json:"type"`
	QueryBBox []float64 `json:"query_bbox,omitempty"`
	Features  []feature `json:"features"`
}

// hotAreas: GET /v1/hot[?bbox=w,s,e,n]. The hot and cooling cells (a GeoJSON polygon each,
// with heat, state and update time), hottest first; with a box, those touching it.
func (s *server) hotAreas(w http.ResponseWriter, r *http.Request) {
	out := hotAreasCollection{Type: "FeatureCollection", Features: []feature{}}
	var params [4]any // NULL: no box
	if raw := r.URL.Query().Get("bbox"); raw != "" {
		box, bad := parseBBox(raw)
		if bad != nil {
			writeError(w, s.log, http.StatusBadRequest, bad.code, bad.message)
			return
		}
		out.QueryBBox = box[:]
		for i, edge := range box {
			params[i] = edge
		}
	}
	ctx, cancel := context.WithTimeout(r.Context(), queryTimeout)
	defer cancel()
	rows, err := s.db.Query(ctx, `
SELECT ST_AsGeoJSON(h.cell, 6),
       jsonb_build_object('type', 'hot_area', 'heat', h.heat, 'state', h.state, 'updated_at', h.updated_at)
  FROM read.hot_areas_v1 h
 WHERE $1::float8 IS NULL OR ST_Intersects(h.cell, ST_MakeEnvelope($1, $2::float8, $3::float8, $4::float8, 4326))
 ORDER BY h.heat DESC, ST_XMin(h.cell), ST_YMin(h.cell)`, params[:]...)
	if err != nil {
		s.unavailable(w, r, fmt.Errorf("hot areas query: %w", err))
		return
	}
	defer rows.Close()
	for rows.Next() {
		var geometry, properties string
		if err := rows.Scan(&geometry, &properties); err != nil {
			s.unavailable(w, r, fmt.Errorf("hot areas row: %w", err))
			return
		}
		out.Features = append(out.Features, feature{Type: "Feature", Geometry: json.RawMessage(geometry),
			Properties: json.RawMessage(properties)})
	}
	if err := rows.Err(); err != nil {
		s.unavailable(w, r, fmt.Errorf("hot areas rows: %w", err))
		return
	}
	writeJSON(w, s.log, http.StatusOK, out)
}
