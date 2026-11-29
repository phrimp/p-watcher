// Package api is the server's HTTP interface (docs/specs/system.md, "Go data-access
// server"; docs/specs/server-go.md): the /v1 routes over the read views, the JSON error
// format, the request log and panic recovery.
package api

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"net/http"
	"regexp"
	"runtime/debug"
	"time"

	"github.com/jackc/pgx/v5"
)

// Querier is what handlers need from the database (a pgx pool satisfies it).
type Querier interface {
	QueryRow(ctx context.Context, sql string, args ...any) pgx.Row
	Query(ctx context.Context, sql string, args ...any) (pgx.Rows, error)
}

// The stable error codes clients see (system spec, "Errors").
const (
	CodeBadRequest   = "bad_request"
	CodeAreaTooLarge = "area_too_large"
	CodeNotFound     = "not_found"
	CodeUnauthorized = "unauthorized"
	CodeRateLimited  = "rate_limited"
	CodeUnavailable  = "unavailable"
)

// healthTimeout bounds the health check's query; queryTimeout a request's queries.
const (
	healthTimeout = 2 * time.Second
	queryTimeout  = 3 * time.Second
)

// badRequest is a client's mistake: its code and message go back to the client.
type badRequest struct{ code, message string }

// unavailable answers a query's failure: logged with its cause, never sent. A client that
// went away (its request canceled) is no failure of ours.
func (s *server) unavailable(w http.ResponseWriter, r *http.Request, err error) {
	if errors.Is(err, context.Canceled) {
		s.log.Info("request canceled by the client", "path", r.URL.Path, "request_id", requestID(r))
	} else {
		s.log.Error("query failed", "path", r.URL.Path, "err", err, "request_id", requestID(r))
	}
	writeError(w, s.log, http.StatusServiceUnavailable, CodeUnavailable, "the data is unavailable right now")
}

// readViews are the views the server serves; health checks they exist and the role may
// read them.
var readViews = []string{
	"read.live_stories_v1", "read.city_feed_v1", "read.live_places_v1", "read.hot_areas_v1", "read.story_changes_v1",
	"read.categories_v1",
}

type server struct {
	db  Querier
	log *slog.Logger
	// categories: the published list, read again on the cache interval.
	categories *categoryList
}

// New is the server's handler: every route, behind the access rules (keys, CORS, limits,
// cache), the request log and panic recovery.
func New(db Querier, log *slog.Logger, opts Options) http.Handler {
	now := opts.Now
	if now == nil {
		now = time.Now
	}
	s := &server{db: db, log: log, categories: &categoryList{ttl: opts.CacheTTL, now: now, log: log}}
	mux := http.NewServeMux()
	s.route(mux, "GET", "/v1/health", s.health)
	s.route(mux, "GET", "/v1/map", s.mapArea)
	s.route(mux, "GET", "/v1/places/{id}", s.placeDetail)
	s.route(mux, "GET", "/v1/stories/{id}", s.storyDetail)
	s.route(mux, "GET", "/v1/feed", s.feed)
	s.route(mux, "GET", "/v1/hot", s.hotAreas)
	s.route(mux, "GET", "/v1/changes", s.changes)
	s.route(mux, "GET", "/v1/categories", s.categoriesList)
	mux.HandleFunc("/", s.notFound)
	return s.logged(s.recovered(newPolicy(s, opts).handler(mux)))
}

// route registers h for method and path, and the same path with any other method as a
// bad request (405): the method's pattern is the more specific, so it wins for its method.
func (s *server) route(mux *http.ServeMux, method, path string, h http.HandlerFunc) {
	mux.HandleFunc(method+" "+path, h)
	mux.HandleFunc(path, s.methodNotAllowed)
}

func (s *server) methodNotAllowed(w http.ResponseWriter, r *http.Request) {
	writeError(w, s.log, http.StatusMethodNotAllowed, CodeBadRequest, fmt.Sprintf("%s is not allowed here", r.Method))
}

func (s *server) notFound(w http.ResponseWriter, _ *http.Request) {
	writeError(w, s.log, http.StatusNotFound, CodeNotFound, "no such path")
}

