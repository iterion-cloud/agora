package relay

import (
	"errors"
	"io"
	"os"
	"path/filepath"
	"testing"
	"time"
)

func TestAdaptiveBudget(t *testing.T) {
	const target = 25 * time.Millisecond
	p := newAdaptivePacer(125, target)
	f := p.feedback
	base := p.period
	now := f.epoch
	p.now = func() time.Time { return now }
	p.sleep = func(d time.Duration) { now = now.Add(d) }
	next := func(want time.Duration) {
		t.Helper()
		start := now
		same(t, "copy deadline", p.next(start), start.Add(want))
		same(t, "effective period", p.period, want)
	}
	f.begin(now)
	now = now.Add(target - 1)
	next(base)
	// The same Sync is still in flight. A long stall must neither
	// starve the copy nor be confused with a quiet recovery interval.
	next(2 * base)
	now = now.Add(time.Second)
	next(2 * base)
	f.finish(now.Sub(f.epoch))
	next(2 * base)
	for step := 1; step <= 8; step++ {
		now = f.lastStep.Add(250 * time.Millisecond)
		next(2*base - time.Duration(step)*base/8)
	}
	next(base)
	f.begin(now)
	f.finish(target - 1)
	next(base)
	// Only the first completion at this boundary was slow.
	f.begin(now)
	f.finish(target)
	f.begin(now)
	f.finish(1)
	next(2 * base)
	now = f.lastStep.Add(250*time.Millisecond - 1)
	next(2 * base)
	now = now.Add(time.Hour)
	next(2*base - base/8)
	f.begin(now)
	f.finish(target)
	next(2 * base)
}

func TestAdaptivePolicy(t *testing.T) {
	s := open(t, filepath.Join(t.TempDir(), "journal"))
	for _, policy := range []CompactPolicy{
		{MinBytes: 1, RateMiB: 1, SyncTarget: -1},
		{MinPercent: 1, SyncTarget: time.Second},
		{RateMiB: 1, SyncTarget: time.Second},
	} {
		if _, err := s.CompactIf(policy); err == nil {
			t.Fatalf("accepted invalid policy %+v", policy)
		}
	}
	policy := CompactPolicy{MinBytes: 1, RateMiB: 96, SyncTarget: 25 * time.Millisecond}
	r, err := s.CompactIf(policy)
	done(t, err)
	same(t, "empty journal", r, CompactResult{})
	done(t, s.write(change{}))
	r, err = s.CompactIf(policy)
	done(t, err)
	same(t, "published", r.Compacted, true)
	done(t, s.Close())
	same(t, "fixed budget", newCopyPacer(96).feedback, (*syncFeedback)(nil))
}

// Exercise the live writer without an observer. The second boundary sees
// the slow completion of the append made during the first pause.
func TestAdaptiveLiveSync(t *testing.T) {
	for _, fail := range []bool{false, true} {
		path := filepath.Join(t.TempDir(), "journal")
		m := open(t, path)
		ctx := t.Context()
		done(t, m.Insert(ctx, backgroundEntry(1, "a", 900<<10)))
		done(t, m.Insert(ctx, backgroundEntry(2, "b", 900<<10)))
		original, err := os.Stat(path)
		done(t, err)
		p := newAdaptivePacer(1, time.Nanosecond)
		file := &paceSyncFile{File: m.journal.file.(*os.File), pace: p}
		if fail {
			file.fail = io.ErrClosedPipe
		}
		m.journal.file = file
		now := time.Now()
		p.now = func() time.Time { return now }
		var pauses []time.Duration
		var writeErr error
		p.sleep = func(d time.Duration) {
			pauses = append(pauses, d)
			now = now.Add(d)
			if len(pauses) == 1 {
				writeErr = m.Insert(ctx, backgroundEntry(3, "c", 47))
			}
		}
		err = m.compact(p)
		after, statErr := os.Stat(path)
		done(t, statErr)
		same(t, "original retained", os.SameFile(original, after), fail)
		same(t, "writer stopped", p.feedback.since.Load(), int64(0))
		if fail {
			if !errors.Is(err, file.fail) || !errors.Is(writeErr, file.fail) {
				t.Fatalf("Sync failure lost: %v, %v", err, writeErr)
			}
			same(t, "copy stopped", len(pauses), 1)
			same(t, "published head", m.head("log").Last, int64(2))
		} else {
			done(t, writeErr)
			done(t, err)
			same(t, "copy pauses", len(pauses), 2)
			same(t, "slower second block", pauses[1], 2*time.Second)
		}
		done(t, m.Close())
		reopened := open(t, path)
		page, _, err := reopened.Page(ctx, "log", 2, 1, 1000)
		done(t, err)
		if len(page) != 1 || page[0].Request != "c" || len(page[0].Body.Payload) != 47 {
			t.Fatal("missing or damaged suffix on recovery")
		}
	}
}
