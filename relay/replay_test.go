package relay

import (
	"bufio"
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"

	"github.com/iterion-cloud/agora/relay/internal/storage"
)

func TestReplayBlockLimits(t *testing.T) {
	b := replayBlock{buf: make([]byte, replayBytes)}
	tail := []byte("{}\n")
	for _, size := range []int{replayBytes - 1, replayBytes, replayBytes + 1} {
		line := append(bytes.Repeat([]byte{' '}, size-1), '\n')
		src := bufio.NewReaderSize(bytes.NewReader(append(line, tail...)), replayBytes)
		n, err := b.read(src, int64(size+len(tail)))
		done(t, err)
		rest, err := src.Peek(len(tail))
		done(t, err)
		if n != size || b.count != 1 || len(b.lines[0]) != size-1 || !bytes.Equal(rest, tail) {
			t.Fatalf("split a line of %d bytes", size)
		}
	}
	data := bytes.Repeat(tail, replayLines+1)
	src := bufio.NewReaderSize(bytes.NewReader(data), replayBytes)
	n, err := b.read(src, int64(len(data)))
	done(t, err)
	rest := data[n:]
	if b.count != replayLines || !bytes.Equal(rest, tail) {
		t.Fatal("wrong number of lines per block")
	}
}

// Feed the same changes to an in-memory store and to both replay paths.
// Reusing a decode slot must not mutate a previous row or repeat a field.
func TestReplayOrder(t *testing.T) {
	var data bytes.Buffer
	enc := json.NewEncoder(&data)
	want := newRows()
	add := func(c change) {
		done(t, enc.Encode(c))
		want.apply(c)
	}
	for i := 1; i <= 5*replayLines; i++ {
		size := 1024
		if i == replayLines || i == replayLines+1 {
			size = replayBytes
		}
		e := Entry{Log: "log", Number: int64(i), Request: fmt.Sprint(i),
			Body: &Body{Payload: bytes.Repeat([]byte{byte(i)}, size)}}
		add(change{Entries: []Entry{e}})
		if i%2 == 0 {
			data.WriteString("null\n{\"unknown\":true}\r\n")
		}
	}
	add(change{Entries: []Entry{{Log: "log", Number: 1, Request: "replacement"}}})
	previous := storage.Counted{Org: "org", Bytes: 100}
	add(change{Volumes: []storage.Counted{previous}})
	add(change{Volumes: []storage.Counted{{Org: "org", Bytes: 123}}})

	old := runtime.GOMAXPROCS(0)
	defer runtime.GOMAXPROCS(old)
	for _, procs := range []int{1, 2, 4} {
		runtime.GOMAXPROCS(procs)
		f, err := os.CreateTemp(t.TempDir(), "journal")
		done(t, err)
		_, err = f.Write(data.Bytes())
		done(t, err)
		got := NewMemoryStore()
		got.journal = &journal{file: f}
		refund, err := got.replay(f, int64(data.Len()), "journal")
		done(t, err)
		if refund == nil || *refund != previous {
			t.Fatalf("procs %d: lost the previous count", procs)
		}
		page, _, err := got.Page(t.Context(), "log", 0, len(want.entries["log"]), int64(data.Len()))
		done(t, err)
		done(t, f.Close())
		got.entries["log"] = page
		sameRows(t, fmt.Sprintf("procs %d", procs), got.rows, want)
	}
}

func TestFileReplayFirstError(t *testing.T) {
	// The second bad line starts a new block that can finish first.
	prefix := bytes.Repeat([]byte("{}\n"), replayLines*3)
	slow := []byte(`{"extra":"` + strings.Repeat("x", replayBytes-64) + `"}` + "\n")
	data := append(prefix, slow...)
	data = append(data, []byte(`{"logs":1}`+"\n")...)
	data = append(data, bytes.Repeat([]byte{' '}, 100)...)
	data = append(data, []byte("!\n")...)
	data = append(data, bytes.Repeat(slow, 4)...)
	data = append(data, []byte("unfinished")...)
	path := filepath.Join(t.TempDir(), "journal")
	done(t, os.WriteFile(path, data, journalPerm))
	old := runtime.GOMAXPROCS(0)
	defer runtime.GOMAXPROCS(old)
	for _, procs := range []int{1, 4} {
		runtime.GOMAXPROCS(procs)
		_, err := OpenFile(path)
		var bad *json.UnmarshalTypeError
		want := fmt.Sprintf("line %d of the journal %s", replayLines*3+2, path)
		if !errors.As(err, &bad) || !strings.Contains(err.Error(), want) {
			t.Fatalf("procs %d: expected first type error at %s, got %v", procs, want, err)
		}
		got, err := os.ReadFile(path)
		done(t, err)
		if !bytes.Equal(got, data) {
			t.Fatal("damaged journal changed on open")
		}
	}
}

