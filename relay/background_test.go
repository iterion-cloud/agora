package relay

import (
	"bytes"
	"errors"
	"io"
	"os"
	"path/filepath"
	"reflect"
	"runtime"
	"sync/atomic"
	"testing"
	"time"
)

// Pause the first read from each of the two regions independently.
// A second reader (including Page) can still use the same descriptor.
type gatedJournal struct {
	*os.File
	boundary                              int64
	prefix, suffix                        atomic.Bool
	reached, catching, copyRows, copyTail chan struct{}
	corrupt                               bool
}

func (f *gatedJournal) ReadAt(buf []byte, off int64) (int, error) {
	if off < f.boundary && f.prefix.CompareAndSwap(false, true) {
		close(f.reached)
		<-f.copyRows
	}
	if off == f.boundary && f.suffix.CompareAndSwap(false, true) {
		close(f.catching)
		<-f.copyTail
		n, err := f.File.ReadAt(buf, off)
		if f.corrupt && n > 0 {
			buf[0] ^= 1
		}
		return n, err
	}
	return f.File.ReadAt(buf, off)
}

func pauseCompact(t *testing.T, m *MemoryStore, corrupt bool) (*gatedJournal, <-chan error) {
	t.Helper()
	f := &gatedJournal{File: m.journal.file.(*os.File), boundary: m.journal.size, corrupt: corrupt,
		reached: make(chan struct{}), catching: make(chan struct{}), copyRows: make(chan struct{}), copyTail: make(chan struct{})}
	m.journal.file = f
	result := make(chan error, 1)
	go func() { result <- m.Compact() }()
	// Release both gates if a check fails before publication.
	t.Cleanup(func() {
		for _, c := range []chan struct{}{f.copyRows, f.copyTail} {
			select {
			case <-c:
			default:
				close(c)
			}
		}
	})
	select {
	case <-f.reached:
	case err := <-result:
		t.Fatalf("unexpected end of compact: %v", err)
	case <-time.After(10 * time.Second):
		t.Fatal("copy did not start")
	}
	return f, result
}

func backgroundEntry(n int64, request string, size int) Entry {
	return Entry{Org: "org", Log: "log", Number: n, Request: request,
		Body: &Body{Payload: bytes.Repeat([]byte{request[0]}, size), Size: int64(size), Ages: n, Time: n, Kind: KindNote}}
}

