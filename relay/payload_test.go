package relay

import (
	"bytes"
	"encoding/base64"
	"encoding/json"
	"errors"
	"io"
	"os"
	"path/filepath"
	"reflect"
	"testing"
)

func TestPayloadCacheBounds(t *testing.T) {
	s := open(t, filepath.Join(t.TempDir(), "journal"))
	c := &s.journal.cache
	var a, b, d Body
	c.remember(&a, []byte{1})
	c.remember(&b, []byte{2})
	for range payloadCacheEntries - 2 {
		c.remember(new(Body), []byte{3})
	}
	_, err := s.journal.load(&a, true)
	done(t, err)
	c.remember(&d, []byte{4})
	if len(c.items) != payloadCacheEntries || c.items[&a] == nil || c.items[&b] != nil || c.bytes != payloadCacheEntries {
		t.Fatal("wrong least recently used entry")
	}
	big := make([]byte, payloadCacheBytes+1)
	c.remember(&b, big)
	if len(c.items) != payloadCacheEntries || c.items[&b] != nil {
		t.Fatal("oversized content displaced the cache")
	}
	c.remember(&b, big[:payloadCacheBytes])
	if len(c.items) != 1 || c.items[&b] == nil || c.bytes != payloadCacheBytes {
		t.Fatal("byte limit")
	}
	c.remember(&a, []byte{5})
	if c.items[&b] != nil || c.bytes != 1 {
		t.Fatal("failed to evict a large item")
	}
}

type payloadProbe struct {
	*os.File
	reads int
	fail  error
}

func (f *payloadProbe) ReadAt(buf []byte, off int64) (int, error) {
	f.reads++
	if f.fail != nil {
		return 0, f.fail
	}
	return f.File.ReadAt(buf, off)
}

func TestFilePayloadOwnership(t *testing.T) {
	s := open(t, filepath.Join(t.TempDir(), "journal"))
	f := &payloadProbe{File: s.journal.file.(*os.File)}
	s.journal.file = f
	ctx := t.Context()
	for i, request := range []string{"a", "b"} {
		data := []byte(request)
		e := Entry{Log: "l", Number: int64(i + 1), Request: request, Body: &Body{Size: 1, Payload: data}}
		done(t, s.Insert(ctx, e))
		if s.entries["l"][i].Body.Payload != nil || string(e.Body.Payload) != request {
			t.Fatal("payload retained or caller changed")
		}
		data[0]++
		e.Body.Size++
	}
	if f.reads != 0 || len(s.journal.cache.items) != 0 {
		t.Fatal("append filled cache")
	}
	page, _, err := s.Page(ctx, "l", 0, 2, 1)
	done(t, err)
	if len(page) != 1 || string(page[0].Body.Payload) != "a" || f.reads != 1 {
		t.Fatal("read beyond byte budget")
	}
	page[0].Body.Payload[0]++
	page[0].Body.Size++
	_, got, err := s.Tail(ctx, "l", "a")
	done(t, err)
	if got.Body.Size != 1 || string(got.Body.Payload) != "a" || f.reads != 1 {
		t.Fatal("mutable result escaped or cache missed")
	}
	got.Body.Payload[0]++
	_, again, err := s.Tail(ctx, "l", "a")
	done(t, err)
	if string(again.Body.Payload) != "a" || f.reads != 1 {
		t.Fatal("mutable hit escaped")
	}
	f.fail = io.ErrUnexpectedEOF
	page, _, err = s.Page(ctx, "l", 0, 2, 2)
	if !errors.Is(err, f.fail) || page != nil {
		t.Fatal("returned a partial page")
	}
	f.fail = nil
	done(t, s.write(change{Entries: []Entry{{Log: "l", Number: 1, Request: "c", Body: &Body{Payload: []byte("c"), Size: 1}}}}))
	if len(s.journal.refs) != 2 || len(s.journal.cache.items) != 0 {
		t.Fatal("superseded content still referenced")
	}
	_, got, err = s.Tail(ctx, "l", "c")
	done(t, err)
	if string(got.Body.Payload) != "c" {
		t.Fatal("wrong replacement")
	}
	done(t, s.Close())
	if len(s.journal.refs) != 0 || s.journal.cache.bytes != 0 {
		t.Fatal("retained after close")
	}
	if _, _, err := s.Tail(ctx, "l", "c"); err == nil {
		t.Fatal("read through closed journal")
	}
}

func TestFileRetrySkipsPayload(t *testing.T) {
	s := open(t, filepath.Join(t.TempDir(), "journal"))
	b := newBench(t, s)
	log := b.log(b.first, AudienceMembers)
	done(t, b.grant(b.first, log, b.second, RoleMember))
	a := an(KindNote, 0)
	ack := b.added(b.second, log, a)
	f := &payloadProbe{File: s.journal.file.(*os.File), fail: io.ErrUnexpectedEOF}
	s.journal.file = f
	same(t, "retry without a read", b.added(b.second, log, a).Number, ack.Number)
	done(t, b.relay.Remove(t.Context(), b.first, log, b.second.Account))
	_, err := b.add(b.second, log, a)
	refused(t, err, CodeUnknownLog)
	same(t, "no reads even before the access check", f.reads, 0)
}

