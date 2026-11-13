package config

import (
	"errors"
	"net/url"
	"testing"
)

func env(values map[string]string) func(string) string {
	return func(k string) string { return values[k] }
}

func TestThePasswordComesFromItsFileAndNothingIsGuessed(t *testing.T) {
	files := map[string]string{"/run/secrets/pw": "s3cret/with:chars\n"}
	read := func(p string) ([]byte, error) {
		if v, ok := files[p]; ok {
			return []byte(v), nil
		}
		return nil, errors.New("no such file")
	}
	cfg, err := Load(env(map[string]string{
		"DATABASE_SERVER_URL":           "postgres://observe_server@postgres:5432/observe?sslmode=disable",
		"DATABASE_SERVER_PASSWORD_FILE": "/run/secrets/pw",
	}), read)
	if err != nil {
		t.Fatal(err)
	}
	if cfg.Addr != ":8080" || cfg.DBConns != 8 {
		t.Errorf("defaults: %+v", cfg)
	}
	u, err := url.Parse(cfg.DatabaseURL)
	if err != nil {
		t.Fatal(err)
	}
	password, _ := u.User.Password()
	if u.User.Username() != "observe_server" || password != "s3cret/with:chars" || u.Host != "postgres:5432" ||
		u.Query().Get("sslmode") != "disable" {
		t.Errorf("url: %s", cfg.DatabaseURL)
	}

	for name, values := range map[string]map[string]string{
		"no url":       {},
		"not postgres": {"DATABASE_SERVER_URL": "mysql://x@h/db"},
		"missing file": {"DATABASE_SERVER_URL": "postgres://u@h/db", "DATABASE_SERVER_PASSWORD_FILE": "/nope"},
		"no user":      {"DATABASE_SERVER_URL": "postgres://h/db", "DATABASE_SERVER_PASSWORD_FILE": "/run/secrets/pw"},
		"bad conns":    {"DATABASE_SERVER_URL": "postgres://u@h/db", "OBSERVE_SERVER_DB_CONNS": "0"},
		"not a number": {"DATABASE_SERVER_URL": "postgres://u@h/db", "OBSERVE_SERVER_DB_CONNS": "many"},
	} {
		if _, err := Load(env(values), read); err == nil {
			t.Errorf("%s: accepted", name)
		}
	}
}

func TestAccessRulesFromTheEnvironment(t *testing.T) {
	noFiles := func(string) ([]byte, error) { return nil, errors.New("no files here") }
	hash := "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
	cfg, err := Load(env(map[string]string{
		"DATABASE_SERVER_URL":            "postgres://u@h/db",
		"OBSERVE_SERVER_API_KEYS":        "web=" + hash + ", ",
		"OBSERVE_SERVER_CORS_ORIGINS":    "https://Map.Example.vn:443/, http://localhost:5173",
		"OBSERVE_SERVER_TRUSTED_PROXIES": "172.18.0.0/16",
		"OBSERVE_SERVER_CACHE_SECONDS":   "0",
	}), noFiles)
	if err != nil {
		t.Fatal(err)
	}
	a := cfg.Access
	if a.Keys[hash] != "web" || len(a.Keys) != 1 || len(a.Origins) != 2 || a.Origins[0] != "https://map.example.vn" ||
		a.Origins[1] != "http://localhost:5173" ||
		len(a.TrustedProxies) != 1 || a.CacheTTL != 0 || a.PerKeyPerMinute != 600 || a.PerAddressPerMinute != 120 {
		t.Errorf("access %+v", a)
	}
	defaults, err := Load(env(map[string]string{"DATABASE_SERVER_URL": "postgres://u@h/db"}), noFiles)
	if err != nil || len(defaults.Access.Keys) != 0 || defaults.Access.CacheTTL.Seconds() != 20 {
		t.Errorf("defaults %+v %v", defaults.Access, err)
	}

	for name, values := range map[string]map[string]string{
		"a raw key, not its hash": {"OBSERVE_SERVER_API_KEYS": "web=my-secret-key"},
		"no app name":             {"OBSERVE_SERVER_API_KEYS": "=" + hash},
		"an origin with a path":   {"OBSERVE_SERVER_CORS_ORIGINS": "https://map.example.vn/app"},
		"not an origin":           {"OBSERVE_SERVER_CORS_ORIGINS": "map.example.vn"},
		"a bad proxy range":       {"OBSERVE_SERVER_TRUSTED_PROXIES": "proxy"},
		"cache too long":          {"OBSERVE_SERVER_CACHE_SECONDS": "300"},
		"no rate":                 {"OBSERVE_SERVER_RATE_PER_KEY": "0"},
		"one key twice":           {"OBSERVE_SERVER_API_KEYS": "web=" + hash + ",app=" + hash},
		"userinfo":                {"OBSERVE_SERVER_CORS_ORIGINS": "https://me@map.example.vn"},
	} {
		values["DATABASE_SERVER_URL"] = "postgres://u@h/db"
		if _, err := Load(env(values), noFiles); err == nil {
			t.Errorf("%s: accepted", name)
		}
	}
}
