// Package config reads the server's settings from the environment (docs/specs/server-go.md,
// "Program and packages"): nothing secret in the image or the repo, the database password
// from a mounted file.
package config

import (
	"errors"
	"fmt"
	"log/slog"
	"net/url"
	"os"
	"strconv"
	"strings"
)

// Config is what the server needs to start.
type Config struct {
	// Addr is the listen address, e.g. ":8080".
	Addr string
	// DatabaseURL is the server role's connection URL, password included when a password
	// file was given.
	DatabaseURL string
	// DBConns is the pool's maximum number of connections.
	DBConns int32
}

// Load reads the settings through getenv (os.Getenv in production) and readFile
// (os.ReadFile), checking each one.
func Load(getenv func(string) string, readFile func(string) ([]byte, error)) (Config, error) {
	cfg := Config{Addr: Addr(getenv), DBConns: 8}
	raw := strings.TrimSpace(getenv("DATABASE_SERVER_URL"))
	if raw == "" {
		return Config{}, errors.New("DATABASE_SERVER_URL is not set")
	}
	u, err := url.Parse(raw)
	// The parse error isn't passed on: it quotes the URL, which may hold a password.
	if err != nil || (u.Scheme != "postgres" && u.Scheme != "postgresql") || u.Host == "" {
		return Config{}, fmt.Errorf("DATABASE_SERVER_URL is not a postgres:// URL")
	}
	if path := getenv("DATABASE_SERVER_PASSWORD_FILE"); path != "" {
		secret, err := readFile(path)
		if err != nil {
			return Config{}, fmt.Errorf("reading DATABASE_SERVER_PASSWORD_FILE: %w", err)
		}
		password := strings.TrimRight(string(secret), "\r\n")
		if password == "" {
			return Config{}, fmt.Errorf("DATABASE_SERVER_PASSWORD_FILE %s is empty", path)
		}
		user := u.User.Username()
		if user == "" {
			return Config{}, errors.New("DATABASE_SERVER_URL names no user for the password")
		}
		u.User = url.UserPassword(user, password)
	}
	cfg.DatabaseURL = u.String()
	if n := getenv("OBSERVE_SERVER_DB_CONNS"); n != "" {
		conns, err := strconv.ParseInt(n, 10, 32)
		if err != nil || conns < 1 || conns > 100 {
			return Config{}, fmt.Errorf("OBSERVE_SERVER_DB_CONNS must be a number from 1 to 100, not %q", n)
		}
		cfg.DBConns = int32(conns)
	}
	return cfg, nil
}

// DefaultAddr is where the server listens without OBSERVE_SERVER_ADDR.
const DefaultAddr = ":8080"

// Addr is the listen address (the health command needs it alone).
func Addr(getenv func(string) string) string {
	if a := getenv("OBSERVE_SERVER_ADDR"); a != "" {
		return a
	}
	return DefaultAddr
}

// LogValue keeps the database URL (and its password) out of logs.
func (c Config) LogValue() slog.Value {
	return slog.GroupValue(slog.String("addr", c.Addr), slog.Int("db_conns", int(c.DBConns)))
}

// FromEnv is Load on the process environment and file system.
func FromEnv() (Config, error) {
	return Load(os.Getenv, os.ReadFile)
}
