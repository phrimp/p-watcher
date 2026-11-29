// Slice 3.6 (implementation plan, stage 3): API keys, CORS, rate limits, ETags and the
// short cache (system spec, "Auth", "Caching", "Limits"). On the real snapshot; the
// limiter and the cache run on a test clock.
package api_test

import (
	"context"
	"io"
	"net/http"
	"strings"
	"sync"
	"testing"
	"time"

	"observe/server/internal/api"
	"observe/server/internal/testdb"
)

// testClock is a clock the test moves.
type testClock struct {
	mu  sync.Mutex
	now time.Time
}

func (c *testClock) Now() time.Time {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.now
}

func (c *testClock) advance(by time.Duration) {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.now = c.now.Add(by)
}

// policyServer is the server on the snapshot with these options (the test key always
// accepted, as app "test", unless the options name keys of their own).
func policyServer(t *testing.T, opts api.Options) (string, *testdb.DB) {
	t.Helper()
	d := testdb.New(t)
	d.LoadSnapshot(t, snapshot)
	srv, _ := serverWith(t, d.ServerURL(t), opts)
	return srv.URL, d
}

func request(t *testing.T, method, url string, header map[string]string) (*http.Response, string) {
	t.Helper()
	req, err := http.NewRequest(method, url, nil)
	if err != nil {
		t.Fatal(err)
	}
	for k, v := range header {
		req.Header.Set(k, v)
	}
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = resp.Body.Close() }() // read in full below
	body, err := io.ReadAll(resp.Body)
	if err != nil {
		t.Fatal(err)
	}
	return resp, string(body)
}

func TestDataNeedsAKnownKeyAndHealthNone(t *testing.T) {
	base, _ := policyServer(t, testOptions())
	for name, header := range map[string]map[string]string{
		"no key":      {},
		"unknown key": {"X-Api-Key": "not-a-key"},
	} {
		for _, path := range []string{"/v1/feed", "/v1/map?bbox=106.69,10.76,106.71,10.78", "/v1/nowhere"} {
			resp, body := request(t, "GET", base+path, header)
			if resp.StatusCode != 401 || !strings.Contains(body, `"code":"unauthorized"`) {
				t.Errorf("%s, %s: %d %s", name, path, resp.StatusCode, body)
			}
		}
	}
	if resp, _ := request(t, "GET", base+"/v1/feed", map[string]string{"X-Api-Key": testKey}); resp.StatusCode != 200 {
		t.Errorf("the test key: %d", resp.StatusCode)
	}
	if resp, _ := request(t, "GET", base+"/v1/health", nil); resp.StatusCode != 200 {
		t.Errorf("health without a key: %d", resp.StatusCode)
	}

	// With no key configured at all, nothing but health answers.
	opts := testOptions()
	opts.Keys = nil
	none, _ := policyServer(t, opts)
	if resp, _ := request(t, "GET", none+"/v1/feed", map[string]string{"X-Api-Key": testKey}); resp.StatusCode != 401 {
		t.Errorf("no keys configured: %d", resp.StatusCode)
	}
}

func TestOnlyConfiguredWebOriginsGetCORS(t *testing.T) {
	opts := testOptions()
	opts.Origins = []string{"https://map.example.vn"}
	base, _ := policyServer(t, opts)

	// A browser's preflight carries no key: answered without one, for our origin.
	resp, _ := request(t, "OPTIONS", base+"/v1/map", map[string]string{
		"Origin": "https://map.example.vn", "Access-Control-Request-Method": "GET",
		"Access-Control-Request-Headers": "x-api-key",
	})
	h := resp.Header
	if resp.StatusCode != 204 || h.Get("Access-Control-Allow-Origin") != "https://map.example.vn" ||
		!strings.Contains(strings.ToLower(h.Get("Access-Control-Allow-Headers")), "x-api-key") ||
		!strings.Contains(h.Get("Access-Control-Allow-Methods"), "GET") {
		t.Errorf("preflight: %d %v", resp.StatusCode, h)
	}
	resp, _ = request(t, "GET", base+"/v1/feed", map[string]string{"Origin": "https://map.example.vn", "X-Api-Key": testKey})
	if resp.Header.Get("Access-Control-Allow-Origin") != "https://map.example.vn" ||
		!strings.Contains(resp.Header.Get("Vary"), "Origin") ||
		!strings.Contains(resp.Header.Get("Access-Control-Expose-Headers"), "ETag") ||
		!strings.Contains(resp.Header.Get("Access-Control-Expose-Headers"), "Deprecation") {
		t.Errorf("a GET from our origin: %v", resp.Header)
	}

	// Another origin: no CORS headers, so browsers refuse it.
	for _, method := range []string{"OPTIONS", "GET"} {
		resp, _ = request(t, method, base+"/v1/feed", map[string]string{
			"Origin": "https://elsewhere.example", "Access-Control-Request-Method": "GET", "X-Api-Key": testKey,
		})
		if resp.Header.Get("Access-Control-Allow-Origin") != "" {
			t.Errorf("%s from another origin: %v", method, resp.Header)
		}
	}
}