// Compare with BenchmarkMemoryReplay. Here the input is v0 JSON with
// retained and expired bodies. Use -cpu=1,2,4,8 to vary decoder concurrency.
func BenchmarkJournalReplay(b *testing.B) {
	const n = 4096
	var data bytes.Buffer
	enc := json.NewEncoder(&data)
	payload := make([]byte, 6125)
	for i, entry := range lookupEntries(n) {
		if i >= n/2 {
			entry.Body = &Body{Payload: payload}
		}
		if err := enc.Encode(change{Entries: []Entry{entry}}); err != nil {
			b.Fatal(err)
		}
	}
	b.SetBytes(int64(data.Len()))
	b.ReportAllocs()
	for b.Loop() {
		r := NewMemoryStore()
		r.journal = &journal{}
		refund, err := r.replay(bytes.NewReader(data.Bytes()), int64(data.Len()), "journal")
		if err != nil || refund != nil || len(r.requests["log"]) != n || len(r.journal.refs) != n/2 {
			b.Fatalf("unexpected replay result: %v", err)
		}
	}
}

type replaySource func([]byte, int64) (int, error)

func (f replaySource) ReadAt(buf []byte, off int64) (int, error) {
	return f(buf, off)
}

func TestCompletePrefix(t *testing.T) {
	// Model a large file without allocating its prefix. A ReaderAt can
	// return EOF together with the last full read.
	const end = 1<<34 + 1
	for _, tail := range []int64{0, 1, 32767, 32768, 32769, 3*replayBytes + 1} {
		size := end + tail
		next := size
		src := replaySource(func(buf []byte, off int64) (int, error) {
			if len(buf) > 32<<10 || off+int64(len(buf)) != next || next < end {
				t.Fatal("expected adjacent, bounded reads from the end")
			}
			next = off
			clear(buf)
			if off < end {
				buf[end-1-off] = '\n'
			}
			if off+int64(len(buf)) == size {
				return len(buf), io.EOF
			}
			return len(buf), nil
		})
		got, err := completePrefix(src, size)
		done(t, err)
		same(t, "complete prefix length", got, int64(end))
	}
	fragment := bytes.NewReader(make([]byte, 2*replayBytes+123))
	got, err := completePrefix(fragment, fragment.Size())
	done(t, err)
	same(t, "no complete lines", got, int64(0))
}

func TestReplayReadFailure(t *testing.T) {
	old := runtime.GOMAXPROCS(4)
	defer runtime.GOMAXPROCS(old)
	fault := errors.New("read failure")
	for _, injected := range []error{fault, io.EOF} {
		want := injected
		if injected == io.EOF {
			want = io.ErrUnexpectedEOF
		}
		// A partial read is never evidence of a torn suffix, even if the
		// bytes returned by that read include a complete change.
		bad := replaySource(func(p []byte, off int64) (int, error) {
			return copy(p, "{}\n"), injected
		})
		if _, err := completePrefix(bad, replayBytes); !errors.Is(err, want) {
			t.Fatalf("tail read: %v, want %v", err, want)
		}

		// Fail with earlier decoders still pending, either on a regular
		// block or partway through a line that spans multiple reads.
		for _, large := range []bool{false, true} {
			src := replaySource(func(p []byte, off int64) (int, error) {
				if off >= 2*replayBytes {
					if large {
						return copy(p, "{"), injected
					}
					return bad.ReadAt(p, off)
				}
				for i := range p {
					p[i] = ' '
				}
				if off == 0 || !large {
					copy(p, "{}")
					p[len(p)-1] = '\n'
				}
				return len(p), nil
			})
			r := NewMemoryStore()
			r.journal = &journal{}
			if _, err := r.replay(src, 4*replayBytes, "journal"); !errors.Is(err, want) {
				t.Fatalf("large %v: got %v, want %v", large, err, want)
			}
		}
	}
}

func TestReplaySmallLines(t *testing.T) {
	// Many short lines should share each read, even across the line
	// limit of a decode block.
	data := bytes.NewReader(bytes.Repeat([]byte("null\n"), 2*replayBytes/5))
	reads := 0
	src := replaySource(func(p []byte, off int64) (int, error) {
		reads++
		if len(p) > replayBytes {
			t.Fatal("read exceeded the input window")
		}
		return data.ReadAt(p, off)
	})
	r := NewMemoryStore()
	r.journal = &journal{}
	_, err := r.replay(src, data.Size(), "journal")
	done(t, err)
	if reads > 4 {
		t.Fatalf("%d reads for two windows of short lines", reads)
	}
}
