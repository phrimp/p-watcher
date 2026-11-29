// Slice 3.4 (implementation plan, stage 3): the city feed with cursor paging, and hot
// areas. The feed runs on the real read-model snapshot (corpus/snapshots/read-20261113):
// at capture, 44 city-wide stories (4 community, 13 infrastructure, 6 notice, 21 other),
// the newest 250, 246, 247, 243, read by hand. No area was ever hot in the soak, so the
// snapshot has none: hot areas are checked empty on it, and with one scenario row, the
// Hàng Xanh cell of the signals test (slice 2.10), to check the cells' shape.
package api_test

import (
	"context"
	"encoding/base64"
	"fmt"
	"net/url"
	"strings"
	"testing"
	"time"

	"observe/server/internal/testdb"
)

// pages reads the feed through every page of `limit`, returning the ids in order and the
// number of pages.
func pages(t *testing.T, base, query string, limit int) ([]string, int) {
	t.Helper()
	var all []string
	cursor, n := "", 0
	for {
		u := fmt.Sprintf("%s/v1/feed?limit=%d%s", base, limit, query)
		if cursor != "" {
			u += "&cursor=" + url.QueryEscape(cursor)
		}
		body := okBody(t, u)
		list := stories(t, body)
		n++
		if len(list) > limit {
			t.Fatalf("page %d has %d stories, limit %d", n, len(list), limit)
		}
		for _, s := range list {
			all = append(all, fmt.Sprint(s["story_id"]))
		}
		next, _ := body["next_cursor"].(string) // null on the last page
		if next == "" {
			return all, n
		}
		if n > 50 {
			t.Fatal("the feed never ends")
		}
		cursor = next
	}
}

func TestPagingThroughTheCityFeedGivesEveryStoryExactlyOnce(t *testing.T) {
	base := serverAt(t, capture)
	all, n := pages(t, base, "", 10)
	if len(all) != 44 || n != 5 {
		t.Fatalf("%d stories in %d pages, want 44 in 5", len(all), n)
	}
	seen := map[string]bool{}
	for _, id := range all {
		if seen[id] {
			t.Errorf("story %s twice", id)
		}
		seen[id] = true
	}
	if first := strings.Join(all[:4], " "); first != "250 246 247 243" {
		t.Errorf("newest first: %s", first)
	}
	// One page of everything gives the same order.
	whole, _ := pages(t, base, "", 100)
	if strings.Join(whole, " ") != strings.Join(all, " ") {
		t.Error("paging changes the order")
	}

	// Each category, paged by 3, gives its count, and only its stories.
	for category, want := range map[string]int{"news/community": 4, "news/infrastructure": 13, "news/notice": 6, "news/other": 21} {
		ids, _ := pages(t, base, "&categories="+category, 3)
		if len(ids) != want {
			t.Errorf("%s: %d stories, want %d", category, len(ids), want)
		}
	}
	for _, s := range stories(t, okBody(t, base+"/v1/feed?categories=news/notice")) {
		if s["category"] != "news/notice" || s["group"] != "news" {
			t.Errorf("not a notice: %v", s)
		}
	}
}

func TestStoriesUpdatedAtTheSameMomentArePagedByTheirIDs(t *testing.T) {
	// 246 (22:55) and 247 (22:40), next to each other in the feed, made to share 246's
	// update time: the id breaks the tie (247 first, the higher), and a page boundary
	// between them loses neither.
	d := testdb.New(t)
	d.LoadSnapshotAt(t, snapshot, capture)
	if _, err := d.Admin.Exec(context.Background(),
		`UPDATE pipeline.stories SET last_seen = (SELECT last_seen FROM pipeline.stories WHERE id = 246) WHERE id = 247`,
	); err != nil {
		t.Fatal(err)
	}
	srv, _ := serverOn(t, d.ServerURL(t))
	all, n := pages(t, srv.URL, "", 1)
	if len(all) != 44 || n != 44 {
		t.Fatalf("%d stories in %d pages", len(all), n)
	}
	if first := strings.Join(all[:3], " "); first != "250 247 246" {
		t.Errorf("newest first, ties by id: %s", first)
	}
}

func TestBadFeedQueriesAreRefused(t *testing.T) {
	base := serverAt(t, capture)
	for _, query := range []string{
		"limit=0", "limit=101", "limit=x", "cursor=not-a-cursor", "cursor=" + url.QueryEscape("djE6eDp5"),
		// Well formed, but its time is no story's (year 2255; and near the int64 floor).
		"cursor=" + base64.RawURLEncoding.EncodeToString([]byte("v1:9000000000000000:5")),
		"cursor=" + base64.RawURLEncoding.EncodeToString([]byte("v1:-9223372036854775000:5")),
		"cursor=" + base64.RawURLEncoding.EncodeToString([]byte("v1:1794536000000000:0")),
		"categories=gossip", "categories=news/gossip", "groups=gossip", "groups=flagged",
	} {
		resp, body := get(t, "GET", base+"/v1/feed?"+query, nil)
		if resp.StatusCode != 400 || code(body) != "bad_request" {
			t.Errorf("%q: %d %v", query, resp.StatusCode, body)
		}
	}
}

