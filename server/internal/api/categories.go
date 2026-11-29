package api

import (
	"context"
	"fmt"
	"log/slog"
	"net/http"
	"net/url"
	"strings"
	"sync"
	"time"
)

// Groups and categories (docs/specs/categories.md, "Server API"; implementation plan slice
// K.7). Groups are a closed set: the published ones are named here (`flagged` never is).
// Categories are data: the read model's published list (read.categories_v1), loaded on
// the cache interval, never a list in this program.
var publishedGroups = [...]string{"news", "whats_on", "classified"}

// defaultGroup is what a request with neither `groups` nor `categories` asks for: clients
// built before the groups see only news, as before.
const defaultGroup = "news"

// bareIDsDeprecated is when the bare news ids (`traffic` for `news/traffic`) were
// deprecated: a request using one is answered with a `Deprecation` header (RFC 9745) for
// one release.
var bareIDsDeprecated = time.Date(2026, 11, 28, 0, 0, 0, 0, time.UTC)

// bareIDs are the 8 category ids of before the groups, the only bare ids accepted: a news
// category added since has only its full id.
var bareIDs = [...]string{"incident", "traffic", "utilities", "notice", "weather", "infrastructure", "community", "other"}

// fullCategory is a stored category (`col`) as a full id. The read model files every
// category as `group/name` since the K.1 migration; the snapshot captured before it
// (2026-11-13) holds the 8 news categories' bare names, read as `news/<name>`.
func fullCategory(col string) string {
	return fmt.Sprintf(`(CASE WHEN strpos(%[1]s, '/') > 0 THEN %[1]s ELSE 'news/' || %[1]s END)`, col)
}

// groupOf is a full category id's group, in SQL.
func groupOf(full string) string { return fmt.Sprintf(`split_part(%s, '/', 1)`, full) }

// category is one published category, as /v1/categories gives it.
type category struct {
	ID             string `json:"id"`
	Group          string `json:"group"`
	LabelVI        string `json:"label_vi"`
	LabelEN        string `json:"label_en"`
	Colour         string `json:"colour"`
	ShownByDefault bool   `json:"shown_by_default"`
}

// categoryList holds the published list, read again once it is older than ttl (0: on every
// request that needs it). One read at a time: requests that need the list while it is being
// read wait for that read (each as long as its own context lasts). A read that fails while an
// older list is held gives the older list (logged), and the next request tries again.
type categoryList struct {
	ttl time.Duration
	now func() time.Time
	log *slog.Logger

	mu     sync.Mutex
	list   []category // nil: never read
	loaded time.Time
	flight *listFlight // the read under way, if any
}

// listFlight is one read of the list: done is closed when list and err are set.
type listFlight struct {
	done chan struct{}
	list []category
	err  error
}

// get: the list in force, from the read model when the kept copy is older than ttl.
func (c *categoryList) get(ctx context.Context, db Querier) ([]category, error) {
	c.mu.Lock()
	now := c.now()
	if c.list != nil && c.ttl > 0 && now.Sub(c.loaded) < c.ttl {
		list := c.list
		c.mu.Unlock()
		return list, nil
	}
	f := c.flight
	if f == nil {
		f = &listFlight{done: make(chan struct{})}
		c.flight = f
		go c.read(f, ctx, db, now)
	}
	c.mu.Unlock()
	select {
	case <-f.done:
		return f.list, f.err
	case <-ctx.Done():
		return nil, ctx.Err()
	}
}

// read reads the list for f, on its own deadline: the request that started it may go away,
// and others wait for it.
func (c *categoryList) read(f *listFlight, ctx context.Context, db Querier, at time.Time) {
	ctx, cancel := context.WithTimeout(context.WithoutCancel(ctx), queryTimeout)
	defer cancel()
	list, err := queryCategories(ctx, db)
	c.mu.Lock()
	defer c.mu.Unlock()
	c.flight = nil
	switch {
	case err == nil:
		c.list, c.loaded = list, at
		f.list = list
	case c.list != nil:
		c.log.Warn("categories: the list couldn't be read again; the last one stays", "err", err)
		f.list = c.list
	default:
		f.err = err
	}
	close(f.done)
}

