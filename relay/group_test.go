package relay

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"sync"
	"testing"
	"testing/synctest"
	"time"

	"github.com/iterion-cloud/agora/relay/internal/storage"
)

type noteCall struct {
	r    *Relay
	by   Caller
	log  string
	note Append
	ack  Appended
	err  error
}

// All calls use the public relay. Hold virtual time still until each one has
// reached the collector, so these assertions do not depend on disk speed.
func sendTogether(t *testing.T, calls []noteCall, o *storage.Observer, beforeCommit func([]context.CancelFunc)) {
	t.Helper()
	synctest.Test(t, func(t *testing.T) {
		var wg sync.WaitGroup
		stops := make([]context.CancelFunc, len(calls))
		for i := range calls {
			c := &calls[i]
			ctx, stop := context.WithCancel(t.Context())
			stops[i] = stop
			defer stop()
			if o != nil {
				ctx = storage.WithObserver(ctx, o)
			}
			wg.Go(func() {
				c.ack, c.err = c.r.Append(ctx, c.by, c.log, func() (Append, error) { return c.note, nil })
			})
			synctest.Wait()
		}
		if beforeCommit != nil {
			beforeCommit(stops)
		}
		wg.Wait()
	})
}

func TestGroupOrderAndQuota(t *testing.T) {
	s := open(t, filepath.Join(t.TempDir(), "journal"))
	b := newBench(t, s)
	first, second := b.log(b.first, AudienceMembers), b.log(b.first, AudienceMembers)
	other := newBench(t, s)
	third := other.log(other.first, AudienceMembers)
	a := an(KindNote, 0)
	changed := a
	changed.Payload = []byte("changed")
	over := an(KindNote, 0)
	over.Payload = append(over.Payload, '!')
	size := rowBytes + int64(len(a.Payload))
	b.relay.limits.OrganisationBytes = 2*rowBytes + 3*size
	peer := b.over(s)
	peer.limits = b.relay.limits
	calls := []noteCall{
		{r: b.relay, by: b.first, log: first, note: a},
		{r: peer, by: b.first, log: first, note: a},
		{r: peer, by: b.first, log: first, note: changed},
		{r: peer, by: b.first, log: second, note: a},
		{r: b.relay, by: b.first, log: first, note: over},
		{r: peer, by: b.first, log: first, note: an(KindNote, 0)},
		{r: other.relay, by: other.first, log: third, note: a},
	}
	var groups []int
	f := &noteFile{File: s.journal.file.(*os.File)}
	s.journal.file = f
	sendTogether(t, calls, &storage.Observer{Group: func(n int) { groups = append(groups, n) }}, nil)
	same(t, "one sync", f.syncs, 1)
	same(t, "one write", f.writes, 1)
	same(t, "one group", groups, []int{4})
	for i, want := range []uint64{1, 1, 0, 1, 0, 2, 1} {
		if i == 2 {
			refused(t, calls[i].err, CodeRequestReused)
		} else if i == 4 {
			refused(t, calls[i].err, CodeVolumeExceeded)
		} else {
			done(t, calls[i].err)
		}
		same(t, "position", calls[i].ack.Number, want)
	}
	for _, i := range []int{0, 3, 5, 6} {
		c := calls[i]
		page, _, err := s.Page(t.Context(), c.log, int64(c.ack.Number)-1, 1, 1)
		done(t, err)
		if len(page) != 1 || !bytes.Equal(page[0].Body.Payload, c.note.Payload) {
			t.Fatalf("grouped entry %d has the wrong content", i)
		}
	}
	same(t, "charge across logs", s.volumes[storage.CountKey(b.org, "")].Bytes, b.relay.limits.OrganisationBytes)
	same(t, "independent organisation", s.volumes[storage.CountKey(other.org, "")].Bytes, rowBytes+size)
}

func TestGroupCancellationAndAccess(t *testing.T) {
	s := open(t, filepath.Join(t.TempDir(), "journal"))
	b := newBench(t, s)
	log := b.log(b.first, AudienceMembers)
	done(t, b.grant(b.first, log, b.second, RoleMember))
	calls := []noteCall{
		{r: b.relay, by: b.second, log: log, note: an(KindNote, 0)},
		{r: b.relay, by: b.first, log: log, note: an(KindNote, 0)},
		{r: b.relay, by: b.first, log: log, note: an(KindNote, 0)},
	}
	sendTogether(t, calls, nil, func(stops []context.CancelFunc) {
		stops[1]()
		// The collector must not hold the store lock during the delay.
		done(t, b.relay.Remove(t.Context(), b.first, log, b.second.Account))
	})
	refused(t, calls[0].err, CodeUnknownLog)
	if !errors.Is(calls[1].err, context.Canceled) {
		t.Fatalf("cancelled call returned %v", calls[1].err)
	}
	done(t, calls[2].err)
	same(t, "no gap", calls[2].ack.Number, uint64(1))
	same(t, "only one entry", len(s.entries[log]), 1)
	same(t, "single charge", s.volumes[storage.CountKey(b.org, "")].Bytes, 2*rowBytes+int64(len(calls[2].note.Payload)))
}

