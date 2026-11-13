// Slice 3.5 (implementation plan, stage 3): changes since. On the real read-model snapshot
// (corpus/snapshots/read-20261113): a client that loads the whole city a day before the
// capture, then replays the day's changes (and drops what expired), holds what a fresh load
// at the capture gives.
package api_test

import (
	"context"
	"encoding/base64"
	"fmt"
	"math"
	"net/url"
	"reflect"
	"testing"
	"time"

	"observe/server/internal/testdb"
)

// clientStory is what a client keeps of a story.
type clientStory struct {
	Category, State, Summary, LastUpdated, ExpiresAt string
}

func keep(s map[string]any) clientStory {
	str := func(k string) string { v, _ := s[k].(string); return v } // absent: "", caught by the comparison
	return clientStory{str("category"), str("state"), str("summary"), str("last_updated"), str("expires_at")}
}

func storyID(t *testing.T, s map[string]any) int64 {
	t.Helper()
	return int64(field[float64](t, s, "story_id"))
}

// freshLoad is a client loading the whole city: the city feed, and the map over the city
// (106.35–107.15 × 10.35–11.15) in tiles of 0.15° (about 270 km², under the clustering
// size), a place's full list when its short list was cut.
func freshLoad(t *testing.T, base string) map[int64]clientStory {
	t.Helper()
	state := map[int64]clientStory{}
	cursor := ""
	for {
		u := base + "/v1/feed?limit=100"
		if cursor != "" {
			u += "&cursor=" + url.QueryEscape(cursor)
		}
		body := okBody(t, u)
		for _, s := range stories(t, body) {
			state[storyID(t, s)] = keep(s)
		}
		if cursor, _ = body["next_cursor"].(string); cursor == "" { // null: the last page
			break
		}
	}
	const step = 0.15
	for i := 0; i < int(math.Ceil(0.8/step)); i++ {
		for j := 0; j < int(math.Ceil(0.8/step)); j++ {
			west, south := 106.35+float64(i)*step, 10.35+float64(j)*step
			bbox := fmt.Sprintf("%.4f,%.4f,%.4f,%.4f", west, south, west+step, south+step)
			body := okBody(t, base+"/v1/map?bbox="+bbox)
			if body["mode"] != "places" {
				t.Fatalf("tile %s: %v", bbox, body["mode"])
			}
			for _, f := range features(t, body) {
				p := props(f)
				switch p["type"] {
				case "place":
					list := objects(t, field[[]any](t, p, "stories"))
					if int(field[float64](t, p, "story_count")) > len(list) {
						list = stories(t, okBody(t, base+"/v1/places/"+url.PathEscape(p["place_id"].(string))))
					}
					for _, s := range list {
						state[storyID(t, s)] = keep(s)
					}
				case "segment":
					state[storyID(t, p)] = keep(p)
				}
			}
		}
	}
	return state
}

// changesSince replays the changes after `cursor` onto `state`, a page of `limit` at a
// time, and returns the new cursor and the kinds of change it saw.
func changesSince(t *testing.T, base, cursor string, limit int, state map[int64]clientStory) (string, map[string]int) {
	t.Helper()
	kinds := map[string]int{}
	for pages := 0; ; pages++ {
		body := okBody(t, fmt.Sprintf("%s/v1/changes?limit=%d&cursor=%s", base, limit, url.QueryEscape(cursor)))
		if body["reset"] != false {
			t.Fatalf("reset: %v", body)
		}
		for _, c := range objects(t, field[[]any](t, body, "changes")) {
			id := storyID(t, c)
			kinds[fmt.Sprint(c["kind"])]++
			switch c["kind"] {
			case "removed":
				delete(state, id)
			case "new", "updated":
				state[id] = keep(field[map[string]any](t, c, "story"))
			default:
				t.Fatalf("change %v", c)
			}
		}
		cursor = field[string](t, body, "next_cursor")
		if body["more"] != true {
			return cursor, kinds
		}
		if pages > 100 {
			t.Fatal("the changes never end")
		}
	}
}

