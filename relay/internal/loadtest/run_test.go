package loadtest

import (
	"context"
	"math"
	"path/filepath"
	"testing"
	"testing/synctest"
	"time"

	"github.com/iterion-cloud/agora/relay"
	"github.com/iterion-cloud/agora/relay/internal/storage"
)

func small() Config {
	return Config{Devices: 10, Team: 5, Rate: 10, Global: 10, Bytes: 64, Writers: 1, Seconds: 2, Drain: 3, Seed: 1}
}

func TestPlan(t *testing.T) {
	c := small()
	c.Devices, c.Team, c.Rate, c.Global, c.Seconds = 10000, 100, 100, 1, 1
	a, b := c.schedule(), c.schedule()
	var deliveries int64
	for i, n := range a {
		if n.author != b[i].author || n.log != b[i].log || n.offset != time.Duration(i)*10*time.Millisecond {
			t.Fatal("seed did not reproduce the same traffic")
		}
		if n.log > 0 && n.log != 1+n.author/c.Team {
			t.Fatal("wrong team")
		}
		deliveries += (&trial{Config: c}).audience(n)
	}
	if deliveries != 19900 {
		t.Fatalf("got %d deliveries", deliveries)
	}
}

func TestBounds(t *testing.T) {
	for _, change := range []func(*Config){
		func(c *Config) { c.Devices = 10001 },
		func(c *Config) { c.Team = 0 },
		func(c *Config) { c.Team = 3 },
		func(c *Config) { c.Global = 101 },
		func(c *Config) { c.Bytes = 7 },
		func(c *Config) { c.Writers = -1 },
		func(c *Config) { c.Queue = -1 },
		func(c *Config) { c.Queue = math.MaxInt },
		func(c *Config) { c.Stagger = true },
		func(c *Config) { c.NoReaders, c.Stagger, c.Warmup = true, true, 1 },
		func(c *Config) { c.NoReaders, c.Pause = true, 1 },
		func(c *Config) { c.Rate = math.MaxInt },
		func(c *Config) { c.Seconds = math.MaxInt },
		func(c *Config) { c.Pause = c.Seconds + 1 },
		func(c *Config) { c.Pause, c.Warmup = 1, 1 },
		func(c *Config) { c.Rate, c.Bytes = 100, relay.MaxEntryBytes },
		func(c *Config) { c.Devices, c.Team, c.Rate = 10000, 5000, 0 },
	} {
		c := small()
		change(&c)
		if c.validate() == nil {
			t.Fatalf("accepted %+v", c)
		}
	}
}

func TestLatency(t *testing.T) {
	var h histogram
	for i := 1; i <= 100; i++ {
		h.add(time.Duration(i)*time.Millisecond-time.Nanosecond, 50*time.Millisecond)
	}
	if h.summary() != (Latency{100, 50000, 95000, 99000}) || h.onTime != 50 {
		t.Fatal("wrong percentiles or deadline accounting")
	}
}

func TestTwoRelays(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		c := small()
		c.Pause = 1
		store := relay.NewMemoryStore()
		r, err := Run(t.Context(), c, store, store)
		if err != nil || r.Relays != 2 || r.Append.Count != 20 || r.Expected != 110 || r.Read.Count != 110 ||
			r.PayloadBytes != 110*64 || r.Recovered < 1 || r.Pages == 0 || r.Polls < 10 || r.ReadMisses != 0 {
			t.Fatalf("unexpected result %+v (%v)", r, err)
		}
	})
}

func TestWarmupAndIdle(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		c := small()
		c.Warmup, c.Global, c.Stagger = 1, 100, true
		for _, rate := range []int{0, 10} {
			c.Rate = rate
			r, err := Run(t.Context(), c, relay.NewMemoryStore())
			if err != nil || r.Offered != int64(rate*2) || r.Read.Count != int64(rate*20) || r.Polls < 10 ||
				r.Dispatch.Count != r.Offered || r.AppendCall.Count != r.Offered || r.QueueWait.Count != r.Offered ||
				r.FileSync.Count != 0 || r.FileSyncTotalUS != 0 || r.Recovered != 0 ||
				r.FileGroups != 0 || r.FileGroupNotes != 0 || r.FileGroupMax != 0 || r.FileSharedGroups != 0 {
				t.Fatalf("unexpected result %+v (%v)", r, err)
			}
		}
	})
}