func TestBackgroundCopyAndCatchUp(t *testing.T) {
	ctx := t.Context()
	path := filepath.Join(t.TempDir(), "journal")
	m := open(t, path)
	place := Place{Account: "old"}
	added := Place{Account: "new"}
	l := Log{ID: "log", Org: "org", Audience: AudienceMembers, Request: "log", Places: []Place{place}}
	done(t, m.CreateLog(ctx, l))
	p := Package{Org: "org", ID: "package", Device: "d", Membership: "m", Bytes: []byte("original"), Expires: 10}
	done(t, m.AddPackage(ctx, p, 0))
	a, b, c := backgroundEntry(1, "a", 7), backgroundEntry(2, "b", 350<<10), backgroundEntry(3, "c", 8)
	done(t, m.Insert(ctx, a))
	// The original holds enough redundant counts to move the suffix.
	for range 4 {
		_, err := m.Reserve(ctx, "org", "account", 1, 100)
		done(t, err)
	}
	f, finished := pauseCompact(t, m, false)
	if !m.mu.TryLock() {
		t.Fatal("copy holds the store lock")
	}
	m.mu.Unlock()
	// The test descriptor gates the copy after the optional pin opens.
	pin := m.journal.tail.pin
	if runtime.GOOS == "linux" {
		if pin == nil {
			t.Fatal("missing old file descriptor")
		}
		old, err := pin.Stat()
		done(t, err)
		current, err := os.Stat(path)
		done(t, err)
		if !os.SameFile(old, current) {
			t.Fatal("pinned the wrong file")
		}
	}
	l.Places[0] = added
	p.Bytes[0]++
	got, err := m.LogMadeBy(ctx, "org", "log")
	done(t, err)
	if got.Places[0] != place {
		t.Fatal("log shares caller's slice")
	}
	got.Places[0] = added
	pkg, err := m.TakePackage(ctx, "d", "m", "mark", 0)
	done(t, err)
	if pkg == nil || string(pkg.Bytes) != "original" {
		t.Fatal("package shares caller's slice")
	}
	pkg.Bytes[0]++
	done(t, m.SwapPlace(ctx, "log", &place, &added, nil))
	done(t, m.Insert(ctx, b))
	page, _, err := m.Page(ctx, "log", 0, 2, 1<<20)
	done(t, err)
	if !reflect.DeepEqual(page, []Entry{a, b}) {
		t.Fatal("missing row during copy")
	}
	// Payload reads begin inside a line. Catch-up reads from its start.
	close(f.copyRows)
	select {
	case <-f.catching:
	case err := <-finished:
		t.Fatalf("no catch-up: %v", err)
	case <-time.After(10 * time.Second):
		t.Fatal("no catch-up read")
	}
	if !m.mu.TryLock() {
		t.Fatal("large catch-up holds the store lock")
	}
	m.mu.Unlock()
	done(t, m.Insert(ctx, c))
	_, err = m.Reserve(ctx, "org", "account", 2, 100)
	done(t, err)
	close(f.copyTail)
	done(t, <-finished)
	if pin != nil {
		if _, err := pin.Stat(); !errors.Is(err, os.ErrClosed) {
			t.Fatalf("old file still held after compact: %v", err)
		}
	}
	if !m.retired || m.journal.tail != nil || len(m.journal.cache.items) != 0 {
		t.Fatal("lost pending cleanup or kept stale references")
	}
	check := func(s *MemoryStore) {
		t.Helper()
		page, head, err := s.Page(ctx, "log", 0, 3, 1<<20)
		done(t, err)
		if head != c.Head() || !reflect.DeepEqual(page, []Entry{a, b, c}) {
			t.Fatal("bad page after switch")
		}
		places, err := s.Places(ctx, "log")
		done(t, err)
		if !reflect.DeepEqual(places, []Place{added}) {
			t.Fatal("wrong places")
		}
		pkg, err := s.TakePackage(ctx, "d", "m", "mark", 0)
		done(t, err)
		if pkg == nil || string(pkg.Bytes) != "original" {
			t.Fatal("package changed")
		}
		fits, err := s.Reserve(ctx, "org", "account", 1, 6)
		done(t, err)
		if fits {
			t.Fatal("lost concurrent charge")
		}
	}
	check(m)
	done(t, m.Close())
	reopened := open(t, path)
	check(reopened)
	if !reopened.retired {
		t.Fatal("lost retirement marker")
	}
}

func TestBackgroundAbortsBadSuffix(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal")
	m := open(t, path)
	a, b := backgroundEntry(1, "one", 16), backgroundEntry(2, "two", 42)
	done(t, m.Insert(t.Context(), a))
	f, result := pauseCompact(t, m, true)
	done(t, m.Insert(t.Context(), b))
	close(f.copyTail)
	close(f.copyRows)
	if err := <-result; err == nil {
		t.Fatal("published changed suffix")
	}
	if m.journal.tail != nil || len(m.journal.refs) != 2 {
		t.Fatal("lost original offsets")
	}
	page, _, err := m.Page(t.Context(), "log", 0, 2, 100)
	done(t, err)
	if !reflect.DeepEqual(page, []Entry{a, b}) {
		t.Fatal("lost ack after failed copy")
	}
	done(t, m.Close())
	check := open(t, path)
	_, got, err := check.Tail(t.Context(), "log", "two")
	done(t, err)
	if !reflect.DeepEqual(got, &b) {
		t.Fatal("missing acknowledged payload")
	}
}

type shortDuringCopy struct {
	*os.File
	started, proceed chan struct{}
}

