package relay

import (
	"bytes"
	"container/list"
	"crypto/sha512"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"slices"
)

// Only the file store has references. A Body is owned by one position,
// so a replacement at the same position cannot hit the previous cache key.
// A compactor may read a frozen index and the corresponding immutable
// prefix of the open file concurrently with appends.
type payloadRef struct {
	offset int64
	length int
	entry  int // -1 for the base64 field, otherwise the index in a v0 change
	sum    [sha512.Size384]byte
}

type payloadIndex map[*Body]payloadRef

const (
	payloadCacheBytes   = 16 << 20
	payloadCacheEntries = 8192
)

type cachedPayload struct {
	body *Body
	data []byte
}

type payloadCache struct {
	items map[*Body]*list.Element
	order list.List
	bytes int
}

func (c *payloadCache) remove(b *Body) {
	if elem := c.items[b]; elem != nil {
		c.bytes -= cap(elem.Value.(cachedPayload).data)
		c.order.Remove(elem)
		delete(c.items, b)
	}
}

// The caller owns the result of Page or Tail. Never share mutable bytes
// between an addressable entry and the cache.
func (c *payloadCache) remember(b *Body, data []byte) {
	if len(data) == 0 || len(data) > payloadCacheBytes {
		return
	}
	if c.items == nil {
		c.items = make(map[*Body]*list.Element)
	}
	for c.bytes+len(data) > payloadCacheBytes || len(c.items) >= payloadCacheEntries {
		c.remove(c.order.Back().Value.(cachedPayload).body)
	}
	owned := make([]byte, len(data))
	copy(owned, data)
	c.items[b] = c.order.PushFront(cachedPayload{b, owned})
	c.bytes += cap(owned)
}

// For the single-entry form produced by the v0 writer, keep the exact
// encoded range. Other valid v0 forms are addressed by line and ordinal.
var payloadStart = []byte(`"payload":"`)

func encodedRange(line []byte) (int, int) {
	i := bytes.Index(line, payloadStart)
	if i < 0 {
		return 0, 0
	}
	i += len(payloadStart)
	n := bytes.IndexByte(line[i:], '"')
	if n <= 0 {
		return 0, 0
	}
	return i, n
}

var base64Digit = func() [256]bool {
	var digit [256]bool
	for _, b := range []byte("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/") {
		digit[b] = true
	}
	return digit
}()

// Only take the fast path for ordinary padded base64, without escapes.
// Leave all other encodings (including any errors) to encoding/json.
func simplePayload(p []byte) bool {
	if len(p) == 0 || len(p)%4 != 0 {
		return false
	}
	for range 2 {
		if p[len(p)-1] == '=' {
			p = p[:len(p)-1]
		}
	}
	for _, b := range p {
		if !base64Digit[b] {
			return false
		}
	}
	return true
}

// A field name alone is not evidence that the field belongs to the entry.
// Require the entire remaining line to match the writer's representation.
// On mismatch, parse the original line with all v0 compatibility rules.
func decodeFileChange(line []byte, c *change) (payloadRef, error) {
	if bytes.HasPrefix(line, []byte(`{"entries":[{`)) {
		start, n := encodedRange(line)
		if n > 0 && simplePayload(line[start:start+n]) {
			meta := make([]byte, 0, len(line)-n)
			meta = append(meta, line[:start]...)
			meta = append(meta, line[start+n:]...)
			if json.Unmarshal(meta, c) == nil && len(c.Entries) == 1 && c.Entries[0].Body != nil &&
				c.Entries[0].Body.Payload != nil && len(c.Entries[0].Body.Payload) == 0 {
				check, err := json.Marshal(c)
				if err == nil && bytes.Equal(check, meta) {
					return payloadRef{int64(start), n, -1, sha512.Sum384(line[start : start+n])}, nil
				}
			}
			*c = change{}
		}
	}
	if err := json.Unmarshal(line, c); err != nil {
		return payloadRef{}, err
	}
	return wholeLine(line, *c), nil
}