// queryCategories reads the published list, in the configuration's order.
func queryCategories(ctx context.Context, db Querier) ([]category, error) {
	rows, err := db.Query(ctx, `SELECT id, "group", label_vi, label_en, colour, shown_by_default
  FROM read.categories_v1 ORDER BY position, id`)
	if err != nil {
		return nil, fmt.Errorf("categories query: %w", err)
	}
	defer rows.Close()
	list := []category{}
	for rows.Next() {
		var k category
		if err := rows.Scan(&k.ID, &k.Group, &k.LabelVI, &k.LabelEN, &k.Colour, &k.ShownByDefault); err != nil {
			return nil, fmt.Errorf("categories row: %w", err)
		}
		list = append(list, k)
	}
	if err := rows.Err(); err != nil {
		return nil, fmt.Errorf("categories rows: %w", err)
	}
	return list, nil
}

// categoriesList: GET /v1/categories. The published list, in the configuration's order.
func (s *server) categoriesList(w http.ResponseWriter, r *http.Request) {
	ctx, cancel := context.WithTimeout(r.Context(), queryTimeout)
	defer cancel()
	list, err := s.categories.get(ctx, s.db)
	if err != nil {
		s.unavailable(w, r, err)
		return
	}
	writeJSON(w, s.log, http.StatusOK, map[string]any{"categories": list})
}

// selection is what a request asks to see: every category of `groups`, and the
// `categories` named (full ids). A named category implies its group, and narrows it: a
// group with a category named isn't taken whole.
type selection struct {
	groups     []string
	categories []string
	// deprecated: a bare news id was used (answered with a Deprecation header).
	deprecated bool
}

// params are the selection as query parameters: never NULL (an empty list matches nothing).
func (sel selection) params() (any, any) {
	groups, categories := sel.groups, sel.categories
	if groups == nil {
		groups = []string{}
	}
	if categories == nil {
		categories = []string{}
	}
	return groups, categories
}

// mark sets the Deprecation header when the request used a bare id.
func (sel selection) mark(w http.ResponseWriter) {
	if sel.deprecated {
		w.Header().Set("Deprecation", fmt.Sprintf("@%d", bareIDsDeprecated.Unix()))
	}
}

// parseSelection reads `groups` and (when the path takes it) `categories`. Neither:
// news. An unknown group or category is the client's mistake; so is `flagged`, never
// published. The list is read only when a category is named.
func (s *server) parseSelection(ctx context.Context, q url.Values, withCategories bool) (selection, *badRequest, error) {
	var sel selection
	named := map[string]bool{}
	for _, g := range splitList(q.Get("groups")) {
		if !contains(publishedGroups[:], g) {
			return sel, &badRequest{CodeBadRequest,
				fmt.Sprintf("unknown group %q (%s)", g, strings.Join(publishedGroups[:], ", "))}, nil
		}
		named[g] = true
	}
	ids := []string(nil)
	if withCategories {
		ids = splitList(q.Get("categories"))
	}
	if len(ids) > 0 {
		list, err := s.categories.get(ctx, s.db)
		if err != nil {
			return sel, nil, err
		}
		known := map[string]bool{}
		for _, k := range list {
			known[k.ID] = true
		}
		narrowed := map[string]bool{}
		for _, id := range ids {
			if contains(bareIDs[:], id) {
				id, sel.deprecated = "news/"+id, true
			}
			if !known[id] {
				return sel, &badRequest{CodeBadRequest,
					fmt.Sprintf("unknown category %q (see /v1/categories; ids are group/name)", id)}, nil
			}
			if !contains(sel.categories, id) {
				sel.categories = append(sel.categories, id)
			}
			narrowed[strings.SplitN(id, "/", 2)[0]] = true
		}
		for g := range named {
			if narrowed[g] {
				delete(named, g)
			}
		}
	} else if len(named) == 0 {
		named[defaultGroup] = true
	}
	for _, g := range publishedGroups {
		if named[g] {
			sel.groups = append(sel.groups, g)
		}
	}
	return sel, nil, nil
}

// splitList: a comma-separated parameter's items, trimmed (none for an empty one).
func splitList(raw string) []string {
	if strings.TrimSpace(raw) == "" {
		return nil
	}
	var out []string
	for _, item := range strings.Split(raw, ",") {
		out = append(out, strings.TrimSpace(item))
	}
	return out
}

// selected is the SQL condition: the full category `full` is in the selection ($g, $c).
func selected(full, g, c string) string {
	return fmt.Sprintf(`(%s = ANY(%s::text[]) OR %s = ANY(%s::text[]))`, groupOf(full), g, full, c)
}
