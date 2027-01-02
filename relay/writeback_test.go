package relay

import (
	"bytes"
	"errors"
	"flag"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"testing"
	"time"
)

func TestWritebackBoundaries(t *testing.T) {
	const size = writebackBlocks * copyBlock
	p := newAdaptivePacer(100, 25*time.Millisecond)
	now := time.Now()
	p.now = func() time.Time { return now }
	p.sleep = func(d time.Duration) { now = now.Add(d) }
	var blocks int
	p.flush = func() error {
		blocks++
		// Count the time spent syncing towards pacing this block.
		now = now.Add(p.period / 2)
		return nil
	}
	start := now
	w := p.writer(io.Discard)
	data := make([]byte, 2*size+1)
	for _, b := range [][]byte{data[:7], data[7:size], nil} {
		n, err := w.Write(b)
		done(t, err)
		same(t, "length", n, len(b))
	}
	same(t, "no extra terminal sync", blocks, 0)
	n, err := w.Write(data[size:])
	done(t, err)
	same(t, "large unbuffered write", n, size+1)
	same(t, "number of syncs", blocks, 2)
	same(t, "sync within pacing budget", now.Sub(start), 2*writebackBlocks*p.period)
	p.failed.Store(io.ErrClosedPipe)
	_, err = w.Write(data)
	if !errors.Is(err, io.ErrClosedPipe) {
		t.Fatal("continued copy after a live append failed")
	}
	same(t, "no further sync", blocks, 2)
}

func TestWritebackFailure(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal")
	m := open(t, path)
	ctx := t.Context()
	a := backgroundEntry(1, "a", 7<<20)
	b := backgroundEntry(2, "b", 31)
	done(t, m.Insert(ctx, a))
	original, err := os.Stat(path)
	done(t, err)
	p := newAdaptivePacer(96, 25*time.Millisecond)
	p.sleep = func(time.Duration) {}
	p.flush = func() error {
		// A foreground writer must not wait for the candidate.
		if !m.writer.TryLock() {
			t.Fatal("holding writer at intermediate sync")
		}
		m.writer.Unlock()
		done(t, m.Insert(ctx, b))
		return io.ErrShortWrite
	}
	if err = m.compact(p); !errors.Is(err, io.ErrShortWrite) {
		t.Fatalf("lost candidate sync failure: %v", err)
	}
	after, err := os.Stat(path)
	done(t, err)
	same(t, "no publication", os.SameFile(original, after), true)
	if err = m.Insert(ctx, backgroundEntry(3, "c", 10)); !errors.Is(err, io.ErrShortWrite) {
		t.Fatalf("writes resumed without recovery: %v", err)
	}
	check := func(s *MemoryStore) {
		t.Helper()
		page, head, err := s.Page(ctx, "log", 0, 3, 10<<20)
		done(t, err)
		if head.Last != 2 || len(page) != 2 || !bytes.Equal(page[0].Body.Payload, a.Body.Payload) ||
			!bytes.Equal(page[1].Body.Payload, b.Body.Payload) {
			t.Fatal("acknowledged prefix or suffix missing")
		}
	}
	check(m)
	done(t, m.Close())
	m = open(t, path)
	check(m)
	done(t, m.CompactAtRate(96))
	check(m)
}

// A completed intermediate Sync is still a private candidate. Crash after
// the first barrier and a concurrent durable append, before any rename.
func TestFileWritebackCrash(t *testing.T) {
	if args := flag.Args(); len(args) == 2 && args[0] == "writeback-crash" {
		m, err := OpenFile(args[1])
		done(t, err)
		p := newAdaptivePacer(1, 25*time.Millisecond)
		now := time.Now()
		p.now = func() time.Time { return now }
		pauses := 0
		p.sleep = func(d time.Duration) {
			now = now.Add(d)
			pauses++
			if pauses == writebackBlocks {
				done(t, m.Insert(t.Context(), backgroundEntry(2, "b", 300)))
				os.Exit(replayExit)
			}
		}
		done(t, m.compact(p))
		t.Fatal("missed interruption")
	}
	path := filepath.Join(t.TempDir(), "journal")
	m := open(t, path)
	done(t, m.Insert(t.Context(), backgroundEntry(1, "a", 7<<20)))
	done(t, m.Close())
	active, err := os.Stat(path)
	done(t, err)
	exe, err := os.Executable()
	done(t, err)
	cmd := exec.CommandContext(ctx(t), exe, "-test.run=^"+t.Name()+"$", "--", "writeback-crash", path)
	var exit *exec.ExitError
	if err := cmd.Run(); !errors.As(err, &exit) || exit.ExitCode() != replayExit {
		t.Fatalf("unexpected child exit: %v", err)
	}
	next, err := os.Stat(path)
	done(t, err)
	same(t, "same active journal", os.SameFile(active, next), true)
	if next.Size() <= active.Size() {
		t.Fatal("missing durable suffix")
	}
	for pass := range 2 {
		m = open(t, path)
		head, row, err := m.Tail(t.Context(), "log", "b")
		done(t, err)
		if head.Last != 2 || row == nil || row.Number != 2 || !bytes.Equal(row.Body.Payload, bytes.Repeat([]byte("b"), 300)) {
			t.Fatal("missing request evidence after crash")
		}
		if err := m.Insert(t.Context(), backgroundEntry(3, "b", 300)); !errors.Is(err, ErrTaken) {
			t.Fatalf("duplicate accepted: %v", err)
		}
		if pass == 0 {
			done(t, m.compact(newAdaptivePacer(96, 25*time.Millisecond)))
		}
		done(t, m.Close())
	}
}
