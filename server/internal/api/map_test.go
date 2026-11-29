// Slice 3.2 (implementation plan, stage 3): the map area. On the real read-model snapshot
// (corpus/snapshots/read-20261113), a central box returns its places with their stories and
// its segments, and a city-wide box returns grid clusters. Expected places were picked by
// hand from the snapshot's coordinates (the live places at capture, 2026-11-13 02:24 UTC).
package api_test

import (
	"fmt"
	"net/url"
	"sort"
	"strings"
	"testing"
	"time"

	"observe/server/internal/testdb"
)

// mapServer is the server on a fresh database with the snapshot, and the snapshot's shift
// (to turn a time at capture into the test's).
func mapServer(t *testing.T) (string, func(time.Time) time.Time) {
	t.Helper()
	d := testdb.New(t)
	manifest := d.LoadSnapshot(t, snapshot)
	shift := time.Since(manifest.CapturedAt)
	srv, _ := serverOn(t, d.ServerURL(t))
	return srv.URL, func(at time.Time) time.Time { return at.Add(shift) }
}

// Bến Thành and the Saigon river bank, District 1 (about 2.4 × 1.4 km).
const central = "106.690,10.765,106.712,10.778"

func features(t *testing.T, body map[string]any) []map[string]any {
	t.Helper()
	if body["type"] != "FeatureCollection" {
		t.Fatalf("not a FeatureCollection: %v", body)
	}
	raw, ok := body["features"].([]any)
	if !ok {
		t.Fatalf("no features list: %v", body)
	}
	out := make([]map[string]any, len(raw))
	for i, f := range raw {
		if out[i], ok = f.(map[string]any); !ok || out[i]["type"] != "Feature" {
			t.Fatalf("not a feature: %v", f)
		}
	}
	return out
}

func props(f map[string]any) map[string]any {
	p, _ := f["properties"].(map[string]any)
	return p
}

func placeIDs(fs []map[string]any) []string {
	var ids []string
	for _, f := range fs {
		if p := props(f); p["type"] == "place" {
			ids = append(ids, p["place_id"].(string))
		}
	}
	sort.Strings(ids)
	return ids
}

func storyIDs(place map[string]any) []float64 {
	var ids []float64
	for _, s := range props(place)["stories"].([]any) {
		ids = append(ids, s.(map[string]any)["story_id"].(float64))
	}
	return ids
}

func find(fs []map[string]any, key, value string) map[string]any {
	for _, f := range fs {
		if props(f)[key] == value {
			return f
		}
	}
	return nil
}

func TestACentralBoxGivesItsPlacesWithTheirStoriesAndItsSegments(t *testing.T) {
	base, _ := mapServer(t)
	resp, body := get(t, "GET", base+"/v1/map?bbox="+central, nil)
	if resp.StatusCode != 200 || body["mode"] != "places" || body["truncated"] != false {
		t.Fatalf("%d %v", resp.StatusCode, body)
	}
	if fmt.Sprint(body["query_bbox"]) != "[106.69 10.765 106.712 10.778]" {
		t.Errorf("query_bbox %v", body["query_bbox"])
	}
	fs := features(t, body)
	want := []string{
		"area:thu thiem",                     // Thủ Thiêm, its point inside the box
		"area:xuan hoa",                      // Xuân Hòa: its point is north of the box, its 1.5 km radius reaches in
		"places:ChIJ13L4cyMvdTERwD4OQFnGwCE", // Ga Metro Bến Thành
		"places:ChIJ5Tk4PUQvdTER3TPneEAaC-A", // Bến Bạch Đằng
		"places:ChIJ77JhEwAvdTERP-0ln6kNneo", // Cầu đi bộ vượt sông Sài Gòn
		"places:ChIJFTI64MIvdTERjmiEbXdrb00", // Bến Nhà Rồng
	}
	if got := placeIDs(fs); fmt.Sprint(got) != fmt.Sprint(want) {
		t.Errorf("places %v, want %v", got, want)
	}

	metro := find(fs, "place_id", "places:ChIJ13L4cyMvdTERwD4OQFnGwCE")
	p := props(metro)
	geom := metro["geometry"].(map[string]any)
	coords := geom["coordinates"].([]any)
	if geom["type"] != "Point" || fmt.Sprintf("%.4f,%.4f", coords[0], coords[1]) != "106.6968,10.7703" {
		t.Errorf("metro geometry %v", geom)
	}
	if p["name"] != "Ga Metro Bến Thành" || p["kind"] != "point" || p["story_count"] != float64(1) {
		t.Errorf("metro %v", p)
	}
	story := p["stories"].([]any)[0].(map[string]any)
	if story["story_id"] != float64(223) || story["category"] != "news/infrastructure" || story["state"] != "resolving" {
		t.Errorf("metro story %v", story)
	}
	if s, _ := story["summary"].(string); len(s) < 20 {
		t.Errorf("metro story summary %q", s)
	}
	// Every time in UTC.
	if at, _ := story["last_updated"].(string); !strings.HasSuffix(at, "+00:00") && !strings.HasSuffix(at, "Z") {
		t.Errorf("metro story time %q", at)
	}
	if p := props(find(fs, "place_id", "area:xuan hoa")); p["kind"] != "area" || p["radius_m"] != float64(1500) {
		t.Errorf("Xuân Hòa %v", p)
	}

	// The river bank from Bến Bạch Đằng to Bến Nhà Rồng (story 123) as a line.
	var segment map[string]any
	for _, f := range fs {
		if props(f)["type"] == "segment" {
			segment = f
		}
	}
	if segment == nil || props(segment)["story_id"] != float64(123) ||
		segment["geometry"].(map[string]any)["type"] != "LineString" {
		t.Fatalf("segment %v", segment)
	}
}