// expire drops the stories whose expiry has passed: the client's part (expiries aren't
// recorded changes).
func expire(t *testing.T, state map[int64]clientStory, now time.Time) {
	t.Helper()
	for id, s := range state {
		at, err := time.Parse(time.RFC3339, s.ExpiresAt)
		if err != nil {
			t.Fatalf("story %d expires_at %q: %v", id, s.ExpiresAt, err)
		}
		if !at.After(now) {
			delete(state, id)
		}
	}
}

func TestReplayingADayOfChangesGivesWhatAFreshLoadGives(t *testing.T) {
	d := testdb.New(t)
	d.LoadSnapshotAt(t, snapshot, capture.Add(-24*time.Hour))
	srv, _ := serverOn(t, d.ServerURL(t))
	base := srv.URL

	// The day before: a fresh load, and where changes start.
	start := okBody(t, base+"/v1/changes")
	if len(field[[]any](t, start, "changes")) != 0 || start["reset"] != false {
		t.Fatalf("a first call gives only a cursor: %v", start)
	}
	client := freshLoad(t, base)
	dayBefore := map[int64]clientStory{}
	for id, st := range client {
		dayBefore[id] = st
	}

	// During the day, besides the real changes, one scenario update (the snapshot's
	// stories hold their end-of-day rows, so without it no live story's content would
	// differ): Xuân Hòa's land story (182), live both days, confirmed by one more source.
	if _, err := d.Admin.Exec(context.Background(), `
		UPDATE pipeline.stories SET state = 'confirmed', sources = sources + 1, official = true WHERE id = 182;
		INSERT INTO pipeline.story_changes (story_id, kind, changed_at) VALUES (182, 'updated', now() + interval '12 hours')`,
	); err != nil {
		t.Fatal(err)
	}

	// A day passes: the views now read as at the capture.
	d.Advance(t, 24*time.Hour)
	_, kinds := changesSince(t, base, field[string](t, start, "next_cursor"), 5, client)
	if kinds["new"] == 0 || kinds["updated"] == 0 {
		t.Errorf("the day's changes: %v, want new and updated", kinds)
	}
	if got := client[182]; got.State != "confirmed" {
		t.Errorf("story 182 after the replay: %+v", got)
	}
	expiredBy := time.Now()
	expire(t, client, expiredBy)

	fresh := freshLoad(t, base)
	// A story expiring while the fresh load ran is in one and not the other: set aside.
	loaded := time.Now()
	for _, state := range []map[int64]clientStory{client, fresh} {
		for id, s := range state {
			if at, err := time.Parse(time.RFC3339, s.ExpiresAt); err == nil && at.After(expiredBy) && !at.After(loaded) {
				delete(state, id)
			}
		}
	}
	// The day changed the city: else the replay would prove nothing.
	if len(fresh) == 0 || reflect.DeepEqual(fresh, dayBefore) {
		t.Fatalf("no change over the day (%d stories)", len(fresh))
	}
	for id, want := range fresh {
		if got, ok := client[id]; !ok {
			t.Errorf("story %d missing after the replay", id)
		} else if got != want {
			t.Errorf("story %d: replayed %+v, fresh %+v", id, got, want)
		}
	}
	for id := range client {
		if _, ok := fresh[id]; !ok {
			t.Errorf("story %d kept after the replay, gone from a fresh load", id)
		}
	}
	t.Logf("%d stories the day before, %d at the capture", len(dayBefore), len(fresh))
}

