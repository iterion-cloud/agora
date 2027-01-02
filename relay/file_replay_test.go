package relay

import (
	"bytes"
	"errors"
	"flag"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"testing"
	"time"

	"github.com/iterion-cloud/agora/relay/internal/storage"
)

const replayExit = 45

// Leave the reservation and part of the next JSON payload on disk. Exit
// inside the real writer, before it can apply the change or close the file.
type cutReplayFile struct{ *os.File }

func (f cutReplayFile) WriteAt(p []byte, off int64) (int, error) {
	_, entry, ok := bytes.Cut(p, []byte("\n"))
	if !ok || !bytes.Contains(entry, []byte(`"payload":"`)) {
		return 0, errors.New("expected a reservation and a note")
	}
	cut := len(p) - len(entry)/2
	n, err := f.File.WriteAt(p[:cut], off)
	if err == nil && n == cut {
		os.Exit(replayExit)
	}
	return n, err
}

func TestFileLargeReplayAfterExit(t *testing.T) {
	const payloadBytes = 64 << 10
	old := runtime.GOMAXPROCS(4)
	defer runtime.GOMAXPROCS(old)
	pending := Append{Kind: KindNote, Request: "11111111111111111111111111111111",
		Cites: Position{Digest: zeroDigest}, Payload: bytes.Repeat([]byte{0xfc}, payloadBytes)}
	if args := flag.Args(); len(args) == 3 && args[0] == "cut-large-entry" {
		s := open(t, args[1])
		log := s.logs[args[2]]
		owner := log.Places[0]
		device := s.entries[log.ID][0].Body.Device
		c := Caller{Org: log.Org, Account: owner.Account, Membership: owner.Membership, Device: device}
		p := newPeople()
		p.members[c.Org+"/"+c.Account] = Member{ID: c.Membership}
		p.devices[device] = c
		s.journal.file = cutReplayFile{s.journal.file.(*os.File)}
		r := NewRelay(s, p, testLimits)
		_, err := r.Append(t.Context(), c, log.ID, func() (Append, error) { return pending, nil })
		t.Fatalf("the interrupted append returned: %v", err)
	}

	// Interleave two logs across several MiB with a single shared quota.
	// Each encoded note fits in a block, so several blocks can run at once.
	path := filepath.Join(t.TempDir(), "journal")
	s := open(t, path)
	b := newBench(t, s)
	logs := []string{b.log(b.first, AudienceMembers), b.log(b.first, AudienceMembers)}
	notes := make([]Append, 64)
	for i := range notes {
		notes[i] = an(KindNote, 0)
		notes[i].Payload = bytes.Repeat([]byte{byte(i)}, payloadBytes)
		b.added(b.first, logs[i%2], notes[i])
	}
	key := storage.CountKey(b.org, "")
	limit := s.volumes[key].Bytes + rowBytes + int64(len(pending.Payload))
	done(t, s.Close())

	program, err := os.Executable()
	done(t, err)
	cmd := exec.CommandContext(t.Context(), program, "-test.run=^TestFileLargeReplayAfterExit$", "--", "cut-large-entry", path, logs[0])
	var exit *exec.ExitError
	if err := cmd.Run(); !errors.As(err, &exit) || exit.ExitCode() != replayExit {
		t.Fatalf("child did not exit during the write: %v", err)
	}
	cut, err := os.Stat(path)
	done(t, err)
	recovered := open(t, path)
	sameRows(t, "complete prefix and refunded quota", recovered.rows, s.rows)
	if recovered.journal.size <= s.journal.size || recovered.journal.size >= cut.Size() {
		t.Fatal("expected a durable refund in place of the fragment")
	}

	b.later(time.Hour)
	b.relay = b.over(recovered)
	b.relay.limits.OrganisationBytes = limit
	got := b.added(b.first, logs[0], pending)
	same(t, "position after the interrupted write", got.Number, uint64(len(notes)/2+1))
	same(t, "one charge", recovered.volumes[key].Bytes, limit)
	done(t, recovered.Close())

	reopened := open(t, path)
	sameRows(t, "post-recovery append", reopened.rows, recovered.rows)
	b.later(time.Hour)
	b.relay = b.over(reopened)
	b.relay.limits.OrganisationBytes = limit
	for i, note := range append(notes, pending) {
		log := logs[i%2]
		entries, _, err := reopened.Page(t.Context(), log, int64(i/2), 1, 0)
		done(t, err)
		if len(entries) != 1 || !bytes.Equal(entries[0].Body.Payload, note.Payload) {
			t.Fatalf("payload changed at note %d", i)
		}
		ack := b.added(b.first, log, note)
		same(t, "retry position", ack.Number, uint64(i/2+1))
		same(t, "original timestamp", *ack.Time, uint64(recovered.entries[log][i/2].Body.Time))
	}
	same(t, "retries at full quota write nothing", reopened.journal.size, recovered.journal.size)
}
