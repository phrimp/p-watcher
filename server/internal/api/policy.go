package api

import (
	"bytes"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"fmt"
	"math"
	"net"
	"net/http"
	"net/netip"
	"strconv"
	"strings"
	"sync"
	"time"
)

// Options are the server's access rules (system spec, "Auth", "Caching", "Limits";
// docs/specs/server-go.md, "Keys, CORS, limits and cache").
type Options struct {
	// Keys: the SHA-256 (hex) of each client app's API key → the app's name. None: every
	// data request is unauthorized (health still answers).
	Keys map[string]string
	// Origins: the web origins allowed to call from a browser (CORS), normalized
	// (lower-case scheme and host, no default port).
	Origins []string
	// PerKeyPerMinute and PerAddressPerMinute: requests allowed a minute (a token bucket,
	// refilled evenly), per API key and per client address (an IPv6 client per /64).
	PerKeyPerMinute, PerAddressPerMinute int
	// TrustedProxies: the proxies whose X-Forwarded-For names the client's address. None:
	// the connection's address is the client's.
	TrustedProxies []netip.Prefix
	// CacheTTL: how long an answer is kept and given again (0: not cached; ETags still).
	CacheTTL time.Duration
	// Now is the clock (time.Now when nil).
	Now func() time.Time
}

// HashKey is how keys are kept in configuration: the hex SHA-256 of the key.
func HashKey(key string) string {
	sum := sha256.Sum256([]byte(key))
	return hex.EncodeToString(sum[:])
}

// healthPath needs no key, and is never cached (but is limited per address: it reads the
// database).
const healthPath = "/v1/health"

// The cache's bounds: past either, answers are given but not kept.
const (
	maxCacheEntries = 10_000
	maxCacheBytes   = 64 << 20
)

// params are the query parameters each path takes (paths with an {id}: idParams);
// anything else is refused, so the cache can't be filled with junk variants.
var params = map[string][]string{
	"/v1/health":     nil,
	"/v1/map":        {"bbox", "categories", "groups", "since", "zoom"},
	"/v1/feed":       {"categories", "cursor", "groups", "limit"},
	"/v1/hot":        {"bbox"},
	"/v1/changes":    {"cursor", "groups", "limit"},
	"/v1/categories": nil,
}

// idParams are the parameters of the paths ending in an {id}.
var idParams = map[string][]string{"/v1/places/": {"groups"}, "/v1/stories/": nil}

// paramsFor: the parameters a path takes, and whether it is a known path.
func paramsFor(path string) ([]string, bool) {
	if p, ok := params[path]; ok {
		return p, true
	}
	for prefix, p := range idParams {
		if strings.HasPrefix(path, prefix) && len(path) > len(prefix) {
			return p, true
		}
	}
	return nil, false
}

// policy holds the access rules' state: buckets and cached answers.
type policy struct {
	opts    Options
	origins map[string]bool
	perKey  *limiter
	perAddr *limiter
	srv     *server

	cacheMu    sync.Mutex
	cache      map[string]cached
	cacheBytes int
	swept      time.Time
	// inflight: the misses being answered now, per query: a second request for the same
	// query waits for the first instead of asking the database again.
	inflight map[string]*flight
}

type cached struct {
	body    []byte
	header  http.Header
	etag    string
	expires time.Time
}

type flight struct {
	done   chan struct{}
	result *captured // nil when the first request's answer can't be shared
}

func newPolicy(s *server, opts Options) *policy {
	if opts.Now == nil {
		opts.Now = time.Now
	}
	p := &policy{opts: opts, origins: map[string]bool{}, cache: map[string]cached{}, inflight: map[string]*flight{},
		srv: s}
	for _, o := range opts.Origins {
		p.origins[o] = true
	}
	p.perKey = newLimiter(opts.PerKeyPerMinute, opts.Now)
	p.perAddr = newLimiter(opts.PerAddressPerMinute, opts.Now)
	return p
}

