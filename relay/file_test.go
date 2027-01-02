package relay

import (
	"bytes"
	"encoding/base64"
	"errors"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"
)

func open(t *testing.T, path string) *MemoryStore {
	t.Helper()
	s, err := OpenFile(path)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = s.Close() })
	return s
}

// onDisk opens what the journal at path holds now, while its store has it.
func onDisk(t *testing.T, path string) *MemoryStore {
	t.Helper()
	data, err := os.ReadFile(path)
	done(t, err)
	copied := filepath.Join(t.TempDir(), "agora")
	done(t, os.WriteFile(copied, data, 0o600))
	return open(t, copied)
}

func sameRows(t *testing.T, when string, got, want rows) {
	t.Helper()
	if !reflect.DeepEqual(got, want) {
		t.Fatalf("%s: the rows read back are not the rows written", when)
	}
}

func TestFileStore(t *testing.T) {
	s := open(t, filepath.Join(t.TempDir(), "agora"))
	runSuite(t, s, func(*testing.T) Store { return s })
}

// talk fills a store with a whole conversation, and answers what it got.
func talk(t *testing.T, s Store) (*bench, func(*Relay) (map[string]any, error), map[string]any) {
	t.Helper()
	b := newBench(t, s)
	what := conversation(b)
	answers, err := what(b.relay)
	return b, what, must(t, answers, err)
}

func TestFileOpenedAgain(t *testing.T) {
	path := filepath.Join(t.TempDir(), "agora")
	s := open(t, path)
	b, what, answers := talk(t, s)
	b.added(b.first, b.log(b.first, AudienceMembers), an(KindCheckpoint, 0))
	done(t, s.Close())

	next := open(t, path)
	sameRows(t, "a file opened again", next.rows, s.rows)
	b.relay = b.over(next)
	again, err := what(b.relay)
	same(t, "the answers of a server started again", must(t, again, err), answers)

	b.later(46 * 24 * time.Hour)
	if n := b.sweep(); n != 3 {
		t.Fatalf("a pass emptied %d entries, want 3", n)
	}
	done(t, next.Close())
	sameRows(t, "a file written again by a pass", open(t, path).rows, next.rows)
}

// A crash cuts the last write anywhere. What came before it stands, and the
// writes that follow are read back.
func TestFileCutShort(t *testing.T) {
	path := filepath.Join(t.TempDir(), "agora")
	s := open(t, path)
	b := newBench(t, s)
	log := b.log(b.first, AudienceMembers)
	b.added(b.first, log, an(KindCheckpoint, 0))
	before := s.journal.size
	last := Entry{Org: b.org, Log: log, Number: 2, Request: "r", Content: "c", Body: &Body{Kind: KindCheckpoint, Payload: []byte("x"), Size: 1}}
	done(t, s.Insert(ctx(t), last))
	done(t, s.Close())
	data, err := os.ReadFile(path)
	done(t, err)
	if int64(len(data)) != s.journal.size || s.journal.size == before {
		t.Fatalf("the file has %d bytes, the journal says %d after %d", len(data), s.journal.size, before)
	}
	for size := before; size < int64(len(data)); size++ {
		cut := filepath.Join(t.TempDir(), "agora")
		done(t, os.WriteFile(cut, data[:size], 0o600))
		s := open(t, cut)
		if n := len(s.entries[log]); n != 1 {
			t.Fatalf("cut at %d of %d: the log has %d entries, want 1", size, len(data), n)
		}
		// Recovery must remove the fragment before a shorter line replaces it.
		info, err := os.Stat(cut)
		done(t, err)
		same(t, "size after recovery", info.Size(), before)
		for number, content := range []string{"", last.Content + "longer than what was cut"} {
			done(t, s.Insert(ctx(t), Entry{Org: b.org, Log: log, Number: int64(number + 2), Request: content, Content: content}))
			sameRows(t, "a file written after a cut", onDisk(t, cut).rows, s.rows)
		}
		done(t, s.Close())
	}
}

func TestFileDamaged(t *testing.T) {
	path := filepath.Join(t.TempDir(), "agora")
	s := open(t, path)
	talk(t, s)
	done(t, s.Close())
	data, err := os.ReadFile(path)
	done(t, err)
	data[bytes.IndexByte(data, '\n')+1] = '#'
	done(t, os.WriteFile(path, data, 0o600))
	if _, err := OpenFile(path); err == nil || !strings.Contains(err.Error(), "line 2 ") {
		t.Fatalf("got %v, want a refusal that names line 2", err)
	}
	after, err := os.ReadFile(path)
	done(t, err)
	if !bytes.Equal(after, data) {
		t.Fatal("a refused file was changed")
	}
}