func TestRateLimitsPerKeyAndPerAddress(t *testing.T) {
	clock := &testClock{now: time.Date(2026, 11, 13, 9, 0, 0, 0, time.UTC)}
	opts := testOptions()
	opts.Keys = map[string]string{api.HashKey(testKey): "web", api.HashKey("second-key"): "app"}
	opts.PerKeyPerMinute, opts.PerAddressPerMinute = 3, 5
	opts.Now = clock.Now
	base, _ := policyServer(t, opts)
	call := func(key string) (*http.Response, string) {
		return request(t, "GET", base+"/v1/feed?limit=1", map[string]string{"X-Api-Key": key})
	}

	for i := 0; i < 3; i++ {
		if resp, body := call(testKey); resp.StatusCode != 200 {
			t.Fatalf("call %d: %d %s", i+1, resp.StatusCode, body)
		}
	}
	// The key's fourth in the minute: limited, with when to come back.
	resp, body := call(testKey)
	if resp.StatusCode != 429 || !strings.Contains(body, `"code":"rate_limited"`) || resp.Header.Get("Retry-After") == "" {
		t.Fatalf("the fourth: %d %s %v", resp.StatusCode, body, resp.Header)
	}
	// Another key from the same address: its own 3, but the address's 5 run out first.
	if resp, _ := call("second-key"); resp.StatusCode != 200 {
		t.Errorf("a second key: %d", resp.StatusCode)
	}
	if resp, _ := call("second-key"); resp.StatusCode != 429 {
		t.Errorf("the address's sixth: %d", resp.StatusCode)
	}
	// A minute on, the allowance is back.
	clock.advance(time.Minute)
	if resp, body := call(testKey); resp.StatusCode != 200 {
		t.Errorf("a minute later: %d %s", resp.StatusCode, body)
	}
}

func TestAnswersCarryETagsAndAreCachedBriefly(t *testing.T) {
	clock := &testClock{now: time.Date(2026, 11, 13, 9, 0, 0, 0, time.UTC)}
	opts := testOptions()
	opts.CacheTTL = 20 * time.Second
	opts.Now = clock.Now
	base, d := policyServer(t, opts)
	key := map[string]string{"X-Api-Key": testKey}
	url := base + "/v1/stories/223"

	resp, first := request(t, "GET", url, key)
	etag := resp.Header.Get("ETag")
	if resp.StatusCode != 200 || etag == "" || resp.Header.Get("Cache-Control") != "private, max-age=20" {
		t.Fatalf("first: %d %v", resp.StatusCode, resp.Header)
	}
	// The client has it: not modified, no body.
	resp, body := request(t, "GET", url, map[string]string{"X-Api-Key": testKey, "If-None-Match": etag})
	if resp.StatusCode != 304 || body != "" {
		t.Errorf("If-None-Match: %d %q", resp.StatusCode, body)
	}

	// The read model changes: within 20 s the cached answer stands (the same query, even
	// written in another order, is the same entry); after, the new one.
	if _, err := d.Admin.Exec(context.Background(), `UPDATE pipeline.stories SET state = 'confirmed' WHERE id = 223`); err != nil {
		t.Fatal(err)
	}
	clock.advance(10 * time.Second)
	if resp, again := request(t, "GET", url, key); again != first || resp.Header.Get("ETag") != etag {
		t.Errorf("within 20 s: a new answer")
	}
	resp, later := request(t, "GET", base+"/v1/feed?limit=5&categories=news/notice", key)
	_, sameQuery := request(t, "GET", base+"/v1/feed?categories=news/notice&limit=5", key)
	if resp.StatusCode != 200 || later != sameQuery {
		t.Errorf("the same query in another order isn't the same answer")
	}
	clock.advance(11 * time.Second)
	resp, fresh := request(t, "GET", url, key)
	if fresh == first || !strings.Contains(fresh, `"state":"confirmed"`) || resp.Header.Get("ETag") == etag {
		t.Errorf("after 20 s: still the old answer")
	}
	// Errors aren't cached: an unknown story stays unknown, and is answered each time.
	if resp, _ := request(t, "GET", base+"/v1/stories/999999", key); resp.StatusCode != 404 || resp.Header.Get("ETag") != "" {
		t.Errorf("a 404: %d %v", resp.StatusCode, resp.Header)
	}
}

