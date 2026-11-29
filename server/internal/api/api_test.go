// Slice 3.1 (implementation plan, stage 3): the server connects with its own login role,
// can't read outside `read`, health reports the database, and every error is JSON with a
// stable code. HTTP against the test stack's Postgres, loaded with the real read-model
// snapshot captured 2026-11-13 (corpus/snapshots/read-20261113).
package api_test

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"log/slog"
	"net"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgconn"
	"github.com/jackc/pgx/v5/pgxpool"

	"observe/server/internal/api"
	"observe/server/internal/db"
	"observe/server/internal/testdb"
)

// snapshot is the real read-model snapshot captured 2026-11-13, with the groups fixture
// on top (corpus/snapshots/read-20261113-groups: the published category list and four
// listing and what's-on stories, standing in for the backfill's snapshot, slice K.5).
// baseSnapshot is the capture alone.
const (
	snapshot     = "read-20261113-groups"
	baseSnapshot = "read-20261113"
)

// serverOn starts the handler on a test HTTP server, as the server's login role.
func serverOn(t *testing.T, databaseURL string) (*httptest.Server, *pgxpool.Pool) {
	t.Helper()
	return serverWith(t, databaseURL, testOptions())
}

// testKey is the API key tests call with (`get` sends it unless told otherwise).
const testKey = "test-key-not-a-secret"

// testOptions: the test key, no cache (tests change the read model between calls) and
// limits no test reaches; the policy tests set their own.
func testOptions() api.Options {
	return api.Options{
		Keys:                map[string]string{api.HashKey(testKey): "test"},
		PerKeyPerMinute:     1_000_000,
		PerAddressPerMinute: 1_000_000,
	}
}

// serverWith starts the handler with these options on a test HTTP server, as the server's
// login role.
func serverWith(t *testing.T, databaseURL string, opts api.Options) (*httptest.Server, *pgxpool.Pool) {
	t.Helper()
	pool, err := db.Open(context.Background(), databaseURL, 4)
	if err != nil {
		t.Fatalf("pool: %v", err)
	}
	t.Cleanup(pool.Close)
	srv := httptest.NewServer(api.New(pool, slog.New(slog.NewJSONHandler(io.Discard, nil)), opts))
	t.Cleanup(srv.Close)
	return srv, pool
}

func get(t *testing.T, method, url string, header map[string]string) (*http.Response, map[string]any) {
	t.Helper()
	req, err := http.NewRequest(method, url, nil)
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set("X-Api-Key", testKey)
	for k, v := range header {
		req.Header.Set(k, v)
	}
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = resp.Body.Close() }() // read in full below
	var body map[string]any
	if err := json.NewDecoder(resp.Body).Decode(&body); err != nil {
		t.Fatalf("%s %s: not JSON: %v", method, url, err)
	}
	return resp, body
}

func TestHealthReportsTheDatabase(t *testing.T) {
	d := testdb.New(t)
	srv, _ := serverOn(t, d.ServerURL(t))

	resp, body := get(t, "GET", srv.URL+"/v1/health", nil)
	if resp.StatusCode != 200 || body["status"] != "ok" || body["database"] != "ok" {
		t.Fatalf("health: %d %v", resp.StatusCode, body)
	}
	if ct := resp.Header.Get("Content-Type"); ct != "application/json; charset=utf-8" {
		t.Errorf("content type %q", ct)
	}
	if resp.Header.Get("X-Request-Id") == "" {
		t.Error("no request id")
	}

	// A database that doesn't answer (a closed port): unavailable, with no detail.
	closed, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	addr := closed.Addr().String()
	if err := closed.Close(); err != nil {
		t.Fatal(err)
	}
	down, _ := serverOn(t, "postgres://nobody:x@"+addr+"/observe?sslmode=disable&connect_timeout=1")
	resp, body = get(t, "GET", down.URL+"/v1/health", nil)
	if resp.StatusCode != 503 || body["status"] != "unavailable" || body["database"] != "unavailable" {
		t.Fatalf("health with no database: %d %v", resp.StatusCode, body)
	}
	if len(body) != 2 {
		t.Errorf("health says more than its status: %v", body)
	}

	// The database answers but a read view is gone (migrations not applied): unavailable.
	if _, err := d.Admin.Exec(context.Background(), "DROP VIEW read.hot_areas_v1"); err != nil {
		t.Fatal(err)
	}
	resp, body = get(t, "GET", srv.URL+"/v1/health", nil)
	if resp.StatusCode != 503 || body["database"] != "unavailable" {
		t.Fatalf("health with a view missing: %d %v", resp.StatusCode, body)
	}
}

