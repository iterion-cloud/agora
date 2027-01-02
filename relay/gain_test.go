package relay

import (
	"bytes"
	"errors"
	"io"
	"math"
	"os"
	"path/filepath"
	"testing"

	"github.com/iterion-cloud/agora/relay/internal/storage"
)

func TestCompactIfPolicy(t *testing.T) {
	m := NewMemoryStore()
	for _, p := range []CompactPolicy{
		{}, {RateMiB: 1}, {MinPercent: -1, MinBytes: 1}, {MinPercent: 101}, {MinBytes: -1, MinPercent: 1}, {MinBytes: 1, RateMiB: -1},
	} {
		if _, err := m.CompactIf(p); err == nil {
			t.Fatalf("accepted invalid policy %+v", p)
		}
	}
	p := CompactPolicy{MinPercent: 50}
	for _, c := range []struct {
		size, saved int64
		want        bool
	}{
		{0, 0, false}, {100, 50, true}, {101, 50, false}, {101, 51, true}, {math.MaxInt64, math.MaxInt64 / 2, false}, {math.MaxInt64, 1 << 62, true},
	} {
		same(t, "minimum share", p.accepts(CompactResult{JournalBytes: c.size, ReclaimableBytes: c.saved}), c.want)
	}
	for _, s := range []*MemoryStore{m, open(t, filepath.Join(t.TempDir(), "empty"))} {
		got, err := s.CompactIf(p)
		done(t, err)
		same(t, "nothing to copy", got, CompactResult{})
	}
}

func TestCompactIfSkipPreservesSweep(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal")
	m := open(t, path)
	ctx := t.Context()
	done(t, m.Insert(ctx, backgroundEntry(1, "a", 2000)))
	p := Package{Org: "org", ID: "one", Device: "d", Account: "me", Expires: 10, Bytes: []byte("discard")}
	done(t, m.AddPackage(ctx, p, 0))
	done(t, m.RemovePackages(ctx, "me", "d"))
	_, _, err := m.Page(ctx, "log", 0, 1, 1<<20)
	done(t, err)
	same(t, "pending removal", m.retired, true)
	before, err := os.Stat(path)
	done(t, err)
	f := &payloadProbe{File: m.journal.file.(*os.File), fail: io.ErrUnexpectedEOF}
	m.journal.file = f
	// Each policy satisfies only one of its two thresholds.
	for _, policy := range []CompactPolicy{{MinBytes: 1, MinPercent: 99, RateMiB: 96}, {MinBytes: math.MaxInt64, MinPercent: 1}} {
		r, err := m.CompactIf(policy)
		done(t, err)
		if r.Compacted || r.ReclaimableBytes <= 0 || r.JournalBytes != before.Size() || !m.retired || m.journal.tail != nil || len(m.journal.cache.items) != 1 || f.reads != 0 {
			t.Fatalf("skip had side effects or missed gain: %+v", r)
		}
	}
	skipped, err := os.Stat(path)
	done(t, err)
	same(t, "same file", os.SameFile(before, skipped), true)
	f.fail = nil
	n, err := m.Sweep(ctx, 0, 0)
	done(t, err)
	same(t, "no expiry needed", n, int64(0))
	after, err := os.Stat(path)
	done(t, err)
	if os.SameFile(before, after) || m.retired || after.Size() >= before.Size() {
		t.Fatal("skipped mandatory cleanup")
	}
	n, err = m.Sweep(ctx, 2, 0)
	done(t, err)
	same(t, "expired despite skip", n, int64(1))
	r, err := m.CompactIf(CompactPolicy{MinBytes: 1})
	done(t, err)
	same(t, "fresh sweep", r.ReclaimableBytes, int64(0))
	done(t, m.Close())
	if _, err := m.CompactIf(CompactPolicy{MinPercent: 1}); !errors.Is(err, os.ErrClosed) {
		t.Fatalf("threshold masked close: %v", err)
	}
}

