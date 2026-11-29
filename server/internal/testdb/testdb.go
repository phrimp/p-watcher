// Package testdb is the server tests' database (docs/specs/server-go.md, "Testing
// Decisions"): the test stack's throwaway Postgres + PostGIS, a template database migrated
// with dbmate once per test binary, a copy per test, the server's login role, and the
// read-model snapshot loader. Tests only.
package testdb

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgconn"
	"github.com/jackc/pgx/v5/pgxpool"
)

const defaultAdminURL = "postgres://postgres:postgres@postgres:5432/postgres?sslmode=disable"

// ServerRole is the login role tests connect the server as: a member of read_reader, as
// db-init makes observe_server live. Roles are cluster-wide, so every test shares it.
const (
	ServerRole     = "observe_server_test"
	serverPassword = "server-test-not-a-secret"
)

var (
	templateOnce sync.Once
	templateName string
	templateErr  error
	// CREATE DATABASE ... TEMPLATE fails while another session uses the template, and
	// copying counts: one copy at a time per test binary.
	copyMu  sync.Mutex
	counter atomic.Int64
)

// AdminURL is the test server's superuser URL (DATABASE_ADMIN_URL).
func AdminURL() string {
	if u := os.Getenv("DATABASE_ADMIN_URL"); u != "" {
		return u
	}
	return defaultAdminURL
}

func withDatabase(raw, database string, user *url.Userinfo) string {
	u, err := url.Parse(raw)
	if err != nil {
		panic(fmt.Sprintf("DATABASE_ADMIN_URL doesn't parse: %v", err)) // a broken test setup
	}
	u.Path = "/" + database
	if user != nil {
		u.User = user
	}
	return u.String()
}

func dir(env, fallback string) string {
	if d := os.Getenv(env); d != "" {
		return d
	}
	return fallback
}

// CorpusDir is the committed corpus (OBSERVE_CORPUS_DIR in the test stack).
func CorpusDir() string { return dir("OBSERVE_CORPUS_DIR", "../../../corpus") }

func migrationsDir() string { return dir("OBSERVE_MIGRATIONS_DIR", "../../../db/migrations") }

func uniqueName(prefix string) string {
	return fmt.Sprintf("%s_%d_%x_%d", prefix, os.Getpid(), time.Now().UnixNano()&0xffffff, counter.Add(1))
}

func exec1(ctx context.Context, sql string) error {
	conn, err := pgx.Connect(ctx, AdminURL())
	if err != nil {
		return fmt.Errorf("connecting as admin: %w", err)
	}
	defer func() {
		if err := conn.Close(ctx); err != nil {
			fmt.Fprintf(os.Stderr, "testdb: closing the admin connection: %v\n", err)
		}
	}()
	if _, err := conn.Exec(ctx, sql); err != nil {
		return fmt.Errorf("%s: %w", sql, err)
	}
	return nil
}

func template(ctx context.Context) (string, error) {
	templateOnce.Do(func() {
		name := uniqueName("server_tmpl")
		if templateErr = exec1(ctx, fmt.Sprintf(`CREATE DATABASE "%s"`, name)); templateErr != nil {
			return
		}
		out, err := exec.CommandContext(ctx, "dbmate", "--url", withDatabase(AdminURL(), name, nil),
			"--migrations-dir", migrationsDir(), "--no-dump-schema", "up").CombinedOutput()
		if err != nil {
			templateErr = fmt.Errorf("dbmate up: %w\n%s", err, out)
			return
		}
		templateName = name
	})
	return templateName, templateErr
}

// DB is one test's database.
type DB struct {
	Name string
	// Admin is the superuser: it plays the pipeline (loading the snapshot) and inspects.
	Admin *pgxpool.Pool
}

