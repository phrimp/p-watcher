// Slice 3.3 (implementation plan, stage 3): place detail and story detail, on the real
// read-model snapshot (corpus/snapshots/read-20261113). Expected stories were read by hand
// from the snapshot.
package api_test

import (
	"fmt"
	"net/url"
	"strings"
	"testing"
	"time"

	"observe/server/internal/testdb"
)

// serverAt is the server on the snapshot as the read views showed it at `asOf`.
func serverAt(t *testing.T, asOf time.Time) string {
	t.Helper()
	d := testdb.New(t)
	d.LoadSnapshotAt(t, snapshot, asOf)
	srv, _ := serverOn(t, d.ServerURL(t))
	return srv.URL
}

var capture = time.Date(2026, 11, 13, 2, 24, 48, 0, time.UTC)

// field is m[key] as a T, or the test fails (not a panic) saying what was there.
func field[T any](t *testing.T, m map[string]any, key string) T {
	t.Helper()
	v, ok := m[key].(T)
	if !ok {
		t.Fatalf("%s: %T %v in %v", key, m[key], m[key], m)
	}
	return v
}

func objects(t *testing.T, list []any) []map[string]any {
	t.Helper()
	out := make([]map[string]any, len(list))
	for i, item := range list {
		o, ok := item.(map[string]any)
		if !ok {
			t.Fatalf("not an object: %v", item)
		}
		out[i] = o
	}
	return out
}

// okBody is a 200 answer's body, or the test fails.
func okBody(t *testing.T, url string) map[string]any {
	t.Helper()
	resp, body := get(t, "GET", url, nil)
	if resp.StatusCode != 200 {
		t.Fatalf("%s: %d %v", url, resp.StatusCode, body)
	}
	return body
}

func stories(t *testing.T, body map[string]any) []map[string]any {
	t.Helper()
	return objects(t, field[[]any](t, body, "stories"))
}

func ids(list []map[string]any) string {
	var out []string
	for _, s := range list {
		out = append(out, fmt.Sprint(s["story_id"]))
	}
	return strings.Join(out, " ")
}

func TestAPlaceGivesAllItsLiveStoriesWithSources(t *testing.T) {
	base := serverAt(t, capture)
	body := okBody(t, base+"/v1/places/places:ChIJ13L4cyMvdTERwD4OQFnGwCE")
	place := field[map[string]any](t, body, "place")
	point := field[[]any](t, place, "point")
	if place["name"] != "Ga Metro Bến Thành" || place["kind"] != "point" || place["live_stories"] != float64(1) ||
		fmt.Sprintf("%.4f,%.4f", point[0], point[1]) != "106.6968,10.7703" {
		t.Errorf("place %v", place)
	}
	list := stories(t, body)
	if ids(list) != "223" {
		t.Fatalf("stories %s", ids(list))
	}
	links := objects(t, field[[]any](t, list[0], "links"))
	if len(links) == 0 {
		t.Fatal("no sources")
	}
	for _, link := range links {
		if u, _ := link["url"].(string); !strings.HasPrefix(u, "https://") {
			t.Errorf("link %v", link)
		}
	}

	// An area, by its id with a space in it.
	body = okBody(t, base+"/v1/places/"+url.PathEscape("area:xuan hoa"))
	if ids(stories(t, body)) != "182" || field[map[string]any](t, body, "place")["radius_m"] != float64(1500) {
		t.Errorf("Xuân Hòa %v", body)
	}
	// A place with no live story is not found.
	resp, body := get(t, "GET", base+"/v1/places/places:no-such-place", nil)
	if resp.StatusCode != 404 || code(body) != "not_found" {
		t.Errorf("unknown place: %d %v", resp.StatusCode, body)
	}
}

func TestAStoryGivesItsPlacesSourcesAndHistory(t *testing.T) {
	base := serverAt(t, capture)
	body := okBody(t, base+"/v1/stories/223")
	story := field[map[string]any](t, body, "story")
	places := objects(t, field[[]any](t, story, "places"))
	if story["state"] != "resolving" || len(places) != 1 || places[0]["role"] != "site" ||
		places[0]["name"] != "Ga Metro Bến Thành" {
		t.Errorf("story %v", story)
	}
	if len(field[[]any](t, story, "links")) == 0 || story["segment"] != nil {
		t.Errorf("story links / segment %v", story)
	}
	history := objects(t, field[[]any](t, body, "history"))
	if len(history) == 0 || history[0]["kind"] != "new" {
		t.Errorf("history %v", history)
	}

	// The river bank's story has its segment as a GeoJSON line.
	story = field[map[string]any](t, okBody(t, base+"/v1/stories/123"), "story")
	if segment := field[map[string]any](t, story, "segment"); segment["type"] != "LineString" {
		t.Errorf("story 123 segment %v", segment)
	}

	// An Phú's story 72 expired before capture: not found. Not a positive number: bad.
	resp, b := get(t, "GET", base+"/v1/stories/72", nil)
	if resp.StatusCode != 404 || code(b) != "not_found" {
		t.Errorf("expired story: %d %v", resp.StatusCode, b)
	}
	for _, id := range []string{"abc", "0", "-3"} {
		resp, b := get(t, "GET", base+"/v1/stories/"+id, nil)
		if resp.StatusCode != 400 || code(b) != "bad_request" {
			t.Errorf("story id %s: %d %v", id, resp.StatusCode, b)
		}
	}
}

func TestOtherMethodsAreRefused(t *testing.T) {
	base := serverAt(t, capture)
	for _, path := range []string{"/v1/map", "/v1/places/area:x", "/v1/stories/1"} {
		resp, body := get(t, "POST", base+path, nil)
		if resp.StatusCode != 405 || code(body) != "bad_request" {
			t.Errorf("POST %s: %d %v", path, resp.StatusCode, body)
		}
	}
}

// "Near a spot" was dropped (the map already shows every story in view): no such path.
func TestNearASpotIsGone(t *testing.T) {
	base := serverAt(t, capture)
	resp, body := get(t, "GET", base+"/v1/near?lat=10.77034&lng=106.69679", nil)
	if resp.StatusCode != 404 || code(body) != "not_found" {
		t.Errorf("GET /v1/near: %d %v", resp.StatusCode, body)
	}
}