// A membership change outside the store may allow a write already under way.
// The former member must not come after a note posted following the departure.
func TestGroupMembershipOrder(t *testing.T) {
	s := open(t, filepath.Join(t.TempDir(), "journal"))
	b := newBench(t, s)
	log := b.log(b.first, AudienceOrganisation)
	slow := b.over(s)
	var group int
	synctest.Test(t, func(t *testing.T) {
		// Use a channel created in the bubble to pause after the access check.
		release := make(chan struct{})
		slow.now = func() time.Time { <-release; return b.relay.now() }
		var wg sync.WaitGroup
		ctx := storage.WithObserver(t.Context(), &storage.Observer{Group: func(n int) { group = n }})
		appendOne := func(r *Relay, c Caller) {
			wg.Go(func() {
				_, err := r.Append(ctx, c, log, func() (Append, error) { return an(KindNote, 0), nil })
				if err != nil {
					t.Error(err)
				}
			})
			synctest.Wait()
		}
		appendOne(slow, b.second)
		b.leave(b.second)
		appendOne(b.relay, b.first)
		close(release)
		wg.Wait()
	})
	same(t, "notes sharing a sync", group, 2)
	same(t, "member checked first", s.entries[log][0].Body.Device, b.second.Device)
	same(t, "later post", s.entries[log][1].Body.Device, b.first.Device)
}

func TestGroupLimits(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		var q noteGroups
		join := func(size int64) *noteGroup {
			g, _ := q.join(&pendingNote{entry: &Entry{Body: &Body{Size: size}}})
			return g
		}
		full := join(1)
		for i := 1; i < groupNotes; i++ {
			if join(1) != full {
				t.Fatal("split before count limit")
			}
		}
		if g := join(groupBytes - 1); g == full || join(2) == g {
			t.Fatal("count or byte limit exceeded")
		}
		large := join(groupBytes)
		if len(large.notes) != 1 || q.open != nil {
			t.Fatal("full-sized entry was left open")
		}
		last := join(1)
		time.Sleep(groupWait)
		if join(1) == last {
			t.Fatal("joined an expired group")
		}
	})
}

func TestGroupRecovery(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal")
	s := open(t, path)
	b := newBench(t, s)
	log := b.log(b.first, AudienceMembers)
	start := s.journal.size
	calls := make([]noteCall, 3)
	for i := range calls {
		calls[i] = noteCall{r: b.relay, by: b.first, log: log, note: an(KindNote, 0)}
	}
	size := rowBytes + int64(len(calls[0].note.Payload))
	limit := rowBytes + int64(len(calls))*size
	var syncs int
	sendTogether(t, calls, &storage.Observer{Sync: func(time.Duration) { syncs++ }}, nil)
	same(t, "one batch", syncs, 1)
	for i, c := range calls {
		done(t, c.err)
		same(t, "position", c.ack.Number, uint64(i+1))
	}
	done(t, s.Close())
	full, err := os.ReadFile(path)
	done(t, err)
	lines := bytes.SplitAfter(full[start:], []byte("\n"))
	same(t, "two v0 lines per note", len(lines)-1, 2*len(calls))
	b.later(time.Hour)
	cut := int(start)
	for i, line := range lines[:len(lines)-1] {
		cut += len(line)
		for _, n := range []int{cut - 1, cut} {
			t.Run(fmt.Sprint(n), func(t *testing.T) {
				path := filepath.Join(t.TempDir(), "cut")
				done(t, os.WriteFile(path, full[:n], journalPerm))
				s := open(t, path)
				entries := i / 2
				if n == cut {
					entries = (i + 1) / 2
				}
				key := storage.CountKey(b.org, "")
				same(t, "complete prefix", len(s.entries[log]), entries)
				same(t, "no orphan charge", s.volumes[key].Bytes, rowBytes+int64(entries)*size)
				r := b.over(s)
				r.limits.OrganisationBytes = limit
				for pos, c := range calls {
					got, err := r.Append(t.Context(), c.by, log, func() (Append, error) { return c.note, nil })
					done(t, err)
					same(t, "retry position", got.Number, uint64(pos+1))
					if pos < entries {
						same(t, "original time", *got.Time, *c.ack.Time)
					}
				}
				same(t, "single charge per entry", s.volumes[key].Bytes, limit)
				done(t, s.Close())
				next := open(t, path)
				sameRows(t, "after retries", next.rows, s.rows)
			})
		}
	}
}

func TestGroupSyncFailure(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal")
	s := open(t, path)
	b := newBench(t, s)
	log := b.log(b.first, AudienceMembers)
	note := an(KindNote, 0)
	limit := rowBytes + 2*(rowBytes+int64(len(note.Payload)))
	b.relay.limits.OrganisationBytes = limit
	f := &noteFile{File: s.journal.file.(*os.File), mode: "uncertain"}
	s.journal.file = f
	calls := []noteCall{
		{r: b.relay, by: b.first, log: log, note: note},
		{r: b.relay, by: b.first, log: log, note: an(KindNote, 0)},
		{r: b.relay, by: b.first, log: log, note: note},
		{r: b.relay, by: b.first, log: log, note: an(KindNote, 0)},
	}
	sendTogether(t, calls, nil, nil)
	same(t, "one failed sync", f.syncs, 1)
	for i, c := range calls {
		if c.ack.Number != 0 || !errors.Is(c.err, errCrash) {
			t.Fatalf("call %d relied on an uncertain write: %+v %v", i, c.ack, c.err)
		}
	}
	same(t, "no provisional entry", len(s.entries[log]), 0)
	same(t, "no provisional retry", len(s.requests[log]), 0)
	same(t, "no provisional charge", s.volumes[storage.CountKey(b.org, "")].Bytes, int64(rowBytes))
	done(t, s.Close())
	s = open(t, path)
	b.relay = b.over(s)
	b.relay.limits.OrganisationBytes = limit
	same(t, "first", b.added(b.first, log, note).Number, uint64(1))
	same(t, "second", b.added(b.first, log, calls[1].note).Number, uint64(2))
	_, err := b.add(b.first, log, calls[3].note)
	refused(t, err, CodeVolumeExceeded)
	same(t, "charge after recovery", s.volumes[storage.CountKey(b.org, "")].Bytes, limit)
}