func (f shortDuringCopy) ReadAt(buf []byte, off int64) (int, error) {
	close(f.started)
	<-f.proceed
	return f.File.ReadAt(buf, off)
}
func (f shortDuringCopy) WriteAt(buf []byte, off int64) (int, error) {
	return f.File.WriteAt(buf[:len(buf)/2], off)
}

func TestBackgroundRejectFailedAppend(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal")
	m := open(t, path)
	a := backgroundEntry(1, "a", 10)
	done(t, m.Insert(t.Context(), a))
	f := shortDuringCopy{m.journal.file.(*os.File), make(chan struct{}), make(chan struct{})}
	m.journal.file = f
	doneCopy := make(chan error, 1)
	go func() { doneCopy <- m.Compact() }()
	<-f.started
	err := m.Insert(t.Context(), backgroundEntry(2, "b", 10))
	close(f.proceed)
	if !errors.Is(err, io.ErrShortWrite) || !errors.Is(<-doneCopy, io.ErrShortWrite) {
		t.Fatal("failed append overlooked")
	}
	done(t, m.Close())
	reopened := open(t, path)
	page, _, err := reopened.Page(t.Context(), "log", 0, 2, 100)
	done(t, err)
	if !reflect.DeepEqual(page, []Entry{a}) {
		t.Fatal("failed write survived")
	}
}

func TestBackgroundSerializesMaintenance(t *testing.T) {
	for _, operation := range []string{"compact", "sweep", "close"} {
		t.Run(operation, func(t *testing.T) {
			path := filepath.Join(t.TempDir(), "journal")
			m := open(t, path)
			a := backgroundEntry(1, "a", 7)
			b := backgroundEntry(2, "b", 8)
			done(t, m.Insert(t.Context(), a))
			f, finished := pauseCompact(t, m, false)
			if m.maintenance.TryLock() {
				m.maintenance.Unlock()
				t.Fatal("unprotected descriptor")
			}
			if _, err := OpenFile(path); !errors.Is(err, ErrFileLockBusy) {
				t.Fatalf("sibling lock: %v", err)
			}
			done(t, m.Insert(t.Context(), b))
			next := make(chan error, 1)
			go func() {
				switch operation {
				case "compact":
					next <- m.Compact()
				case "sweep":
					n, err := m.Sweep(t.Context(), 2, 0)
					if err == nil && n != 1 {
						err = errors.New("wrong number of expired bodies")
					}
					next <- err
				case "close":
					next <- m.Close()
				}
			}()
			close(f.copyTail)
			close(f.copyRows)
			done(t, <-finished)
			done(t, <-next)
			if operation != "close" {
				done(t, m.Close())
			}
			if operation == "sweep" {
				a.Body = nil
			}
			reopened := open(t, path)
			page, _, err := reopened.Page(t.Context(), "log", 0, 2, 100)
			done(t, err)
			if !reflect.DeepEqual(page, []Entry{a, b}) {
				t.Fatal("maintenance lost an entry")
			}
		})
	}
}

// V0 can contain multiple replacements in one change, even though
// ordinary Insert only appends. Keep the final reference and no stale key.
func TestBackgroundReplacedPosition(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal")
	m := open(t, path)
	a, b, c := backgroundEntry(1, "a", 11), backgroundEntry(1, "b", 10), backgroundEntry(1, "c", 9)
	done(t, m.Insert(t.Context(), a))
	f, result := pauseCompact(t, m, false)
	err := m.write(change{Entries: []Entry{b, c}})
	done(t, err)
	close(f.copyTail)
	close(f.copyRows)
	done(t, <-result)
	for i := range 2 {
		if len(m.journal.refs) != 1 || len(m.requests["log"]) != 1 || !m.retired {
			t.Fatal("stale reference or request")
		}
		_, got, err := m.Tail(t.Context(), "log", "c")
		done(t, err)
		if !reflect.DeepEqual(got, &c) {
			t.Fatal("lost replacement")
		}
		if i == 0 {
			done(t, m.Close())
			m = open(t, path)
		}
	}
}
