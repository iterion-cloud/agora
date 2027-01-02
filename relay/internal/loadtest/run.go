package loadtest

import (
	"context"
	"encoding/binary"
	"errors"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/iterion-cloud/agora/relay"
	"github.com/iterion-cloud/agora/relay/internal/storage"
)

type job struct {
	index   int
	offered time.Time
}

type trial struct {
	Config
	devices                                     []relay.Caller
	logs                                        []string
	servers                                     []*relay.Relay
	readers, writers                            []int
	notes                                       []note
	results                                     []result
	start, end                                  time.Time
	writes, reads                               histogram
	dispatch, queueWait, calls, syncs           histogram
	conflicts, syncNS, afterWindow              atomic.Int64
	expected, failed, throttled, warmupFailures atomic.Int64
	late                                        atomic.Int64
	waits, polls, pages, readerErrors           atomic.Int64
}

// A read can race the writer's reply. Both must identify the same position.
type result struct {
	number   atomic.Uint64
	read     atomic.Int64
	accepted bool // set once by the writer, inspected after all workers join
}

func (r *result) matches(number uint64) bool {
	if r.number.Load() == 0 {
		r.number.CompareAndSwap(0, number)
	}
	return number != 0 && r.number.Load() == number
}

func (t *trial) audience(n note) int64 {
	if t.NoReaders {
		return 0
	}
	if n.log == 0 {
		return int64(t.Devices)
	}
	return int64(t.Team)
}

func (t *trial) write(ctx context.Context, i int) {
	n := t.notes[i]
	// The relay treats both the claimed digest and the payload as opaque.
	body := make([]byte, t.Bytes)
	binary.BigEndian.PutUint64(body, uint64(i))
	a := relay.Append{Kind: relay.KindNote, Request: n.request, Payload: body, Cites: relay.Position{Digest: strings.Repeat("0", 96)}}
	r := t.servers[t.writers[i]]
	begin := time.Now()
	reply, err := r.Append(ctx, t.devices[n.author], t.logs[n.log], func() (relay.Append, error) { return a, nil })
	end := time.Now()
	if err == nil && !t.results[i].matches(reply.Number) {
		err = errors.New("inconsistent position")
	}
	if i < t.Warmup*t.Rate {
		if err != nil {
			t.warmupFailures.Add(1)
		}
		return
	}
	t.calls.add(end.Sub(begin), 0)
	if err != nil {
		t.failed.Add(1)
		var refusal *relay.Refusal
		if errors.As(err, &refusal) && refusal.Code == relay.CodeRateExceeded {
			t.throttled.Add(1)
		}
		return
	}
	t.expected.Add(t.audience(n))
	t.results[i].accepted = true
	if ctx.Err() != nil {
		t.late.Add(1)
	}
	if !end.Before(t.end) {
		t.afterWindow.Add(1)
	}
	t.writes.add(end.Sub(t.start.Add(n.offset)), 500*time.Millisecond)
}

type recovery struct {
	count int64
	last  time.Duration
}

func (t *trial) read(ctx context.Context, i int, recovered *recovery) error {
	r := t.servers[t.readers[i]]
	device := t.devices[i]
	after := map[string]uint64{t.logs[0]: 0, t.logs[1+i/t.Team]: 0}
	var pause time.Duration
	if t.Stagger {
		pause = time.Duration(i) * time.Second / time.Duration(t.Devices)
	} else if i%10 == 0 && t.Pause > 0 {
		pause = time.Duration(t.Pause) * time.Second
	}
	if !until(ctx, t.start.Add(pause)) {
		return ctx.Err()
	}
	for ctx.Err() == nil {
		t.waits.Add(1)
		ready, err := r.Wait(ctx, device, relay.Wait{After: after}, nil)
		if err != nil {
			return err
		}
		if len(ready.Unavailable) != 0 {
			return errors.New("access lost")
		}
		for log, head := range ready.Logs {
			current, ok := after[log]
			if !ok || head <= current {
				return errors.New("unexpected head")
			}
			// Drain through the advertised position, even across a page boundary.
			for after[log] < head && ctx.Err() == nil {
				t.pages.Add(1)
				page, err := r.Read(ctx, device, log, "after="+strconv.FormatUint(after[log], 10))
				if err != nil {
					return err
				}
				if len(page.Entries) == 0 || page.Last < head {
					return errors.New("missing page")
				}
				now := time.Since(t.start)
				for _, e := range page.Entries {
					if e.Number != after[log]+1 || e.Number > page.Last || e.Emptied || len(e.Payload) != t.Bytes {
						return errors.New("bad entry")
					}
					index := binary.BigEndian.Uint64(e.Payload)
					if index >= uint64(len(t.notes)) {
						return errors.New("unknown note")
					}
					n := t.notes[index]
					if e.Request != n.request || t.logs[n.log] != log || e.Device != t.devices[n.author].Device || !t.results[index].matches(e.Number) {
						return errors.New("wrong note")
					}
					after[log] = e.Number
					if index >= uint64(t.Warmup*t.Rate) {
						t.results[index].read.Add(1)
						t.reads.add(now-n.offset, 5*time.Second)
						if n.offset < pause {
							recovered.count++
							recovered.last = now - pause
						}
					}
				}
			}
		}
	}
	return ctx.Err()
}

