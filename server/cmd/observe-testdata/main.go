// observe-testdata seeds the end-to-end test stack's database (docs/specs/web.md,
// "Testing"): it creates the database, migrates it with dbmate, makes the server's login
// role and loads the read-model snapshot with its times shifted to now. Tests only: the
// runtime image holds observe-server alone.
//
//	observe-testdata seed --database e2e --snapshot /src/corpus/snapshots/read-20261113-groups \
//	    --role observe_server_e2e --password e2e
//
// DATABASE_ADMIN_URL names the server (a superuser); OBSERVE_MIGRATIONS_DIR the migrations.
package main

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"net/url"
	"os"
	"os/exec"
	"regexp"

	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgconn"
	"github.com/jackc/pgx/v5/pgxpool"

	"observe/server/internal/testdb"
)

var safePassword = regexp.MustCompile(`^[A-Za-z0-9_-]+$`)

func main() {
	if err := run(os.Args[1:]); err != nil {
		fmt.Fprintf(os.Stderr, "observe-testdata: %v\n", err)
		os.Exit(1)
	}
}

func run(args []string) error {
	if len(args) == 0 || args[0] != "seed" {
		return errors.New("usage: observe-testdata seed --database D --snapshot DIR --role R --password P")
	}
	flags := flag.NewFlagSet("seed", flag.ContinueOnError)
	database := flags.String("database", "e2e", "the database to make")
	snapshot := flags.String("snapshot", "", "the snapshot folder")
	role := flags.String("role", "observe_server_e2e", "the server's login role")
	password := flags.String("password", "", "its password")
	if err := flags.Parse(args[1:]); err != nil {
		return err
	}
	if *snapshot == "" || *password == "" {
		return errors.New("--snapshot and --password are required")
	}
	// Written into SQL below: letters, digits, _ and - only, so it needs no quoting.
	if !safePassword.MatchString(*password) {
		return errors.New("--password: letters, digits, _ and - only")
	}
	ctx := context.Background()
	admin := testdb.AdminURL()
	if err := execIgnoring(ctx, admin, fmt.Sprintf(`CREATE DATABASE %s`, pgx.Identifier{*database}.Sanitize()),
		"42P04"); err != nil { // 42P04: it exists (a rerun)
		return err
	}
	dbURL, err := url.Parse(admin)
	if err != nil {
		// Not passed on: the parse error quotes the URL, password included.
		return fmt.Errorf("DATABASE_ADMIN_URL doesn't parse")
	}
	dbURL.Path = "/" + *database
	out, err := exec.CommandContext(ctx, "dbmate", "--url", dbURL.String(), "--migrations-dir",
		os.Getenv("OBSERVE_MIGRATIONS_DIR"), "--no-dump-schema", "up").CombinedOutput()
	if err != nil {
		return fmt.Errorf("dbmate up: %w\n%s", err, out)
	}
	ident := pgx.Identifier{*role}.Sanitize()
	if err := execIgnoring(ctx, admin, fmt.Sprintf(`CREATE ROLE %s LOGIN PASSWORD '%s' IN ROLE read_reader`, ident,
		*password), "42710"); err != nil { // 42710: it exists (a rerun)
		return errors.New("creating the server's role failed (the statement holds its password: not shown)")
	}
	pool, err := pgxpool.New(ctx, dbURL.String())
	if err != nil {
		return fmt.Errorf("connecting to %s: %w", *database, err)
	}
	defer pool.Close()
	if _, err := pool.Exec(ctx, fmt.Sprintf(`GRANT CONNECT ON DATABASE %s TO %s`,
		pgx.Identifier{*database}.Sanitize(), ident)); err != nil {
		return fmt.Errorf("granting connect: %w", err)
	}
	var stories int64
	if err := pool.QueryRow(ctx, `SELECT count(*) FROM pipeline.stories`).Scan(&stories); err != nil {
		return fmt.Errorf("counting stories: %w", err)
	}
	if stories > 0 {
		fmt.Println("observe-testdata: the snapshot is loaded already")
		return nil
	}
	manifest, err := testdb.Load(ctx, pool, *snapshot, nil)
	if err != nil {
		return fmt.Errorf("loading the snapshot: %w", err)
	}
	fmt.Printf("observe-testdata: snapshot loaded (captured %s): %v\n", manifest.CapturedAt, manifest.Views)
	return nil
}

// execIgnoring runs sql on the admin database, an error with code `ignore` being no error.
func execIgnoring(ctx context.Context, admin, sql, ignore string) error {
	conn, err := pgx.Connect(ctx, admin)
	if err != nil {
		return fmt.Errorf("connecting as admin: %w", err)
	}
	defer func() {
		if err := conn.Close(ctx); err != nil {
			fmt.Fprintf(os.Stderr, "observe-testdata: closing the admin connection: %v\n", err)
		}
	}()
	_, err = conn.Exec(ctx, sql)
	var pgErr *pgconn.PgError
	if errors.As(err, &pgErr) && pgErr.Code == ignore {
		return nil
	}
	if err != nil {
		return fmt.Errorf("%s: %w", sql, err)
	}
	return nil
}
