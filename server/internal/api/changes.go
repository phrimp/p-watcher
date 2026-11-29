package api

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"math"
	"net/http"
	"strconv"
	"strings"
	"time"
)

// Changes since (system spec, "Changes since"; docs/specs/server-go.md).
const (
	// gapTimeout: change ids come from a sequence, and a transaction holding a lower id
	// can commit after a higher one is read, so the cursor stops at a gap in the ids
	// (changes past it are still given; giving them again is harmless). A gap whose next
	// change is older than this is taken as a rolled-back insert, and passed.
	gapTimeout = 10 * time.Minute
	// changesKept: the read view keeps 7 days of changes; a cursor issued longer ago than
	// this (with an hour's margin) can't be followed, and the client reloads.
	changesKept = 7*24*time.Hour - time.Hour
	// cursorSkew: a cursor issued later than this past the server's clock is forged.
	cursorSkew = 5 * time.Minute
)

// changeCursor is where a client's sync stands: the last change id it has, and when the
// cursor was issued (to tell a cursor past the kept changes).
type changeCursor struct {
	changeID int64
	issued   time.Time
}

// String is the cursor as clients get it: base64url of "c1:<change id>:<unix seconds>".
func (c changeCursor) String() string {
	return base64.RawURLEncoding.EncodeToString([]byte(fmt.Sprintf("c1:%d:%d", c.changeID, c.issued.Unix())))
}

// parseChangeCursor reads a cursor this server gave; anything else is the client's mistake.
func parseChangeCursor(s string, now time.Time) (changeCursor, *badRequest) {
	bad := &badRequest{CodeBadRequest, "cursor is not one this server gave"}
	raw, err := base64.RawURLEncoding.DecodeString(s)
	if err != nil {
		return changeCursor{}, bad
	}
	parts := strings.Split(string(raw), ":")
	if len(parts) != 3 || parts[0] != "c1" {
		return changeCursor{}, bad
	}
	id, err1 := strconv.ParseInt(parts[1], 10, 64)
	issued, err2 := strconv.ParseInt(parts[2], 10, 64)
	if err1 != nil || err2 != nil || id < 0 || issued < cursorFloor.Unix() || issued > now.Add(cursorSkew).Unix() {
		return changeCursor{}, bad
	}
	return changeCursor{changeID: id, issued: time.Unix(issued, 0).UTC()}, nil
}

// batchRow is a recorded change of the page: its id and time.
type batchRow struct {
	ID int64     `json:"id"`
	At time.Time `json:"at"`
}

// changesAnswer is the changes-since answer.
type changesAnswer struct {
	// Changes: each changed story once, oldest change first: `removed` when it is no
	// longer live, else `new` or `updated` with the story as it is now.
	Changes json.RawMessage `json:"changes"`
	// NextCursor: where to ask from next time.
	NextCursor string `json:"next_cursor"`
	// More: further changes wait; ask again with NextCursor.
	More bool `json:"more"`
	// Reset: the cursor is past the kept changes: reload, then follow NextCursor.
	Reset bool `json:"reset"`
}

