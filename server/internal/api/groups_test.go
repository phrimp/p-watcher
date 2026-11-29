// Slice K.7 (implementation plan, "Categories"): groups and categories in the API. On the
// real read-model snapshot with the groups fixture on top
// (corpus/snapshots/read-20261113-groups), standing in for the backfill's snapshot (K.5)
// until it is captured: the published list of 15 categories, and four stories read by hand
// from the fixture: 9001 classified/rental at Chợ Bà Chiểu, 9002 classified/job city-wide,
// 9003 whats_on/event at Bảo tàng Mỹ thuật, 9004 classified/for_sale at Ga Metro Bến Thành
// (which has story 223, news, too).
package api_test

import (
	"context"
	"fmt"
	"net/url"
	"sort"
	"strings"
	"testing"
	"time"

	"observe/server/internal/testdb"
)

const (
	metro   = "places:ChIJ13L4cyMvdTERwD4OQFnGwCE"
	baChieu = "places:fixture-k7-cho-ba-chieu"
	museum  = "places:fixture-k7-bao-tang-my-thuat"
	// Around Chợ Bà Chiểu, Bình Thạnh.
	baChieuBox = "106.695,10.795,106.706,10.806"
	cityBox    = "106.35,10.35,107.15,11.15"
)

func TestWithNoGroupAskedOnlyNewsIsGivenAsBefore(t *testing.T) {
	base := serverAt(t, capture)

	// The feed: the 44 city-wide news stories, not the city-wide job (9002).
	all, _ := pages(t, base, "", 100)
	if len(all) != 44 || strings.Contains(" "+strings.Join(all, " ")+" ", " 9002 ") {
		t.Errorf("feed %d stories: %v", len(all), all)
	}
	// The map: the metro station with its news story only, and no museum event.
	fs := features(t, okBody(t, base+"/v1/map?bbox="+central))
	if p := props(find(fs, "place_id", metro)); fmt.Sprint(storyIDs(find(fs, "place_id", metro))) != "[223]" ||
		p["story_count"] != float64(1) {
		t.Errorf("metro %v", p)
	}
	if find(fs, "place_id", museum) != nil {
		t.Error("the museum's event is on the news map")
	}
	if n := len(features(t, okBody(t, base+"/v1/map?bbox="+baChieuBox))); n != 0 {
		t.Errorf("Bà Chiểu: %d features", n)
	}
	// The clusters: the snapshot's 31 places, news only.
	places := 0.0
	for _, f := range features(t, okBody(t, base+"/v1/map?bbox="+cityBox)) {
		places += props(f)["places"].(float64)
		for category := range props(f)["categories"].(map[string]any) {
			if !strings.HasPrefix(category, "news/") {
				t.Errorf("a cluster counts %s", category)
			}
		}
	}
	if places != 31 {
		t.Errorf("clusters cover %v places", places)
	}
	// A place: its news stories; a place with only a listing isn't found.
	place := field[map[string]any](t, okBody(t, base+"/v1/places/"+metro), "place")
	if place["live_stories"] != float64(1) {
		t.Errorf("metro place %v", place)
	}
	if resp, body := get(t, "GET", base+"/v1/places/"+baChieu, nil); resp.StatusCode != 404 || code(body) != "not_found" {
		t.Errorf("Bà Chiểu place: %d %v", resp.StatusCode, body)
	}
}

