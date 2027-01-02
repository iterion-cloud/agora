package relay

import (
	"errors"
	"io"
	"sync/atomic"
	"time"
)

// CompactAtRate runs Compact with a positive target in MiB/s for the
// snapshot copy. The first MiB may be written immediately. Concurrent
// writes can slow it further. Catch-up and publication are never paced.
func (m *MemoryStore) CompactAtRate(mibPerSecond int) error {
	if mibPerSecond <= 0 {
		return errors.New("agora: compact rate must be positive")
	}
	return m.compact(newCopyPacer(mibPerSecond))
}

// One pacer per compaction. The live writer publishes its state via
// atomics. The copy observes it outside the store locks.
type copyPacer struct {
	writing  atomic.Bool
	failed   atomic.Value // first append error, if any
	feedback *syncFeedback
	flush    func() error // candidate only, assigned by compactInto
	period   time.Duration
	now      func() time.Time
	sleep    func(time.Duration)
}

func newCopyPacer(mibPerSecond int) *copyPacer {
	// Round up without multiplying a journal size by a duration.
	return &copyPacer{period: 1 + (time.Second-1)/time.Duration(mibPerSecond),
		now: time.Now, sleep: time.Sleep}
}

const copyBlock = 1 << 20

// Keep dirty candidate data bounded during adaptive copies. The next
// block triggers the barrier so an exact multiple ends with just the
// existing prefix Sync. The final partial block uses that same Sync.
const writebackBlocks = 8

type pacedWriter struct {
	out    io.Writer
	pace   *copyPacer
	start  time.Time
	left   int
	blocks int
}

func (p *copyPacer) writer(out io.Writer) io.Writer {
	if p == nil {
		return out
	}
	return &pacedWriter{out: out, pace: p, start: p.now(), left: copyBlock}
}

// Charge time already spent reading, encoding and writing the previous
// block. If a live append is in progress, yield at least once for 2 ms,
// within the same delay. Never poll for an idle disk or bank unused credit.
func (p *copyPacer) next(start time.Time) time.Time {
	now := p.now()
	if p.feedback != nil {
		p.period = p.feedback.adjust(now, p.period)
	}
	delay := p.period - now.Sub(start)
	if p.writing.Load() {
		delay = max(delay, 2*time.Millisecond)
	}
	if delay > 0 {
		p.sleep(delay)
		now = p.now()
	}
	return now
}

// bufio may bypass its own buffer for a large row. Split such writes too.
// Wait only if there really is another byte to copy.
func (w *pacedWriter) Write(data []byte) (int, error) {
	total := 0
	for len(data) > 0 {
		if w.left == 0 {
			if w.pace.flush != nil {
				w.blocks++
				if w.blocks == writebackBlocks {
					if err := w.pace.failed.Load(); err != nil {
						return total, err.(error)
					}
					if err := w.pace.flush(); err != nil {
						return total, err
					}
					w.blocks = 0
				}
			}
			// Charge the candidate Sync to the elapsed block time.
			w.start = w.pace.next(w.start)
			w.left = copyBlock
		}
		// Do not make Close wait for the rest of a slow copy when the
		// live journal is already broken and must be reopened.
		if err := w.pace.failed.Load(); err != nil {
			return total, err.(error)
		}
		size := min(len(data), w.left)
		n, err := w.out.Write(data[:size])
		total += n
		w.left -= n
		if err != nil {
			return total, err
		}
		if n != size {
			return total, io.ErrShortWrite
		}
		data = data[n:]
	}
	return total, nil
}
