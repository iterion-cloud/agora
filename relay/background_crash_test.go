package relay

import (
	"bytes"
	"errors"
	"flag"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/iterion-cloud/agora/relay/internal/storage"
)

// The live writer keeps the same descriptor and can acknowledge a note
// while the copy is paused on a source read or a rate limit.
type crashCopyFile struct {
	*os.File
	onRead func()
	cut    string
}

func (f *crashCopyFile) ReadAt(buf []byte, off int64) (int, error) {
	if f.onRead != nil {
		f.onRead()
	}
	return f.File.ReadAt(buf, off)
}

func (f *crashCopyFile) WriteAt(buf []byte, off int64) (int, error) {
	switch f.cut {
	case "reservation":
		line, _, ok := bytes.Cut(buf, []byte{'\n'})
		if !ok || !bytes.Contains(line, []byte(`"volumes"`)) {
			return 0, errors.New("expected a reservation")
		}
		n := len(line) / 2
		written, err := f.File.WriteAt(buf[:n], off)
		if written == n && err == nil {
			os.Exit(replayExit)
		}
		return written, err
	case "entry":
		return cutReplayFile{f.File}.WriteAt(buf, off)
	}
	return f.File.WriteAt(buf, off)
}

// By the time the source is closed, the candidate and the concurrent
// suffix are synced. The rename has yet to take place.
func (f *crashCopyFile) Close() error {
	err := f.File.Close()
	if err == nil && f.cut == "ready" {
		os.Exit(replayExit)
	}
	return err
}

func TestFileBackgroundCompactCrash(t *testing.T) {
	testCompactCrash(t, false, 0)
}

func TestFilePacedCompactCrash(t *testing.T) {
	testCompactCrash(t, true, 0)
}

func TestFileAdaptiveCompactCrash(t *testing.T) {
	testCompactCrash(t, true, 25*time.Millisecond)
}