func TestGroupsBringTheListingsAndEvents(t *testing.T) {
	base := serverAt(t, capture)

	// The feed of classifieds: the city-wide job, with its full id, group and source link.
	list := stories(t, okBody(t, base+"/v1/feed?groups=classified"))
	if ids(list) != "9002" {
		t.Fatalf("classified feed: %s", ids(list))
	}
	job := list[0]
	links := objects(t, field[[]any](t, job, "links"))
	if job["category"] != "classified/job" || job["group"] != "classified" || len(links) != 1 ||
		links[0]["url"] != "https://www.threads.com/@k7.fixture/post/K7Job0002" || links[0]["title"] != nil {
		t.Errorf("job %v", job)
	}
	// News and classifieds together: 45, the job among them by its time.
	if all, _ := pages(t, base, "&groups=news,classified", 100); len(all) != 45 {
		t.Errorf("news and classifieds: %d", len(all))
	}

	// The map: at the metro station, the motorbike for sale only; with news too, both,
	// newest first; the museum's event with what's on.
	fs := features(t, okBody(t, base+"/v1/map?bbox="+central+"&groups=classified"))
	if got := placeIDs(fs); fmt.Sprint(got) != "["+metro+"]" {
		t.Errorf("central classifieds: %v", got)
	}
	sale := props(find(fs, "place_id", metro))["stories"].([]any)[0].(map[string]any)
	if sale["story_id"] != float64(9004) || sale["category"] != "classified/for_sale" || sale["group"] != "classified" {
		t.Errorf("metro listing %v", sale)
	}
	fs = features(t, okBody(t, base+"/v1/map?bbox="+central+"&groups=news,classified"))
	if got := storyIDs(find(fs, "place_id", metro)); fmt.Sprint(got) != "[9004 223]" {
		t.Errorf("metro, news and classifieds: %v", got)
	}
	fs = features(t, okBody(t, base+"/v1/map?bbox="+central+"&groups=whats_on"))
	if got := placeIDs(fs); fmt.Sprint(got) != "["+museum+"]" || fmt.Sprint(storyIDs(fs[0])) != "[9003]" {
		t.Errorf("central what's on: %v", got)
	}
	fs = features(t, okBody(t, base+"/v1/map?bbox="+baChieuBox+"&groups=classified"))
	if got := placeIDs(fs); fmt.Sprint(got) != "["+baChieu+"]" ||
		props(fs[0])["stories"].([]any)[0].(map[string]any)["category"] != "classified/rental" {
		t.Errorf("Bà Chiểu classifieds: %v", fs)
	}

	// A place's stories follow the groups.
	body := okBody(t, base+"/v1/places/"+metro+"?groups=news,classified")
	if field[map[string]any](t, body, "place")["live_stories"] != float64(2) || ids(stories(t, body)) != "9004 223" {
		t.Errorf("metro place, news and classifieds: %v", body)
	}
	if ids(stories(t, okBody(t, base+"/v1/places/"+baChieu+"?groups=classified"))) != "9001" {
		t.Error("Bà Chiểu place, classifieds")
	}
	// A story asked for by its id is given whatever its group.
	if s := field[map[string]any](t, okBody(t, base+"/v1/stories/9003"), "story"); s["group"] != "whats_on" {
		t.Errorf("story 9003 %v", s)
	}
}

func TestACategoryImpliesItsGroupAndNarrowsIt(t *testing.T) {
	base := serverAt(t, capture)
	clusterCategories := func(query string) []string {
		t.Helper()
		seen := map[string]bool{}
		for _, f := range features(t, okBody(t, base+"/v1/map?bbox="+cityBox+query)) {
			for category := range props(f)["categories"].(map[string]any) {
				seen[category] = true
			}
		}
		var out []string
		for c := range seen {
			out = append(out, c)
		}
		sort.Strings(out)
		return out
	}
	// The rentals alone: no group named, no news.
	if got := clusterCategories("&categories=classified/rental"); fmt.Sprint(got) != "[classified/rental]" {
		t.Errorf("rentals: %v", got)
	}
	// Classifieds narrowed to rentals, what's on whole.
	got := clusterCategories("&groups=classified,whats_on&categories=classified/rental")
	if fmt.Sprint(got) != "[classified/rental whats_on/event]" {
		t.Errorf("rentals and what's on: %v", got)
	}
	// News whole, and the rentals.
	got = clusterCategories("&groups=news&categories=classified/rental")
	if !contains(got, "classified/rental") || !contains(got, "news/infrastructure") || contains(got, "classified/for_sale") {
		t.Errorf("news and rentals: %v", got)
	}
}

func TestClusterCountsIncludeTheNewCategories(t *testing.T) {
	d := testdb.New(t)
	d.LoadSnapshotAt(t, snapshot, capture)
	srv, _ := serverOn(t, d.ServerURL(t))
	base := srv.URL
	counts := func() (map[string]float64, float64) {
		t.Helper()
		total, places := map[string]float64{}, 0.0
		for _, f := range features(t, okBody(t, base+"/v1/map?bbox="+cityBox+"&groups=news,whats_on,classified")) {
			places += props(f)["places"].(float64)
			for category, n := range props(f)["categories"].(map[string]any) {
				total[category] += n.(float64)
			}
		}
		return total, places
	}
	// Every group: the snapshot's 31 places and the fixture's 2 new ones (the third is the
	// metro station's), each listing and event counted under its category.
	total, places := counts()
	if places != 33 || total["classified/rental"] != 1 || total["classified/for_sale"] != 1 ||
		total["whats_on/event"] != 1 || total["classified/job"] != 0 {
		t.Errorf("%v places, counts %v", places, total)
	}

	// A category approved later (K.6: a new row in the published list), the rental moved
	// into it: counted and filtered under it, without a server release.
	ctx := context.Background()
	if _, err := d.Admin.Exec(ctx, `INSERT INTO pipeline.categories
	        (id, category_group, label_vi, label_en, colour, shown_by_default, position, list_hash, published_at)
	    VALUES ('classified/room_share', 'classified', 'Ở ghép', 'Room share', '#0e7490', false, 16, 'later', now())`); err != nil {
		t.Fatal(err)
	}
	if _, err := d.Admin.Exec(ctx, `UPDATE pipeline.stories SET category = 'classified/room_share' WHERE id = 9001`); err != nil {
		t.Fatal(err)
	}
	total, _ = counts()
	if total["classified/room_share"] != 1 || total["classified/rental"] != 0 {
		t.Errorf("after the new category: %v", total)
	}
	fs := features(t, okBody(t, base+"/v1/map?bbox="+baChieuBox+"&categories=classified/room_share"))
	if fmt.Sprint(placeIDs(fs)) != "["+baChieu+"]" {
		t.Errorf("filtered by the new category: %v", fs)
	}
}

