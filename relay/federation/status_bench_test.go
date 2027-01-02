package federation

import (
	"context"
	"errors"
	"path/filepath"
	"slices"
	"sync"
	"testing"
	"time"
)

// BenchmarkStatusLatency measures end-to-end Read time, including the
// authority gate, one proof check and one combined live status check. The
// checks are synthetic. Each worker uses a separate durable channel.
func BenchmarkStatusLatency(b *testing.B) {
	for _, delay := range []time.Duration{0, 20 * time.Millisecond, 100 * time.Millisecond, 300 * time.Millisecond, 2100 * time.Millisecond} {
		b.Run(delay.String(), func(b *testing.B) { statusLatency(b, delay) })
	}
}

func statusLatency(b *testing.B, delay time.Duration) {
	type worker struct {
		channel                              *Channel
		access                               Access
		proofs, statuses, allowed, suspended int
	}
	ctx := b.Context()
	workers := make([]worker, min(4, b.N))
	latencies := make([]time.Duration, b.N)
	for i := range workers {
		w := &workers[i]
		cfg := fixture()
		verify := cfg.Verify
		cfg.Verify = func(ctx context.Context, q Check) error {
			if q.Action == "read" {
				w.proofs++
			}
			return verify(ctx, q)
		}
		cfg.Live = func(ctx context.Context, _ Event) error {
			if w.proofs == 0 { // Exclude setup and preload.
				return nil
			}
			w.statuses++
			timer := time.NewTimer(delay)
			defer timer.Stop()
			select {
			case <-timer.C:
				return nil
			case <-ctx.Done():
				return ctx.Err()
			}
		}
		w.channel = openChannel(b, filepath.Join(b.TempDir(), "channel"), cfg)
		w.access = join(b, w.channel, "i")
		_, err := w.channel.Append(ctx, w.access, note(1))
		check(b, err)
	}

	var group sync.WaitGroup
	b.ResetTimer()
	for i := range workers {
		group.Go(func() {
			w := &workers[i]
			for j := i; j < len(latencies); j += len(workers) {
				started := time.Now()
				page, err := w.channel.Read(ctx, w.access, 0)
				latencies[j] = time.Since(started)
				switch {
				case delay < checkDeadline && err == nil && len(page.Entries) == 1 && page.Last == 1:
					w.allowed++
				case delay > checkDeadline && errors.Is(err, ErrSuspended) && len(page.Entries) == 0 && page.Last == 0:
					w.suspended++
				default:
					b.Errorf("unexpected read result for delay %v: %v", delay, err)
					return
				}
			}
		})
	}
	group.Wait()
	b.StopTimer()
	proofs, statuses, allowed, suspended := 0, 0, 0, 0
	for _, w := range workers {
		proofs += w.proofs
		statuses += w.statuses
		allowed += w.allowed
		suspended += w.suspended
	}
	if proofs != b.N || statuses != b.N || allowed+suspended != b.N {
		b.Fatal("not all operations checked exactly once")
	}
	slices.Sort(latencies)
	b.ReportMetric(0, "ns/op") // Report individual latency, not parallel throughput.
	b.ReportMetric(float64(proofs)/float64(b.N), "proofs/op")
	b.ReportMetric(float64(statuses)/float64(b.N), "statuses/op")
	b.ReportMetric(float64(suspended)/float64(b.N), "suspended/op")
	for name, percent := range map[string]int{"p50-ms": 50, "p99-ms": 99} {
		rank := (percent*len(latencies) + 99) / 100
		b.ReportMetric(float64(latencies[rank-1])/float64(time.Millisecond), name)
	}
}
