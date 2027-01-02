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
	"testing"
	"time"

	"github.com/iterion-cloud/agora/relay/internal/storage"
)

// Exercise the actual local store, not a Store decorator (which deliberately
// keeps the separate Reserve and Insert path).
func TestNoteRecoveryAtCeiling(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal")
	s := open(t, path)
	b := newBench(t, s)
	log := b.log(b.first, AudienceMembers)
	b.added(b.first, log, an(KindChange, 0))
	// A closing row is first charged by Sweep. Recounting all rows here
	// would charge it early and keep the retry from fitting.
	done(t, b.relay.Close(t.Context(), b.first, b.log(b.first, AudienceMembers)))
	note := an(KindNote, 1)
	key := storage.CountKey(b.org, "")
	initial := s.volumes[key].Bytes
	limit := initial + rowBytes + int64(len(note.Payload))
	b.relay.limits.OrganisationBytes = limit
	start := s.journal.size
	ack := b.added(b.first, log, note)
	done(t, s.Close())
	full, err := os.ReadFile(path)
	done(t, err)
	pair := full[start:]
	split := bytes.IndexByte(pair, '\n') + 1
	if split == 0 || bytes.Count(pair, []byte("\n")) != 2 || pair[len(pair)-1] != '\n' {
		t.Fatal("expected a v0 reservation and an entry")
	}
	b.later(time.Hour)
	for _, cut := range []int{0, 1, split - 1, split, split + 1, len(pair) - 1, len(pair)} {
		t.Run(fmt.Sprint(cut), func(t *testing.T) {
			path := filepath.Join(t.TempDir(), "cut")
			done(t, os.WriteFile(path, full[:int(start)+cut], journalPerm))
			wantCount, wantLast := initial, uint64(1)
			if cut == len(pair) {
				wantCount, wantLast = limit, 2
			}
			// A second interruption can cut the recovery record itself.
			if cut == split {
				recovered := open(t, path)
				repaired := recovered.journal.size
				done(t, recovered.Close())
				if repaired <= start+int64(split) {
					t.Fatal("missing durable refund")
				}
				done(t, os.Truncate(path, repaired-1))
			}
			s := open(t, path)
			same(t, "before retry", s.volumes[key].Bytes, wantCount)
			same(t, "last complete entry", s.head(log).Last, int64(wantLast))
			size := s.journal.size
			done(t, s.Close())
			s = open(t, path)
			same(t, "no second refund", s.journal.size, size)
			same(t, "charge after second open", s.volumes[key].Bytes, wantCount)
			b.relay = b.over(s)
			b.relay.limits.OrganisationBytes = limit
			got := b.added(b.first, log, note)
			same(t, "retried position", got.Number, ack.Number)
			if cut == len(pair) {
				same(t, "lost reply", *got.Time, *ack.Time)
			}
			same(t, "one charge", s.volumes[key].Bytes, limit)
			_, err := b.add(b.first, log, an(KindNote, 1))
			refused(t, err, CodeVolumeExceeded)
			done(t, s.Close())
			s = open(t, path)
			b.relay = b.over(s)
			b.relay.limits.OrganisationBytes = limit
			same(t, "retry at full quota", b.added(b.first, log, note).Number, uint64(2))
			same(t, "no extra entry", b.page(b.first, log, 0).Last, uint64(2))
			same(t, "no extra charge", s.volumes[key].Bytes, limit)
		})
	}
}

// A short write can leave just the reservation. A failed Sync can leave
// both lines on disk even though the relay never reported success.
type noteFile struct {
	*os.File
	mode          string
	writes, syncs int
}

func (f *noteFile) WriteAt(p []byte, off int64) (int, error) {
	f.writes++
	if f.mode == "short" {
		p = p[:bytes.IndexByte(p, '\n')+1]
	}
	return f.File.WriteAt(p, off)
}

