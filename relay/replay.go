package relay

import (
	"bufio"
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"runtime"
	"sync"

	"github.com/iterion-cloud/agora/relay/internal/storage"
)

// Only JSON decoding is independent. Changes, including replacements and
// reservations, must reach the store in exactly the order they were written.
const (
	replayWorkers = 8
	replayBytes   = 256 << 10
	replayLines   = 256
)

// Find the last complete change before applying any rows. A torn suffix
// can be arbitrarily long. Read it backwards without keeping it in memory.
func completePrefix(src io.ReaderAt, size int64) (int64, error) {
	buf := make([]byte, min(size, 32<<10))
	for size > 0 {
		buf = buf[:min(size, int64(len(buf)))]
		size -= int64(len(buf))
		n, err := src.ReadAt(buf, size)
		if err != nil && err != io.EOF {
			return 0, err
		}
		if n != len(buf) {
			return 0, io.ErrUnexpectedEOF
		}
		if i := bytes.LastIndexByte(buf, '\n'); i >= 0 {
			return size + int64(i) + 1, nil
		}
	}
	return 0, nil
}

type replayBlock struct {
	done       sync.WaitGroup
	buf        []byte
	lines      [replayLines][]byte
	changes    [replayLines]change
	refs       [replayLines]payloadRef
	entryBytes [replayLines]int64
	count      int
	err        error
}

// Each slot owns its bytes until the decoder has finished. Peek is valid
// only until the next read, so copy the complete lines before advancing.
func (b *replayBlock) read(src *bufio.Reader, left int64) (int, error) {
	// With short lines the line limit can leave most of the window
	// unread. Use those bytes before making bufio shift them again.
	data, _ := src.Peek(src.Buffered())
	if len(data) < replayBytes/2 || bytes.IndexByte(data, '\n') < 0 {
		var err error
		data, err = src.Peek(int(min(left, replayBytes)))
		if err != nil {
			return 0, err
		}
	}
	b.count = 0
	n := 0
	for b.count < replayLines {
		i := bytes.IndexByte(data[n:], '\n')
		if i < 0 {
			break
		}
		b.lines[b.count] = b.buf[n : n+i]
		b.count++
		n += i + 1
	}
	if n == 0 {
		// A single complete line can exceed the normal block budget.
		line, err := src.ReadBytes('\n')
		if err != nil {
			return 0, err
		}
		b.lines[0] = line[:len(line)-1]
		b.count = 1
		return len(line), nil
	}
	copy(b.buf, data[:n])
	return src.Discard(n)
}

// Expired positions often dominate the replay. Count their canonical
// bytes without allocating a fresh copy of the JSON for each position.
// Each decoder owns its counter and scratch row for just this block.
type replayLength int64

func (n *replayLength) Write(p []byte) (int, error) {
	*n += replayLength(len(p))
	return len(p), nil
}

func (b *replayBlock) decode() {
	var size replayLength
	var row change
	encoder := json.NewEncoder(&size)
	for i, line := range b.lines[:b.count] {
		var err error
		b.refs[i], err = decodeFileChange(line, &b.changes[i])
		if err == nil {
			c := &b.changes[i]
			if len(c.Entries) == 1 && c.Entries[0].Body == nil {
				size = 0
				row.Entries = c.Entries
				err = encoder.Encode(&row)
				b.entryBytes[i] = int64(size)
			} else {
				b.entryBytes[i] = c.singleEntrySize(b.refs[i], len(line))
			}
			for _, e := range c.Entries {
				if e.Number < 1 {
					err = fmt.Errorf("invalid position %d", e.Number)
					break
				}
			}
		}
		if err != nil {
			b.count, b.err = i, err
			return
		}
	}
}

// A journal may replace a retained position or append the next one.
// Validate in file order because an older change can contain several
// entries and replacements for the same log interleaved with other logs.
func (m *MemoryStore) validPositions(entries []Entry) bool {
	if len(entries) == 1 {
		e := entries[0]
		return e.Number <= int64(len(m.entries[e.Log]))+1
	}
	added := make(map[string]int64)
	for _, e := range entries {
		head := int64(len(m.entries[e.Log])) + added[e.Log]
		if e.Number > head+1 {
			return false
		}
		if e.Number == head+1 {
			added[e.Log]++
		}
	}
	return true
}

// replay reads exactly the complete prefix. A short read or malformed
// complete line must fail the opening before any repair can reach disk.
func (m *MemoryStore) replay(src io.ReaderAt, end int64, path string) (*storage.Counted, error) {
	if end == 0 {
		return nil, nil
	}
	width := int(min(end, replayBytes))
	reader := bufio.NewReaderSize(io.NewSectionReader(src, 0, end), width)
	workers := int(max(1, min(end/replayBytes, replayWorkers)))
	workers = min(workers, runtime.GOMAXPROCS(0))
	blocks := make([]replayBlock, workers)
	for i := range blocks {
		blocks[i].buf = make([]byte, width)
	}
	// Refill each slot as soon as its changes have been applied. On an
	// error, join the remaining decoders before releasing the file lock.
	defer func() {
		for i := range blocks {
			blocks[i].done.Wait()
		}
	}()
	var refund *storage.Counted
	var offset int64
	line := int64(1)
	left := end
	head, pending := 0, 0
	large := false
	for left > 0 || pending > 0 {
		for left > 0 && pending < workers && !large {
			b := &blocks[(head+pending)%workers]
			n, err := b.read(reader, left)
			if err == io.EOF {
				err = io.ErrUnexpectedEOF
			}
			if err != nil {
				return nil, fmt.Errorf("agora: read the journal: %w", err)
			}
			left -= int64(n)
			// Drain the queue before accepting another oversized line.
			large = n > replayBytes
			if workers == 1 {
				b.decode()
			} else {
				b.done.Go(b.decode)
			}
			pending++
		}

		b := &blocks[head]
		b.done.Wait()
		if b.err != nil {
			line += int64(b.count)
			return nil, fmt.Errorf("agora: line %d of the journal %s does not read: %w", line, path, b.err)
		}
		for j, c := range b.changes[:b.count] {
			if !m.validPositions(c.Entries) {
				return nil, fmt.Errorf("agora: position gap at line %d of the journal %s", line, path)
			}
			if left == 0 && pending == 1 && j == b.count-1 {
				refund = m.unusedReservation(c)
			}
			m.applyFile(c, offset, b.refs[j], b.entryBytes[j], nil)
			offset += int64(len(b.lines[j])) + 1
			line++
		}
		// Drop oversized lines and any backing arrays retained by the
		// store. Unmarshal would otherwise reuse them on the next pass.
		clear(b.lines[:b.count])
		clear(b.changes[:b.count])
		head = (head + 1) % workers
		pending--
		if pending == 0 {
			large = false
		}
	}
	m.journal.live.bytes += m.metadataSize()
	return refund, nil
}
