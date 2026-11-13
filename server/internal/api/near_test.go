// Slice 3.3 (implementation plan, stage 3): near a spot, place detail, story detail, on
// the real read-model snapshot (corpus/snapshots/read-20261113). Expected stories were read
// by hand from the snapshot. An Phú's two stories had expired at capture, so that test
// loads the snapshot as of 2026-11-10 12:00 UTC, when both were live (their rows didn't
// change after). Hàng Xanh, the plan's other spot, has no story in the soak (no item placed
// there), so the second spot is the Bến Thành metro station.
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

func TestNearAnPhuGivesItsStoriesNewestFirst(t *testing.T) {
	base := serverAt(t, time.Date(2026, 11, 10, 12, 0, 0, 0, time.UTC))
	// Nút giao thông An Phú, with the largest radius: only its two stories within 2 km.
	list := stories(t, okBody(t, base+"/v1/near?lat=10.79231&lng=106.75201&radius=2000"))
	// 116: the N1.1 ramp's progress (2026-11-09); 72: two spans left on N1.1 (2026-11-08).
	if got := ids(list); got != "116 72" {
		t.Fatalf("stories %s, want 116 72", got)
	}
	for _, s := range list {
		places := objects(t, field[[]any](t, s, "places"))
		if len(places) != 1 || places[0]["name"] != "Nút giao thông An Phú" || places[0]["role"] != "site" ||
			s["distance_m"] != float64(0) || s["category"] != "infrastructure" {
			t.Errorf("story %v: %v", s["story_id"], s)
		}
	}
}

func TestNearTheBenThanhMetroStationGivesThePlacesThatReachIt(t *testing.T) {
	base := serverAt(t, capture)
	// Default radius 500 m: the metro exits (223) at the station, Xuân Hòa (182) whose
	// 1.5 km area covers it, and Thủ Thiêm's roads (248) whose 1.5 km area ends 25 m from
	// the station. An area's distance is to its edge.
	near := base + "/v1/near?lat=10.77034&lng=106.69679"
	list := stories(t, okBody(t, near))
	if got := ids(list); got != "248 223 182" {
		t.Fatalf("stories %s, want 248 223 182 (newest first)", got)
	}
	if d := fmt.Sprint(list[0]["distance_m"], list[1]["distance_m"], list[2]["distance_m"]); d != "25 0 0" {
		t.Errorf("distances %s", d)
	}
	// Within 20 m: Thủ Thiêm's edge (25 m away) is out.
	if got := ids(stories(t, okBody(t, near+"&radius=20"))); got != "223 182" {
		t.Errorf("20 m: %s, want 223 182", got)
	}
	// All three are infrastructure: kept by that category, none by notice.
	if got := ids(stories(t, okBody(t, near+"&categories=notice,infrastructure"))); got != "248 223 182" {
		t.Errorf("infrastructure: %s", got)
	}
	if got := ids(stories(t, okBody(t, near+"&categories=notice"))); got != "" {
		t.Errorf("notices: %s, want none", got)
	}
	if got := ids(stories(t, okBody(t, near+"&limit=1"))); got != "248" {
		t.Errorf("limit 1: %s", got)
	}
}

func TestNearASegmentReachesItsStoryBetweenItsEnds(t *testing.T) {
	base := serverAt(t, capture)
	// Halfway along the river bank (story 123, Bến Bạch Đằng → Bến Nhà Rồng, 650 m long):
	// both ends are about 325 m away, past a 200 m radius; the line itself passes here.
	// Thủ Thiêm's area (248) reaches here too.
	list := stories(t, okBody(t, base+"/v1/near?lat=10.77119&lng=106.706745&radius=200"))
	if got := ids(list); got != "248 123" {
		t.Fatalf("stories %s, want 248 123", got)
	}
	if list[1]["distance_m"] != float64(0) {
		t.Errorf("the segment's distance %v", list[1]["distance_m"])
	}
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

func TestBadNearQueriesAndOtherMethodsAreRefused(t *testing.T) {
	base := serverAt(t, capture)
	for _, query := range []string{
		"", "lat=10.77", "lng=106.69", "lat=x&lng=106.69", "lat=95&lng=106.69", "lat=10.77&lng=190",
		"lat=10.77&lng=106.69&radius=2001", "lat=10.77&lng=106.69&radius=0", "lat=10.77&lng=106.69&limit=101",
		"lat=10.77&lng=106.69&limit=0", "lat=10.77&lng=106.69&categories=gossip",
	} {
		resp, body := get(t, "GET", base+"/v1/near?"+query, nil)
		if resp.StatusCode != 400 || code(body) != "bad_request" {
			t.Errorf("%q: %d %v", query, resp.StatusCode, body)
		}
	}
	for _, path := range []string{"/v1/near", "/v1/map", "/v1/places/area:x", "/v1/stories/1"} {
		resp, body := get(t, "POST", base+path, nil)
		if resp.StatusCode != 405 || code(body) != "bad_request" {
			t.Errorf("POST %s: %d %v", path, resp.StatusCode, body)
		}
	}
}