func until(ctx context.Context, at time.Time) bool {
	if delay := time.Until(at); delay > 0 {
		select {
		case <-time.After(delay):
		case <-ctx.Done():
			return false
		}
	}
	return ctx.Err() == nil
}

// Pending work is the due part of the original finite schedule. Only one
// offer can be blocked at the sender. Keep the same request, deadline and
// reader expectations when a writer slot becomes available. Do not copy
// postponed payloads or create a goroutine per arrival.
func (t *trial) dispatchJobs(ctx context.Context, jobs chan<- job, report *Report) {
	first := t.Warmup * t.Rate
	admitted, beforeEnd := 0, 0
dispatch:
	for i, n := range t.notes {
		at := t.start.Add(n.offset)
		if !until(ctx, at) {
			break
		}
		offered := time.Now()
		if i >= first {
			t.dispatch.add(offered.Sub(at), 0)
		}
		j := job{i, offered}
		select {
		case jobs <- j:
			report.PeakQueued = max(report.PeakQueued, len(jobs))
		default:
			report.PeakQueued = cap(jobs)
			if !t.Backpressure {
				if i < first {
					t.warmupFailures.Add(1)
				} else {
					report.Dropped++
				}
				continue
			}
			// A cancelled send leaves this offer at the source. When
			// the send wins, the writer owns it even during cancellation.
			sent := false
			select {
			case jobs <- j:
				sent = true
			case <-ctx.Done():
			}
			if i >= first {
				now := time.Now()
				report.Blocked++
				report.BlockedUS += now.Sub(offered).Microseconds()
				report.PeakPending = max(report.PeakPending, t.due(now)-admitted)
			}
			if !sent {
				break dispatch
			}
		}
		if t.Backpressure && i >= first {
			now := time.Now()
			admitted++
			report.PeakPending = max(report.PeakPending, t.due(now)-admitted)
			if now.Before(t.end) {
				beforeEnd++
			}
		}
	}
	if t.Backpressure {
		due := t.due(time.Now())
		report.PendingAtEnd = due - beforeEnd
		report.PendingAtStop = due - admitted
		report.PeakPending = max(report.PeakPending, report.PendingAtStop)
	}
}

func (t *trial) due(now time.Time) int {
	if !now.Before(t.end) {
		return t.Seconds * t.Rate
	}
	// schedule rounds an arrival time down to whole nanoseconds.
	elapsed := now.Sub(t.start).Nanoseconds() + 1
	count := (elapsed*int64(t.Rate) + int64(time.Second) - 1) / int64(time.Second)
	return min(t.Seconds*t.Rate, max(0, int(count)-t.Warmup*t.Rate))
}

