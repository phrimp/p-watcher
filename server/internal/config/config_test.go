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
