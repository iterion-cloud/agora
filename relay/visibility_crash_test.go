package relay

import (
	"bytes"
	"os"
	"testing"
	"time"

	"github.com/iterion-cloud/agora/relay/internal/storage"
)

// Arm only after the first concurrent append was acknowledged. WriteAt
// has finished when the test can start a reader at the first barrier.
type visibilityCrashFile struct {
	*os.File
	entered, proceed chan struct{}
	synced           bool
}

func (f *visibilityCrashFile) Sync() error {
	if f.entered == nil {
		return f.File.Sync()
	}
	close(f.entered)
	<-f.proceed
	err := f.File.Sync()
	f.synced = err == nil
	return err
}

// The compactor is paused in the first pacing delay. Three notes
// (including one concurrent append) have already been acknowledged.
// Crash with a complete fourth note, before or after its active file
// Sync, always before publication. The parent then checks two recoveries.
func interruptActiveSync(t *testing.T, b *bench, s *MemoryStore, file *os.File, log string, notes []Append, quota int64, after bool) {
	f := &visibilityCrashFile{File: file}
	s.journal.file = f
	before := s.journal.size
	f.entered, f.proceed = make(chan struct{}), make(chan struct{})
	// The observer runs after the descriptor's Sync returns and
	// before the store publishes the pending changes.
	observed := make(chan struct{})
	ctx := storage.WithObserver(t.Context(), &storage.Observer{Sync: func(time.Duration) {
		close(observed)
		select {}
	}})
	returned := make(chan error, 1)
	go func() {
		_, err := b.relay.Append(ctx, b.first, log, func() (Append, error) { return notes[3], nil })
		returned <- err
	}()
	wait := func(barrier <-chan struct{}) {
		t.Helper()
		select {
		case <-barrier:
		case err := <-returned:
			t.Fatalf("append returned before interruption: %v", err)
		}
		page := b.page(b.first, log, 0)
		same(t, "visible head", page.Last, uint64(3))
		same(t, "visible entries", len(page.Entries), 3)
		for i, entry := range page.Entries {
			if entry.Number != uint64(i+1) || entry.Time == nil || entry.Request != notes[i].Request ||
				!bytes.Equal(entry.Payload, notes[i].Payload) {
				t.Fatalf("wrong position or content at %d", i+1)
			}
		}
		same(t, "visible quota", s.volumes[storage.CountKey(b.org, "")].Bytes, quota)
		same(t, "published offset", s.journal.size, before)
	}
	wait(f.entered)
	info, err := f.Stat()
	done(t, err)
	if info.Size() <= before {
		t.Fatal("no pending bytes at Sync")
	}
	if after {
		close(f.proceed)
		wait(observed)
		same(t, "successful Sync", f.synced, true)
	}
}