// New is a fresh, migrated database, dropped when the test ends.
func New(t testing.TB) *DB {
	t.Helper()
	ctx := context.Background()
	tmpl, err := template(ctx)
	if err != nil {
		t.Fatalf("template database: %v", err)
	}
	name := uniqueName("server_test")
	copyMu.Lock()
	err = exec1(ctx, fmt.Sprintf(`CREATE DATABASE "%s" TEMPLATE "%s"`, name, tmpl))
	copyMu.Unlock()
	if err != nil {
		t.Fatalf("test database: %v", err)
	}
	admin, err := pgxpool.New(ctx, withDatabase(AdminURL(), name, nil))
	if err != nil {
		t.Fatalf("admin pool: %v", err)
	}
	db := &DB{Name: name, Admin: admin}
	t.Cleanup(func() {
		admin.Close()
		// The test stack's Postgres is thrown away after the run: a database left behind
		// only takes tmpfs until then, so a failure here is reported, not fatal.
		if err := exec1(context.Background(), fmt.Sprintf(`DROP DATABASE IF EXISTS "%s" WITH (FORCE)`, name)); err != nil {
			t.Logf("test database %s not dropped: %v", name, err)
		}
	})
	return db
}

// ServerURL is this database's URL for the server's login role (created on first use).
func (d *DB) ServerURL(t testing.TB) string {
	t.Helper()
	ctx := context.Background()
	create := fmt.Sprintf(`CREATE ROLE %s LOGIN PASSWORD '%s' IN ROLE read_reader`, ServerRole, serverPassword)
	if err := exec1(ctx, create); err != nil {
		// Another test (or test binary) made it first: that one is the same role.
		var pgErr *pgconn.PgError
		if !errors.As(err, &pgErr) || (pgErr.Code != "42710" && pgErr.Code != "23505") {
			t.Fatalf("server role: %v", err)
		}
	}
	if _, err := d.Admin.Exec(ctx, fmt.Sprintf(`GRANT CONNECT ON DATABASE "%s" TO %s`, d.Name, ServerRole)); err != nil {
		t.Fatalf("granting connect: %v", err)
	}
	// The admin URL's query (sslmode) comes along.
	return withDatabase(AdminURL(), d.Name, url.UserPassword(ServerRole, serverPassword))
}

// Manifest is a snapshot.yaml: when it was captured, and how many rows each
// read view gave then.
type Manifest struct {
	CapturedAt time.Time
	Views      map[string]int64
}

func readManifest(path string) (Manifest, error) {
	f, err := os.Open(path)
	if err != nil {
		return Manifest{}, err
	}
	defer func() { _ = f.Close() }() // read only: nothing to lose on close
	m := Manifest{Views: map[string]int64{}}
	scanner := bufio.NewScanner(f)
	for scanner.Scan() {
		line := scanner.Text()
		if strings.HasPrefix(line, "#") || strings.TrimSpace(line) == "" {
			continue
		}
		key, value, ok := strings.Cut(strings.TrimSpace(line), ":")
		if !ok {
			return Manifest{}, fmt.Errorf("%s: unreadable line %q", path, line)
		}
		value = strings.Trim(strings.TrimSpace(value), `"`)
		switch {
		case key == "captured_at":
			if m.CapturedAt, err = time.Parse(time.RFC3339, value); err != nil {
				return Manifest{}, fmt.Errorf("%s: captured_at: %w", path, err)
			}
		case key == "views_at_capture":
		case strings.HasPrefix(line, "  "):
			n, err := strconv.ParseInt(value, 10, 64)
			if err != nil {
				return Manifest{}, fmt.Errorf("%s: %s: %w", path, key, err)
			}
			m.Views[key] = n
		default:
			return Manifest{}, fmt.Errorf("%s: unknown key %q", path, key)
		}
	}
	if err := scanner.Err(); err != nil {
		return Manifest{}, fmt.Errorf("%s: %w", path, err)
	}
	if m.CapturedAt.IsZero() {
		return Manifest{}, fmt.Errorf("%s: no captured_at", path)
	}
	return m, nil
}