type pollingStore struct {
	relay.Store
	first chan time.Time
}

func (s pollingStore) Heads(ctx context.Context, ids []string) (map[string]relay.Head, error) {
	if o := storage.Observation(ctx); o != nil && o.HeadRead != nil {
		select {
		case s.first <- time.Now():
		default:
		}
	}
	return s.Store.Heads(ctx, ids)
}

func TestStagger(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		c := small()
		c.Rate, c.Warmup, c.Stagger = 0, 1, true
		s := pollingStore{relay.NewMemoryStore(), make(chan time.Time, c.Devices)}
		start := time.Now()
		r, err := Run(t.Context(), c, s)
		if err != nil || len(s.first) != c.Devices || r.Polls < int64(c.Devices) {
			t.Fatalf("missing idle reader polls %+v (%v)", r, err)
		}
		for i := range c.Devices {
			if got := (<-s.first).Sub(start); got != time.Duration(i)*100*time.Millisecond {
				t.Fatalf("poll %d at %v", i, got)
			}
		}
	})
}

type slowStore struct{ relay.Store }

func (s slowStore) Insert(ctx context.Context, e relay.Entry) error {
	time.Sleep(600 * time.Millisecond)
	return s.Store.Insert(ctx, e)
}

func TestWriterOverload(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		c := small()
		r, err := Run(t.Context(), c, slowStore{relay.NewMemoryStore()})
		if err == nil || r.Dropped == 0 || r.PeakQueued != 2 || r.Append.Count+r.Dropped != r.Offered || r.AppendMisses != r.Offered ||
			r.Config.Queue != 2 || r.Dispatch.Count != r.Offered || r.QueueWait.Count != r.Append.Count || r.AppendCall.Count != r.Append.Count {
			t.Fatalf("overload not reported %+v (%v)", r, err)
		}
	})
}

func TestWriteStages(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		c := small()
		c.Rate, c.Seconds, c.Queue, c.NoReaders = 5, 1, 8, true
		r, err := Run(t.Context(), c, slowStore{relay.NewMemoryStore()})
		// Five arrivals 200 ms apart, served in 600 ms each. The last waits
		// 1600 ms and completes at 3 s, two seconds into drain.
		if err != nil || r.Config.Queue != 8 || r.Dispatch != (Latency{Count: 5}) ||
			r.QueueWait != (Latency{5, 800000, 1600000, 1600000}) ||
			r.AppendCall != (Latency{5, 600000, 600000, 600000}) || r.Append.P99 != 2200000 ||
			r.AfterWindow != 4 || r.WriterDrainUS != 2000000 || r.Late != 0 {
			t.Fatalf("unexpected stage durations %+v (%v)", r, err)
		}
		if r.Expected != 0 || r.ExpectedReads != 0 || r.Read.Count != 0 || r.Waits != 0 || r.Pages != 0 || r.Polls != 0 {
			t.Fatalf("write-only run included readers %+v", r)
		}
	})
}

// One writer loses the first attempt of every append. Its fourth append fails.
type retryStore struct {
	relay.Store
	calls int
}

func (s *retryStore) Insert(ctx context.Context, e relay.Entry) error {
	s.calls++
	if s.calls%2 == 1 {
		return relay.ErrTaken
	}
	if o := storage.Observation(ctx); o != nil && o.Sync != nil {
		o.Sync(2500 * time.Nanosecond)
	}
	if s.calls == 8 {
		return &relay.Refusal{Code: relay.CodeRateExceeded}
	}
	return s.Store.Insert(ctx, e)
}