// What is emptied leaves the disk, not the store alone.
func TestFileForgets(t *testing.T) {
	dir := t.TempDir()
	path := filepath.Join(dir, "agora")
	b := newBench(t, open(t, path))
	a := an(KindCheckpoint, 0)
	b.added(b.first, b.log(b.first, AudienceMembers), a)
	kept := func() bool {
		data, err := os.ReadFile(path)
		done(t, err)
		return bytes.Contains(data, []byte(base64.StdEncoding.EncodeToString(a.Payload)))
	}
	if !kept() {
		t.Fatal("the payload is not where this test looks for it")
	}
	b.later(46 * 24 * time.Hour)
	b.sweep()
	if kept() {
		t.Fatal("an emptied payload is still on the disk")
	}
	files, err := os.ReadDir(dir)
	done(t, err)
	var names []string
	for _, f := range files {
		names = append(names, f.Name())
	}
	same(t, "the files left", names, []string{"agora", "agora.lock"})
}

// A write that failed may be on the disk in part: it is not shown, and
// nothing is written after it.
func TestFileBroken(t *testing.T) {
	path := filepath.Join(t.TempDir(), "agora")
	s := open(t, path)
	b := newBench(t, s)
	log := b.log(b.first, AudienceMembers)
	whole := s.journal.file
	readOnly, err := os.Open(path)
	done(t, err)
	t.Cleanup(func() { _ = readOnly.Close() })
	s.journal.file = readOnly
	if err := s.Insert(ctx(t), Entry{Org: b.org, Log: log, Number: 1, Request: "r", Content: "c", Body: &Body{Kind: KindCheckpoint}}); err == nil {
		t.Fatal("an entry that is not on the disk was accepted")
	}
	same(t, "the log after a failed write", b.page(b.first, log, 0), Page{Entries: []EntryView{}})
	s.journal.file = whole
	if _, err := b.add(b.first, log, an(KindCheckpoint, 0)); err == nil {
		t.Fatal("a store that failed to write goes on")
	}
	if _, err := s.Sweep(ctx(t), 0, 0); err == nil {
		t.Fatal("a store that failed to write is swept")
	}
}

// Two stores on one journal would each accept an entry under the same number.
func TestFileHeldByOneStore(t *testing.T) {
	path := filepath.Join(t.TempDir(), "agora")
	s := open(t, path)
	b, _, _ := talk(t, s)
	b.later(46 * 24 * time.Hour)
	b.sweep() // which replaces the journal
	link := path + "-link"
	done(t, os.Symlink(path, link))
	for _, name := range []string{path, link} {
		if _, err := OpenFile(name); !errors.Is(err, ErrFileLockBusy) {
			t.Fatalf("a second store on the journal, by %s: %v", filepath.Base(name), err)
		}
	}
	done(t, s.Close())
	sameRows(t, "a journal let go of", open(t, path).rows, s.rows)
}

// A failed replacement leaves the writer unusable until the next open.
// The separate lock must still exclude a second writer in the meantime.
func TestFileFailedRewrite(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal")
	s := open(t, path)
	done(t, s.CreateLog(t.Context(), Log{ID: "first", Org: "org", Request: "one"}))
	done(t, s.Insert(t.Context(), Entry{Log: "first", Org: "org", Number: 1, Body: &Body{Ages: 1}}))
	s.journal.path = t.TempDir() // a file cannot replace this directory
	if _, err := s.Sweep(t.Context(), 2, 0); err == nil {
		t.Fatal("rewriting over a directory succeeded")
	}
	if s.entries["first"][0].Body == nil {
		t.Fatal("failed retention changed the original entry")
	}
	if _, err := OpenFile(path); !errors.Is(err, ErrFileLockBusy) {
		t.Fatal("lost the journal lock after a failed rewrite")
	}
	if err := s.CreateLog(t.Context(), Log{ID: "second", Org: "org", Request: "two"}); err == nil {
		t.Fatal("a write was accepted after a failed rewrite")
	}
	done(t, s.Close())
	next := open(t, path)
	if _, ok := next.logs["first"]; !ok || len(next.logs) != 1 {
		t.Fatal("expected only the original log after reopening")
	}
}

func TestFileClosedWriterCannotSweep(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal")
	old := open(t, path)
	done(t, old.Close())
	next := open(t, path)
	done(t, next.CreateLog(t.Context(), Log{ID: "log", Org: "org", Request: "create"}))
	if _, err := old.Sweep(t.Context(), 0, 0); !errors.Is(err, os.ErrClosed) {
		t.Fatal("closed writer did not reject a late sweep")
	}
	sameRows(t, "a late sweep", onDisk(t, path).rows, next.rows)
}