// snapshotTables are loaded in this order (foreign keys), each from <name>.jsonl. The
// snapshot holds only what the views show: `fill` gives the columns it leaves out neutral
// values (a jsonb expression of the row, $1, and the capture time, $2), under the row's own.
// Categories (read.categories_v1, slice K.1) come with snapshots captured since; one
// captured before has none.
var snapshotTables = []struct{ file, table, fill string }{
	{"categories", "pipeline.categories", `'{}'::jsonb`},
	{"places", "pipeline.places", `jsonb_build_object('types', '[]'::jsonb, 'created_at', $2::timestamptz, 'updated_at', $2::timestamptz)`},
	{"stories", "pipeline.stories", `jsonb_build_object('summary', '', 'placed', false, 'stage_version', 'snapshot',
		'created_at', $1::jsonb->'first_seen', 'updated_at', $1::jsonb->'last_seen')`},
	{"published_items", "pipeline.published_items",
		`jsonb_build_object('stage_version', 'snapshot', 'published_at', $1::jsonb->'item_time')`},
	{"mentions", "pipeline.mentions", `jsonb_build_object('place_text', '', 'district', '', 'decided_by', 'snapshot',
		'stage_version', 'snapshot', 'resolved_at', $2::timestamptz)`},
	{"hot_areas", "pipeline.hot_areas", `'{}'::jsonb`},
	{"story_changes", "pipeline.story_changes", `'{}'::jsonb`},
}

// shiftedTables have every timestamp moved by (now - captured_at) after loading.
var shiftedTables = []string{
	"ingest.raw_items", "pipeline.item_states", "pipeline.places", "pipeline.stories", "pipeline.published_items",
	"pipeline.mentions", "pipeline.hot_areas", "pipeline.story_changes",
}

func lines(path string, each func(line []byte) error) error {
	f, err := os.Open(path)
	if err != nil {
		return err
	}
	defer func() { _ = f.Close() }() // read only: nothing to lose on close
	scanner := bufio.NewScanner(f)
	scanner.Buffer(make([]byte, 1<<20), 1<<24)
	for scanner.Scan() {
		if len(strings.TrimSpace(scanner.Text())) == 0 {
			continue
		}
		if err := each(scanner.Bytes()); err != nil {
			return fmt.Errorf("%s: %w", path, err)
		}
	}
	return scanner.Err()
}

// LoadSnapshot loads corpus/snapshots/<name> as the pipeline left it, with every time
// shifted by (now - captured_at), so the read views give what they gave at capture. The
// inbox rows the foreign keys need are stood in from the published items, without text.
func (d *DB) LoadSnapshot(t testing.TB, name string) Manifest {
	t.Helper()
	return d.load(t, name, nil)
}

// LoadSnapshotAt loads the snapshot shifted by (now - asOf) instead, so the read views
// work out liveness at `asOf` (before the capture): the stories first seen by then and not
// expired then. It is no full rewind: a story keeps its capture-time state, last update
// and expiry, its sources, places and segment may come from items published after `asOf`,
// and the manifest's counts are the capture's. Tests that use it pick stories whose rows
// didn't change after `asOf`.
func (d *DB) LoadSnapshotAt(t testing.TB, name string, asOf time.Time) Manifest {
	t.Helper()
	return d.load(t, name, &asOf)
}

func (d *DB) load(t testing.TB, name string, asOf *time.Time) Manifest {
	t.Helper()
	manifest, err := Load(context.Background(), d.Admin, filepath.Join(CorpusDir(), "snapshots", name), asOf)
	if err != nil {
		t.Fatalf("snapshot %s: %v", name, err)
	}
	return manifest
}

