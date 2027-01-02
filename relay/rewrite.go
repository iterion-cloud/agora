package relay

import (
	"bufio"
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"os"

	"github.com/iterion-cloud/agora/relay/internal/storage"
)

type journalImage struct {
	size   int64
	refs   payloadIndex
	legacy wholeLineSizes
}

func logLine(l Log) change { return change{Logs: []Log{l}} }

func packageLine(p Package) change { return change{Packages: []Package{p}} }

func handoutLine(h Handout) change { return change{Handouts: []Handout{h}} }

func volumeLine(v storage.Counted) change { return change{Volumes: []storage.Counted{v}} }

// Read the surviving rows one at a time without consulting the cache.
// The next file gets its own offsets even if both files contain the same rows.
func (dst *journalImage) writeRows(out io.Writer, j *journal, r *rows, protectCounts bool) error {
	w := bufio.NewWriterSize(out, 256<<10)
	var buf bytes.Buffer
	enc := json.NewEncoder(&buf)
	emit := func(c change, owner *Body) error {
		buf.Reset()
		if err := enc.Encode(c); err != nil {
			return err
		}
		if owner != nil {
			ref := writtenRef(buf.Bytes()[:buf.Len()-1], c)
			ref.offset += dst.size
			dst.refs[owner] = ref
			if ref.entry >= 0 {
				dst.legacy.remember(owner, int64(buf.Len()))
			}
		}
		n, err := w.Write(buf.Bytes())
		dst.size += int64(n)
		return err
	}
	for _, l := range r.logs {
		if err := emit(logLine(l), nil); err != nil {
			return err
		}
	}
	for _, entries := range r.entries {
		for _, e := range entries {
			owner := e.Body
			if owner != nil {
				data, err := j.load(owner, false)
				if err != nil {
					return err
				}
				b := *owner
				b.Payload = data
				e.Body = &b
			}
			if err := emit(change{Entries: []Entry{e}}, owner); err != nil {
				return err
			}
		}
	}
	for _, p := range r.packages {
		if err := emit(packageLine(p), nil); err != nil {
			return err
		}
	}
	for _, h := range r.handouts {
		if err := emit(handoutLine(h), nil); err != nil {
			return err
		}
	}
	var last storage.Counted
	for _, v := range r.volumes {
		if err := emit(volumeLine(v), nil); err != nil {
			return err
		}
		last = v
	}
	// A count can still include a reservation or a removed package.
	// At EOF an excess organisation count on its own would look like
	// an interrupted append on reopen. Only Sweep may reconcile it.
	if protectCounts && len(r.volumes) > 0 && last.Account == "" && last.Bytes > r.volume(last.Org) {
		if err := emit(change{}, nil); err != nil {
			return err
		}
	}
	return w.Flush()
}

// Called with maintenance, writer and mu held. A retention pass supplies the rows
// to publish. Plain compaction takes a snapshot and lets normal work proceed
// during the copy. Both paths hold mu across the final sync and rename.
func (m *MemoryStore) rewrite(retained *rows) error {
	j := m.journal
	dst := journalImage{refs: make(payloadIndex)}
	err := j.replaceJournal(func(out *os.File) error {
		if retained != nil {
			return dst.writeRows(out, j, retained, false)
		}
		return m.compactInto(out, &dst)
	})
	if err != nil {
		// A rename can succeed before a directory sync fails. Only reopening
		// the journal can determine which rows are on disk.
		j.broken = fmt.Errorf("agora: rewrite the journal: %w", err)
		return j.broken
	}
	f, err := os.OpenFile(j.path, os.O_RDWR, journalPerm)
	if err != nil {
		j.broken = fmt.Errorf("agora: open the journal again: %w", err)
		return j.broken
	}
	j.file, j.size, j.refs, j.cache = f, dst.size, dst.refs, payloadCache{}
	// Compact retains all rows, including mutations already accounted
	// for during the copy. Only a successful Sweep changes the live set.
	if retained != nil {
		j.live.bytes = dst.size
	} else if len(j.live.legacy) > 0 || len(dst.legacy) > 0 {
		// The snapshot normalized old v0 rows. The suffix was copied
		// verbatim. Reconcile only the suffix, never scan the old index
		// under the publication lock.
		for _, b := range j.tail.removed {
			delete(dst.legacy, b)
		}
		for b, ref := range j.tail.refs {
			if ref.entry >= 0 {
				dst.legacy.remember(b, j.live.legacy[b])
			}
		}
	}
	j.live.legacy = dst.legacy
	return nil
}
