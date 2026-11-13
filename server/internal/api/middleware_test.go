package api

import (
	"bytes"
	"encoding/json"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

// logLines decodes the JSON log lines written to buf.
func logLines(t *testing.T, buf *bytes.Buffer) []map[string]any {
	t.Helper()
	var out []map[string]any
	for _, line := range strings.Split(strings.TrimSpace(buf.String()), "\n") {
		var m map[string]any
		if err := json.Unmarshal([]byte(line), &m); err != nil {
			t.Fatalf("log line %q: %v", line, err)
		}
		out = append(out, m)
	}
	return out
}

func TestAPanicIsAnUnavailableErrorAndIsLoggedWithTheRequest(t *testing.T) {
	var buf bytes.Buffer
	s := &server{log: slog.New(slog.NewJSONHandler(&buf, nil)), paths: map[string]bool{}}
	h := s.logged(s.recovered(http.HandlerFunc(func(http.ResponseWriter, *http.Request) { panic("boom") })))

	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, httptest.NewRequest("GET", "/v1/anything", nil))
	var body errorBody
	if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil {
		t.Fatal(err)
	}
	if rec.Code != 500 || body.Error.Code != CodeUnavailable || strings.Contains(rec.Body.String(), "boom") {
		t.Fatalf("%d %s", rec.Code, rec.Body)
	}
	lines := logLines(t, &buf)
	if len(lines) != 2 || lines[0]["msg"] != "handler panicked" || lines[0]["panic"] != "boom" {
		t.Fatalf("log: %v", lines)
	}
	if lines[1]["msg"] != "request" || lines[1]["status"] != float64(500) || lines[1]["path"] != "/v1/anything" ||
		lines[1]["request_id"] == "" {
		t.Errorf("request line: %v", lines[1])
	}
}

func TestAPanicAfterTheResponseBeganCutsTheConnectionAndIsStillLogged(t *testing.T) {
	var buf bytes.Buffer
	s := &server{log: slog.New(slog.NewJSONHandler(&buf, nil)), paths: map[string]bool{}}
	h := s.logged(s.recovered(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		w.WriteHeader(http.StatusOK)
		panic("late")
	})))

	defer func() {
		if v := recover(); v != http.ErrAbortHandler {
			t.Fatalf("want net/http's abort, got %v", v)
		}
		lines := logLines(t, &buf)
		last := lines[len(lines)-1]
		if last["msg"] != "request" || last["status"] != float64(200) {
			t.Errorf("request line: %v", last)
		}
	}()
	h.ServeHTTP(httptest.NewRecorder(), httptest.NewRequest("GET", "/v1/anything", nil))
}