func TestCategoriesAndSinceFilterTheStories(t *testing.T) {
	base, shifted := mapServer(t)
	// Bình Quới: a building and its ward, each with two stories of the same eviction (208
	// notice, 191 infrastructure).
	binhQuoi := "106.715,10.808,106.725,10.820"
	_, body := get(t, "GET", base+"/v1/map?bbox="+binhQuoi, nil)
	if got := storyIDs(find(features(t, body), "place_id", "area:binh quoi")); fmt.Sprint(got) != "[191 208]" &&
		fmt.Sprint(got) != "[208 191]" {
		t.Errorf("Bình Quới stories %v", got)
	}
	_, body = get(t, "GET", base+"/v1/map?bbox="+binhQuoi+"&categories=news/notice", nil)
	place := find(features(t, body), "place_id", "area:binh quoi")
	if fmt.Sprint(storyIDs(place)) != "[208]" || props(place)["story_count"] != float64(1) {
		t.Errorf("Bình Quới notices %v", props(place))
	}
	_, body = get(t, "GET", base+"/v1/map?bbox="+binhQuoi+"&categories=news/weather,news/traffic", nil)
	if fs := features(t, body); len(fs) != 0 {
		t.Errorf("no weather or traffic there, got %v", fs)
	}

	// Since 2026-11-11 00:00 (at capture): the footbridge (114) and the river bank (123),
	// both from 2026-11-10, drop out; the metro exits (223, 2026-11-12) stay.
	since := shifted(time.Date(2026, 11, 11, 0, 0, 0, 0, time.UTC)).Format(time.RFC3339)
	_, body = get(t, "GET", base+"/v1/map?bbox="+central+"&since="+url.QueryEscape(since), nil)
	fs := features(t, body)
	if find(fs, "place_id", "places:ChIJ13L4cyMvdTERwD4OQFnGwCE") == nil {
		t.Error("the metro station is gone")
	}
	for _, gone := range []string{"places:ChIJ77JhEwAvdTERP-0ln6kNneo", "places:ChIJ5Tk4PUQvdTER3TPneEAaC-A"} {
		if find(fs, "place_id", gone) != nil {
			t.Errorf("%s still there", gone)
		}
	}
	for _, f := range fs {
		if props(f)["type"] == "segment" {
			t.Errorf("segment still there: %v", props(f))
		}
	}
}