func TestTheCategoriesAreThePublishedList(t *testing.T) {
	base := serverAt(t, capture)
	list := objects(t, field[[]any](t, okBody(t, base+"/v1/categories"), "categories"))
	var order []string
	for _, c := range list {
		order = append(order, c["id"].(string))
	}
	// config/categories.yaml's order, flagged never listed.
	want := "news/traffic news/weather news/utilities news/incident news/notice news/infrastructure news/community " +
		"news/other whats_on/event whats_on/other classified/rental classified/job classified/for_sale " +
		"classified/service classified/other"
	if strings.Join(order, " ") != want {
		t.Errorf("categories %v", order)
	}
	traffic, rental := list[0], list[10]
	if traffic["group"] != "news" || traffic["label_vi"] != "Giao thông" || traffic["label_en"] != "Traffic" ||
		traffic["colour"] != "#dc2626" || traffic["shown_by_default"] != true {
		t.Errorf("traffic %v", traffic)
	}
	if rental["group"] != "classified" || rental["label_vi"] != "Cho thuê" || rental["shown_by_default"] != false {
		t.Errorf("rental %v", rental)
	}
}

func TestTheListIsReadAgainOnTheCacheInterval(t *testing.T) {
	clock := &testClock{now: time.Date(2026, 11, 28, 9, 0, 0, 0, time.UTC)}
	opts := testOptions()
	opts.CacheTTL, opts.Now = 20*time.Second, clock.Now
	base, d := policyServer(t, opts)
	query := base + "/v1/feed?categories=classified/room_share"
	if resp, body := get(t, "GET", query, nil); resp.StatusCode != 400 {
		t.Fatalf("before: %d %v", resp.StatusCode, body)
	}
	if _, err := d.Admin.Exec(context.Background(), `INSERT INTO pipeline.categories
	        (id, category_group, label_vi, label_en, colour, shown_by_default, position, list_hash, published_at)
	    VALUES ('classified/room_share', 'classified', 'Ở ghép', 'Room share', '#0e7490', false, 16, 'later', now())`); err != nil {
		t.Fatal(err)
	}
	clock.advance(10 * time.Second)
	if resp, _ := get(t, "GET", query, nil); resp.StatusCode != 400 {
		t.Errorf("within the interval: %d", resp.StatusCode)
	}
	clock.advance(11 * time.Second)
	if resp, body := get(t, "GET", query, nil); resp.StatusCode != 200 {
		t.Errorf("after the interval: %d %v", resp.StatusCode, body)
	}
}

func TestUnknownGroupsAndCategoriesAreRefused(t *testing.T) {
	base := serverAt(t, capture)
	for _, query := range []string{
		"/v1/map?bbox=" + central + "&groups=listings",
		"/v1/map?bbox=" + central + "&groups=flagged",
		"/v1/map?bbox=" + central + "&categories=classified/rentals",
		"/v1/map?bbox=" + central + "&categories=flagged/scam",
		"/v1/map?bbox=" + central + "&categories=rental", // bare ids: news only
		"/v1/feed?groups=news,",
		"/v1/feed?categories=whats_on/gossip",
		"/v1/places/" + metro + "?groups=flagged",
		"/v1/changes?groups=nope",
		"/v1/categories?groups=news",
	} {
		resp, body := get(t, "GET", base+query, nil)
		if resp.StatusCode != 400 || code(body) != "bad_request" {
			t.Errorf("%s: %d %v", query, resp.StatusCode, body)
		}
	}
}