func TestCompactIfOldRows(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal")
	a, b := backgroundEntry(1, "old", 40), backgroundEntry(2, "b", 8)
	a.Body.Size = 1 // Length on disk and quota charge are independent.
	l := Log{ID: "log", Org: "org", Request: "<x>", Places: []Place{{Account: "x"}}}
	v := storage.Counted{Org: "org", Account: "one", Bytes: 19}
	p := Package{ID: "p", Bytes: []byte("other")}
	h := Handout{Request: "r", Package: "p"}
	c := change{Entries: []Entry{a, b}, Logs: []Log{l, l}, Volumes: []storage.Counted{v, v}, Packages: []Package{p, p}, Handouts: []Handout{h, h}}
	data, err := encodeChanges([]change{c, {
		DropVolumes: []string{storage.CountKey(v.Org, v.Account)}, DropPackages: []string{p.ID}, DropHandouts: []string{h.Request},
		Volumes: []storage.Counted{v}, Packages: []Package{p}, Handouts: []Handout{h}, Entries: []Entry{backgroundEntry(1, "new", 3)},
	}})
	done(t, err)
	data = append(data, []byte(`{"entries":[{"log":"other","number":1,"body":{"payload":null}},{"log":"other","number":2,"body":{"payload":""}}]}`+"\r\n")...)
	data = append(data, bytes.Repeat([]byte("{}\n"), 500)...)
	done(t, os.WriteFile(path, data, journalPerm))
	m := open(t, path)
	check := func() {
		t.Helper()
		dst := journalImage{refs: make(payloadIndex)}
		done(t, dst.writeRows(io.Discard, m.journal, &m.rows, false))
		same(t, "live size", m.journal.live.bytes, dst.size)
	}
	check()
	r, err := m.CompactIf(CompactPolicy{MinPercent: 1, RateMiB: 96})
	done(t, err)
	if !r.Compacted || int64(len(data))-m.journal.size != r.ReclaimableBytes+3 {
		t.Fatalf("wrong savings: %+v", r)
	}
	check()
	// Only nil and empty payloads still need whole-line references.
	same(t, "normalized legacy rows", len(m.journal.live.legacy), 2)
	// Replace a legacy whole-line body after it acquired a new offset.
	done(t, m.write(change{Entries: []Entry{backgroundEntry(2, "replacement", 90)}}))
	check()
	done(t, m.Close())
	m = open(t, path)
	check()
	_, err = m.Sweep(t.Context(), 4, 0)
	done(t, err)
	check()
	for b := range m.journal.live.legacy {
		if _, ok := m.journal.refs[b]; !ok {
			t.Fatal("retained expired body")
		}
	}
}

func TestCompactIfRechecksAfterPublication(t *testing.T) {
	m := open(t, filepath.Join(t.TempDir(), "journal"))
	done(t, m.Insert(t.Context(), backgroundEntry(1, "a", 17)))
	for range 4 {
		_, err := m.Reserve(t.Context(), "org", "account", 1, 100)
		done(t, err)
	}
	f, finished := pauseCompact(t, m, false)
	// These two reservations in the suffix replace the previous value
	// twice. The next decision must count only these two stale lines.
	for range 2 {
		_, err := m.Reserve(t.Context(), "org", "account", 1, 100)
		done(t, err)
	}
	type outcome struct {
		result CompactResult
		err    error
	}
	next := make(chan outcome, 1)
	go func() {
		r, err := m.CompactIf(CompactPolicy{MinBytes: math.MaxInt64})
		next <- outcome{r, err}
	}()
	close(f.copyTail)
	close(f.copyRows)
	done(t, <-finished)
	o := <-next
	done(t, o.err)
	same(t, "reevaluated after publication", o.result.JournalBytes, m.journal.size)
	same(t, "both suffix updates", o.result.ReclaimableBytes, 2*lineSize(volumeLine(storage.Counted{Org: "org", Account: "account", Bytes: 1}))-3)
	r, err := m.CompactIf(CompactPolicy{MinBytes: o.result.ReclaimableBytes})
	done(t, err)
	same(t, "threshold inclusive", r.Compacted, true)
	same(t, "suffix recovered", o.result.JournalBytes-m.journal.size, r.ReclaimableBytes+3)
}

// A compacted v0 file may require an extra empty line so that recovery
// does not mistake a legitimate excess charge for a torn reservation.
func TestCompactIfProtectsCounts(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal")
	m := open(t, path)
	ctx := t.Context()
	for range 4 {
		ok, err := m.Reserve(ctx, "org", "", 100, 500)
		done(t, err)
		same(t, "reservation", ok, true)
	}
	done(t, m.write(change{}))
	got, err := m.CompactIf(CompactPolicy{MinBytes: 1})
	done(t, err)
	if !got.Compacted || got.JournalBytes-m.journal.size != got.ReclaimableBytes {
		t.Fatalf("missed the final marker: %+v", got)
	}
	done(t, m.Close())
	m = open(t, path)
	same(t, "pending count", m.volumes[storage.CountKey("org", "")].Bytes, int64(400))
	got, err = m.CompactIf(CompactPolicy{MinBytes: 1})
	done(t, err)
	same(t, "no repeat", got.Compacted, false)
}

