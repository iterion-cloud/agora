package loadtest

import (
	"slices"
	"sync"
	"sync/atomic"
	"time"
)

// Report contains aggregate measurements only. Append and Read start at the
// scheduled arrival, so a busy writer cannot hide the time a job spent waiting.
type Report struct {
	Config           Config  `json:"workload"`
	Relays           int     `json:"relays"`
	Offered          int64   `json:"offered"`
	Expected         int64   `json:"offered_deliveries"`
	Dropped          int64   `json:"writer_queue_full"`
	Cancelled        int64   `json:"cancelled_before_append"`
	Late             int64   `json:"appended_after_cancellation"`
	Expired          bool    `json:"interrupted_or_timed_out"`
	PeakQueued       int     `json:"peak_queued"`
	Blocked          int64   `json:"writer_blocked"`
	BlockedUS        int64   `json:"writer_blocked_us"`
	PeakPending      int     `json:"sender_pending_peak"`
	PendingAtEnd     int     `json:"sender_pending_at_end"`
	PendingAtStop    int     `json:"sender_pending_at_stop"`
	Dispatch         Latency `json:"dispatch"`
	QueueWait        Latency `json:"queue_wait"`
	AppendCall       Latency `json:"append_call"`
	Conflicts        int64   `json:"append_conflicts"`
	FileSync         Latency `json:"file_sync"`
	FileSyncTotalUS  int64   `json:"file_sync_total_us"`
	FileGroups       int64   `json:"file_groups"`
	FileGroupNotes   int64   `json:"file_group_notes"`
	FileGroupMax     int64   `json:"file_group_max"`
	FileSharedGroups int64   `json:"file_shared_groups"`
	AfterWindow      int64   `json:"appended_after_window"`
	WriterDrainUS    int64   `json:"writer_drain_us"`
	Append           Latency `json:"append"`
	AppendMisses     int64   `json:"append_misses_500ms"`
	ExpectedReads    int64   `json:"expected_reads"`
	Read             Latency `json:"read"`
	ReadMisses       int64   `json:"read_misses_5s"`
	Backlog          int64   `json:"unread"`
	OldestMS         int64   `json:"oldest_unread_ms"`
	PayloadBytes     int64   `json:"read_payload_bytes"`
	WarmupFailures   int64   `json:"warmup_failures"`
	Failures         int64   `json:"append_failures"`
	Throttled        int64   `json:"rate_refusals"`
	ReaderErrors     int64   `json:"reader_errors"`
	Waits            int64   `json:"wait_calls"`
	Polls            int64   `json:"head_reads"`
	Pages            int64   `json:"page_reads"`
	Recovered        int64   `json:"paused_reader_backlog_processed"`
	CatchupMS        int64   `json:"last_catchup_ms"`
	SetupMS          int64   `json:"setup_ms"`
	TrialMS          int64   `json:"trial_ms"`
	DrainMS          int64   `json:"drain_ms"`
}

type Latency struct {
	Count int64 `json:"count"`
	P50   int64 `json:"p50_us"`
	P95   int64 `json:"p95_us"`
	P99   int64 `json:"p99_us"`
}

// Bound storage independently of delivery count. Round up to a microsecond
// below 1 ms, then to a millisecond, then to 100 ms beyond ten seconds.
type histogram struct {
	mu     sync.Mutex
	bins   map[int64]int64
	count  atomic.Int64
	onTime int64
}

func (h *histogram) add(t, target time.Duration) {
	unit := time.Microsecond
	if t > time.Millisecond {
		unit = time.Millisecond
	}
	if t > 10*time.Second {
		unit = 100 * time.Millisecond
	}
	us := ((t + unit - 1) / unit * unit).Microseconds()
	h.mu.Lock()
	if h.bins == nil {
		h.bins = make(map[int64]int64)
	}
	h.bins[us]++
	if t < target {
		h.onTime++
	}
	h.count.Add(1)
	h.mu.Unlock()
}

// Called after the writers and readers have joined.
func (h *histogram) summary() Latency {
	keys := make([]int64, 0, len(h.bins))
	for k := range h.bins {
		keys = append(keys, k)
	}
	slices.Sort(keys)
	n := h.count.Load()
	percentile := func(p int64) int64 {
		rank := (n*p + 99) / 100
		for _, k := range keys {
			rank -= h.bins[k]
			if rank <= 0 {
				return k
			}
		}
		return 0
	}
	return Latency{n, percentile(50), percentile(95), percentile(99)}
}
