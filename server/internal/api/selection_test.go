package api

import (
	"context"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net/url"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/jackc/pgx/v5"
)

// The selection rule (slice K.7), on a list held in memory (the HTTP tests check it on the
// read model): neither parameter is news; a named category implies its group and narrows
// it; bare news ids are read as news/* and marked deprecated; anything unknown is refused.
func TestTheSelectionRule(t *testing.T) {
	now := time.Date(2026, 11, 28, 0, 0, 0, 0, time.UTC)
	s := &server{categories: &categoryList{ttl: time.Hour, now: func() time.Time { return now }, loaded: now,
		list: []category{{ID: "news/traffic"}, {ID: "news/notice"}, {ID: "whats_on/event"}, {ID: "classified/rental"},
			{ID: "classified/job"}}}}
	for query, want := range map[string]string{
		"":                             "[news] [] false",
		"groups=classified,news":       "[news classified] [] false",
		"categories=classified/rental": "[] [classified/rental] false",
		"groups=news,classified&categories=classified/rental": "[news] [classified/rental] false",
		"groups=news&categories=news/notice":                  "[] [news/notice] false",
		"categories=notice,traffic":                           "[] [news/notice news/traffic] true",
		"categories=notice,news/notice":                       "[] [news/notice] true",
		"groups=whats_on&categories=traffic":                  "[whats_on] [news/traffic] true",
	} {
		q, _ := url.ParseQuery(query)
		sel, bad, err := s.parseSelection(context.Background(), q, true)
		if err != nil || bad != nil {
			t.Errorf("%q: %v %v", query, bad, err)
			continue
		}
		if got := fmt.Sprint(sel.groups, sel.categories, sel.deprecated); got != want {
			t.Errorf("%q: %s, want %s", query, got, want)
		}
	}
	for _, query := range []string{
		"groups=flagged", "groups=listings", "groups=news,", "categories=rental", "categories=classified/rentals",
		"categories=flagged/scam", "categories=news/traffic,",
	} {
		q, _ := url.ParseQuery(query)
		if _, bad, err := s.parseSelection(context.Background(), q, true); err != nil || bad == nil {
			t.Errorf("%q: accepted (%v)", query, err)
		}
	}
	// Paths without categories ignore them (the policy refuses the parameter first).
	q, _ := url.ParseQuery("groups=classified&categories=news/notice")
	if sel, _, _ := s.parseSelection(context.Background(), q, false); fmt.Sprint(sel.groups, sel.categories) != "[classified] []" {
		t.Errorf("without categories: %v %v", sel.groups, sel.categories)
	}
}

// failingDB is a database whose reads fail, or wait for `release` first; it counts them.
type failingDB struct {
	Querier
	err     error
	release chan struct{}
	reads   atomic.Int32
}

func (f *failingDB) Query(ctx context.Context, _ string, _ ...any) (pgx.Rows, error) {
	f.reads.Add(1)
	if f.release != nil {
		select {
		case <-f.release:
		case <-ctx.Done():
			return nil, ctx.Err()
		}
	}
	return nil, f.err
}

// The list (slice K.7): a read that fails keeps the last list; requests needing it while a
// read is under way wait for that one read, each only as long as its own context.
func TestTheListOutlivesAFailedReadAndIsReadOnceAtATime(t *testing.T) {
	now := time.Date(2026, 11, 28, 0, 0, 0, 0, time.UTC)
	kept := []category{{ID: "news/traffic"}}
	c := &categoryList{ttl: time.Minute, now: func() time.Time { return now }, log: slog.New(slog.NewTextHandler(io.Discard, nil)),
		list: kept, loaded: now.Add(-2 * time.Minute)}
	db := &failingDB{err: errors.New("connection refused")}
	list, err := c.get(context.Background(), db)
	if err != nil || fmt.Sprint(list) != fmt.Sprint(kept) {
		t.Errorf("after a failed read: %v %v", list, err)
	}
	// Never read: the failure is the caller's.
	if _, err := (&categoryList{now: c.now, log: c.log}).get(context.Background(), db); err == nil {
		t.Error("no list and a failed read: no error")
	}

	// Five requests while one read waits: one read; a request whose context ends stops waiting.
	slow := &failingDB{err: errors.New("down"), release: make(chan struct{})}
	c.loaded = now.Add(-2 * time.Minute)
	var wg sync.WaitGroup
	for range 5 {
		wg.Add(1)
		go func() {
			defer wg.Done()
			if list, err := c.get(context.Background(), slow); err != nil || len(list) != 1 {
				t.Errorf("waiting request: %v %v", list, err)
			}
		}()
	}
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if _, err := c.get(ctx, slow); !errors.Is(err, context.Canceled) {
		t.Errorf("a request gone away: %v", err)
	}
	for slow.reads.Load() == 0 {
		time.Sleep(time.Millisecond)
	}
	time.Sleep(20 * time.Millisecond) // the others are waiting
	close(slow.release)
	wg.Wait()
	if n := slow.reads.Load(); n != 1 {
		t.Errorf("%d reads, want 1", n)
	}
}
