package relay

import (
	"encoding/base64"
	"encoding/json"
	"errors"
	"time"
)

// CompactPolicy controls an optional file rewrite. At least one threshold
// must be positive. Both apply when set. RateMiB is the snapshot copy budget
// in MiB/s, or zero to copy without a limit. A positive SyncTarget requires
// RateMiB and slows the copy when active journal Syncs take at least that
// long. Zero keeps a fixed budget. The target is not a latency guarantee.
type CompactPolicy struct {
	MinBytes   int64
	MinPercent int
	RateMiB    int
	SyncTarget time.Duration
}

// CompactResult describes the committed prefix at the decision point.
// ReclaimableBytes estimates the file length saved, not file system blocks
// or data that a future retention pass might drop. Compacted is true only
// after successful publication and reopening.
type CompactResult struct {
	JournalBytes     int64
	ReclaimableBytes int64
	Compacted        bool
}

// CompactIf evaluates the policy under the maintenance and store locks.
// Skipping a rewrite leaves all pending retention work for Sweep.
func (m *MemoryStore) CompactIf(policy CompactPolicy) (CompactResult, error) {
	if policy.MinBytes < 0 || policy.MinPercent < 0 || policy.MinPercent > 100 ||
		(policy.MinBytes == 0 && policy.MinPercent == 0) || policy.RateMiB < 0 ||
		policy.SyncTarget < 0 || (policy.SyncTarget > 0 && policy.RateMiB == 0) {
		return CompactResult{}, errors.New("agora: invalid compaction policy")
	}
	var pace *copyPacer
	if policy.SyncTarget > 0 {
		pace = newAdaptivePacer(policy.RateMiB, policy.SyncTarget)
	} else if policy.RateMiB > 0 {
		pace = newCopyPacer(policy.RateMiB)
	}
	return m.runCompact(pace, &policy)
}

func (p CompactPolicy) accepts(r CompactResult) bool {
	// Round up and split before multiplying so even MaxInt64 is safe.
	size, pct := r.JournalBytes, int64(p.MinPercent)
	need := size/100*pct + (size%100*pct+99)/100
	return r.ReclaimableBytes > 0 && r.ReclaimableBytes >= max(need, p.MinBytes)
}

// liveSize counts the canonical v0 lines a rewrite would emit.
// Ordinary entries need no additional index. A legacy whole-line
// reference can cover several payloads. Keep their individual row
// sizes for later replacements.
type liveSize struct {
	bytes  int64
	legacy wholeLineSizes
}

type wholeLineSizes map[*Body]int64

func (sizes *wholeLineSizes) remember(b *Body, n int64) {
	if *sizes == nil {
		*sizes = make(wholeLineSizes)
	}
	(*sizes)[b] = n
}

// The journal's change types have only JSON primitives, slices and structs.
// Count exactly one line, including the LF emitted by Encoder.Encode.
func lineSize(c change) int64 {
	data, err := json.Marshal(c)
	if err != nil {
		panic(err)
	}
	return int64(len(data)) + 1
}

// Only the checked single-entry form can reuse the incoming length.
// Other changes may combine several kinds of rows or use different JSON.
func (c change) singleEntrySize(ref payloadRef, n int) int64 {
	if len(c.Entries) != 1 {
		return 0
	}
	if ref.entry < 0 && len(c.Logs)+len(c.Packages)+len(c.Handouts)+len(c.Volumes)+
		len(c.DropPackages)+len(c.DropHandouts)+len(c.DropVolumes) == 0 {
		return int64(n) + 1
	}
	return entryLineSize(c.Entries[0], ref)
}

// On the direct path the decoder has elided the payload. On the fallback
// path the whole line can span multiple entries. Never trust Body.Size to
// infer the encoded length or encode a large payload just to measure it.
func entryLineSize(e Entry, ref payloadRef) int64 {
	var width int
	if ref.entry < 0 || (e.Body != nil && e.Body.Payload != nil) {
		b := *e.Body
		width = ref.length
		if ref.entry >= 0 {
			width = base64.StdEncoding.EncodedLen(len(b.Payload))
		}
		b.Payload = []byte{}
		e.Body = &b
	}
	return lineSize(change{Entries: []Entry{e}}) + int64(width)
}

func (j *journal) removeEntrySize(e Entry) {
	if n, ok := j.live.legacy[e.Body]; ok {
		delete(j.live.legacy, e.Body)
		j.live.bytes -= n
		return
	}
	ref, found := j.refs[e.Body]
	if !found && j.tail != nil {
		ref = j.tail.refs[e.Body]
	}
	j.live.bytes -= entryLineSize(e, ref)
}

// Replay can skip repeated measurements of superseded access lists
// and reservations. Count just the survivors after the last complete line.
func (r *rows) metadataSize() int64 {
	var n int64
	for _, l := range r.logs {
		n += lineSize(logLine(l))
	}
	for _, p := range r.packages {
		n += lineSize(packageLine(p))
	}
	for _, h := range r.handouts {
		n += lineSize(handoutLine(h))
	}
	for _, v := range r.volumes {
		n += lineSize(volumeLine(v))
	}
	return n
}
