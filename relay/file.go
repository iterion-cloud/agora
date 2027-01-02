package relay

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"time"

	"github.com/iterion-cloud/agora/relay/internal/storage"
)

const journalPerm = 0o600

// OpenFile answers a store whose rows are in the journal at path: one line
// per change, flushed to disk before the write answers. It is refused while
// another store has the file: each would write its own next line.
//
// A crash can leave an unfinished line or a final organisation reservation
// without its entry. Discard the fragment and settle the reservation before
// returning. A complete line that does not read stops the opening.
func OpenFile(path string) (_ *MemoryStore, err error) {
	// A link to the journal is the journal: a rewrite would replace the link,
	// and each name would have a lock of its own.
	if real, err := filepath.EvalSymlinks(path); err == nil {
		path = real
	} else if !errors.Is(err, fs.ErrNotExist) {
		return nil, fmt.Errorf("agora: find the journal: %w", err)
	}
	// Beside the journal, which a rewrite replaces.
	lock, err := lockJournal(path + ".lock")
	if err != nil {
		return nil, fmt.Errorf("agora: hold the journal: %w", err)
	}
	defer func() {
		if err != nil {
			err = errors.Join(err, lock.Close())
		}
	}()
	// Replay and repair the same file under the sibling lock.
	f, err := os.OpenFile(path, os.O_RDWR, journalPerm)
	existing := err == nil
	if errors.Is(err, fs.ErrNotExist) {
		f, err = os.OpenFile(path, os.O_CREATE|os.O_RDWR, journalPerm)
	}
	if err != nil {
		return nil, fmt.Errorf("agora: open the journal: %w", err)
	}
	m := NewMemoryStore()
	m.journal = &journal{path: path, file: f, lock: lock}
	defer func() {
		if err != nil {
			err = errors.Join(err, m.journal.closeFile())
		}
	}()
	info, err := f.Stat()
	if err != nil {
		return nil, fmt.Errorf("agora: stat the journal: %w", err)
	}
	whole, err := completePrefix(f, info.Size())
	if err != nil {
		return nil, fmt.Errorf("agora: read the journal: %w", err)
	}
	refund, err := m.replay(f, whole, path)
	if err != nil {
		return nil, err
	}
	m.journal.size = whole
	if whole != info.Size() {
		if err := f.Truncate(whole); err != nil {
			return nil, fmt.Errorf("agora: discard an incomplete line: %w", err)
		}
	}
	// A previous Sync may have failed after the entire entry reached the
	// page cache. Even a retry that finds it and writes nothing needs a sync.
	if refund != nil {
		err = m.write(change{Volumes: []storage.Counted{*refund}})
	} else {
		err = f.Sync()
	}
	if err != nil {
		return nil, fmt.Errorf("agora: recover the journal: %w", err)
	}
	if err := fsyncDir(filepath.Dir(path)); err != nil {
		return nil, fmt.Errorf("agora: sync the journal directory: %w", err)
	}
	if existing {
		discardRewrites(f, lock)
	}
	return m, nil
}

// unusedReservation inspects the last complete change before applying it.
// A standalone increase precedes the row it pays for. At EOF that row never
// arrived. Restore the exact previous count, including any earlier charges
// awaiting Sweep. A compacted journal also ends in counts, but writes each
// only once. Directory account budgets are independent and never inferred.
func (r *rows) unusedReservation(c change) *storage.Counted {
	if len(c.Volumes) != 1 || c.Volumes[0].Account != "" ||
		len(c.Logs)+len(c.Entries)+len(c.Packages)+len(c.Handouts)+
			len(c.DropPackages)+len(c.DropHandouts)+len(c.DropVolumes) != 0 {
		return nil
	}
	v := c.Volumes[0]
	before, ok := r.volumes[storage.CountKey(v.Org, "")]
	if !ok {
		before = storage.Counted{Org: v.Org, Bytes: r.volume(v.Org)}
	}
	if v.Bytes <= before.Bytes {
		return nil
	}
	return &before
}

// Close lets go of the journal. Every write is on disk already.
func (m *MemoryStore) Close() error {
	m.maintenance.Lock()
	defer m.maintenance.Unlock()
	m.lockWrite()
	defer m.unlockWrite()
	if m.journal == nil {
		return nil
	}
	m.journal.broken = os.ErrClosed
	m.journal.cache = payloadCache{}
	m.journal.refs = nil
	m.journal.live = liveSize{}
	return errors.Join(m.journal.closeFile(), m.journal.lock.Close())
}

type journal struct {
	live  liveSize
	tail  *compactTail
	refs  payloadIndex
	cache payloadCache
	notes noteGroups
	path  string
	lock  *os.File
	file  interface {
		io.ReaderAt
		io.WriterAt
		io.Closer
		Sync() error
	}
	size int64
	// broken stops all writes, including rewrites, after Close or a failed
	// write. Reopen to establish which changes are on disk.
	broken error
}

func (j *journal) closeFile() error {
	if j.file == nil {
		return nil
	}
	err := j.file.Close()
	j.file = nil
	return err
}

// encodeChanges keeps one v0 JSON line per change, including the final LF.
func encodeChanges(changes []change) ([]byte, error) {
	var out bytes.Buffer
	enc := json.NewEncoder(&out)
	for _, c := range changes {
		if err := enc.Encode(c); err != nil {
			return nil, fmt.Errorf("agora: write a change: %w", err)
		}
	}
	return out.Bytes(), nil
}

func (m *MemoryStore) appendJournal(o *storage.Observer, changes []change) error {
	j := m.journal
	if j.broken != nil {
		return j.broken
	}
	data, err := encodeChanges(changes)
	if err != nil {
		return err
	}
	var feedback *syncFeedback
	if j.tail != nil && j.tail.pace != nil {
		feedback = j.tail.pace.feedback
		j.tail.pace.writing.Store(true)
		defer func(p *copyPacer) {
			if j.broken != nil {
				p.failed.Store(j.broken)
			}
			p.writing.Store(false)
		}(j.tail.pace)
	}
	n, err := j.file.WriteAt(data, j.size)
	if err == nil && n != len(data) {
		err = io.ErrShortWrite
	}
	if err == nil {
		// writer pins the descriptor and excludes every mutation until
		// publication. Readers can use the previous offsets and rows
		// while Sync flushes the invisible bytes beyond j.size.
		func() {
			m.mu.Unlock()
			defer m.mu.Lock()
			var start time.Time
			if feedback != nil || (o != nil && o.Sync != nil) {
				start = time.Now()
				if feedback != nil {
					feedback.begin(start)
				}
			}
			err = j.file.Sync()
			if !start.IsZero() {
				elapsed := time.Since(start)
				if feedback != nil {
					feedback.finish(elapsed)
				}
				if o != nil && o.Sync != nil {
					o.Sync(elapsed)
				}
			}
		}()
	}
	if err != nil {
		j.broken = fmt.Errorf("agora: append to the journal: %w", err)
		return j.broken
	}
	// Only a fully synced group may enter the compacted suffix.
	if j.tail != nil {
		j.tail.committed.Write(data)
	}
	// Do not publish offsets before the entire group has synced.
	for _, c := range changes {
		line, rest, _ := bytes.Cut(data, []byte{'\n'})
		ref := writtenRef(line, c)
		m.applyFile(c, j.size, ref, c.singleEntrySize(ref, len(line)), &j.live)
		j.size += int64(len(line)) + 1
		data = rest
	}
	return nil
}
