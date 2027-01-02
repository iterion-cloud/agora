package relay

import (
	"errors"
	"fmt"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
)

func TestRequestIndexRecovery(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal")
	s := open(t, path)
	ctx := t.Context()
	// A request belongs to one log. The same key can be at another
	// position in another log, retained under a different cutoff.
	one := Entry{Log: "one", Number: 1, Request: "shared", Content: "first", Body: &Body{Ages: 1}}
	two := Entry{Log: "two", Number: 2, Request: "shared", Content: "second", Body: &Body{Ages: 2}}
	done(t, s.Insert(ctx, one))
	done(t, s.Insert(ctx, Entry{Log: "two", Number: 1, Request: "earlier"}))
	done(t, s.Insert(ctx, two))
	done(t, s.Insert(ctx, Entry{Log: "two", Number: 3, Closing: true}))
	check := func() {
		t.Helper()
		for _, want := range []Entry{one, two} {
			head, got, err := s.Tail(ctx, want.Log, want.Request)
			done(t, err)
			if head.Last != want.Number || head.Closed != (want.Log == "two") || got == nil ||
				got.Number != want.Number || got.Content != want.Content || (got.Body == nil) != (want.Body == nil) {
				t.Fatalf("wrong retry in %s, head %+v, entry %+v", want.Log, head, got)
			}
		}
		again := one
		again.Number++
		if !errors.Is(s.Insert(ctx, again), ErrTaken) {
			t.Fatal("accepted the same request at another number")
		}
	}
	check()
	done(t, s.Close())
	s = open(t, path)
	check()
	emptied, err := s.Sweep(ctx, 2, 0)
	same(t, "emptied entries", must(t, emptied, err), int64(1))
	one.Body = nil
	check()
	done(t, s.Close())
	s = open(t, path)
	check()
}

func TestRequestIndexReplacement(t *testing.T) {
	s := NewMemoryStore()
	entries := lookupEntries(500)
	s.apply(change{Entries: entries})
	old := entries[0]
	if got := s.made(old.Log, old.Request); got == nil || got.Number != 1 {
		t.Fatal("the first request was lost as the slice grew")
	}
	replacement := Entry{Log: old.Log, Number: 1, Request: "replacement"}
	s.apply(change{Entries: []Entry{replacement}})
	if s.made(old.Log, old.Request) != nil || s.made(old.Log, replacement.Request) == nil {
		t.Fatal("replaying a replacement left the old request behind")
	}
}

func lookupEntries(n int) []Entry {
	entries := make([]Entry, n)
	for i := range entries {
		entries[i] = Entry{Log: "log", Number: int64(i + 1), Request: fmt.Sprintf("%096d", i)}
	}
	return entries
}

// Keep the same workload for stores with or without a request index.
func BenchmarkMemoryTail(b *testing.B) {
	for _, n := range []int{500, 50000} {
		s := NewMemoryStore()
		entries := lookupEntries(n)
		s.apply(change{Entries: entries})
		for _, tc := range []struct{ name, request string }{
			{"miss", strings.Repeat("a", 96)},
			{"retry", strings.Clone(entries[n-1].Request)},
		} {
			b.Run(strconv.Itoa(n)+"/"+tc.name, func(b *testing.B) {
				ctx := b.Context()
				b.ReportAllocs()
				for b.Loop() {
					_, entry, err := s.Tail(ctx, "log", tc.request)
					if err != nil || (entry != nil) != (tc.name == "retry") {
						b.Fatal("unexpected lookup result")
					}
				}
			})
		}
	}
}

// Measure the extra work and allocation at replay, excluding JSON decoding.
// The request strings and entry slice already exist in both versions.
func BenchmarkMemoryReplay(b *testing.B) {
	for _, n := range []int{500, 50000} {
		b.Run(strconv.Itoa(n), func(b *testing.B) {
			entries := lookupEntries(n)
			buffer := make([]Entry, 0, n)
			b.ReportAllocs()
			for b.Loop() {
				r := newRows()
				r.entries["log"] = buffer
				r.apply(change{Entries: entries})
			}
		})
	}
}