// changes: GET /v1/changes[?cursor=c][&limit=n][&groups=a,b]. Without a cursor: where
// changes start now (no changes); a client takes it before it loads. With one: the stories
// changed after it, a page of `limit` recorded changes at a time; a story may come again
// (applying a change twice is harmless). Expiries aren't recorded changes: clients drop a
// story once its `expires_at` has passed. A story outside the groups asked for (news
// without `groups`) comes as `removed`: its group may have changed on a replay, and a
// client that doesn't hold it ignores the removal.
func (s *server) changes(w http.ResponseWriter, r *http.Request) {
	q := r.URL.Query()
	limit, bad := parseLimit(q)
	if bad != nil {
		writeError(w, s.log, http.StatusBadRequest, bad.code, bad.message)
		return
	}
	var cursor *changeCursor
	if raw := q.Get("cursor"); raw != "" {
		c, bad := parseChangeCursor(raw, time.Now())
		if bad != nil {
			writeError(w, s.log, http.StatusBadRequest, bad.code, bad.message)
			return
		}
		cursor = &c
	}
	after := int64(math.MaxInt64) // no cursor: no changes, only where they start
	if cursor != nil {
		after = cursor.changeID
	}
	ctx, cancel := context.WithTimeout(r.Context(), queryTimeout)
	defer cancel()
	sel, bad, err := s.parseSelection(ctx, q, false)
	if err != nil {
		s.unavailable(w, r, err)
		return
	}
	if bad != nil {
		writeError(w, s.log, http.StatusBadRequest, bad.code, bad.message)
		return
	}
	groups, _ := sel.params()
	var (
		highest, settled *int64
		now              time.Time
		batch            []batchRow
		changes          json.RawMessage
	)
	err = s.db.QueryRow(ctx, `
WITH `+livePlaces+`,
visible AS MATERIALIZED (
    SELECT change_id, story_id, kind, changed_at FROM read.story_changes_v1 WHERE change_id IS NOT NULL),
batch AS (SELECT * FROM visible WHERE change_id > $1 ORDER BY change_id LIMIT $2),
per_story AS (SELECT story_id, bool_or(kind = 'new') AS is_new, max(change_id) AS last FROM batch GROUP BY story_id),
ls AS MATERIALIZED (SELECT * FROM read.live_stories_v1 WHERE story_id IN (SELECT story_id FROM per_story))
SELECT (SELECT max(change_id) FROM visible),
       (SELECT max(change_id) FROM visible WHERE changed_at <= now() - make_interval(secs => $3)), now(),
       coalesce((SELECT jsonb_agg(jsonb_build_object('id', change_id, 'at', changed_at) ORDER BY change_id) FROM batch),
                '[]'::jsonb),
       coalesce((SELECT jsonb_agg(jsonb_build_object(
                     'story_id', p.story_id,
                     'kind', CASE WHEN s.story_id IS NULL THEN 'removed' WHEN p.is_new THEN 'new' ELSE 'updated' END,
                     'story', CASE WHEN s.story_id IS NULL THEN NULL ELSE `+storyJSON+` END)
                   ORDER BY p.last)
                   FROM per_story p
                   LEFT JOIN ls s ON s.story_id = p.story_id
                        AND `+groupOf(fullCategory("s.category"))+` = ANY($4::text[])), '[]'::jsonb)`,
		after, limit, gapTimeout.Seconds(), groups).Scan(&highest, &settled, &now, &batch, &changes)
	if err != nil {
		s.unavailable(w, r, fmt.Errorf("changes query: %w", err))
		return
	}
	// Where a new or reset client starts: the last change past any gap still open (it may
	// be given again, which is harmless), so a change committing late isn't skipped.
	start := changeCursor{issued: now}
	if settled != nil {
		start.changeID = *settled
	}
	var top int64
	if highest != nil {
		top = *highest
	}
	switch {
	case cursor == nil:
		writeJSON(w, s.log, http.StatusOK, changesAnswer{Changes: json.RawMessage("[]"), NextCursor: start.String()})
		return
	case cursor.issued.Before(now.Add(-changesKept)) || cursor.changeID > top:
		// Changes after this cursor may be gone from the kept week; or the cursor is ahead
		// of every change (the database was restored): either way, reload.
		writeJSON(w, s.log, http.StatusOK, changesAnswer{Changes: json.RawMessage("[]"), NextCursor: start.String(),
			Reset: true})
		return
	}
	// The cursor moves over the batch's ids while they follow on, and over a gap only once
	// the change after it is older than gapTimeout.
	next := changeCursor{changeID: cursor.changeID, issued: now}
	held := false
	for _, row := range batch {
		if row.ID != next.changeID+1 && row.At.After(now.Add(-gapTimeout)) {
			held = true
			break
		}
		next.changeID = row.ID
	}
	// Held at a gap: no more pages now (they would give the same changes); the next poll
	// tries again.
	more := !held && next.changeID < top
	writeJSON(w, s.log, http.StatusOK, changesAnswer{Changes: changes, NextCursor: next.String(), More: more})
}