func TestCountAttemptsAndFailures(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		c := small()
		c.Rate, c.Warmup, c.Seconds, c.Global = 2, 1, 1, 100
		r, err := Run(t.Context(), c, &retryStore{Store: relay.NewMemoryStore()})
		if err == nil || r.WarmupFailures != 0 || r.Offered != 2 || r.Conflicts != 2 ||
			r.QueueWait.Count != 2 || r.AppendCall.Count != 2 || r.Append.Count != 1 ||
			r.Failures != 1 || r.Throttled != 1 || r.AppendMisses != 1 || r.Cancelled != 0 ||
			r.FileSyncTotalUS != 5 || r.FileSync != (Latency{2, 3, 3, 3}) || r.FileGroups != 0 ||
			r.Expected != 20 || r.ExpectedReads != 10 || r.Read.Count != 10 || r.ReadMisses != 10 {
			t.Fatalf("attempts, failures or warm-up miscounted %+v (%v)", r, err)
		}
	})
}

// Simulate the observer events for groups [1,2], [3,4,5], [6], [7,8].
// The first four notes are scheduled during warm-up.
type groupedStore struct{ relay.Store }

func (s groupedStore) Insert(ctx context.Context, e relay.Entry) error {
	if err := s.Store.Insert(ctx, e); err != nil {
		return err
	}
	if o := storage.Observation(ctx); o != nil {
		if size := (map[int64]int{2: 2, 5: 3, 6: 1, 8: 2})[e.Number]; size != 0 {
			o.Sync(time.Millisecond)
			o.Group(size)
		}
	}
	return nil
}

func TestFileGroupsAcrossWarmup(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		c := small()
		c.Rate, c.Warmup, c.Seconds, c.Global = 4, 1, 1, 100
		r, err := Run(t.Context(), c, groupedStore{relay.NewMemoryStore()})
		if err != nil || r.Append.Count != 4 || r.FileSync.Count != 3 || r.FileSyncTotalUS != 3000 ||
			r.FileGroups != 3 || r.FileGroupNotes != 6 || r.FileGroupMax != 3 || r.FileSharedGroups != 2 {
			t.Fatalf("mixed and singleton groups miscounted %+v (%v)", r, err)
		}
	})
}

func TestFileSyncCount(t *testing.T) {
	s, err := relay.OpenFile(filepath.Join(t.TempDir(), "journal"))
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	synctest.Test(t, func(t *testing.T) {
		c := small()
		c.Devices, c.Team, c.Rate, c.Warmup, c.Seconds = 1, 1, 2, 1, 1
		r, err := Run(t.Context(), c, s)
		if err != nil || r.FileSync.Count != 2 || r.Append.Count != 2 || r.Read.Count != 2 ||
			r.FileGroups != 2 || r.FileGroupNotes != 2 || r.FileGroupMax != 1 || r.FileSharedGroups != 0 {
			t.Fatalf("expected one singleton group per measured note with one writer %+v (%v)", r, err)
		}
	})
}

func TestCancelledArrivalsAreNotOverload(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		ctx, cancel := context.WithCancel(t.Context())
		time.AfterFunc(150*time.Millisecond, cancel)
		r, err := Run(ctx, small(), slowStore{relay.NewMemoryStore()})
		if err == nil || !r.Expired || r.Dropped != 0 || r.Cancelled != 19 || r.Late != 1 || r.Append.Count != 1 ||
			r.Dispatch.Count != 2 || r.QueueWait.Count != 1 || r.AppendCall.Count != 1 || r.AfterWindow != 0 {
			t.Fatalf("unexpected result %+v (%v)", r, err)
		}
	})
}

type staleStore struct{ relay.Store }

func (s staleStore) Heads(context.Context, []string) (map[string]relay.Head, error) {
	return nil, nil
}

func TestLostReads(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		r, err := Run(t.Context(), small(), staleStore{relay.NewMemoryStore()})
		if err == nil || r.Backlog != 110 || r.OldestMS < 5000 || r.Read.Count != 0 || r.ReadMisses != r.Expected {
			t.Fatalf("missing deliveries went unnoticed %+v (%v)", r, err)
		}
	})
}
