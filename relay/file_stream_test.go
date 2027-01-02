package relay

import (
	"bytes"
	"errors"
	"flag"
	"os"
	"os/exec"
	"path/filepath"
	"testing"
)

// Both the last complete entry and the fragment after its successor's
// reservation span many reads. The refund must start at the last newline.
func TestFileOversizedTailAfterExit(t *testing.T) {
	const size = 4 << 20
	const limit = 2 * (rowBytes + size)
	entry := Entry{Org: "org", Log: "log", Number: 1, Request: "first",
		Body: &Body{Kind: KindNote, Size: size, Payload: bytes.Repeat([]byte{0xa5}, size)}}
	if args := flag.Args(); len(args) == 2 && args[0] == "cut-oversized-entry" {
		s := open(t, args[1])
		s.journal.file = cutReplayFile{s.journal.file.(*os.File)}
		entry.Number, entry.Request = 2, "second"
		entry.Body.Payload[0]++
		err := s.insertNote(t.Context(), entry, limit)
		t.Fatalf("interrupted write returned: %v", err)
	}

	path := filepath.Join(t.TempDir(), "journal")
	s := open(t, path)
	done(t, s.insertNote(t.Context(), entry, limit))
	done(t, s.Close())
	prefix, err := os.ReadFile(path)
	done(t, err)
	program, err := os.Executable()
	done(t, err)
	cmd := exec.CommandContext(t.Context(), program, "-test.run=^TestFileOversizedTailAfterExit$", "--", "cut-oversized-entry", path)
	var exit *exec.ExitError
	if err := cmd.Run(); !errors.As(err, &exit) || exit.ExitCode() != replayExit {
		t.Fatalf("child did not exit during the write: %v", err)
	}
	torn, err := os.ReadFile(path)
	done(t, err)
	end := bytes.LastIndexByte(torn, '\n') + 1
	if !bytes.HasPrefix(torn, prefix) || end <= len(prefix) || len(torn)-end < 2<<20 {
		t.Fatal("expected a complete reservation followed by a large fragment")
	}

	// The first line holds the exact count to restore after the interruption.
	refund := prefix[:bytes.IndexByte(prefix, '\n')+1]
	want := append(torn[:end], refund...)
	for i := range 2 {
		reopened := open(t, path)
		sameRows(t, "oversized entry and restored count", reopened.rows, s.rows)
		_, gotEntry, err := reopened.Tail(t.Context(), entry.Log, entry.Request)
		done(t, err)
		if gotEntry == nil || !bytes.Equal(gotEntry.Body.Payload, entry.Body.Payload) {
			t.Fatal("oversized content changed")
		}
		same(t, "next write offset", reopened.journal.size, int64(len(want)))
		done(t, reopened.Close())
		got, err := os.ReadFile(path)
		done(t, err)
		if !bytes.Equal(got, want) {
			t.Fatalf("unexpected journal after open %d", i+1)
		}
	}
}