// Valid v0 lines can use any JSON representation accepted by encoding/json.
func TestFilePayloadVariants(t *testing.T) {
	lines := []string{
		`{"entries":[{"log":"l","number":1,"body":{"payload":"Zg==","payload":"YQ=="}}]}`,
		`{"entries":[{"log":"l","number":2,"body":{"payload":"\u0059g=="}}]}` + "\r",
		`{"entries":[{"log":"l","number":3,"body":{"payload":[99]}},{"log":"l","number":4,"body":{"payload":null}}]}`,
		`{"entries":[{"log":"l","number":5,"body":{"payload":""}}]}`,
		`{"entries":[{"log":"l","number":6,"unknown":{"payload":"Yg=="},"body":{"payload":"Yw=="}}]}`,
		`{"entries":[{"log":"l","number":7,"body":{"payload":"YQ\n=="}}]}`,
	}
	var data bytes.Buffer
	var want []Entry
	for _, line := range lines {
		var c change
		done(t, json.Unmarshal([]byte(line), &c))
		want = append(want, c.Entries...)
		data.WriteString(line + "\n")
	}
	path := filepath.Join(t.TempDir(), "journal")
	done(t, os.WriteFile(path, data.Bytes(), journalPerm))
	s := open(t, path)
	check := func(s *MemoryStore) {
		t.Helper()
		got, _, err := s.Page(t.Context(), "l", 0, len(want), 100)
		done(t, err)
		if !reflect.DeepEqual(got, want) {
			t.Fatal("decoded entries differ from v0")
		}
	}
	check(s)
	done(t, s.Compact())
	check(s)
	done(t, s.Close())
	check(open(t, path))
}

func TestFilePayloadBadBase64(t *testing.T) {
	canonical, err := encodeChanges([]change{{Entries: []Entry{{Log: "l", Number: 1, Body: &Body{Payload: []byte("f")}}}}})
	done(t, err)
	for _, p := range []string{"=g==", "Zg=!", "Zg=", "Z===", "Zg==Zg==", "AAA-"} {
		bad := bytes.Replace(canonical, []byte("Zg=="), []byte(p), 1)
		path := filepath.Join(t.TempDir(), "journal")
		done(t, os.WriteFile(path, append(bad, '{'), journalPerm))
		_, err := OpenFile(path)
		var corrupt base64.CorruptInputError
		if !errors.As(err, &corrupt) {
			t.Fatalf("expected invalid base64 for %s, got %v", p, err)
		}
		info, err := os.Stat(path)
		done(t, err)
		if info.Size() != int64(len(bad)+1) {
			t.Fatal("repaired a journal with a malformed complete entry")
		}
	}
}

func TestFilePayloadChanged(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal")
	s := open(t, path)
	e := Entry{Log: "l", Number: 1, Request: "r", Body: &Body{Size: 3, Payload: []byte("abc")}}
	done(t, s.Insert(t.Context(), e))
	_, _, err := s.Tail(t.Context(), "l", "r")
	done(t, err)
	ref := s.journal.refs[s.entries["l"][0].Body]
	if ref.entry != -1 || ref.length != 4 {
		t.Fatal("ordinary entry should address just the encoded field")
	}
	_, err = s.journal.file.WriteAt([]byte("A"), ref.offset)
	done(t, err)
	// A rewrite must recheck the backing file even for a cached payload.
	before, err := os.Stat(path)
	done(t, err)
	if err := s.Compact(); err == nil {
		t.Fatal("published despite changed source")
	}
	after, err := os.Stat(path)
	done(t, err)
	if !os.SameFile(before, after) {
		t.Fatal("replaced journal on failed read")
	}
	s.journal.cache = payloadCache{}
	if _, got, err := s.Tail(t.Context(), "l", "r"); err == nil || got != nil {
		t.Fatal("returned changed bytes")
	}
}

func TestFileRejectInvalidPosition(t *testing.T) {
	for _, number := range []int64{0, -1, 2, 1 << 53} {
		data, err := encodeChanges([]change{{Entries: []Entry{{Log: "l", Number: number}}}})
		done(t, err)
		path := filepath.Join(t.TempDir(), "journal")
		done(t, os.WriteFile(path, data, journalPerm))
		if s, err := OpenFile(path); err == nil {
			_ = s.Close()
			t.Fatalf("accepted position %d", number)
		}
	}
}

func TestFileRejectPositionGapWithinChange(t *testing.T) {
	for _, next := range []int64{2, 3} {
		data, err := encodeChanges([]change{{Entries: []Entry{
			{Log: "A", Number: 1}, {Log: "B", Number: 1},
			{Log: "A", Number: 1}, {Log: "A", Number: next},
		}}})
		done(t, err)
		path := filepath.Join(t.TempDir(), "journal")
		done(t, os.WriteFile(path, data, journalPerm))
		s, err := OpenFile(path)
		if next == 2 {
			done(t, err)
			done(t, s.Close())
		} else if err == nil {
			_ = s.Close()
			t.Fatal("accepted a gap within a change")
		}
		got, err := os.ReadFile(path)
		done(t, err)
		if !bytes.Equal(got, data) {
			t.Fatal("changed the journal during recovery")
		}
	}
}
