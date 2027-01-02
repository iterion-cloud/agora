package relay

import (
	"bytes"
	"errors"
	"io"
	"os"
	"path/filepath"
	"slices"
	"testing"
	"time"
)

func TestCopyPacerBudget(t *testing.T) {
	var out bytes.Buffer
	p := newCopyPacer(100)
	var delays []time.Duration
	now := time.Now()
	p.now = func() time.Time { return now }
	p.sleep = func(d time.Duration) { delays = append(delays, d); now = now.Add(d) }
	w := p.writer(&out)
	write := func(b []byte) {
		t.Helper()
		n, err := w.Write(b)
		done(t, err)
		same(t, "written", n, len(b))
	}
	a, b := bytes.Repeat([]byte{1}, copyBlock), bytes.Repeat([]byte{2}, 3*copyBlock)
	write(a[:15])
	write(a[15:])
	write(nil)
	if len(delays) > 0 {
		t.Fatal("slept before another block was needed")
	}
	now = now.Add(4 * time.Millisecond)
	write(b) // large row bypasses bufio
	want := []time.Duration{6 * time.Millisecond, 10 * time.Millisecond, 10 * time.Millisecond}
	if !bytes.Equal(out.Bytes(), append(a, b...)) || !slices.Equal(delays, want) {
		t.Fatalf("copy or budget mismatch: %v", delays)
	}
	// A slow block cannot earn extra bursts. A busy writer gets one
	// concession even when behind, absorbed by a longer scheduled sleep.
	now = now.Add(time.Second)
	write(a)
	p.writing.Store(true)
	now = now.Add(15 * time.Millisecond)
	write(b)
	want = append(want, 2*time.Millisecond, 10*time.Millisecond, 10*time.Millisecond)
	if !slices.Equal(delays, want) {
		t.Fatalf("unbounded delay or saved credit: %v", delays)
	}
}

type partialBlock struct {
	calls int
	err   error
}

func (w *partialBlock) Write(b []byte) (int, error) {
	w.calls++
	if w.calls == 1 {
		return len(b), nil
	}
	return 7, w.err
}

func TestCopyPacerShortWrite(t *testing.T) {
	for _, cause := range []error{nil, os.ErrPermission} {
		out := &partialBlock{err: cause}
		p := newCopyPacer(100)
		p.sleep = func(time.Duration) {}
		n, err := p.writer(out).Write(make([]byte, 3*copyBlock))
		if cause == nil {
			cause = io.ErrShortWrite
		}
		if n != copyBlock+7 || out.calls != 2 || !errors.Is(err, cause) {
			t.Fatalf("write = %d, %v in %d calls", n, err, out.calls)
		}
	}
}

type paceSyncFile struct {
	*os.File
	pace *copyPacer
	busy bool
	fail error
}

func (f *paceSyncFile) Sync() error {
	f.busy = f.pace.writing.Load()
	if f.fail != nil {
		return f.fail
	}
	return f.File.Sync()
}

func TestPacedPrefixOnly(t *testing.T) {
	for _, failure := range []bool{false, true} {
		path := filepath.Join(t.TempDir(), "journal")
		m := open(t, path)
		// Both prefix and suffix are larger than one MiB when encoded.
		a, b := backgroundEntry(1, "a", 900<<10), backgroundEntry(2, "b", 900<<10)
		done(t, m.Insert(t.Context(), a))
		if failure {
			// A failed live Sync in the first pause must prevent a second one.
			done(t, m.Insert(t.Context(), backgroundEntry(2, "extra", 900<<10)))
			b.Number = 3
		}
		original, err := os.Stat(path)
		done(t, err)
		p := newCopyPacer(1)
		f := &paceSyncFile{File: m.journal.file.(*os.File), pace: p}
		m.journal.file = f
		if failure {
			f.fail = io.ErrClosedPipe
		}
		now := time.Now()
		p.now = func() time.Time { return now }
		calls := 0
		var appendErr error
		p.sleep = func(d time.Duration) {
			calls++
			now = now.Add(d)
			if calls != 1 || !m.mu.TryLock() {
				t.Error("sleep outside prefix or under lock")
				return
			}
			m.mu.Unlock()
			appendErr = m.Insert(t.Context(), b)
		}
		err = m.compact(p)
		after, statErr := os.Stat(path)
		done(t, statErr)
		same(t, "old file retained on failure", os.SameFile(original, after), failure)
		if calls != 1 || !f.busy || p.writing.Load() || m.journal.tail != nil {
			t.Fatalf("unexpected pacing state, sleeps=%d, busy at Sync=%v", calls, f.busy)
		}
		if failure {
			if !errors.Is(err, f.fail) || !errors.Is(appendErr, f.fail) {
				t.Fatalf("lost Sync error: %v, %v", err, appendErr)
			}
		} else {
			done(t, appendErr)
			done(t, err)
		}
		done(t, m.Close())
		// A failed Sync can still leave complete records. Reopen reconciles
		// them from the original, successful publication from the replacement.
		m = open(t, path)
		page, _, err := m.Page(t.Context(), "log", 0, 3, 4<<20)
		done(t, err)
		if int64(len(page)) != b.Number || !bytes.Equal(page[0].Body.Payload, a.Body.Payload) || !bytes.Equal(page[len(page)-1].Body.Payload, b.Body.Payload) {
			t.Fatal("bad prefix or suffix")
		}
		done(t, m.Close())
	}
}

func TestCompactAtRateArgument(t *testing.T) {
	m := open(t, filepath.Join(t.TempDir(), "journal"))
	for _, n := range []int{-1, 0} {
		if m.CompactAtRate(n) == nil {
			t.Fatal("accepted non-positive rate")
		}
	}
	done(t, m.CompactAtRate(1))
	done(t, m.Close())
	if !errors.Is(m.CompactAtRate(1), os.ErrClosed) {
		t.Fatal("lost close error")
	}
	done(t, NewMemoryStore().CompactAtRate(1))
}
