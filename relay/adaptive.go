package relay

import (
	"sync/atomic"
	"time"
)

// The active writer publishes just the current Sync and a sticky signal.
// The copy goroutine alone changes the budget at MiB boundaries. No queue,
// timers or shared lock on the foreground path.
type syncFeedback struct {
	epoch        time.Time
	target, base time.Duration
	since        atomic.Int64 // monotonic nanoseconds since epoch + 1, or zero when idle
	slow         atomic.Bool
	lastStep     time.Time // copy goroutine only
}

func newAdaptivePacer(rate int, target time.Duration) *copyPacer {
	p := newCopyPacer(rate)
	p.feedback = &syncFeedback{epoch: time.Now(), target: target, base: p.period}
	return p
}

func (f *syncFeedback) begin(now time.Time) {
	f.since.Store(now.Sub(f.epoch).Nanoseconds() + 1)
}

func (f *syncFeedback) finish(elapsed time.Duration) {
	if elapsed >= f.target {
		f.slow.Store(true)
	}
	f.since.Store(0)
}

// Halve the nominal rate on a slow Sync, including one still in progress.
// Recover one eighth of the extra time per block every quiet quarter second.
// Take at most one step per observation, even after a stalled copy.
func (f *syncFeedback) adjust(now time.Time, period time.Duration) time.Duration {
	start := f.since.Load()
	if f.slow.Swap(false) || (start != 0 && now.Sub(f.epoch)-time.Duration(start-1) >= f.target) {
		f.lastStep = now
		return 2 * f.base
	}
	if period > f.base && now.Sub(f.lastStep) >= 250*time.Millisecond {
		f.lastStep = now
		return max(f.base, period-(1+(f.base-1)/8))
	}
	return period
}