func TestTheCursorWaitsAtAGapInTheChangeIDs(t *testing.T) {
	d := testdb.New(t)
	d.LoadSnapshot(t, snapshot)
	srv, _ := serverOn(t, d.ServerURL(t))
	ctx := context.Background()
	var top int64
	if err := d.Admin.QueryRow(ctx, `SELECT max(id) FROM pipeline.story_changes`).Scan(&top); err != nil {
		t.Fatal(err)
	}
	// A client synced to the last change (the snapshot's are older than the gap timeout).
	cursor := field[string](t, okBody(t, srv.URL+"/v1/changes"), "next_cursor")

	// The metro exits' story (223) updated by a write that committed first, while the
	// write holding the id before it hasn't committed yet: a gap.
	insert := `INSERT INTO pipeline.story_changes (id, story_id, kind, changed_at) VALUES ($1, $2, 'updated', now())`
	if _, err := d.Admin.Exec(ctx, insert, top+2, 223); err != nil {
		t.Fatal(err)
	}
	body := okBody(t, srv.URL+"/v1/changes?cursor="+url.QueryEscape(cursor))
	changes := objects(t, field[[]any](t, body, "changes"))
	if len(changes) != 1 || storyID(t, changes[0]) != 223 || body["more"] != false {
		t.Fatalf("past the gap: %v", body)
	}
	// Given, but the cursor stays before the gap: the late write is still to come.
	held := field[string](t, body, "next_cursor")
	if _, err := d.Admin.Exec(ctx, insert, top+1, 182); err != nil {
		t.Fatal(err)
	}
	body = okBody(t, srv.URL+"/v1/changes?cursor="+url.QueryEscape(held))
	if got := ids(objects(t, field[[]any](t, body, "changes"))); got != "182 223" {
		t.Fatalf("after the late write: %s", got)
	}
	after := field[string](t, body, "next_cursor")
	if n := len(field[[]any](t, okBody(t, srv.URL+"/v1/changes?cursor="+url.QueryEscape(after)), "changes")); n != 0 {
		t.Errorf("given again after the gap closed: %d", n)
	}

	// A gap that never closes (a rolled-back write): passed once the change after it is
	// ten minutes old.
	if _, err := d.Admin.Exec(ctx, insert, top+4, 223); err != nil {
		t.Fatal(err)
	}
	body = okBody(t, srv.URL+"/v1/changes?cursor="+url.QueryEscape(after))
	stuck := field[string](t, body, "next_cursor")
	d.Advance(t, 11*time.Minute)
	body = okBody(t, srv.URL+"/v1/changes?cursor="+url.QueryEscape(stuck))
	passed := field[string](t, body, "next_cursor")
	if n := len(field[[]any](t, okBody(t, srv.URL+"/v1/changes?cursor="+url.QueryEscape(passed)), "changes")); n != 0 {
		t.Errorf("still held at a gap ten minutes old: %d", n)
	}
}

func TestACursorAheadOfEveryChangeIsReset(t *testing.T) {
	base := serverAt(t, capture)
	ahead := base64.RawURLEncoding.EncodeToString([]byte(fmt.Sprintf("c1:999999:%d", time.Now().Unix())))
	if body := okBody(t, base+"/v1/changes?cursor="+ahead); body["reset"] != true {
		t.Errorf("a cursor past every change: %v", body)
	}
}

func TestAnOldOrForgedCursor(t *testing.T) {
	base := serverAt(t, capture)
	// Issued 8 days ago: past the 7 days of changes kept, the client reloads.
	old := base64.RawURLEncoding.EncodeToString([]byte(fmt.Sprintf("c1:5:%d", time.Now().Add(-8*24*time.Hour).Unix())))
	body := okBody(t, base+"/v1/changes?cursor="+old)
	if body["reset"] != true || len(field[[]any](t, body, "changes")) != 0 || field[string](t, body, "next_cursor") == "" {
		t.Errorf("an old cursor: %v", body)
	}
	for _, cursor := range []string{"nonsense", "djE6MTox", base64.RawURLEncoding.EncodeToString([]byte("c1:-4:1794536000")),
		base64.RawURLEncoding.EncodeToString([]byte(fmt.Sprintf("c1:5:%d", time.Now().Add(time.Hour).Unix())))} {
		resp, b := get(t, "GET", base+"/v1/changes?cursor="+url.QueryEscape(cursor), nil)
		if resp.StatusCode != 400 || code(b) != "bad_request" {
			t.Errorf("cursor %q: %d %v", cursor, resp.StatusCode, b)
		}
	}
	for _, limit := range []string{"0", "101", "x"} {
		resp, b := get(t, "GET", base+"/v1/changes?limit="+limit, nil)
		if resp.StatusCode != 400 || code(b) != "bad_request" {
			t.Errorf("limit %s: %d %v", limit, resp.StatusCode, b)
		}
	}
}