func TestTheServerRoleReadsTheReadSchemaOnly(t *testing.T) {
	d := testdb.New(t)
	manifest := d.LoadSnapshot(t, baseSnapshot)
	_, pool := serverOn(t, d.ServerURL(t))
	ctx := context.Background()

	// The read views, with the snapshot shifted to now, give what they gave at capture.
	for view, want := range map[string]int64{
		"read.live_stories_v1": manifest.Views["live_stories"], "read.live_places_v1": manifest.Views["live_places"],
		"read.city_feed_v1": manifest.Views["city_feed"], "read.hot_areas_v1": manifest.Views["hot_areas"],
		"read.story_changes_v1": manifest.Views["story_changes"],
	} {
		var got int64
		if err := pool.QueryRow(ctx, "SELECT count(*) FROM "+view).Scan(&got); err != nil {
			t.Fatalf("%s: %v", view, err)
		}
		if got != want {
			t.Errorf("%s: %d rows, %d at capture", view, got, want)
		}
	}
	if manifest.Views["live_stories"] != 65 || manifest.Views["live_places"] != 31 {
		t.Errorf("not the snapshot checked by hand: %v", manifest.Views)
	}

	// Anything else: refused.
	for _, sql := range []string{
		"SELECT count(*) FROM pipeline.stories",
		"SELECT count(*) FROM pipeline.published_items",
		"SELECT count(*) FROM pipeline.categories", // read through read.categories_v1 only
		"SELECT count(*) FROM ingest.raw_items",
		"SELECT count(*) FROM ingest.source_state",
	} {
		var n int64
		err := pool.QueryRow(ctx, sql).Scan(&n)
		var pgErr *pgconn.PgError
		if !errors.As(err, &pgErr) || pgErr.Code != "42501" {
			t.Errorf("%s: want permission denied, got %v", sql, err)
		}
	}
	// Nor the pipeline's functions the views are built on, at another time than now: the
	// role may execute them, but not reach their schema.
	var n int64
	err := pool.QueryRow(ctx, "SELECT count(*) FROM pipeline.live_stories_at(now() - interval '30 days')").Scan(&n)
	var pgErr *pgconn.PgError
	if !errors.As(err, &pgErr) || pgErr.Code != "42501" {
		t.Errorf("pipeline.live_stories_at: want permission denied, got %v", err)
	}
	// Writing is refused by the role itself, even in a transaction asking to write.
	for _, sql := range []string{"CREATE TABLE public.mine (x int)", "CREATE TABLE read.mine (x int)"} {
		tx, err := pool.BeginTx(ctx, pgx.TxOptions{AccessMode: pgx.ReadWrite})
		if err != nil {
			t.Fatal(err)
		}
		_, err = tx.Exec(ctx, sql)
		if !errors.As(err, &pgErr) || pgErr.Code != "42501" {
			t.Errorf("%s in a read-write transaction: want permission denied, got %v", sql, err)
		}
		if err := tx.Rollback(ctx); err != nil {
			t.Fatal(err)
		}
	}
	// And, besides, every session is read-only: every role may make temporary tables, but
	// not in the server's sessions.
	for sql, want := range map[string]string{
		"CREATE TABLE read.mine (x int)": "25006",
		"CREATE TEMP TABLE mine (x int)": "25006",
	} {
		_, err := pool.Exec(ctx, sql)
		var pgErr *pgconn.PgError
		if !errors.As(err, &pgErr) || pgErr.Code != want {
			t.Errorf("%s: want %s (read-only transaction), got %v", sql, want, err)
		}
	}
}

func TestErrorsAreJSONWithAStableCode(t *testing.T) {
	d := testdb.New(t)
	srv, _ := serverOn(t, d.ServerURL(t))

	resp, body := get(t, "GET", srv.URL+"/v1/no-such-thing", nil)
	if resp.StatusCode != 404 || code(body) != "not_found" {
		t.Errorf("unknown path: %d %v", resp.StatusCode, body)
	}
	resp, body = get(t, "POST", srv.URL+"/v1/health", nil)
	if resp.StatusCode != 405 || code(body) != "bad_request" {
		t.Errorf("wrong method: %d %v", resp.StatusCode, body)
	}
	if resp.Header.Get("X-Content-Type-Options") != "nosniff" {
		t.Error("no nosniff")
	}

	// The proxy's request id is kept; an unusable one is replaced.
	resp, _ = get(t, "GET", srv.URL+"/v1/health", map[string]string{"X-Request-Id": "edge-42"})
	if got := resp.Header.Get("X-Request-Id"); got != "edge-42" {
		t.Errorf("request id %q", got)
	}
	resp, _ = get(t, "GET", srv.URL+"/v1/health", map[string]string{"X-Request-Id": "bad id <script>"})
	if got := resp.Header.Get("X-Request-Id"); got == "" || strings.ContainsAny(got, " <>") {
		t.Errorf("request id %q", got)
	}
}

func code(body map[string]any) string {
	e, _ := body["error"].(map[string]any) // nil when the body isn't an error: then ""
	c, _ := e["code"].(string)
	return c
}