func wholeLine(line []byte, c change) payloadRef {
	for _, e := range c.Entries {
		if e.Body != nil {
			return payloadRef{0, len(line), 0, sha512.Sum384(line)}
		}
	}
	return payloadRef{}
}

// The writer knows the field belongs to its single entry.
func writtenRef(line []byte, c change) payloadRef {
	if len(c.Entries) == 1 && c.Entries[0].Body != nil && len(c.Entries[0].Body.Payload) > 0 {
		start, n := encodedRange(line)
		if n > 0 {
			return payloadRef{int64(start), n, -1, sha512.Sum384(line[start : start+n])}
		}
	}
	return wholeLine(line, c)
}

// Keep only metadata in rows. Copy the Body so an Insert never mutates
// the caller's entry. A v0 line may also replace a row it just inserted.
func (m *MemoryStore) applyFile(c change, off int64, ref payloadRef, singleBytes int64, meta *liveSize) {
	j := m.journal
	ref.offset += off
	index := &j.refs
	if j.tail != nil {
		index = &j.tail.refs
	}
	for i, e := range c.Entries {
		rows := m.entries[e.Log]
		if e.Number > 0 && e.Number <= int64(len(rows)) {
			j.removeEntrySize(rows[e.Number-1])
			old := rows[e.Number-1].Body
			j.cache.remove(old)
			if j.tail != nil {
				// Appends never change a position in the snapshot. A
				// replacement must detach its slice before putEntry.
				m.entries[e.Log] = slices.Clone(rows)
				if _, ok := j.refs[old]; ok {
					j.tail.removed = append(j.tail.removed, old)
				}
			}
			delete(*index, old)
		}
		n := singleBytes
		if n == 0 {
			n = entryLineSize(e, ref)
		}
		j.live.bytes += n
		if e.Body != nil {
			body := *e.Body
			body.Payload = nil
			e.Body = &body
			if ref.entry >= 0 {
				ref.entry = i
				j.live.legacy.remember(e.Body, n)
			}
			if *index == nil {
				*index = make(payloadIndex)
			}
			(*index)[e.Body] = ref
		}
		m.putEntry(e)
	}
	c.Entries = nil
	m.applyRows(c, meta)
}

func (j *journal) load(b *Body, cache bool) ([]byte, error) {
	if j.file == nil {
		return nil, errors.New("agora: journal unavailable")
	}
	if cache {
		if elem := j.cache.items[b]; elem != nil {
			j.cache.order.MoveToFront(elem)
			return bytes.Clone(elem.Value.(cachedPayload).data), nil
		}
	}
	ref, ok := j.refs[b]
	if !ok && j.tail != nil {
		ref, ok = j.tail.refs[b]
	}
	if !ok {
		return nil, errors.New("agora: missing journal reference")
	}
	raw := make([]byte, ref.length)
	n, err := j.file.ReadAt(raw, ref.offset)
	if err != nil {
		return nil, fmt.Errorf("agora: read journal content: %w", err)
	}
	if n != len(raw) {
		return nil, io.ErrUnexpectedEOF
	}
	if sha512.Sum384(raw) != ref.sum {
		return nil, errors.New("agora: journal content changed since opening")
	}
	var data []byte
	if ref.entry < 0 {
		data, err = base64.StdEncoding.AppendDecode(nil, raw)
		if err != nil {
			return nil, err
		}
	} else {
		var c change
		if err := json.Unmarshal(raw, &c); err != nil {
			return nil, err
		}
		if ref.entry >= len(c.Entries) || c.Entries[ref.entry].Body == nil {
			return nil, errors.New("agora: missing journal body")
		}
		data = c.Entries[ref.entry].Body.Payload
	}
	if cache {
		j.cache.remember(b, data)
	}
	return data, nil
}

func (m *MemoryStore) materialize(e *Entry) error {
	if m.journal == nil || e == nil || e.Body == nil {
		return nil
	}
	b := *e.Body
	data, err := m.journal.load(e.Body, true)
	if err != nil {
		return err
	}
	b.Payload = data
	e.Body = &b
	return nil
}
