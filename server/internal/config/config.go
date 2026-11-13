// Package config reads the server's settings from the environment (docs/specs/server-go.md,
// "Program and packages"): nothing secret in the image or the repo, the database password
// from a mounted file.
package config

import (
	"errors"
	"fmt"
	"log/slog"
	"net"
	"net/netip"
	"net/url"
	"os"
	"regexp"
	"strconv"
	"strings"
	"time"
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
	// Access are the access rules: keys, origins, limits, cache.
	Access Access
}

// Access are the access rules from the environment (system spec, "Auth", "Caching",
// "Limits"; docs/specs/server-go.md, "Keys, CORS, limits and cache").
type Access struct {
	// Keys: each app's key hash (hex SHA-256) → its name (OBSERVE_SERVER_API_KEYS,
	// "app=<hash>,…"). None: every data request is unauthorized.
	Keys map[string]string
	// Origins: the web origins allowed (OBSERVE_SERVER_CORS_ORIGINS, comma-separated).
	Origins []string
	// PerKeyPerMinute (OBSERVE_SERVER_RATE_PER_KEY, default 600) and PerAddressPerMinute
	// (OBSERVE_SERVER_RATE_PER_ADDRESS, default 120): requests a minute.
	PerKeyPerMinute, PerAddressPerMinute int
	// TrustedProxies: the proxies whose X-Forwarded-For is believed
	// (OBSERVE_SERVER_TRUSTED_PROXIES, CIDRs).
	TrustedProxies []netip.Prefix
	// CacheTTL: OBSERVE_SERVER_CACHE_SECONDS, default 20, from 0 (off) to 60.
	CacheTTL time.Duration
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
	if cfg.Access, err = loadAccess(getenv); err != nil {
		return Config{}, err
	}
	return cfg, nil
}

var keyHash = regexp.MustCompile(`^[0-9a-f]{64}$`)

func loadAccess(getenv func(string) string) (Access, error) {
	a := Access{Keys: map[string]string{}}
	for _, entry := range list(getenv("OBSERVE_SERVER_API_KEYS")) {
		app, hash, ok := strings.Cut(entry, "=")
		if !ok || strings.TrimSpace(app) == "" || !keyHash.MatchString(hash) {
			return Access{}, fmt.Errorf(
				"OBSERVE_SERVER_API_KEYS: each entry is app=<64 hex characters> (observe-server new-key), not %q", entry)
		}
		if other, dup := a.Keys[hash]; dup {
			return Access{}, fmt.Errorf("OBSERVE_SERVER_API_KEYS: %s and %s have the same key", other, app)
		}
		a.Keys[hash] = strings.TrimSpace(app)
	}
	for _, origin := range list(getenv("OBSERVE_SERVER_CORS_ORIGINS")) {
		u, err := url.Parse(origin)
		if err != nil || (u.Scheme != "https" && u.Scheme != "http") || u.Host == "" || (u.Path != "" && u.Path != "/") ||
			u.RawQuery != "" || u.User != nil || u.Fragment != "" {
			return Access{}, fmt.Errorf("OBSERVE_SERVER_CORS_ORIGINS: %q is not an origin like https://map.example.vn", origin)
		}
		// As browsers send it: lower case, no default port.
		scheme, host := strings.ToLower(u.Scheme), strings.ToLower(u.Hostname())
		if port := u.Port(); port != "" && !(scheme == "https" && port == "443") && !(scheme == "http" && port == "80") {
			host = net.JoinHostPort(host, port)
		}
		a.Origins = append(a.Origins, scheme+"://"+host)
	}
	for _, cidr := range list(getenv("OBSERVE_SERVER_TRUSTED_PROXIES")) {
		prefix, err := netip.ParsePrefix(cidr)
		if err != nil {
			return Access{}, fmt.Errorf("OBSERVE_SERVER_TRUSTED_PROXIES: %q: %w", cidr, err)
		}
		a.TrustedProxies = append(a.TrustedProxies, prefix)
	}
	number := func(name string, fallback, low, high int) (int, error) {
		v := getenv(name)
		if v == "" {
			return fallback, nil
		}
		n, err := strconv.Atoi(v)
		if err != nil || n < low || n > high {
			return 0, fmt.Errorf("%s must be a whole number from %d to %d, not %q", name, low, high, v)
		}
		return n, nil
	}
	var err error
	if a.PerKeyPerMinute, err = number("OBSERVE_SERVER_RATE_PER_KEY", 600, 1, 100_000); err != nil {
		return Access{}, err
	}
	if a.PerAddressPerMinute, err = number("OBSERVE_SERVER_RATE_PER_ADDRESS", 120, 1, 100_000); err != nil {
		return Access{}, err
	}
	seconds, err := number("OBSERVE_SERVER_CACHE_SECONDS", 20, 0, 60)
	if err != nil {
		return Access{}, err
	}
	a.CacheTTL = time.Duration(seconds) * time.Second
	return a, nil
}

// list splits a comma-separated value, dropping empty entries.
func list(v string) []string {
	var out []string
	for _, item := range strings.Split(v, ",") {
		if item = strings.TrimSpace(item); item != "" {
			out = append(out, item)
		}
	}
	return out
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
	apps := make([]string, 0, len(c.Access.Keys))
	for _, app := range c.Access.Keys {
		apps = append(apps, app)
	}
	return slog.GroupValue(slog.String("addr", c.Addr), slog.Int("db_conns", int(c.DBConns)),
		slog.Any("apps", apps), slog.Any("origins", c.Access.Origins),
		slog.Int("per_key_per_minute", c.Access.PerKeyPerMinute),
		slog.Int("per_address_per_minute", c.Access.PerAddressPerMinute),
		slog.String("cache_ttl", c.Access.CacheTTL.String()), slog.Any("trusted_proxies", c.Access.TrustedProxies))
}

// FromEnv is Load on the process environment and file system.
func FromEnv() (Config, error) {
	return Load(os.Getenv, os.ReadFile)
}