func TestCompactIfRefusesExpansion(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal")
	// The missing fields will be present on a canonical rewrite.
	done(t, os.WriteFile(path, []byte(`{"entries":[{"number":1},{"number":2}]}`+"\n"), journalPerm))
	m := open(t, path)
	r, err := m.CompactIf(CompactPolicy{MinBytes: 1})
	done(t, err)
	same(t, "no gain", r, CompactResult{JournalBytes: m.journal.size})
	done(t, m.Compact())
	if m.journal.size <= r.JournalBytes {
		t.Fatal("fixture no longer grows")
	}
}

func TestCompactIfBroken(t *testing.T) {
	m := open(t, filepath.Join(t.TempDir(), "journal"))
	done(t, m.Insert(t.Context(), backgroundEntry(1, "a", 321)))
	done(t, m.write(change{}))
	f := &payloadProbe{File: m.journal.file.(*os.File), fail: io.ErrUnexpectedEOF}
	m.journal.file = f
	r, err := m.CompactIf(CompactPolicy{MinBytes: 1})
	if !errors.Is(err, io.ErrUnexpectedEOF) || r.Compacted {
		t.Fatalf("reported success after read failure: %+v, %v", r, err)
	}
	if _, err := m.CompactIf(CompactPolicy{MinBytes: math.MaxInt64}); !errors.Is(err, io.ErrUnexpectedEOF) {
		t.Fatalf("skip masked failure: %v", err)
	}
}

func TestCompactIfWholeLineSuffix(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal")
	m := open(t, path)
	a, b := backgroundEntry(1, "a", 40), backgroundEntry(2, "b", 8)
	b.Body.Payload = nil
	done(t, m.write(change{Entries: []Entry{a, b}}))
	f, finished := pauseCompact(t, m, false)
	x, y := backgroundEntry(2, "x", 17), backgroundEntry(3, "y", 65)
	err := m.write(change{Entries: []Entry{x, y}})
	done(t, err)
	close(f.copyTail)
	close(f.copyRows)
	done(t, <-finished)
	// The first row is now a direct reference. The second and third
	// are still on one suffix line. The removed empty body is gone.
	same(t, "whole-line suffix", len(m.journal.live.legacy), 2)
	done(t, m.write(change{Entries: []Entry{backgroundEntry(3, "z", 30)}}))
	before, err := m.CompactIf(CompactPolicy{MinBytes: math.MaxInt64})
	done(t, err)
	done(t, m.Close())
	m = open(t, path)
	after, err := m.CompactIf(CompactPolicy{MinBytes: math.MaxInt64})
	done(t, err)
	same(t, "same estimate after replay", after, before)
	done(t, m.Compact())
	same(t, "all rows normalized", len(m.journal.live.legacy), 0)
	same(t, "exact savings", before.JournalBytes-m.journal.size, before.ReclaimableBytes)
}

func TestCompactIfReplayEmptyPositions(t *testing.T) {
	// Alternate two v0 forms across multiple blocks. The compact form
	// preserves the request ID and line feed but drops whitespace.
	path := filepath.Join(t.TempDir(), "journal")
	var file bytes.Buffer
	want := int64(0)
	for i := 1; i <= 5*replayLines; i++ {
		e := Entry{Org: "org", Log: "log", Number: int64(i), Request: "<x>"}
		if i%2 == 0 {
			e = backgroundEntry(int64(i), "x", 256)
		}
		data, err := encodeChanges([]change{{Entries: []Entry{e}}})
		done(t, err)
		if i%2 != 0 {
			file.WriteString("  ")
		}
		file.Write(data)
		want += int64(len(data))
	}
	done(t, os.WriteFile(path, file.Bytes(), journalPerm))
	m := open(t, path)
	same(t, "canonical bytes across blocks", m.journal.live.bytes, want)
	r, err := m.CompactIf(CompactPolicy{MinBytes: int64(file.Len()) - want})
	done(t, err)
	same(t, "whitespace savings", r.ReclaimableBytes, int64(file.Len())-want)
	same(t, "compacted size", m.journal.size, want)
}
