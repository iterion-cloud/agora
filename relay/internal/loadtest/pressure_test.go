package loadtest

import (
	"context"
	"testing"
	"testing/synctest"
	"time"

	"github.com/iterion-cloud/agora/relay"
)

type stalledTail struct {
	relay.Store
	release time.Time
}

func (s stalledTail) Tail(ctx context.Context, log, request string) (relay.Head, *relay.Entry, error) {
	if !until(ctx, s.release) {
		return relay.Head{}, nil, ctx.Err()
	}
	return s.Store.Tail(ctx, log, request)
}

// Hold all writers across the first 126 arrivals. Both policies have room
// for exactly 24 jobs. Waiting can rescue the other 102 but never make them
// punctual retroactively.
func TestSameStallWithAndWithoutBackpressure(t *testing.T) {
	for _, wait := range []bool{false, true} {
		synctest.Test(t, func(t *testing.T) {
			c := small()
			c.Devices, c.Team, c.Rate, c.Bytes, c.Global = 100, 100, 100, 1024, 1
			c.Writers, c.Queue, c.Backpressure = 16, 8, wait
			store := stalledTail{relay.NewMemoryStore(), time.Now().Add(1255 * time.Millisecond)}
			r, err := Run(t.Context(), c, store)
			if r.Offered != 200 || r.PeakQueued != 8 || r.Cancelled != 0 || r.Failures != 0 ||
				r.Read.Count != 100*r.Append.Count || r.Backlog != 0 || r.ReaderErrors != 0 {
				t.Fatalf("unexpected accounting: %+v", r)
			}
			if !wait {
				if err == nil || r.Dropped != 102 || r.Append.Count != 98 || r.Blocked != 0 || r.AppendMisses != 126 {
					t.Fatalf("did not reproduce drops: %+v", r)
				}
			} else if err != nil || r.Dropped != 0 || r.PeakPending != 102 || r.Append.Count != 200 ||
				r.Blocked == 0 || r.BlockedUS < 1015000 || r.AppendMisses < 76 || r.PendingAtEnd != 0 {
				t.Fatalf("did not retain scheduled arrivals: %+v (%v)", r, err)
			}
		})
	}
}

func TestBackpressureKeepsScheduleAndDeliveries(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		c := small()
		c.Rate, c.Seconds, c.Queue, c.Drain, c.Backpressure = 5, 1, 1, 5, true
		r, err := Run(t.Context(), c, slowStore{relay.NewMemoryStore()})
		// Arrivals are still due at 0, 200, 400, 600 and 800 ms.
		// At one second three jobs have reached the sole worker or its slot.
		if err != nil || r.Offered != 5 || r.Append.Count != 5 || r.Dropped != 0 ||
			r.PeakQueued != 1 || r.Blocked != 3 || r.BlockedUS != 1400000 ||
			r.PeakPending != 2 || r.PendingAtEnd != 2 || r.PendingAtStop != 0 ||
			r.AfterWindow != 4 || r.WriterDrainUS != 2000000 || r.Append.P99 != 2200000 ||
			r.Dispatch.P99 != 400000 || r.AppendMisses != 5 || r.Read.Count != 25 || r.Backlog != 0 {
			t.Fatalf("sender hid work or changed its schedule: %+v (%v)", r, err)
		}
	})
}

func TestBackpressureTimeout(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		c := small()
		c.NoReaders, c.Backpressure, c.Queue, c.Seconds, c.Drain = true, true, 1, 1, 1
		r, err := Run(t.Context(), c, slowStore{relay.NewMemoryStore()})
		// At 2 s one job is queued and one is in flight. The remaining
		// five stay at the source. Finishing the active call takes 400 ms.
		if err == nil || !r.Expired || r.Offered != 10 || r.PendingAtEnd != 7 || r.PendingAtStop != 5 ||
			r.Cancelled != 6 || r.Dropped != 0 || r.Append.Count != 4 || r.Late != 1 ||
			r.Blocked != 4 || r.BlockedUS != 1800000 || r.AppendMisses != 10 {
			t.Fatalf("timeout lost the pending suffix: %+v (%v)", r, err)
		}
	})
}

func TestBackpressureCancelledDuringWarmup(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		ctx, cancel := context.WithCancel(t.Context())
		time.AfterFunc(350*time.Millisecond, cancel)
		c := small()
		c.Warmup, c.Queue, c.Backpressure = 1, 1, true
		r, err := Run(ctx, c, slowStore{relay.NewMemoryStore()})
		if err != context.Canceled || !r.Expired || r.Cancelled != r.Offered ||
			r.Blocked != 0 || r.Dropped != 0 || r.PendingAtStop != 0 || r.Dispatch.Count != 0 {
			t.Fatalf("warm-up leaked into the measured interval: %+v (%v)", r, err)
		}
	})
}

func TestPendingAtFractionalOffsets(t *testing.T) {
	c := small()
	c.Rate, c.Warmup = 7, 1
	start := time.Now()
	tr := trial{Config: c, start: start, end: start.Add(3 * time.Second)}
	for i, n := range c.schedule() {
		at := start.Add(n.offset)
		if tr.due(at) != max(0, i+1-c.Rate) || tr.due(at.Add(-time.Nanosecond)) != max(0, i-c.Rate) {
			t.Fatalf("wrong pending count at %v", n.offset)
		}
	}
}