func (f *noteFile) Sync() error {
	f.syncs++
	if f.mode == "uncertain" {
		return errCrash
	}
	return f.File.Sync()
}

func TestNoteDurability(t *testing.T) {
	for _, mode := range []string{"success", "short", "uncertain"} {
		t.Run(mode, func(t *testing.T) {
			path := filepath.Join(t.TempDir(), "journal")
			s := open(t, path)
			b := newBench(t, s)
			log := b.log(b.first, AudienceMembers)
			note := an(KindNote, 0)
			key := storage.CountKey(b.org, "")
			initial := s.volumes[key].Bytes
			limit := initial + rowBytes + int64(len(note.Payload))
			before := b.relay.clock()
			f := &noteFile{File: s.journal.file.(*os.File), mode: mode}
			s.journal.file = f
			got, err := b.add(b.first, log, note)
			if mode == "success" {
				same(t, "ack", must(t, got, err).Number, uint64(1))
				b.added(b.first, log, note)
			} else {
				want := errCrash
				if mode == "short" {
					want = io.ErrShortWrite
				}
				if !errors.Is(err, want) || got.Number != 0 {
					t.Fatalf("unexpected answer to failed write: %+v, %v", got, err)
				}
				same(t, "no visible entry", b.page(b.first, log, 0).Last, uint64(0))
				same(t, "no visible quota change", s.volumes[key].Bytes, initial)
				_, err = b.add(b.first, log, note)
				if !errors.Is(err, want) {
					t.Fatal("continued to write without recovery")
				}
				if _, err := s.Sweep(t.Context(), 0, 0); !errors.Is(err, want) {
					t.Fatal("sweep replaced an uncertain journal")
				}
			}
			same(t, "one WriteAt", f.writes, 1)
			wantSync := 1
			if mode == "short" {
				wantSync = 0
			}
			same(t, "Sync calls", f.syncs, wantSync)
			done(t, s.Close())
			s = open(t, path)
			b.later(time.Hour)
			b.relay = b.over(s)
			b.relay.limits.OrganisationBytes = limit
			ack := b.added(b.first, log, note)
			same(t, "retried number", ack.Number, uint64(1))
			if mode != "short" {
				same(t, "original timestamp", *ack.Time, uint64(before))
			}
			same(t, "one entry", len(s.entries[log]), 1)
			same(t, "one reservation", s.volumes[key].Bytes, limit)
		})
	}
}

// Exit while the store still owns the file and mutex, after Sync but before
// applying any change or answering any caller. No Close runs in the child.
func TestNoteProcessExit(t *testing.T) {
	const code = 42
	notes := make([]Append, 3)
	for i := range notes {
		notes[i] = Append{Kind: KindNote, Request: fmt.Sprintf("%032d", i+1),
			Cites: Position{Digest: zeroDigest}, Payload: []byte("pending reply")}
	}
	if args := flag.Args(); len(args) == 4 && args[0] == "exit-after-sync" {
		s := open(t, args[1])
		log := s.logs[args[2]]
		owner := log.Places[0]
		p := newPeople()
		c := Caller{Org: log.Org, Account: owner.Account, Membership: owner.Membership, Device: args[3]}
		p.members[c.Org+"/"+c.Account] = Member{ID: c.Membership}
		p.devices[c.Device] = c
		r := NewRelay(s, p, testLimits)
		calls := make([]noteCall, len(notes))
		for i, note := range notes {
			calls[i] = noteCall{r: r, by: c, log: log.ID, note: note}
		}
		sendTogether(t, calls, &storage.Observer{Sync: func(time.Duration) { os.Exit(code) }}, nil)
		t.Fatal("the child returned from Append")
	}

	path := filepath.Join(t.TempDir(), "journal")
	s := open(t, path)
	b := newBench(t, s)
	log := b.log(b.first, AudienceMembers)
	done(t, s.Close())
	program, err := os.Executable()
	done(t, err)
	cmd := exec.CommandContext(t.Context(), program, "-test.run=^TestNoteProcessExit$", "--", "exit-after-sync", path, log, b.first.Device)
	var exit *exec.ExitError
	if err := cmd.Run(); !errors.As(err, &exit) || exit.ExitCode() != code {
		t.Fatalf("child did not exit during commit: %v", err)
	}
	s = open(t, path)
	b.relay = b.over(s)
	same(t, "before retry", b.page(b.first, log, 0).Last, uint64(len(notes)))
	b.relay.limits.OrganisationBytes = rowBytes + int64(len(notes))*(rowBytes+int64(len(notes[0].Payload)))
	size := s.journal.size
	for i, note := range notes {
		same(t, "retry", b.added(b.first, log, note).Number, uint64(i+1))
	}
	same(t, "no re-append", s.journal.size, size)
	same(t, "one charge per note", s.volumes[storage.CountKey(b.org, "")].Bytes, b.relay.limits.OrganisationBytes)
}