// handler wraps next: CORS first (a browser's preflight carries no key), then the key (a
// refusal costs nothing, so it spends no one's allowance), the address's limit, the key's
// limit, the parameters, and the cache. Health needs no key and isn't cached.
func (p *policy) handler(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		origin := r.Header.Get("Origin")
		allowed := origin != "" && p.origins[origin]
		w.Header().Add("Vary", "Origin")
		if allowed {
			h := w.Header()
			h.Set("Access-Control-Allow-Origin", origin)
			h.Set("Access-Control-Expose-Headers", "ETag, X-Request-Id, Retry-After, Deprecation")
		}
		if r.Method == http.MethodOptions && r.Header.Get("Access-Control-Request-Method") != "" {
			if allowed {
				h := w.Header()
				h.Set("Access-Control-Allow-Methods", "GET")
				h.Set("Access-Control-Allow-Headers", "X-Api-Key, If-None-Match")
				h.Set("Access-Control-Max-Age", "600")
			}
			w.WriteHeader(http.StatusNoContent)
			return
		}
		health := r.URL.Path == healthPath
		var hash string
		if !health {
			key := r.Header.Get("X-Api-Key")
			hash = HashKey(key)
			if _, known := p.opts.Keys[hash]; key == "" || !known {
				writeError(w, p.srv.log, http.StatusUnauthorized, CodeUnauthorized,
					"a known API key is needed in the X-Api-Key header")
				return
			}
		}
		if wait, ok := p.perAddr.take(p.clientAddress(r)); !ok {
			p.limited(w, wait)
			return
		}
		if health {
			next.ServeHTTP(w, r)
			return
		}
		if wait, ok := p.perKey.take(hash); !ok {
			p.limited(w, wait)
			return
		}
		if allowedParams, known := paramsFor(r.URL.Path); known {
			for name := range r.URL.Query() {
				if !contains(allowedParams, name) {
					writeError(w, p.srv.log, http.StatusBadRequest, CodeBadRequest, fmt.Sprintf("unknown parameter %q", name))
					return
				}
			}
		}
		p.cached(next, w, r)
	})
}

func contains(list []string, s string) bool {
	for _, item := range list {
		if item == s {
			return true
		}
	}
	return false
}

func (p *policy) limited(w http.ResponseWriter, wait time.Duration) {
	w.Header().Set("Retry-After", strconv.Itoa(int(math.Ceil(wait.Seconds()))))
	writeError(w, p.srv.log, http.StatusTooManyRequests, CodeRateLimited, "too many requests: try again later")
}

// clientAddress: who the request counts against. The connection's address; behind a
// trusted proxy, the last X-Forwarded-For hop (over every header line) that isn't a
// trusted proxy. IPv4 written as IPv6 counts as IPv4; an IPv6 client counts by its /64
// (one subscriber's network).
func (p *policy) clientAddress(r *http.Request) string {
	host, _, err := net.SplitHostPort(r.RemoteAddr)
	if err != nil {
		host = r.RemoteAddr // no port (not over TCP): the address as it is
	}
	addr, err := netip.ParseAddr(host)
	if err != nil {
		return host // not an address (a test's pipe, a socket): counted as written
	}
	client := addr.Unmap()
	if p.trusted(client) {
		hops := strings.Split(strings.Join(r.Header.Values("X-Forwarded-For"), ","), ",")
		for i := len(hops) - 1; i >= 0; i-- {
			hop, err := netip.ParseAddr(strings.TrimSpace(hops[i]))
			if err != nil {
				break // a garbled hop: trust nothing before it
			}
			client = hop.Unmap()
			if !p.trusted(client) {
				break
			}
		}
	}
	if client.Is6() {
		prefix, err := client.WithZone("").Prefix(64)
		if err == nil {
			return prefix.String()
		}
	}
	return client.String()
}

func (p *policy) trusted(addr netip.Addr) bool {
	for _, prefix := range p.opts.TrustedProxies {
		if prefix.Contains(addr) {
			return true
		}
	}
	return false
}

// cached answers from the cache when it holds the query (same path and parameters, in any
// order), else runs next (once for concurrent misses of one query) and keeps a 200. Every
// 200 carries an ETag; a client that has it gets 304 Not Modified.
func (p *policy) cached(next http.Handler, w http.ResponseWriter, r *http.Request) {
	query := r.URL.Path + "?" + r.URL.Query().Encode() // Encode sorts by name
	now := p.opts.Now()
	if p.opts.CacheTTL <= 0 {
		rec := run(next, r)
		p.write(w, r, rec, etagOf(rec))
		return
	}
	p.cacheMu.Lock()
	if hit, ok := p.cache[query]; ok && now.Before(hit.expires) {
		p.cacheMu.Unlock()
		p.write(w, r, &captured{header: hit.header, status: http.StatusOK, body: *bytes.NewBuffer(hit.body)}, hit.etag)
		return
	}
	if f, ok := p.inflight[query]; ok {
		p.cacheMu.Unlock()
		select {
		case <-f.done:
		case <-r.Context().Done():
			return // the client went away while waiting: nothing to answer
		}
		if f.result != nil {
			p.write(w, r, f.result, etagOf(f.result))
			return
		}
		rec := run(next, r) // the first one's answer was an error: this one asks for itself
		p.write(w, r, rec, etagOf(rec))
		return
	}
	f := &flight{done: make(chan struct{})}
	p.inflight[query] = f
	p.cacheMu.Unlock()

	rec := run(next, r)
	etag := etagOf(rec)
	p.cacheMu.Lock()
	delete(p.inflight, query)
	if rec.status == http.StatusOK {
		f.result = rec
		p.keep(query, cached{body: rec.body.Bytes(), header: rec.header, etag: etag, expires: now.Add(p.opts.CacheTTL)}, now)
	}
	p.cacheMu.Unlock()
	close(f.done)
	p.write(w, r, rec, etag)
}

