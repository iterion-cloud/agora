package relay

import (
	"bytes"
	"errors"
	"flag"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"testing"

	"github.com/iterion-cloud/agora/relay/internal/storage"
)

// A rewrite moves the contents of both logs. Exercise reads from the open
// store across the rewrite and from a new process after a sudden exit.
func TestFileReadAcrossCompactExit(t *testing.T) {
	ctx := t.Context()
	note := func(log string, n int64, request string, tag byte) Entry {
		payload := bytes.Repeat([]byte{tag}, (32<<10)+int(tag))
		return Entry{Org: "org", Log: log, Number: n, Request: request, Content: request,
			Body: &Body{Request: request, Kind: KindNote, Time: int64(tag), Ages: int64(tag), Size: int64(len(payload)), Payload: payload}}
	}
	old := note("a", 1, "old", 1)
	expired := old
	expired.Body = nil
	a := note("a", 2, "shared", 2)
	b := note("b", 1, "shared", 3)
	added := note("b", 2, "added", 4)
	pending := note("a", 3, "pending", 5)
	limit := 5*rowBytes + a.Body.Size + b.Body.Size + added.Body.Size + pending.Body.Size

	check := func(t *testing.T, s *MemoryStore, want ...Entry) {
		t.Helper()
		log := want[0].Log
		page, head, err := s.Page(t.Context(), log, 0, 10, limit)
		done(t, err)
		if head != want[len(want)-1].Head() || !reflect.DeepEqual(page, want) {
			t.Fatalf("wrong page or head in log %s", log)
		}
		for _, e := range want {
			h, got, err := s.Tail(t.Context(), log, e.Request)
			done(t, err)
			if h != head || !reflect.DeepEqual(got, &e) {
				t.Fatalf("wrong retry in log %s at %d", log, e.Number)
			}
		}
	}

	if args := flag.Args(); len(args) == 3 && args[0] == "compact-exit" {
		s := open(t, args[1])
		check(t, s, expired, a)
		done(t, s.insertNote(ctx, added, limit))
		done(t, s.Compact())
		if args[2] == "compact" {
			os.Exit(replayExit)
		}
		check(t, s, b, added)
		check(t, s, expired, a)
		s.journal.file = cutReplayFile{s.journal.file.(*os.File)}
		err := s.insertNote(ctx, pending, limit)
		t.Fatalf("interrupted write returned: %v", err)
	}

	// Start with two entries sharing a line, then a replacement for a:2.
	// Warm only log a before Sweep removes its first payload.
	seed, err := encodeChanges([]change{
		{Entries: []Entry{old, b}},
		{Entries: []Entry{note("a", 2, "superseded", 6)}},
		{Entries: []Entry{a}},
		{Volumes: []storage.Counted{{Org: "org", Bytes: 3*rowBytes + old.Body.Size + a.Body.Size + b.Body.Size}}},
	})
	done(t, err)
	path := filepath.Join(t.TempDir(), "journal")
	done(t, os.WriteFile(path, seed, journalPerm))
	s := open(t, path)
	check(t, s, old, a)
	_, stale, err := s.Tail(ctx, "a", "superseded")
	done(t, err)
	if stale != nil {
		t.Fatal("superseded request still present")
	}
	n, err := s.Sweep(ctx, 2, 2)
	same(t, "emptied", must(t, n, err), int64(1))
	info, err := os.Stat(path)
	done(t, err)
	if info.Size() >= int64(len(seed)) {
		t.Fatal("retention did not shrink the journal")
	}
	check(t, s, expired, a)
	check(t, s, b)
	done(t, s.Close())

	program, err := os.Executable()
	done(t, err)
	for _, phase := range []string{"compact", "append"} {
		t.Run(phase, func(t *testing.T) {
			copyPath := filepath.Join(t.TempDir(), "journal")
			data, err := os.ReadFile(path)
			done(t, err)
			done(t, os.WriteFile(copyPath, data, journalPerm))
			cmd := exec.CommandContext(t.Context(), program, "-test.run=^TestFileReadAcrossCompactExit$", "--", "compact-exit", copyPath, phase)
			var exit *exec.ExitError
			if err := cmd.Run(); !errors.As(err, &exit) || exit.ExitCode() != replayExit {
				t.Fatalf("unexpected child exit: %v", err)
			}
			s := open(t, copyPath)
			check(t, s, expired, a)
			check(t, s, b, added)
			// One byte less than the pending charge must fail. The exact
			// charge fits even after a torn reservation was refunded.
			fits, err := s.Reserve(t.Context(), "org", "", rowBytes+pending.Body.Size, limit-1)
			same(t, "insufficient space", must(t, fits, err), false)
			done(t, s.insertNote(t.Context(), pending, limit))
			check(t, s, expired, a, pending)
			done(t, s.Close())
			s = open(t, copyPath)
			check(t, s, b, added)
			check(t, s, expired, a, pending)
			fits, err = s.Reserve(t.Context(), "org", "", 1, limit)
			same(t, "quota exhausted", must(t, fits, err), false)
		})
	}
}

// Exit inside the real streaming rewrite, after the first large live row
// has reached the temporary file and before the next row is read.
type interruptCompact struct {
	*os.File
	reads int
}

func (f *interruptCompact) ReadAt(buf []byte, off int64) (int, error) {
	f.reads++
	if f.reads == 2 {
		os.Exit(replayExit)
	}
	return f.File.ReadAt(buf, off)
}

func TestFileExitInsideCompact(t *testing.T) {
	if args := flag.Args(); len(args) == 2 && args[0] == "inside-compact" {
		s := open(t, args[1])
		s.journal.file = &interruptCompact{File: s.journal.file.(*os.File)}
		t.Fatalf("interrupted compact returned %v", s.Compact())
	}
	path := filepath.Join(t.TempDir(), "journal")
	s := open(t, path)
	var entries []Entry
	for i, request := range []string{"a", "b"} {
		data := bytes.Repeat([]byte{request[0]}, 400<<10)
		e := Entry{Log: "l", Number: int64(i + 1), Request: request, Body: &Body{Payload: data, Size: int64(len(data))}}
		entries = append(entries, e)
		done(t, s.Insert(t.Context(), e))
	}
	done(t, s.Close())
	original, err := os.ReadFile(path)
	done(t, err)
	program, err := os.Executable()
	done(t, err)
	cmd := exec.CommandContext(t.Context(), program, "-test.run=^TestFileExitInsideCompact$", "--", "inside-compact", path)
	var exit *exec.ExitError
	if err := cmd.Run(); !errors.As(err, &exit) || exit.ExitCode() != replayExit {
		t.Fatalf("unexpected child exit %v", err)
	}
	s = open(t, path)
	raw, err := os.ReadFile(path)
	done(t, err)
	if !bytes.Equal(raw, original) {
		t.Fatal("published partial candidate")
	}
	for range 2 {
		page, _, err := s.Page(t.Context(), "l", 0, 2, 1<<20)
		done(t, err)
		if !reflect.DeepEqual(page, entries) {
			t.Fatal("lost content after interrupted compact")
		}
		done(t, s.Compact())
	}
}