func TestFileLastCount(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal")
	s := open(t, path)
	b := newBench(t, s)
	reserve := func(account string) {
		fits, err := s.Reserve(t.Context(), b.org, account, rowBytes, testLimits.OrganisationBytes)
		if !must(t, fits, err) {
			t.Fatal("no room for test reservation")
		}
	}
	reserve("")
	done(t, s.Close())
	s = open(t, path)
	same(t, "orphan before log creation", s.volumes[storage.CountKey(b.org, "")].Bytes, int64(0))
	b.relay = b.over(s)
	log := b.log(b.first, AudienceMembers)
	note := an(KindNote, 0)
	b.added(b.first, log, note)
	done(t, s.Compact())
	// With one organisation the snapshot always ends with its sole count.
	size := s.journal.size
	done(t, s.Close())
	s = open(t, path)
	same(t, "no refund after compaction", s.journal.size, size)
	same(t, "compacted count", s.volumes[storage.CountKey(b.org, "")].Bytes, 2*rowBytes+int64(len(note.Payload)))
	reserve(b.first.Account)
	done(t, s.Close())
	s = open(t, path)
	same(t, "directory count", s.volumes[storage.CountKey(b.org, b.first.Account)].Bytes, int64(rowBytes))
}

// Force a competing write after Append has read the head and checked access,
// before the local store tests the position and the remaining space.
func TestNoteCompetingWrite(t *testing.T) {
	for _, winner := range []string{"same request", "different note", "change", "close"} {
		t.Run(winner, func(t *testing.T) {
			s := open(t, filepath.Join(t.TempDir(), "journal"))
			b := newBench(t, s)
			log := b.log(b.first, AudienceMembers)
			note := an(KindNote, 0)
			limit := 2*rowBytes + int64(len(note.Payload))
			r := b.over(s)
			r.limits.OrganisationBytes = limit
			b.relay.limits.OrganisationBytes = limit
			r.now = func() time.Time {
				r.now = b.relay.now
				switch winner {
				case "same request":
					b.added(b.first, log, note)
				case "different note":
					b.added(b.first, log, an(KindNote, 0))
				case "change":
					b.added(b.first, log, an(KindChange, 0))
				case "close":
					done(t, b.relay.Close(t.Context(), b.first, log))
				}
				return r.now()
			}
			got, err := r.Append(t.Context(), b.first, log, func() (Append, error) { return note, nil })
			switch winner {
			case "same request":
				same(t, "winner at the ceiling", must(t, got, err).Number, uint64(1))
			case "different note":
				refused(t, err, CodeVolumeExceeded)
			case "change":
				same(t, "fresh change", refused(t, err, CodeStaleNote).LastChange, uint64(1))
			case "close":
				refused(t, err, CodeLogClosed)
				limit = rowBytes
			}
			same(t, "only the winner wrote", len(s.entries[log]), 1)
			same(t, "no excess charge", s.volumes[storage.CountKey(b.org, "")].Bytes, limit)
		})
	}
}