// Load loads the snapshot in `root` into the database `admin` (a superuser) reaches: as at
// capture, or as of `asOf` (see LoadSnapshotAt), in one transaction. Outside tests, the
// end-to-end stack's seeding (cmd/observe-testdata) uses it.
//
// A folder with an `overlay.yaml` instead of a `snapshot.yaml` is an overlay: rows of the
// same files, each optional, loaded after its `base` snapshot (a sibling folder) in the
// same transaction and shifted with it, so their times read as at the base's capture. The
// manifest is the base's.
func Load(ctx context.Context, admin *pgxpool.Pool, root string, asOf *time.Time) (_ Manifest, err error) {
	dirs := []string{root}
	if base, ok, err := readOverlay(filepath.Join(root, "overlay.yaml")); err != nil {
		return Manifest{}, fmt.Errorf("overlay: %w", err)
	} else if ok {
		dirs = []string{filepath.Join(filepath.Dir(root), base), root}
	}
	manifest, err := readManifest(filepath.Join(dirs[0], "snapshot.yaml"))
	if err != nil {
		return Manifest{}, fmt.Errorf("manifest: %w", err)
	}
	tx, err := admin.Begin(ctx)
	if err != nil {
		return Manifest{}, fmt.Errorf("begin: %w", err)
	}
	defer func() {
		// After a commit this is a no-op; after a failure it undoes the half-load.
		if rbErr := tx.Rollback(ctx); rbErr != nil && !errors.Is(rbErr, pgx.ErrTxClosed) {
			err = errors.Join(err, fmt.Errorf("rollback: %w", rbErr))
		}
	}()
	for i, dir := range dirs {
		if err := loadRows(ctx, tx, dir, manifest.CapturedAt, i > 0); err != nil {
			return Manifest{}, err
		}
	}
	var now time.Time
	if err := tx.QueryRow(ctx, `SELECT now()`).Scan(&now); err != nil {
		return Manifest{}, fmt.Errorf("now: %w", err)
	}
	at := manifest.CapturedAt
	if asOf != nil {
		at = *asOf
	}
	if err := shiftTimes(ctx, tx, now.Sub(at)); err != nil {
		return Manifest{}, fmt.Errorf("shifting the times: %w", err)
	}
	// The rows came with their ids: the sequences move past them, so later writes (a test's
	// own) get new ones, as on the live database.
	for _, table := range []string{"pipeline.stories", "pipeline.story_changes"} {
		if _, err := tx.Exec(ctx, fmt.Sprintf(
			`SELECT setval(pg_get_serial_sequence('%s', 'id'), greatest((SELECT max(id) FROM %s), 1))`, table, table),
		); err != nil {
			return Manifest{}, fmt.Errorf("sequence of %s: %w", table, err)
		}
	}
	if err := tx.Commit(ctx); err != nil {
		return Manifest{}, fmt.Errorf("commit: %w", err)
	}
	return manifest, nil
}

// loadRows loads one folder's rows (a snapshot's, or an overlay's: `optional`, any file may
// be missing) in tx, standing in the inbox rows the published items need.
func loadRows(ctx context.Context, tx pgx.Tx, dir string, capturedAt time.Time, optional bool) error {
	// Missing: an overlay without this file, or a snapshot captured before the table existed.
	missing := func(path string, mayMiss bool) bool {
		_, err := os.Stat(path)
		return mayMiss && errors.Is(err, os.ErrNotExist)
	}
	items := filepath.Join(dir, "published_items.jsonl")
	if missing(items, optional) {
		items = os.DevNull // no items: nothing to stand in
	}
	err := lines(items, func(line []byte) error {
		var item struct {
			ID       int64     `json:"raw_item_id"`
			SourceID string    `json:"source_id"`
			URL      string    `json:"url"`
			ItemTime time.Time `json:"item_time"`
		}
		if err := json.Unmarshal(line, &item); err != nil {
			return err
		}
		if _, err := tx.Exec(ctx,
			`INSERT INTO ingest.raw_items (id, schema_version, source_id, item_kind, external_id, url, fetched_at,
			     content_hash, version, first_seen_at)
			 OVERRIDING SYSTEM VALUE
			 VALUES ($1, 1, $2, 'post', $5, $3, $4, 'snapshot', 1, $4)`,
			item.ID, item.SourceID, item.URL, item.ItemTime, fmt.Sprintf("snapshot-%d", item.ID)); err != nil {
			return err
		}
		_, err := tx.Exec(ctx,
			`INSERT INTO pipeline.item_states (raw_item_id, state, updated_at) VALUES ($1, 'published', $2)`,
			item.ID, item.ItemTime)
		return err
	})
	if err != nil {
		return fmt.Errorf("items: %w", err)
	}
	for _, s := range snapshotTables {
		// Every statement names both parameters (a fill may use neither): their types are then known.
		insert := fmt.Sprintf(`INSERT INTO %s SELECT * FROM jsonb_populate_record(NULL::%s, (%s) || $1::jsonb)
			WHERE $2::timestamptz IS NOT NULL`, s.table, s.table, s.fill)
		path := filepath.Join(dir, s.file+".jsonl")
		if missing(path, optional || s.file == "categories") {
			continue
		}
		err := lines(path, func(line []byte) error {
			_, err := tx.Exec(ctx, insert, string(line), capturedAt)
			return err
		})
		if err != nil {
			return fmt.Errorf("%s: %w", s.file, err)
		}
	}
	return nil
}

