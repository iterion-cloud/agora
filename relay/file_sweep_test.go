package relay

import (
	"errors"
	"os"
	"path/filepath"
	"testing"

	"github.com/iterion-cloud/agora/relay/internal/storage"
)

func TestCompactPreservesUnsettledQuota(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal")
	s := open(t, path)
	ctx := t.Context()
	const cost = rowBytes + 42
	fits, err := s.Reserve(ctx, "lab", "", cost, cost)
	same(t, "reserved", must(t, fits, err), true)
	done(t, s.AddPackage(ctx, Package{ID: "one", Org: "lab", Account: "past", Size: 42, Expires: 20}, 0))
	done(t, s.RemovePackages(ctx, "past", ""))
	done(t, s.Compact())
	size := s.journal.size
	done(t, s.Close())
	s = open(t, path)
	key := storage.CountKey("lab", "")
	same(t, "no refund on reopen", s.journal.size, size)
	same(t, "not settled by compaction", s.volumes[key].Bytes, int64(cost))
	_, err = s.Sweep(ctx, 10, 10)
	done(t, err)
	same(t, "settled by sweep", s.volumes[key].Bytes, int64(0))
}

func TestFileUnchangedSweep(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal")
	s := open(t, path)
	b := newBench(t, s)
	log := b.log(b.first, AudienceMembers)
	note := an(KindNote, 0)
	ack := b.added(b.first, log, note)
	cutoff := int64(*ack.Time)
	checkUnchanged := func() {
		t.Helper()
		before, err := os.Stat(path)
		done(t, err)
		n, err := s.Sweep(t.Context(), cutoff, cutoff)
		same(t, "emptied at the cutoff", must(t, n, err), int64(0))
		after, err := os.Stat(path)
		done(t, err)
		if !os.SameFile(before, after) || before.Size() != after.Size() {
			t.Fatal("an idle pass replaced or extended the journal")
		}
	}
	checkUnchanged()
	size := s.journal.size
	done(t, s.Close())
	s = open(t, path)
	checkUnchanged()
	done(t, s.Compact())
	if s.journal.size >= size {
		t.Fatal("explicit compaction left the old reservations")
	}
	done(t, s.Close())
	if !errors.Is(s.Compact(), os.ErrClosed) {
		t.Fatal("compacted a closed journal")
	}
	s = open(t, path)
	checkUnchanged()
	b.relay = b.over(s)
	retry := b.added(b.first, log, note)
	same(t, "position after compaction", retry.Number, ack.Number)
	same(t, "time after compaction", *retry.Time, *ack.Time)
	n, err := s.Sweep(t.Context(), cutoff+1, cutoff+1)
	same(t, "expired note", must(t, n, err), int64(1))
	done(t, s.Close())
	s = open(t, path)
	checkUnchanged()
	b.relay = b.over(s)
	same(t, "retry after expiration", b.added(b.first, log, note), Appended{Number: ack.Number})
}

func TestFileSweepWithoutExpiredEntries(t *testing.T) {
	for _, reason := range []string{"quota", "package", "handout", "removed", "place"} {
		t.Run(reason, func(t *testing.T) {
			path := filepath.Join(t.TempDir(), "journal")
			ctx := t.Context()
			s := open(t, path)
			switch reason {
			case "quota":
				// A later write keeps the organisation reservation from being
				// the last line that OpenFile can settle on its own.
				for _, account := range []string{"", "lifetime"} {
					ok, err := s.Reserve(ctx, "lab", account, 42, 100)
					same(t, "reservation", must(t, ok, err), true)
				}
			case "package":
				done(t, s.AddPackage(ctx, Package{ID: "expired", Expires: 10}, 0))
			case "handout":
				done(t, s.RecordHandout(ctx, Handout{Request: "orphan", Package: "gone", Expires: 20}))
			case "removed":
				done(t, s.AddPackage(ctx, Package{ID: "old", Org: "lab", Account: "past", Expires: 20}, 0))
				done(t, s.RemovePackages(ctx, "past", ""))
			case "place":
				done(t, s.CreateLog(ctx, Log{ID: "log", Org: "lab", Places: []Place{{Account: "past"}}}))
				done(t, s.RemoveMember(ctx, "lab", "past"))
			}
			done(t, s.Close())
			s = open(t, path)
			before, err := os.Stat(path)
			done(t, err)
			n, err := s.Sweep(ctx, 10, 10)
			same(t, "emptied", must(t, n, err), int64(0))
			after, err := os.Stat(path)
			done(t, err)
			if os.SameFile(before, after) {
				t.Fatal("missed a pending repair or purge")
			}
			done(t, s.Close())
			s = open(t, path)
			same(t, "packages", len(s.packages), 0)
			same(t, "handouts", len(s.handouts), 0)
			same(t, "places", len(s.logs["log"].Places), 0)
			if reason == "quota" {
				same(t, "organisation volume", s.volumes[storage.CountKey("lab", "")].Bytes, int64(0))
				same(t, "account volume", s.volumes[storage.CountKey("lab", "lifetime")].Bytes, int64(42))
			}
			_, err = s.Sweep(ctx, 10, 10)
			done(t, err)
			again, err := os.Stat(path)
			done(t, err)
			if !os.SameFile(after, again) {
				t.Fatal("the following pass repeated the repair")
			}
		})
	}
}