func TestBareNewsIDsAreAcceptedForOneReleaseWithADeprecationHeader(t *testing.T) {
	base := serverAt(t, capture)
	resp, body := get(t, "GET", base+"/v1/feed?categories=notice", nil)
	if resp.StatusCode != 200 || resp.Header.Get("Deprecation") != "@1795824000" { // 2026-11-28
		t.Errorf("bare: %d, Deprecation %q", resp.StatusCode, resp.Header.Get("Deprecation"))
	}
	for _, s := range stories(t, body) {
		if s["category"] != "news/notice" {
			t.Errorf("answered as %v", s["category"])
		}
	}
	resp, _ = get(t, "GET", base+"/v1/map?bbox="+central+"&categories=infrastructure,classified/for_sale", nil)
	if resp.StatusCode != 200 || resp.Header.Get("Deprecation") == "" {
		t.Errorf("map, bare and full: %d %q", resp.StatusCode, resp.Header.Get("Deprecation"))
	}
	for _, query := range []string{"/v1/feed?categories=news/notice", "/v1/feed", "/v1/map?bbox=" + central} {
		if resp, _ := get(t, "GET", base+query, nil); resp.Header.Get("Deprecation") != "" {
			t.Errorf("%s: deprecated", query)
		}
	}
}

func TestOnlyTheEightOldNewsNamesAreTakenBare(t *testing.T) {
	d := testdb.New(t)
	d.LoadSnapshotAt(t, snapshot, capture)
	// A news category published after the groups: only its full id names it.
	if _, err := d.Admin.Exec(context.Background(), `INSERT INTO pipeline.categories
	        (id, category_group, label_vi, label_en, colour, shown_by_default, position, list_hash, published_at)
	    VALUES ('news/flooding', 'news', 'Ngập', 'Flooding', '#0369a1', true, 9, 'later', now())`); err != nil {
		t.Fatal(err)
	}
	srv, _ := serverOn(t, d.ServerURL(t))
	if resp, body := get(t, "GET", srv.URL+"/v1/feed?categories=flooding", nil); resp.StatusCode != 400 {
		t.Errorf("bare new name: %d %v", resp.StatusCode, body)
	}
	if resp, _ := get(t, "GET", srv.URL+"/v1/feed?categories=news/flooding", nil); resp.StatusCode != 200 ||
		resp.Header.Get("Deprecation") != "" {
		t.Errorf("full id: %d %q", resp.StatusCode, resp.Header.Get("Deprecation"))
	}
}

func TestAStoryOfAGroupNeverPublishedIsNotFound(t *testing.T) {
	d := testdb.New(t)
	d.LoadSnapshotAt(t, snapshot, capture)
	// The pipeline never publishes a flagged story (K.2's assembler and publisher refuse
	// it); written here directly, the server still doesn't give it.
	if _, err := d.Admin.Exec(context.Background(), `UPDATE pipeline.stories SET category = 'flagged/scam' WHERE id = 9001`); err != nil {
		t.Fatal(err)
	}
	srv, _ := serverOn(t, d.ServerURL(t))
	if resp, body := get(t, "GET", srv.URL+"/v1/stories/9001", nil); resp.StatusCode != 404 || code(body) != "not_found" {
		t.Errorf("flagged story: %d %v", resp.StatusCode, body)
	}
	for _, id := range []string{"9002", "9003", "223"} {
		if resp, _ := get(t, "GET", srv.URL+"/v1/stories/"+id, nil); resp.StatusCode != 200 {
			t.Errorf("story %s: %d", id, resp.StatusCode)
		}
	}
}

func TestChangesFollowTheGroups(t *testing.T) {
	d := testdb.New(t)
	d.LoadSnapshot(t, snapshot)
	srv, _ := serverOn(t, d.ServerURL(t))
	ctx := context.Background()
	news := field[string](t, okBody(t, srv.URL+"/v1/changes"), "next_cursor")
	classified := field[string](t, okBody(t, srv.URL+"/v1/changes?groups=classified"), "next_cursor")

	// The rental reposted (its story updated): the classifieds' client gets it; a news
	// client gets it as removed (it doesn't hold it; had its group changed, it would).
	if _, err := d.Admin.Exec(ctx, `INSERT INTO pipeline.story_changes (story_id, kind, changed_at)
	    VALUES (9001, 'updated', now() - interval '11 minutes')`); err != nil {
		t.Fatal(err)
	}
	changes := objects(t, field[[]any](t, okBody(t, srv.URL+"/v1/changes?groups=classified&cursor="+url.QueryEscape(classified)), "changes"))
	if len(changes) != 1 || changes[0]["kind"] != "updated" ||
		field[map[string]any](t, changes[0], "story")["category"] != "classified/rental" {
		t.Errorf("classifieds' client: %v", changes)
	}
	changes = objects(t, field[[]any](t, okBody(t, srv.URL+"/v1/changes?cursor="+url.QueryEscape(news)), "changes"))
	if len(changes) != 1 || changes[0]["kind"] != "removed" || changes[0]["story"] != nil {
		t.Errorf("news client: %v", changes)
	}
}

func contains(list []string, s string) bool {
	for _, item := range list {
		if item == s {
			return true
		}
	}
	return false
}