func testCompactCrash(t *testing.T, paced bool, target time.Duration) {
	// Keep the device and request IDs stable across processes. The exact
	// organisation budget pays for one log and five notes, once each.
	var notes [5]Append
	charge := [6]int64{rowBytes}
	for i := range notes {
		n := (32 << 10) + i
		if paced && i < 2 {
			// The encoded prefix exceeds a full MiB before the concurrent append.
			n = 512 << 10
		}
		data := bytes.Repeat([]byte{byte(i + 1)}, n)
		notes[i] = Append{Kind: KindNote, Request: fmt.Sprintf("%032d", i+1),
			Cites: Position{Digest: zeroDigest}, Payload: data}
		charge[i+1] = charge[i] + rowBytes + int64(len(data))
	}
	writer := func(t *testing.T, s *MemoryStore) *bench {
		c := Caller{Org: "org", Account: "owner", Membership: "member", Device: "device"}
		b := &bench{T: t, people: newPeople(), org: c.Org, first: c, at: time.Unix(1_798_300_000, 0)}
		b.members[c.Org+"/"+c.Account] = Member{ID: c.Membership}
		b.devices[c.Device] = c
		b.relay = b.over(s)
		b.relay.limits.OrganisationBytes = charge[len(notes)]
		return b
	}
	rate := 0
	if paced {
		rate = 96
	}
	// Compute the gain independently on a quiescent store, including
	// reservation repairs made by OpenFile. A threshold just above it
	// must leave the recovered generation intact.
	checkGain := func(t *testing.T, s *MemoryStore) CompactResult {
		t.Helper()
		before, err := os.Stat(s.journal.path)
		done(t, err)
		dst := journalImage{refs: make(payloadIndex)}
		done(t, dst.writeRows(io.Discard, s.journal, &s.rows, false))
		gain := before.Size() - dst.size
		result, err := s.CompactIf(CompactPolicy{MinBytes: gain + 1, RateMiB: rate, SyncTarget: target})
		done(t, err)
		same(t, "threshold declined", result.Compacted, false)
		same(t, "journal bytes", result.JournalBytes, before.Size())
		// The estimate may reserve three bytes for a final {} line.
		if result.ReclaimableBytes < max(0, gain-3) || result.ReclaimableBytes > gain {
			t.Fatalf("reclaimable bytes %d, actual gain %d", result.ReclaimableBytes, gain)
		}
		after, err := os.Stat(s.journal.path)
		done(t, err)
		if !os.SameFile(before, after) || before.Size() != after.Size() {
			t.Fatal("declined compaction changed the journal")
		}
		return result
	}
	check := func(b *bench, s *MemoryStore, log string, count int) CompactResult {
		b.Helper()
		before := s.journal.size
		page, head, err := s.Page(b.Context(), log, 0, len(notes)+1, charge[len(notes)])
		done(b.T, err)
		same(b.T, "head", head, Head{Last: int64(count)})
		same(b.T, "entry count", len(page), count)
		same(b.T, "active references", len(s.journal.refs), count)
		b.later(time.Hour)
		for i, e := range page {
			note := notes[i]
			if e.Number != int64(i+1) || e.Body == nil || e.Body.Request != note.Request ||
				e.Body.Size != int64(len(note.Payload)) || !bytes.Equal(e.Body.Payload, note.Payload) {
				b.Fatalf("wrong position or content at %d", i+1)
			}
			h, got, err := s.Tail(b.Context(), log, e.Request)
			done(b.T, err)
			if h != head || !reflect.DeepEqual(got, &e) {
				b.Fatalf("wrong request lookup at %d", i+1)
			}
			ack := b.added(b.first, log, note)
			if ack.Number != uint64(e.Number) || ack.Time == nil || *ack.Time != uint64(e.Body.Time) {
				b.Fatalf("wrong retry at %d", i+1)
			}
		}
		same(b.T, "retries did not append", s.journal.size, before)
		active, err := os.Stat(s.journal.path)
		done(b.T, err)
		same(b.T, "next write offset", active.Size(), s.journal.size)
		same(b.T, "exact charge", s.volumes[storage.CountKey(b.org, "")].Bytes, charge[count])
		return checkGain(b.T, s)
	}

	if args := flag.Args(); len(args) == 4 && args[0] == "background-crash" {
		path, log, phase := args[1], args[2], args[3]
		s, err := OpenFile(path)
		done(t, err)
		b := writer(t, s)
		if phase == "again" || phase == "again-full" {
			// Recover in a fresh process, fill the next slot, then die in
			// another append before ever closing the recovered store.
			count := 3
			if phase == "again-full" {
				// Process exit preserves kernel buffers, including a complete
				// note whose Sync had not yet returned.
				count = 4
			}
			check(b, s, log, count)
			same(t, "next position", b.added(b.first, log, notes[3]).Number, uint64(4))
			checkGain(t, s)
			s.journal.file = cutReplayFile{s.journal.file.(*os.File)}
			b.added(b.first, log, notes[4])
			t.Fatal("second interrupted append returned")
		}
		checkGain(t, s)
		f := &crashCopyFile{File: s.journal.file.(*os.File)}
		s.journal.file = f
		paused, resume := make(chan struct{}), make(chan struct{})
		pause := sync.OnceFunc(func() {
			close(paused)
			<-resume
		})
		compact := s.Compact
		if paced {
			// Stop inside a positive delay, independent of CPU and disk speed.
			p := newCopyPacer(1)
			if target > 0 {
				p = newAdaptivePacer(1, target)
			}
			now := time.Now()
			p.now = func() time.Time { return now }
			p.sleep = func(delay time.Duration) {
				if delay > 0 {
					pause()
					now = now.Add(delay)
				}
			}
			compact = func() error { return s.compact(p) }
		} else {
			f.onRead = pause
		}
		finished := make(chan error, 1)
		go func() { finished <- compact() }()
		select {
		case <-paused:
		case err := <-finished:
			t.Fatalf("compact returned before the pause: %v", err)
		}
		same(t, "acknowledged during copy", b.added(b.first, log, notes[2]).Number, uint64(3))
		switch phase {
		case "sync", "synced":
			interruptActiveSync(t, b, s, f.File, log, notes[:4], charge[3], phase == "synced")
		case "reservation", "entry":
			f.cut = phase
			b.added(b.first, log, notes[3])
			t.Fatal("interrupted append returned")
		case "ready", "after":
			f.cut = phase
			close(resume)
			done(t, <-finished)
			if phase == "ready" {
				t.Fatal("missed the pre-rename interruption")
			}
			check(b, s, log, 3)
		}
		os.Exit(replayExit)
	}

	program, err := os.Executable()
	done(t, err)
	run := "-test.run=^" + t.Name() + "$"
	phases := []string{"before", "reservation", "entry", "ready", "after"}
	if target > 0 {
		phases = append(phases, "sync", "synced")
	}
	for _, phase := range phases {
		t.Run(phase, func(t *testing.T) {
			path := filepath.Join(t.TempDir(), "journal")
			s := open(t, path)
			b := writer(t, s)
			log := b.log(b.first, AudienceMembers)
			for _, note := range notes[:2] {
				b.added(b.first, log, note)
			}
			checkGain(t, s)
			done(t, s.Close())
			original, err := os.Stat(path)
			done(t, err)
			crash := func(at string) {
				t.Helper()
				cmd := exec.CommandContext(ctx(t), program, run, "--", "background-crash", path, log, at)
				var exit *exec.ExitError
				if err := cmd.Run(); !errors.As(err, &exit) || exit.ExitCode() != replayExit {
					t.Fatalf("unexpected child exit at %s: %v", at, err)
				}
			}
			crash(phase)
			active, err := os.Stat(path)
			done(t, err)
			same(t, "original journal still active", os.SameFile(original, active), phase != "after")
			// Only marked candidates can be removed automatically. Without
			// hard links, recovery must leave the ambiguous temporary alone.
			files, err := os.ReadDir(filepath.Dir(path))
			done(t, err)
			if paced && phase != "ready" && phase != "after" {
				var copied int64
				for _, file := range files {
					if strings.HasPrefix(file.Name(), rewritePrefix) {
						info, err := file.Info()
						done(t, err)
						copied = max(copied, info.Size())
					}
				}
				same(t, "first block staged at the pause", copied, int64(copyBlock))
			}
			if phase == "sync" || phase == "synced" {
				crash("again-full")
			} else {
				crash("again")
			}
			for _, file := range files {
				if base, ok := strings.CutSuffix(file.Name(), ".owner"); ok {
					name := filepath.Join(filepath.Dir(path), base)
					absent(t, name)
					absent(t, name+".owner")
					absent(t, name+".copy")
				}
			}

			s = open(t, path)
			b = writer(t, s)
			check(b, s, log, 4)
			same(t, "last position", b.added(b.first, log, notes[4]).Number, uint64(5))
			estimate := check(b, s, log, 5)
			if estimate.ReclaimableBytes <= 0 {
				t.Fatal("lost superseded reservations after recovery")
			}
			result, err := s.CompactIf(CompactPolicy{MinBytes: estimate.ReclaimableBytes, RateMiB: rate, SyncTarget: target})
			done(t, err)
			estimate.Compacted = true
			same(t, "threshold reached", result, estimate)
			same(t, "gain after compaction", check(b, s, log, 5).ReclaimableBytes, int64(0))
			done(t, s.Close())
			s = open(t, path)
			b = writer(t, s)
			same(t, "gain after reopen", check(b, s, log, 5).ReclaimableBytes, int64(0))
			if paced {
				done(t, s.CompactAtRate(96))
			} else {
				done(t, s.Compact())
			}
			check(b, s, log, 5)
			done(t, s.Close())
			s = open(t, path)
			check(writer(t, s), s, log, 5)
		})
	}
}