func TestHotAreasAreTheirCellsWithHeat(t *testing.T) {
	d := testdb.New(t)
	d.LoadSnapshot(t, snapshot)
	srv, _ := serverOn(t, d.ServerURL(t))
	base := srv.URL

	// The real snapshot: no area was hot.
	body := okBody(t, base+"/v1/hot")
	if body["type"] != "FeatureCollection" || len(features(t, body)) != 0 {
		t.Fatalf("hot areas on the snapshot: %v", body)
	}

	// The signals test's scenario: the Hàng Xanh junction's cell of 0.02° (lat 540,
	// lon 5335), heat 2.5 from 2 sources, hot for 30 more minutes; and a cooling cell
	// next to it (lat 540, lon 5336).
	now := time.Now().UTC()
	for _, cell := range []struct {
		lon        int
		heat       float64
		qualifying bool
	}{{5335, 2.5, true}, {5336, 1.5, false}} {
		if _, err := d.Admin.Exec(context.Background(),
			`INSERT INTO pipeline.hot_areas (cell_lat, cell_lon, cell_degrees, heat, sources, hot_since, last_hot_at,
			     hot_until, updated_at, qualifying)
			 VALUES (540, $1, 0.02, $2, 2, $3, $3, $4, $3, $5)`,
			cell.lon, cell.heat, now.Add(-10*time.Minute), now.Add(30*time.Minute), cell.qualifying); err != nil {
			t.Fatal(err)
		}
	}
	fs := features(t, okBody(t, base+"/v1/hot"))
	if len(fs) != 2 {
		t.Fatalf("%d cells, want 2", len(fs))
	}
	hot := props(fs[0])
	if hot["state"] != "hot" || hot["heat"] != 2.5 || props(fs[1])["state"] != "cooling" {
		t.Errorf("hottest first, with states: %v, %v", hot, props(fs[1]))
	}
	// The cell's square, by hand: lon 5335 × 0.02 = 106.70 to 106.72, lat 540 × 0.02 =
	// 10.80 to 10.82.
	geometry := field[map[string]any](t, fs[0], "geometry")
	ring := field[[]any](t, geometry, "coordinates")[0].([]any)
	var corners []string
	for _, c := range ring {
		p := c.([]any)
		corners = append(corners, fmt.Sprintf("%.2f,%.2f", p[0], p[1]))
	}
	if geometry["type"] != "Polygon" || !strings.Contains(strings.Join(corners, " "), "106.70,10.80") ||
		!strings.Contains(strings.Join(corners, " "), "106.72,10.82") {
		t.Errorf("cell %v %v", geometry["type"], corners)
	}

	// A box around Hàng Xanh only: both cells touch it; one far south: none.
	if n := len(features(t, okBody(t, base+"/v1/hot?bbox=106.70,10.80,106.72,10.82"))); n != 2 {
		t.Errorf("Hàng Xanh box: %d cells", n)
	}
	if n := len(features(t, okBody(t, base+"/v1/hot?bbox=106.60,10.60,106.65,10.65"))); n != 0 {
		t.Errorf("south box: %d cells", n)
	}
	resp, b := get(t, "GET", base+"/v1/hot?bbox=1,2,3", nil)
	if resp.StatusCode != 400 || code(b) != "bad_request" {
		t.Errorf("bad bbox: %d %v", resp.StatusCode, b)
	}
}

// Since the groups (docs/specs/categories.md, slice K.1) the pipeline files the news
// categories as `news/<name>`; the snapshot was taken before, with the bare names. Filed
// either way, clients get the full ids (slice K.7), and may still ask with the bare names
// for one release (with a Deprecation header).
func TestNewsCategoriesStoredEitherWayAreAnsweredAsFullIDs(t *testing.T) {
	for _, stored := range []string{"bare", "news/"} {
		t.Run(stored, func(t *testing.T) {
			d := testdb.New(t)
			d.LoadSnapshotAt(t, snapshot, capture)
			if stored == "news/" {
				if _, err := d.Admin.Exec(context.Background(),
					`UPDATE pipeline.stories SET category = 'news/' || category WHERE strpos(category, '/') = 0`); err != nil {
					t.Fatal(err)
				}
			}
			srv, _ := serverOn(t, d.ServerURL(t))
			base := srv.URL

			// The feed: each category's count as on the snapshot (see the file's comment),
			// asked for by its full id and by its bare name.
			for category, want := range map[string]int{"community": 4, "infrastructure": 13, "notice": 6, "other": 21} {
				for _, asked := range []string{"news/" + category, category} {
					ids, _ := pages(t, base, "&categories="+asked, 10)
					if len(ids) != want {
						t.Errorf("%s: %d stories, want %d", asked, len(ids), want)
					}
				}
			}
			for _, s := range stories(t, okBody(t, base+"/v1/feed?categories=notice")) {
				if s["category"] != "news/notice" || s["group"] != "news" {
					t.Errorf("not answered as news/notice: %v %v", s["category"], s["group"])
				}
			}
			// A story (the metro exits, 223), a place's stories and the map's clusters.
			if story := field[map[string]any](t, okBody(t, base+"/v1/stories/223"), "story"); story["category"] != "news/infrastructure" {
				t.Errorf("story 223: %v", story["category"])
			}
			for _, s := range stories(t, okBody(t, base+"/v1/places/places:ChIJ13L4cyMvdTERwD4OQFnGwCE")) {
				if !strings.HasPrefix(fmt.Sprint(s["category"]), "news/") {
					t.Errorf("place story %v: %v", s["story_id"], s["category"])
				}
			}
			_, body := get(t, "GET", base+"/v1/map?bbox=106.35,10.35,107.15,11.15&categories=news/notice", nil)
			clusters := features(t, body)
			if len(clusters) == 0 {
				t.Fatal("no notice clusters")
			}
			for _, f := range clusters {
				if cats := props(f)["categories"].(map[string]any); len(cats) != 1 || cats["news/notice"] == nil {
					t.Errorf("cluster categories %v", cats)
				}
			}
		})
	}
}
