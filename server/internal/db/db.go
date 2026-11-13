// Package db opens the server's connection pool (docs/specs/server-go.md, "Program and
// packages"): every session read-only, with a statement timeout, as the server role.
package db

import (
	"context"
	"fmt"
	"time"

	"github.com/jackc/pgx/v5/pgxpool"
)

// StatementTimeout bounds one query, so a slow one can't hold a connection.
const StatementTimeout = 5 * time.Second

// Open builds the pool for databaseURL. It doesn't wait for the database: a server started
// before Postgres reports itself unavailable until it answers.
func Open(ctx context.Context, databaseURL string, maxConns int32) (*pgxpool.Pool, error) {
	cfg, err := pgxpool.ParseConfig(databaseURL)
	if err != nil {
		// The parse error can quote the URL, password included: not passed on.
		return nil, fmt.Errorf("the database URL doesn't parse")
	}
	cfg.MaxConns = maxConns
	cfg.ConnConfig.ConnectTimeout = 5 * time.Second
	params := cfg.ConnConfig.RuntimeParams
	params["default_transaction_read_only"] = "on"
	params["statement_timeout"] = fmt.Sprintf("%d", StatementTimeout.Milliseconds())
	params["application_name"] = "observe-server"
	// Times the database writes into JSON (to_jsonb of a timestamptz) read as UTC, like
	// every time the server sends.
	params["TimeZone"] = "UTC"
	pool, err := pgxpool.NewWithConfig(ctx, cfg)
	if err != nil {
		return nil, fmt.Errorf("creating the pool: %w", err)
	}
	return pool, nil
}