func TestRefusalsSpendNoAllowanceAndEachAnswerIsAsSpecified(t *testing.T) {
	clock := &testClock{now: time.Date(2026, 11, 13, 9, 0, 0, 0, time.UTC)}
	opts := testOptions()
	opts.PerKeyPerMinute, opts.PerAddressPerMinute = 2, 1000
	opts.CacheTTL = 20 * time.Second
	opts.Now = clock.Now
	base, _ := policyServer(t, opts)
	key := map[string]string{"X-Api-Key": testKey}

	// Requests without a key cost nothing: they spend no allowance.
	for i := 0; i < 5; i++ {
		if resp, _ := request(t, "GET", base+"/v1/feed", nil); resp.StatusCode != 401 {
			t.Fatalf("no key: %d", resp.StatusCode)
		}
	}
	// An OPTIONS that isn't a browser's preflight needs a key like any request.
	if resp, _ := request(t, "OPTIONS", base+"/v1/feed", nil); resp.StatusCode != 401 {
		t.Errorf("a plain OPTIONS: %d", resp.StatusCode)
	}
	// A parameter no route takes is refused (and so never fills the cache).
	resp, body := request(t, "GET", base+"/v1/feed?limit=1&x=junk", key)
	if resp.StatusCode != 400 || !strings.Contains(body, "unknown parameter") {
		t.Errorf("an unknown parameter: %d %s", resp.StatusCode, body)
	}
	// The cached answer keeps its request id and takes a weak If-None-Match.
	resp, _ = request(t, "GET", base+"/v1/stories/223", key)
	etag := resp.Header.Get("ETag")
	if resp.StatusCode != 200 || etag == "" {
		t.Fatalf("first: %d", resp.StatusCode)
	}
	// That was the key's second call (the 400 counted): the next is limited, and a token
	// comes back after half a minute (2 a minute, refilled evenly).
	resp, _ = request(t, "GET", base+"/v1/stories/223", key)
	if resp.StatusCode != 429 || resp.Header.Get("Retry-After") != "30" {
		t.Errorf("limited: %d, Retry-After %q", resp.StatusCode, resp.Header.Get("Retry-After"))
	}
	clock.advance(30 * time.Second)
	resp, _ = request(t, "GET", base+"/v1/stories/223", map[string]string{"X-Api-Key": testKey, "If-None-Match": "W/" + etag})
	if resp.StatusCode != 304 || resp.Header.Get("X-Request-Id") == "" {
		t.Errorf("a cached answer, weak If-None-Match: %d %v", resp.StatusCode, resp.Header)
	}
}

func TestHealthIsLimitedPerAddress(t *testing.T) {
	clock := &testClock{now: time.Date(2026, 11, 13, 9, 0, 0, 0, time.UTC)}
	opts := testOptions()
	opts.PerAddressPerMinute = 2
	opts.Now = clock.Now
	base, _ := policyServer(t, opts)
	for i, want := range []int{200, 200, 429} {
		if resp, _ := request(t, "GET", base+"/v1/health", nil); resp.StatusCode != want {
			t.Errorf("health call %d: %d, want %d", i+1, resp.StatusCode, want)
		}
	}
}
