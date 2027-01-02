package relay

import (
	"bytes"
	"crypto/sha512"
	"errors"
	"hash"
	"io"
	"maps"
	"os"
	"runtime"
)

// Compact rewrites the current rows and preserves concurrent commits in
// order. It waits for publication or an error. A host may run it in a
// background goroutine. Close, Sweep and another Compact wait for it.
// Use Sweep to expire entries, purge packages and reconcile counts.
func (m *MemoryStore) Compact() error {
	return m.compact(nil)
}

func (m *MemoryStore) compact(pace *copyPacer) error {
	_, err := m.runCompact(pace, nil)
	return err
}

func (m *MemoryStore) runCompact(pace *copyPacer, policy *CompactPolicy) (CompactResult, error) {
	var result CompactResult
	m.maintenance.Lock()
	defer m.maintenance.Unlock()
	tail := compactTail{pace: pace}
	m.lockWrite()
	defer func() {
		m.unlockWrite()
		if tail.pin != nil {
			_ = tail.pin.Close()
		}
	}()
	j := m.journal
	if j == nil {
		return result, nil
	}
	if j.broken != nil {
		return result, j.broken
	}
	if policy != nil {
		// writeRows may emit a final empty change to protect an
		// outstanding count. Avoid a volume scan just to predict it.
		saved := j.size - j.live.bytes
		if len(m.volumes) > 0 {
			saved -= int64(len("{}\n"))
		}
		result = CompactResult{JournalBytes: j.size, ReclaimableBytes: max(0, saved)}
		if !policy.accepts(result) {
			return result, nil
		}
	}
	retired := m.retired
	m.retired = false // a concurrent removal must survive this compaction
	tail.committed = sha512.New384()
	j.tail = &tail
	err := m.rewrite(nil)
	if err != nil {
		// Even if the candidate's final sync failed, reads from the old
		// descriptor must still find all previously acknowledged rows.
		m.retired = m.retired || retired
		if j.refs == nil {
			j.refs = make(payloadIndex)
		}
		j.tail.merge(j.refs, 0)
	}
	j.tail = nil
	result.Compacted = err == nil
	return result, err
}

// The original reference map stays immutable until the copy is complete.
// New payloads live in the active file, never in an in-memory write queue.
// Their offsets all move by the same amount at publication.
type compactTail struct {
	pace      *copyPacer
	refs      payloadIndex
	removed   []*Body
	committed hash.Hash
	pin       *os.File
}

func (tail *compactTail) merge(refs payloadIndex, shift int64) {
	for _, b := range tail.removed {
		delete(refs, b)
	}
	for b, ref := range tail.refs {
		ref.offset += shift
		refs[b] = ref
	}
}

// Existing entry positions and payload metadata are immutable. Copy only
// the slice headers. Appends write past the snapshot's lengths, and a row
// replacement or place change detaches its slice before modifying it.
// The request index is neither serialized nor needed during compaction.
func (r *rows) snapshot() rows {
	return rows{logs: maps.Clone(r.logs), entries: maps.Clone(r.entries),
		packages: maps.Clone(r.packages), handouts: maps.Clone(r.handouts), volumes: maps.Clone(r.volumes)}
}

// Enter and return with writer and mu held. The maintenance lock pins the descriptor,
// the sibling lock and the generation even while both are released.
func (m *MemoryStore) compactInto(out *os.File, dst *journalImage) error {
	j := m.journal
	base := m.snapshot()
	src := &journal{file: j.file, refs: j.refs, size: j.size}
	tail := j.tail
	m.unlockWrite()
	// On Linux replacing the last name can free the old file's blocks
	// inside rename. Pin the inode until clients can use the new file.
	// The writer still closes before rename. This read-only descriptor
	// is optional and its close has no role in commit durability.
	if runtime.GOOS == "linux" {
		tail.pin, _ = os.Open(j.path)
	}
	// A burst of dirty candidate pages can stall unrelated durable
	// appends. Spread writeback over the adaptive copy, outside both
	// foreground locks. Keep every durability barrier below.
	if p := tail.pace; p != nil && p.feedback != nil && p.flush == nil {
		p.flush = out.Sync
	}
	err := dst.writeRows(tail.pace.writer(out), src, &base, true)
	if err == nil {
		err = out.Sync()
	}
	m.lockWrite()
	if err != nil {
		return err
	}

	// Snapshot each boundary with no write in flight. A writer may have synced a
	// further group while the previous range was being copied or flushed.
	// Stop chasing after a bounded number of passes to guarantee progress.
	const maxPasses = 3
	const finalBytes = 256 << 10
	shift := dst.size - src.size
	copied := sha512.New384()
	writer := io.MultiWriter(out, copied)
	offset := src.size
	for pass := 0; ; pass++ {
		if j.broken != nil {
			return j.broken
		}
		length := j.size - offset
		if length == 0 {
			break
		}
		final := length <= finalBytes || pass >= maxPasses
		if !final {
			m.unlockWrite()
		}
		_, err = io.CopyN(writer, io.NewSectionReader(src.file, offset, length), length)
		if !final {
			if err == nil {
				err = out.Sync()
			}
			m.lockWrite()
		}
		if err != nil {
			return err
		}
		offset += length
		if final {
			break
		}
	}
	if !bytes.Equal(copied.Sum(nil), tail.committed.Sum(nil)) {
		return errors.New("agora: journal suffix changed during compaction")
	}
	tail.merge(dst.refs, shift)
	dst.size += offset - src.size
	return nil
}