// Run needs fresh stores over the same disposable database. Each store gets
// a separate relay. A failed trial still returns its aggregate counts.
func Run(parent context.Context, c Config, stores ...relay.Store) (Report, error) {
	if err := c.validate(); err != nil {
		return Report{}, err
	}
	if len(stores) == 0 {
		return Report{}, errors.New("no stores supplied")
	}
	if c.Queue == 0 {
		c.Queue = 2 * c.Writers
	}
	setup := time.Now()
	p := people(c.Devices)
	t := trial{Config: c, devices: p.devices, notes: c.schedule()}
	t.results = make([]result, len(t.notes))
	if !c.NoReaders {
		t.readers = c.routes(c.Devices, len(stores), 1)
	}
	t.writers = c.routes(len(t.notes), len(stores), 2)
	limits := relay.Limits{EntryBytes: relay.MaxEntryBytes, Wait: 30 * time.Second, WaitsPerDevice: 1, OrganisationBytes: 2 << 30, RetentionDays: 1}
	for _, store := range stores {
		t.servers = append(t.servers, relay.NewRelay(store, p, limits))
	}
	logs, err := makeLogs(parent, t.servers[0], p.devices, c.Team)
	if err != nil {
		return Report{}, errors.New("could not create disposable logs")
	}
	t.logs = logs
	report := Report{Config: c, Relays: len(stores), Offered: int64(c.Seconds * c.Rate)}
	for _, n := range t.notes[c.Warmup*c.Rate:] {
		report.Expected += t.audience(n)
	}

	var readers, writers sync.WaitGroup
	ctx, stop := context.WithCancel(parent)
	defer stop()
	// Pass each store through unchanged. A wrapper can hide its local write path.
	readCtx := storage.WithObserver(ctx, &storage.Observer{
		HeadRead: func() { t.polls.Add(1) },
	})
	var groups sync.Mutex
	writeCtx := storage.WithObserver(ctx, &storage.Observer{
		Conflict: func() { t.conflicts.Add(1) },
		Sync: func(d time.Duration) {
			t.syncNS.Add(int64(d))
			t.syncs.add(d, 0)
		},
		Group: func(notes int) {
			groups.Lock()
			report.FileGroups++
			report.FileGroupNotes += int64(notes)
			report.FileGroupMax = max(report.FileGroupMax, int64(notes))
			if notes > 1 {
				report.FileSharedGroups++
			}
			groups.Unlock()
		},
	})
	start := make(chan struct{})
	recovered := make([]recovery, len(t.readers))
	for i := range t.readers {
		readers.Go(func() {
			<-start
			if err := t.read(readCtx, i, &recovered[i]); err != nil && ctx.Err() == nil {
				t.readerErrors.Add(1)
			}
		})
	}
	jobs := make(chan job, c.Queue)
	for range c.Writers {
		writers.Go(func() {
			for j := range jobs {
				if ctx.Err() != nil {
					return
				}
				if j.index < c.Warmup*c.Rate {
					t.write(ctx, j.index)
				} else {
					t.queueWait.add(time.Since(j.offered), 0)
					t.write(writeCtx, j.index)
				}
			}
		})
	}
	t.start = time.Now()
	report.SetupMS = t.start.Sub(setup).Milliseconds()
	t.end = t.start.Add(time.Duration(c.Seconds+c.Warmup) * time.Second)
	timeout := time.AfterFunc(time.Until(t.end.Add(time.Duration(c.Drain)*time.Second)), stop)
	defer timeout.Stop()
	close(start)
	t.dispatchJobs(ctx, jobs, &report)
	close(jobs)
	writers.Wait()
	report.WriterDrainUS = max(0, time.Since(t.end).Microseconds())
	until(ctx, t.end)
	// Once all writes have returned the expected audience is fixed.
	for ctx.Err() == nil && t.reads.count.Load() < t.expected.Load() {
		until(ctx, time.Now().Add(5*time.Millisecond))
	}
	report.Expired = ctx.Err() != nil
	stop()
	readers.Wait()
	report.DrainMS = max(0, time.Since(t.end).Milliseconds())
	report.TrialMS = time.Since(t.start).Milliseconds()
	for _, r := range recovered {
		report.Recovered += r.count
		report.CatchupMS = max(report.CatchupMS, r.last.Milliseconds())
	}
	report.WarmupFailures = t.warmupFailures.Load()
	report.Failures = t.failed.Load()
	report.Throttled = t.throttled.Load()
	report.ReaderErrors = t.readerErrors.Load()
	report.Dispatch = t.dispatch.summary()
	report.QueueWait = t.queueWait.summary()
	report.AppendCall = t.calls.summary()
	report.Conflicts = t.conflicts.Load()
	report.FileSync = t.syncs.summary()
	report.FileSyncTotalUS = time.Duration(t.syncNS.Load()).Microseconds()
	report.AfterWindow = t.afterWindow.Load()
	report.Append = t.writes.summary()
	report.Cancelled = report.Offered - report.Dropped - report.Failures - report.Append.Count
	report.Late = t.late.Load()
	report.AppendMisses = report.Offered - t.writes.onTime
	report.Read = t.reads.summary()
	report.ReadMisses = report.Expected - t.reads.onTime
	report.ExpectedReads = t.expected.Load()
	for i, n := range t.notes {
		if t.results[i].accepted {
			missing := t.audience(n) - t.results[i].read.Load()
			if missing > 0 {
				report.Backlog += missing
				report.OldestMS = max(report.OldestMS, time.Since(t.start.Add(n.offset)).Milliseconds())
			}
		}
	}
	report.PayloadBytes = report.Read.Count * int64(c.Bytes)
	report.Waits = t.waits.Load()
	report.Pages = t.pages.Load()
	report.Polls = t.polls.Load()
	if parent.Err() != nil {
		return report, parent.Err()
	}
	if report.Expired || report.WarmupFailures != 0 || report.Append.Count != report.Offered ||
		report.ReaderErrors != 0 || report.Backlog != 0 || report.Read.Count != report.Expected {
		return report, errors.New("incomplete trial")
	}
	return report, nil
}