// health: the database answers, and the read views exist and the role may read them. No
// key needed.
func (s *server) health(w http.ResponseWriter, r *http.Request) {
	ctx, cancel := context.WithTimeout(r.Context(), healthTimeout)
	defer cancel()
	var present bool
	err := s.db.QueryRow(ctx,
		"SELECT bool_and(to_regclass(v) IS NOT NULL AND has_table_privilege(v, 'SELECT')) FROM unnest($1::text[]) AS v",
		readViews,
	).Scan(&present)
	if err != nil || !present {
		if err == nil {
			err = fmt.Errorf("a read view is missing or unreadable (migrations or grants not applied?)")
		}
		s.log.Warn("health: the database or read model is unavailable", "err", err, "request_id", requestID(r))
		writeJSON(w, s.log, http.StatusServiceUnavailable, map[string]string{"status": "unavailable", "database": "unavailable"})
		return
	}
	writeJSON(w, s.log, http.StatusOK, map[string]string{"status": "ok", "database": "ok"})
}

// errorBody is every error response: {"error": {"code": ..., "message": ...}}.
type errorBody struct {
	Error struct {
		Code    string `json:"code"`
		Message string `json:"message"`
	} `json:"error"`
}

func writeError(w http.ResponseWriter, log *slog.Logger, status int, code, message string) {
	var body errorBody
	body.Error.Code = code
	body.Error.Message = message
	writeJSON(w, log, status, body)
}

func writeJSON(w http.ResponseWriter, log *slog.Logger, status int, v any) {
	body, err := json.Marshal(v)
	if err != nil {
		// Only our own response types are written: a failure is a bug, logged with its cause.
		log.Error("cannot encode a response", "err", err)
		status = http.StatusInternalServerError
		body = []byte(`{"error":{"code":"unavailable","message":"internal error"}}`)
	}
	h := w.Header()
	h.Set("Content-Type", "application/json; charset=utf-8")
	h.Set("X-Content-Type-Options", "nosniff")
	w.WriteHeader(status)
	if _, err := w.Write(append(body, '\n')); err != nil {
		// The client went away mid-response: nothing more to send it.
		log.Debug("response not fully written", "err", err)
	}
}

// statusRecorder keeps the status a handler wrote, for the request log and for panic
// recovery (which can't answer once a response has begun). 0: nothing written yet.
type statusRecorder struct {
	http.ResponseWriter
	status int
}

func (r *statusRecorder) WriteHeader(status int) {
	if r.status == 0 {
		r.status = status
	}
	r.ResponseWriter.WriteHeader(status)
}

func (r *statusRecorder) Write(b []byte) (int, error) {
	if r.status == 0 {
		r.status = http.StatusOK
	}
	return r.ResponseWriter.Write(b)
}

type ctxKey struct{}

// validRequestID is a request id taken from the proxy as it is.
var validRequestID = regexp.MustCompile(`^[A-Za-z0-9._-]{1,64}$`)

func requestID(r *http.Request) string {
	id, _ := r.Context().Value(ctxKey{}).(string) // empty outside logged(): only in tests of a bare handler
	return id
}

// logged gives each request an id (the proxy's when valid) and logs one line for it.
func (s *server) logged(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		started := time.Now()
		id := r.Header.Get("X-Request-Id")
		if !validRequestID.MatchString(id) {
			id = s.newRequestID()
		}
		w.Header().Set("X-Request-Id", id)
		rec := &statusRecorder{ResponseWriter: w}
		// Deferred: a request aborted by a panic is logged too.
		defer func() {
			status := rec.status
			if status == 0 {
				status = http.StatusOK // nothing written: net/http answers 200
			}
			s.log.Info("request", "method", r.Method, "path", r.URL.Path, "status", status,
				"duration_ms", time.Since(started).Milliseconds(), "request_id", id)
		}()
		next.ServeHTTP(rec, r.WithContext(context.WithValue(r.Context(), ctxKey{}, id)))
	})
}

func (s *server) newRequestID() string {
	var b [8]byte
	if _, err := rand.Read(b[:]); err != nil {
		// crypto/rand doesn't fail on Linux (getrandom); a fixed id still lets the request
		// be served and its log line be read.
		s.log.Error("no random request id", "err", err)
		return "no-random-id"
	}
	return hex.EncodeToString(b[:])
}

// recovered turns a panic into an `unavailable` response, logging the cause and stack.
func (s *server) recovered(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		defer func() {
			if v := recover(); v != nil {
				if v == http.ErrAbortHandler {
					panic(v) // net/http's own signal to drop the connection
				}
				s.log.Error("handler panicked", "panic", fmt.Sprint(v), "stack", string(debug.Stack()),
					"request_id", requestID(r))
				if rec, ok := w.(*statusRecorder); ok && rec.status != 0 {
					// A response has begun: an error can't be sent now, the connection is cut.
					panic(http.ErrAbortHandler)
				}
				writeError(w, s.log, http.StatusInternalServerError, CodeUnavailable, "internal error")
			}
		}()
		next.ServeHTTP(w, r)
	})
}
