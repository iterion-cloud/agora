package relay

import (
	"cmp"
	"context"
	"slices"
	"sync"
	"sync/atomic"
	"time"

	"github.com/iterion-cloud/agora/relay/internal/storage"
)

// The first caller collects a bounded group outside the store lock. There
// is no background writer, and an isolated note never waits for a full group.
const (
	groupWait  = time.Millisecond
	groupNotes = 16
	groupBytes = MaxEntryBytes
)

type noteGroups struct {
	next atomic.Uint64 // access check order across all relays on this file
	mu   sync.Mutex
	open *noteGroup
}

type noteGroup struct {
	until      time.Time
	full, done chan struct{}
	notes      []*pendingNote
	bytes      int64
}

type pendingNote struct {
	ctx    context.Context
	entry  *Entry
	caller Caller
	limit  int64
	order  uint64
	err    error
}

// seal prevents any more joins and wakes the first caller. q.mu is held.
func (q *noteGroups) seal() {
	close(q.open.full)
	q.open = nil
}

func (q *noteGroups) join(n *pendingNote) (*noteGroup, bool) {
	q.mu.Lock()
	defer q.mu.Unlock()
	now := time.Now()
	size := n.entry.Body.Size
	if g := q.open; g != nil && (!now.Before(g.until) || size > groupBytes-g.bytes) {
		q.seal()
	}
	if q.open == nil {
		q.open = &noteGroup{until: now.Add(groupWait), full: make(chan struct{}), done: make(chan struct{})}
	}
	g := q.open
	g.notes = append(g.notes, n)
	g.bytes += size
	if len(g.notes) == groupNotes || g.bytes >= groupBytes {
		q.seal()
	}
	return g, len(g.notes) == 1
}

func (m *MemoryStore) groupNote(n *pendingNote) error {
	q := &m.journal.notes
	g, first := q.join(n)
	if first {
		select {
		case <-g.full:
		case <-time.After(time.Until(g.until)):
		case <-n.ctx.Done():
		}
		q.mu.Lock()
		if q.open == g {
			q.seal()
		}
		q.mu.Unlock()
		m.commitNotes(g.notes)
		close(g.done)
	} else {
		// Even a cancelled caller owns its payload until the writer is
		// finished with it. Never return while it may still be encoded.
		<-g.done
	}
	return n.err
}

// commitNotes stages only ordinary notes. All must still see the committed
// head they checked. Neither the published rows nor the request index can
// change until the complete sequence of v0 lines has been synced.
func (m *MemoryStore) commitNotes(notes []*pendingNote) {
	slices.SortFunc(notes, func(a, b *pendingNote) int { return cmp.Compare(a.order, b.order) })
	m.lockWrite()
	defer m.unlockWrite()
	type request struct{ log, key string }
	seen := make(map[request]bool)
	added := make(map[string]int64)   // extra positions by log
	charged := make(map[string]int64) // extra bytes by organisation
	changes := make([]change, 0, 2*len(notes))
	var observer *storage.Observer
	var dependent []*pendingNote
	for _, n := range notes {
		e := n.entry
		l := m.logs[e.Log]
		switch {
		case n.ctx.Err() != nil:
			n.err = n.ctx.Err()
			continue
		case l.Org != n.caller.Org || !l.readableBy(n.caller):
			n.err = unknownLog()
			continue
		case m.taken(*e):
			// Includes an intervening change or an invisible closing row.
			n.err = ErrTaken
			continue
		}
		// A conflict or quota refusal based on tentative rows is only
		// meaningful once those rows are durable.
		dependent = append(dependent, n)
		key := request{e.Log, e.Request}
		if seen[key] {
			n.err = ErrTaken
			continue
		}
		cost := charged[e.Org] + rowBytes + e.Body.Size
		reservation, fits := m.reservation(e.Org, "", cost, n.limit)
		if !fits {
			n.err = ceiling(CodeVolumeExceeded, SettingOrganisationBytes, "the relay holds as much as it may here")
			continue
		}
		seen[key] = true
		charged[e.Org] = cost
		e.Number += added[e.Log]
		added[e.Log]++
		changes = append(changes, reservation, change{Entries: []Entry{*e}})
		if observer == nil {
			observer = storage.Observation(n.ctx)
		}
	}
	if len(changes) == 0 {
		return
	}
	if err := m.commit(observer, changes...); err != nil {
		for _, n := range dependent {
			n.err = err
		}
	} else if observer != nil && observer.Group != nil {
		observer.Group(len(changes) / 2)
	}
}
