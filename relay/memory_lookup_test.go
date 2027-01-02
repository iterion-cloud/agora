package relay

import (
	"strconv"
	"strings"
	"testing"
)

func TestSeenByCopiesMatches(t *testing.T) {
	first := Place{"first", "m1", RoleAdministrator}
	second := Place{"second", "m2", RoleMember}
	log := Log{ID: "log", Audience: AudienceMembers, Places: []Place{first, second}}
	view := seenBy(log, second.Account)
	same(t, "one account", view.Places, []Place{second})
	if !view.readableBy(Caller{Account: "second", Membership: "m2"}) ||
		view.readableBy(Caller{Account: "second", Membership: "new"}) {
		t.Fatal("a place must count for its own membership alone")
	}
	view.Places[0].Role = RoleAdministrator
	same(t, "the original access list", log.Places, []Place{first, second})

	if got := seenBy(log, "absent").Places; got == nil || len(got) != 0 {
		t.Fatal("expected an empty access list")
	}
	if seenBy(Log{}, "absent").Places != nil {
		t.Fatal("an absent access list became present")
	}
}

func TestMemoryTailCopiesMatch(t *testing.T) {
	s := NewMemoryStore()
	// A retained request can have no body, and a closing row no request.
	want := Entry{Log: "log", Number: 1, Request: "old", Content: "content"}
	done(t, s.Insert(t.Context(), want))
	done(t, s.Insert(t.Context(), Entry{Log: "log", Number: 2, Closing: true}))
	lookup := func(request string) *Entry {
		t.Helper()
		head, entry, err := s.Tail(t.Context(), "log", request)
		done(t, err)
		same(t, "the closed log", head, Head{Last: 1, Closed: true})
		return entry
	}
	if lookup("") != nil || lookup("new") != nil {
		t.Fatal("an unknown request matched an entry")
	}
	got := lookup("old")
	same(t, "the retained request", got, &want)
	got.Request = "changed"
	same(t, "the stored request", lookup("old"), &want)
}

func TestMemoryLookupMissAllocations(t *testing.T) {
	s := NewMemoryStore()
	s.apply(change{Entries: lookupEntries(500)})
	log := Log{Places: make([]Place, 100)}
	// Neither miss has a result to copy. Keep the lookups free of heap
	// allocations even when the access list and the history are long.
	if n := testing.AllocsPerRun(20, func() {
		seenBy(log, "absent")
		s.made("log", "new")
	}); n != 0 {
		t.Fatalf("lookup misses allocated %.1f objects per run", n)
	}
}

func BenchmarkSeenBy(b *testing.B) {
	log := Log{Places: make([]Place, 100)}
	for i := range log.Places {
		log.Places[i] = Place{Account: strconv.Itoa(i), Role: RoleMember}
	}
	for _, account := range []string{"99", "absent"} {
		b.Run(account, func(b *testing.B) {
			b.ReportAllocs()
			for b.Loop() {
				seenBy(log, account)
			}
		})
	}
}

func BenchmarkMemoryTailInsert(b *testing.B) {
	for _, n := range []int{500, 50000} {
		b.Run(strconv.Itoa(n), func(b *testing.B) {
			s := NewMemoryStore()
			s.entries["log"] = make([]Entry, 0, n+1)
			s.apply(change{Entries: lookupEntries(n)})
			request := strings.Repeat("a", 96)
			ctx := b.Context()
			b.ReportAllocs()
			for b.Loop() {
				head, old, err := s.Tail(ctx, "log", request)
				if err != nil || old != nil {
					b.Fatal("unexpected result for a new request")
				}
				if err := s.Insert(ctx, Entry{Log: "log", Number: head.next(), Request: request}); err != nil {
					b.Fatal(err)
				}
				// Keep the next lookup a miss at exactly the same depth.
				s.entries["log"] = s.entries["log"][:n]
				delete(s.requests["log"], request)
			}
		})
	}
}