// readOverlay reads an overlay.yaml: the base snapshot's folder name (ok false: no such file).
func readOverlay(path string) (string, bool, error) {
	raw, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		return "", false, nil
	}
	if err != nil {
		return "", false, err
	}
	for _, line := range strings.Split(string(raw), "\n") {
		if key, value, ok := strings.Cut(strings.TrimSpace(line), ":"); ok && key == "base" {
			base := strings.Trim(strings.TrimSpace(value), `"`)
			if base == "" || strings.ContainsAny(base, "/\\") {
				return "", false, fmt.Errorf("%s: base must name a sibling snapshot folder", path)
			}
			return base, true, nil
		}
	}
	return "", false, fmt.Errorf("%s: no base", path)
}

// shiftTimes moves every timestamp of the snapshot's tables by `by`.
func shiftTimes(ctx context.Context, tx pgx.Tx, by time.Duration) error {
	shift := fmt.Sprintf("%d microseconds", by.Microseconds())
	for _, table := range shiftedTables {
		schema, name, _ := strings.Cut(table, ".")
		rows, err := tx.Query(ctx, `SELECT column_name FROM information_schema.columns
			WHERE table_schema = $1 AND table_name = $2 AND data_type = 'timestamp with time zone'`, schema, name)
		if err != nil {
			return fmt.Errorf("columns of %s: %w", table, err)
		}
		columns, err := pgx.CollectRows(rows, pgx.RowTo[string])
		if err != nil {
			return fmt.Errorf("columns of %s: %w", table, err)
		}
		if len(columns) == 0 {
			continue
		}
		sets := make([]string, len(columns))
		for i, c := range columns {
			column := pgx.Identifier{c}.Sanitize()
			sets[i] = fmt.Sprintf(`%s = %s + $1::interval`, column, column)
		}
		if _, err := tx.Exec(ctx, fmt.Sprintf(`UPDATE %s SET %s`, table, strings.Join(sets, ", ")), shift); err != nil {
			return fmt.Errorf("shifting %s: %w", table, err)
		}
	}
	return nil
}

// Advance makes `by` pass for the read views: every loaded time moves back by it, so now
// stands `by` later in the snapshot (a snapshot loaded as of T then reads as of T + by).
// Ids, and so change cursors, are untouched.
func (d *DB) Advance(t testing.TB, by time.Duration) {
	t.Helper()
	ctx := context.Background()
	tx, err := d.Admin.Begin(ctx)
	if err != nil {
		t.Fatalf("begin: %v", err)
	}
	if err := shiftTimes(ctx, tx, -by); err != nil {
		if rbErr := tx.Rollback(ctx); rbErr != nil {
			t.Logf("rollback: %v", rbErr)
		}
		t.Fatalf("advancing: %v", err)
	}
	if err := tx.Commit(ctx); err != nil {
		t.Fatalf("commit: %v", err)
	}
}