// run captures next's answer.
func run(next http.Handler, r *http.Request) *captured {
	rec := &captured{header: http.Header{}}
	next.ServeHTTP(rec, r)
	if rec.status == 0 {
		rec.status = http.StatusOK
	}
	return rec
}

// etagOf: a 200's ETag (a hash of its body); none for other answers.
func etagOf(rec *captured) string {
	if rec.status != http.StatusOK {
		return ""
	}
	sum := sha256.Sum256(rec.body.Bytes())
	return `"` + base64.RawURLEncoding.EncodeToString(sum[:18]) + `"`
}

// keep stores an answer within the cache's bounds; called with cacheMu held. Expired
// answers are swept once a TTL, or when a bound is reached.
func (p *policy) keep(query string, c cached, now time.Time) {
	full := len(p.cache) >= maxCacheEntries || p.cacheBytes+len(c.body) > maxCacheBytes
	if full || now.Sub(p.swept) >= p.opts.CacheTTL {
		for q, old := range p.cache {
			if !now.Before(old.expires) {
				p.cacheBytes -= len(old.body)
				delete(p.cache, q)
			}
		}
		p.swept = now
	}
	if len(p.cache) >= maxCacheEntries || p.cacheBytes+len(c.body) > maxCacheBytes {
		return // full of live answers: this one is given, not kept
	}
	if old, ok := p.cache[query]; ok {
		p.cacheBytes -= len(old.body)
	}
	p.cache[query] = c
	p.cacheBytes += len(c.body)
}

// write sends a captured answer: its headers, and for a 200 its ETag and caching headers
// (or 304 when the client has it).
func (p *policy) write(w http.ResponseWriter, r *http.Request, rec *captured, etag string) {
	h := w.Header()
	for k, v := range rec.header {
		h[k] = v
	}
	if rec.status == http.StatusOK {
		h.Set("ETag", etag)
		if p.opts.CacheTTL > 0 {
			h.Set("Cache-Control", fmt.Sprintf("private, max-age=%d", int(p.opts.CacheTTL.Seconds())))
		} else {
			h.Set("Cache-Control", "private, no-cache")
		}
		if matches(r.Header.Get("If-None-Match"), etag) {
			h.Del("Content-Type")
			w.WriteHeader(http.StatusNotModified)
			return
		}
	}
	w.WriteHeader(rec.status)
	if _, err := w.Write(rec.body.Bytes()); err != nil {
		p.srv.log.Debug("response not fully written", "err", err) // the client went away
	}
}

// matches: an If-None-Match header names the ETag (or is "*").
func matches(ifNoneMatch, etag string) bool {
	for _, tag := range strings.Split(ifNoneMatch, ",") {
		tag = strings.TrimPrefix(strings.TrimSpace(tag), "W/")
		if tag == etag || tag == "*" {
			return true
		}
	}
	return false
}

// captured holds a handler's answer for the cache to look at before it goes out.
type captured struct {
	header http.Header
	status int
	body   bytes.Buffer
}

func (c *captured) Header() http.Header { return c.header }

func (c *captured) WriteHeader(status int) {
	if c.status == 0 {
		c.status = status
	}
}

func (c *captured) Write(b []byte) (int, error) {
	if c.status == 0 {
		c.status = http.StatusOK
	}
	return c.body.Write(b)
}

// limiter is a token bucket per name: `perMinute` tokens, refilled evenly.
type limiter struct {
	mu        sync.Mutex
	perMinute float64
	buckets   map[string]*bucket
	now       func() time.Time
	swept     time.Time
}

type bucket struct {
	tokens float64
	at     time.Time
}

func newLimiter(perMinute int, now func() time.Time) *limiter {
	return &limiter{perMinute: float64(perMinute), buckets: map[string]*bucket{}, now: now}
}

// take spends a token for `name`; without one, how long until one is back.
func (l *limiter) take(name string) (time.Duration, bool) {
	l.mu.Lock()
	defer l.mu.Unlock()
	now := l.now()
	if now.Sub(l.swept) >= time.Minute {
		// Buckets idle a minute are full again: forgetting them changes nothing.
		for n, b := range l.buckets {
			if now.Sub(b.at) >= time.Minute {
				delete(l.buckets, n)
			}
		}
		l.swept = now
	}
	b, ok := l.buckets[name]
	if !ok {
		b = &bucket{tokens: l.perMinute, at: now}
		l.buckets[name] = b
	}
	b.tokens = math.Min(l.perMinute, b.tokens+now.Sub(b.at).Minutes()*l.perMinute)
	b.at = now
	if b.tokens < 1 {
		return time.Duration((1 - b.tokens) / l.perMinute * float64(time.Minute)), false
	}
	b.tokens--
	return 0, true
}