func TestACityWideBoxGivesGridClusters(t *testing.T) {
	base, _ := mapServer(t)
	// 106.35–107.15 × 10.35–11.15: every live place, in 8 × 8 cells of 0.1°.
	resp, body := get(t, "GET", base+"/v1/map?bbox=106.35,10.35,107.15,11.15", nil)
	if resp.StatusCode != 200 || body["mode"] != "clusters" {
		t.Fatalf("%d %v", resp.StatusCode, body)
	}
	places := 0.0
	var centre map[string]any
	for _, f := range features(t, body) {
		p := props(f)
		if p["type"] != "cluster" {
			t.Fatalf("not a cluster: %v", p)
		}
		places += p["places"].(float64)
		c := f["geometry"].(map[string]any)["coordinates"].([]any)
		if lng, lat := c[0].(float64), c[1].(float64); lng >= 106.65 && lng < 106.75 && lat >= 10.75 && lat < 10.85 {
			centre = p
		}
	}
	if places != 31 {
		t.Errorf("%v places in clusters, 31 live at capture", places)
	}
	// The central cell (106.65–106.75 × 10.75–10.85), counted by hand from the snapshot:
	// 14 places, from Công viên Văn hoá Lê Thị Riêng to Bình Quới.
	if centre == nil || centre["places"] != float64(14) {
		t.Fatalf("central cluster %v", centre)
	}
	categories := centre["categories"].(map[string]any)
	if categories["news/infrastructure"] == nil || centre["stories"].(float64) < categories["news/infrastructure"].(float64) {
		t.Errorf("central cluster categories %v of %v stories", categories, centre["stories"])
	}

	// The filters hold in clusters too: notices only.
	_, body = get(t, "GET", base+"/v1/map?bbox=106.35,10.35,107.15,11.15&categories=news/notice", nil)
	for _, f := range features(t, body) {
		if cats := props(f)["categories"].(map[string]any); len(cats) != 1 || cats["news/notice"] == nil {
			t.Errorf("a cluster with other than notices: %v", cats)
		}
	}

	// A small box at a low zoom: clusters; at zoom 12: places.
	_, body = get(t, "GET", base+"/v1/map?bbox="+central+"&zoom=11", nil)
	if body["mode"] != "clusters" {
		t.Errorf("zoom 11: %v", body["mode"])
	}
	_, body = get(t, "GET", base+"/v1/map?bbox="+central+"&zoom=12", nil)
	if body["mode"] != "places" {
		t.Errorf("zoom 12: %v", body["mode"])
	}
	// Either side of 400 km² (worked by hand: 0.18° of longitude at 10.8°N is 19.68 km;
	// 0.18° of latitude 19.90 km, 0.20° 22.11 km).
	_, body = get(t, "GET", base+"/v1/map?bbox=106.60,10.70,106.78,10.88", nil) // about 392 km²
	if body["mode"] != "places" {
		t.Errorf("392 km²: %v", body["mode"])
	}
	_, body = get(t, "GET", base+"/v1/map?bbox=106.60,10.70,106.78,10.90", nil) // about 435 km²
	if body["mode"] != "clusters" {
		t.Errorf("435 km²: %v", body["mode"])
	}
}

func TestBadMapQueriesAreRefusedWithTheirCode(t *testing.T) {
	base, _ := mapServer(t)
	for query, want := range map[string]string{
		"":                                       "bad_request",
		"bbox=1,2,3":                             "bad_request",
		"bbox=a,b,c,d":                           "bad_request",
		"bbox=106.7,10.8,106.6,10.9":             "bad_request", // west edge east of the east edge
		"bbox=106.6,10.9,106.7,10.8":             "bad_request",
		"bbox=106.6,95,106.7,96":                 "bad_request",
		"bbox=-181,10,-179,11":                   "bad_request",
		"bbox=" + central + "&categories=gossip": "bad_request",
		"bbox=" + central + "&groups=flagged":    "bad_request",
		"bbox=" + central + "&since=yesterday":   "bad_request",
		"bbox=" + central + "&zoom=31":           "bad_request",
		"bbox=100,0,120,20":                      "area_too_large", // about 4.8 million km²
	} {
		resp, body := get(t, "GET", base+"/v1/map?"+query, nil)
		if code(body) != want || resp.StatusCode != 400 {
			t.Errorf("%q: %d %v, want %s", query, resp.StatusCode, body, want)
		}
	}
}
