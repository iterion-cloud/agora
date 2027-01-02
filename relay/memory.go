package relay

import (
	"cmp"
	"context"
	"maps"
	"slices"
	"sync"

	"github.com/iterion-cloud/agora/relay/internal/storage"
)

// MemoryStore keeps the rows in one process. OpenFile gives
// it a journal.
type MemoryStore struct {
	// Lock order: maintenance (rewrite/close only), writer, mu.
	// writer serializes validation through publication. Readers take
	// only mu to see committed rows and use the payload cache.
	maintenance sync.Mutex
	writer      sync.Mutex
	mu          sync.Mutex
	rows
	// journal makes a change durable before it is applied, nil for none.
	journal *journal
}

type rows struct {
	logs     map[string]Log
	entries  map[string][]Entry        // by log, in order: the number n is at n-1
	requests map[string]map[string]int // log, then request, to index in entries
	packages map[string]Package
	handouts map[string]Handout
	volumes  map[string]storage.Counted // by storage.CountKey
	// A sweep must still purge retired data from disk after a removal or
	// replacement. Replaying a journal reconstructs this flag. Superseded
	// byte counts alone can wait for an explicit compaction.
	retired bool
}

func newRows() rows {
	return rows{
		logs:     map[string]Log{},
		entries:  map[string][]Entry{},
		requests: map[string]map[string]int{},
		packages: map[string]Package{},
		handouts: map[string]Handout{},
		volumes:  map[string]storage.Counted{},
	}
}

func NewMemoryStore() *MemoryStore { return &MemoryStore{rows: newRows()} }

// change is one atomic write: the rows it puts and those it drops.
type change struct {
	Logs         []Log             `json:"logs,omitempty"`
	Entries      []Entry           `json:"entries,omitempty"`
	Packages     []Package         `json:"packages,omitempty"`
	Handouts     []Handout         `json:"handouts,omitempty"`
	Volumes      []storage.Counted `json:"volumes,omitempty"`
	DropPackages []string          `json:"drop_packages,omitempty"`
	DropHandouts []string          `json:"drop_handouts,omitempty"`
	DropVolumes  []string          `json:"drop_volumes,omitempty"`
}

func (r *rows) apply(c change) {
	r.applyRows(c, nil)
}

func (r *rows) applyRows(c change, live *liveSize) {
	for _, l := range c.Logs {
		if setRow(r.logs, l.ID, &l, live, logLine) {
			r.retired = true
		}
	}
	for _, e := range c.Entries {
		r.putEntry(e)
	}
	if len(c.DropPackages)+len(c.DropHandouts)+len(c.DropVolumes) != 0 {
		r.retired = true
	}
	for _, id := range c.DropPackages {
		setRow(r.packages, id, nil, live, packageLine)
	}
	for _, id := range c.DropHandouts {
		setRow(r.handouts, id, nil, live, handoutLine)
	}
	for _, id := range c.DropVolumes {
		setRow(r.volumes, id, nil, live, volumeLine)
	}
	for _, p := range c.Packages {
		if setRow(r.packages, p.ID, &p, live, packageLine) {
			r.retired = true
		}
	}
	for _, h := range c.Handouts {
		if setRow(r.handouts, h.Request, &h, live, handoutLine) {
			r.retired = true
		}
	}
	for _, v := range c.Volumes {
		setRow(r.volumes, storage.CountKey(v.Org, v.Account), &v, live, volumeLine)
	}
}

// Account in application order, even when a single v0 change drops
// and restores a key or replaces the same row twice.
func setRow[T any](rows map[string]T, key string, next *T, live *liveSize, line func(T) change) bool {
	old, exists := rows[key]
	if live != nil {
		if exists {
			live.bytes -= lineSize(line(old))
		}
		if next != nil {
			live.bytes += lineSize(line(*next))
		}
	}
	if next == nil {
		delete(rows, key)
	} else {
		rows[key] = *next
	}
	return exists
}

// putEntry runs after commit and during journal replay. Keep positions only:
// appending can move the slice, and retention can replace the whole row.
func (r *rows) putEntry(e Entry) {
	entries, index := r.entries[e.Log], r.requests[e.Log]
	at := int(e.Number) - 1
	if at < len(entries) {
		r.retired = true
		delete(index, entries[at].Request)
		entries[at] = e
	} else {
		at = len(entries)
		r.entries[e.Log] = append(entries, e)
	}
	if e.Request == "" {
		if len(index) == 0 {
			delete(r.requests, e.Log)
		}
		return
	}
	if index == nil {
		index = make(map[string]int)
		r.requests[e.Log] = index
	}
	index[e.Request] = at
}

func (m *MemoryStore) lockWrite() {
	m.writer.Lock()
	m.mu.Lock()
}

func (m *MemoryStore) unlockWrite() {
	m.mu.Unlock()
	m.writer.Unlock()
}

// Unconditional write, including reservation repair during OpenFile.
func (m *MemoryStore) write(c change) error {
	m.lockWrite()
	defer m.unlockWrite()
	return m.commit(nil, c)
}

// commit makes the changes durable together, then visible. The caller holds
// writer and mu. A crash may leave a prefix of the changes in the v0 journal.
func (m *MemoryStore) commit(o *storage.Observer, changes ...change) error {
	if m.journal != nil {
		return m.appendJournal(o, changes)
	}
	for _, c := range changes {
		m.apply(c)
	}
	return nil
}

// A compaction snapshot can outlive the critical section. Own the
// mutable slices at store boundaries so a caller cannot change that view.
func copyLog(l Log) Log {
	l.Places = slices.Clone(l.Places)
	return l
}

func copyPackage(p Package) *Package {
	p.Bytes = slices.Clone(p.Bytes)
	return &p
}

// Create uses this lookup before reserving quota. Like retryTail for
// Append, it must see the outcome of an in-flight write before charging
// a retry that may already own the last available bytes.
func (m *MemoryStore) LogMadeBy(_ context.Context, org, request string) (Log, error) {
	m.lockWrite()
	defer m.unlockWrite()
	l, err := m.madeBy(org, request)
	return copyLog(l), err
}

func (m *MemoryStore) madeBy(org, request string) (Log, error) {
	for _, l := range m.logs {
		if l.Org == org && l.Request == request {
			return l, nil
		}
	}
	return Log{}, ErrNotFound
}

func (m *MemoryStore) CreateLog(_ context.Context, l Log) error {
	m.lockWrite()
	defer m.unlockWrite()
	if _, err := m.madeBy(l.Org, l.Request); err == nil {
		return ErrTaken
	}
	return m.commit(nil, change{Logs: []Log{copyLog(l)}})
}

func (m *MemoryStore) Directory(_ context.Context, l Log) (Log, error) {
	m.lockWrite()
	defer m.unlockWrite()
	for _, d := range m.logs {
		if d.Org == l.Org && d.Audience == AudienceDirectory {
			return copyLog(d), nil
		}
	}
	return l, m.commit(nil, change{Logs: []Log{copyLog(l)}})
}

// seenBy is l with account's place alone.
func seenBy(l Log, account string) Log {
	if l.Places == nil {
		return l
	}
	places := l.Places
	l.Places = []Place{}
	for _, p := range places {
		if p.Account == account {
			l.Places = append(l.Places, p)
		}
	}
	return l
}

func (m *MemoryStore) Logs(_ context.Context, org, account string, ids []string) (map[string]Log, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	out := map[string]Log{}
	for _, id := range ids {
		if l, ok := m.logs[id]; ok && l.Org == org {
			out[id] = seenBy(l, account)
		}
	}
	return out, nil
}

func (m *MemoryStore) ListLogs(_ context.Context, org, account string) ([]Log, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	var out []Log
	for _, l := range m.logs {
		if l.Org == org && l.Audience != AudienceDirectory {
			out = append(out, seenBy(l, account))
		}
	}
	slices.SortFunc(out, func(a, b Log) int { return cmp.Compare(a.ID, b.ID) })
	return out, nil
}

func (m *MemoryStore) Places(_ context.Context, log string) ([]Place, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	return slices.Clone(m.logs[log].Places), nil
}

func (m *MemoryStore) SwapPlace(_ context.Context, log string, before, after *Place, by *Holder) error {
	m.lockWrite()
	defer m.unlockWrite()
	l, ok := m.logs[log]
	if !ok {
		return ErrNotFound
	}
	subject := before
	if subject == nil {
		subject = after
	}
	places := slices.Clone(l.Places)
	of := func(account string) int {
		return slices.IndexFunc(places, func(p Place) bool { return p.Account == account })
	}
	differs := func(at int, want *Place) bool {
		if want == nil {
			return at >= 0
		}
		return at < 0 || places[at] != *want
	}
	at := of(subject.Account)
	switch {
	case differs(at, before), by != nil && differs(of(by.Account), by.Place):
		return ErrTaken
	case before == nil:
		places = append(places, *after)
	case after == nil:
		places = slices.Delete(places, at, at+1)
	default:
		places[at] = *after
	}
	l.Places = places
	return m.commit(nil, change{Logs: []Log{l}})
}

func (m *MemoryStore) head(log string) Head {
	entries := m.entries[log]
	if len(entries) == 0 {
		return Head{}
	}
	return entries[len(entries)-1].Head()
}

func (m *MemoryStore) Heads(_ context.Context, logs []string) (map[string]Head, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	out := map[string]Head{}
	for _, id := range logs {
		if len(m.entries[id]) > 0 {
			out[id] = m.head(id)
		}
	}
	return out, nil
}

// An Append routed through a Store wrapper still needs retryTail's
// ordering, but the wrapper is entitled to the full Tail result.
type appendLookup struct{}

func (m *MemoryStore) Tail(ctx context.Context, log, request string) (Head, *Entry, error) {
	if ctx.Value(appendLookup{}) != nil {
		m.writer.Lock()
		defer m.writer.Unlock()
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	entry := m.made(log, request)
	if err := m.materialize(entry); err != nil {
		return Head{}, nil, err
	}
	return m.head(log), entry, nil
}

func (m *MemoryStore) retryTail(_ context.Context, log, request string) (Head, *Entry, error) {
	m.lockWrite()
	defer m.unlockWrite()
	return m.head(log), m.made(log, request), nil
}

func (m *MemoryStore) made(log, request string) *Entry {
	at, ok := m.requests[log][request]
	if !ok {
		return nil
	}
	e := m.entries[log][at]
	return &e
}

func (m *MemoryStore) taken(e Entry) bool {
	return e.Number != int64(len(m.entries[e.Log]))+1 || m.made(e.Log, e.Request) != nil
}

func (m *MemoryStore) Insert(ctx context.Context, e Entry) error {
	m.lockWrite()
	defer m.unlockWrite()
	if m.taken(e) {
		return ErrTaken
	}
	return m.commit(storage.Observation(ctx), change{Entries: []Entry{e}})
}

// insertNote checks the position before the quota. Even at the ceiling a
// concurrent winner of the same request must be found on the next turn.
func (m *MemoryStore) insertNote(ctx context.Context, e Entry, limit int64) error {
	m.lockWrite()
	defer m.unlockWrite()
	if m.taken(e) {
		return ErrTaken
	}
	reservation, fits := m.reservation(e.Org, "", rowBytes+e.Body.Size, limit)
	if !fits {
		return ceiling(CodeVolumeExceeded, SettingOrganisationBytes, "the relay holds as much as it may here")
	}
	return m.commit(storage.Observation(ctx), reservation, change{Entries: []Entry{e}})
}

func (m *MemoryStore) Page(_ context.Context, log string, after int64, count int, bytes int64) ([]Entry, Head, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	head := m.head(log)
	p := EntryPage{Count: count, Bytes: bytes}
	for n := after; n < head.Last && p.Add(m.entries[log][n]); n++ {
	}
	for i := range p.Entries {
		if err := m.materialize(&p.Entries[i]); err != nil {
			return nil, Head{}, err
		}
	}
	return p.Entries, head, nil
}

// Publish uses this lookup for admission before reserving quota.
func (m *MemoryStore) KnownPackages(_ context.Context, ids []string, now int64) (map[string]bool, error) {
	m.lockWrite()
	defer m.unlockWrite()
	out := map[string]bool{}
	for _, id := range ids {
		if p, ok := m.packages[id]; ok && p.Expires > now {
			out[id] = true
		}
	}
	return out, nil
}

func (m *MemoryStore) AddPackage(_ context.Context, p Package, now int64) error {
	m.lockWrite()
	defer m.unlockWrite()
	if old, ok := m.packages[p.ID]; ok && old.Expires > now {
		return ErrTaken
	}
	var c change
	if p.LastResort {
		for _, old := range m.packages {
			if old.Device == p.Device && old.Current > 0 {
				p.Current = max(p.Current, old.Current)
				old.Current = 0
				c.Packages = append(c.Packages, old)
			}
		}
		p.Current++
	}
	p.Bytes = slices.Clone(p.Bytes)
	c.Packages = append(c.Packages, p)
	return m.commit(nil, c)
}

// left lists the ordinary packages of a device, oldest first.
func (m *MemoryStore) left(device, membership string, now int64) []Package {
	var out []Package
	for _, p := range m.packages {
		if p.Device == device && p.Membership == membership && p.Expires > now && !p.LastResort && p.TakenBy == "" {
			out = append(out, p)
		}
	}
	slices.SortFunc(out, func(a, b Package) int { return cmp.Compare(a.Order, b.Order) })
	return out
}

func (m *MemoryStore) lastResort(device, membership string, now int64) *Package {
	for _, p := range m.packages {
		if p.Device == device && p.Current > 0 && p.Membership == membership && p.Expires > now {
			return &p
		}
	}
	return nil
}

func (m *MemoryStore) PackageStock(_ context.Context, device, membership string, now int64) (int64, bool, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	return int64(len(m.left(device, membership, now))), m.lastResort(device, membership, now) != nil, nil
}

func (m *MemoryStore) HandedOut(_ context.Context, request string, now int64) (*Handout, *Package, error) {
	m.lockWrite()
	defer m.unlockWrite()
	h, ok := m.handouts[request]
	if !ok {
		return nil, nil, nil
	}
	if p, ok := m.packages[h.Package]; ok && h.Expires > now {
		return &h, copyPackage(p), nil
	}
	return nil, nil, m.commit(nil, change{DropHandouts: []string{request}})
}

func (m *MemoryStore) TakePackage(_ context.Context, device, membership, mark string, now int64) (*Package, error) {
	m.lockWrite()
	defer m.unlockWrite()
	for _, p := range m.packages {
		if p.TakenBy == mark && p.Expires > now {
			return copyPackage(p), nil
		}
	}
	left := m.left(device, membership, now)
	if len(left) == 0 {
		return nil, nil
	}
	p := left[0]
	p.TakenBy = mark
	return copyPackage(p), m.commit(nil, change{Packages: []Package{p}})
}

func (m *MemoryStore) LastResort(_ context.Context, device, membership string, now int64) (*Package, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	p := m.lastResort(device, membership, now)
	if p == nil {
		return nil, nil
	}
	return copyPackage(*p), nil
}

func (m *MemoryStore) RecordHandout(_ context.Context, h Handout) error {
	m.lockWrite()
	defer m.unlockWrite()
	if _, ok := m.handouts[h.Request]; ok {
		return ErrTaken
	}
	return m.commit(nil, change{Handouts: []Handout{h}})
}

func (m *MemoryStore) reservation(org, account string, bytes, limit int64) (change, bool) {
	v := m.volumes[storage.CountKey(org, account)]
	if v.Bytes > limit-bytes {
		return change{}, false
	}
	return change{Volumes: []storage.Counted{{Org: org, Account: account, Bytes: v.Bytes + bytes}}}, true
}

func (m *MemoryStore) Reserve(ctx context.Context, org, account string, bytes, limit int64) (bool, error) {
	m.lockWrite()
	defer m.unlockWrite()
	c, fits := m.reservation(org, account, bytes, limit)
	if !fits {
		return false, nil
	}
	return true, m.commit(storage.Observation(ctx), c)
}

func (m *MemoryStore) Release(ctx context.Context, org, account string, bytes int64) error {
	m.lockWrite()
	defer m.unlockWrite()
	v := m.volumes[storage.CountKey(org, account)]
	return m.commit(storage.Observation(ctx), change{Volumes: []storage.Counted{{Org: org, Account: account, Bytes: v.Bytes - bytes}}})
}

type cleanupKey struct{}

// WithAfterCommit lets a host defer MemoryStore identity cleanup until its
// account transaction commits. The host registers the callback for this
// attempt only, runs it after committing and discards it on rollback. The
// callback does not capture ctx. Without a hook cleanup runs immediately.
func WithAfterCommit(ctx context.Context, register func(func() error)) context.Context {
	return context.WithValue(ctx, cleanupKey{}, register)
}

func afterCommit(ctx context.Context, remove func() error) error {
	if register, _ := ctx.Value(cleanupKey{}).(func(func() error)); register != nil {
		register(remove)
		return nil
	}
	return remove()
}

// remove drops the packages and the places that match, and the directory
// volumes of an erased account.
func (m *MemoryStore) remove(places, packages func(org, account, device string) bool, erased string) error {
	m.lockWrite()
	defer m.unlockWrite()
	var c change
	for _, l := range m.logs {
		n := len(l.Places)
		l.Places = slices.DeleteFunc(slices.Clone(l.Places), func(p Place) bool { return places(l.Org, p.Account, "") })
		if len(l.Places) < n {
			c.Logs = append(c.Logs, l)
		}
	}
	for id, p := range m.packages {
		if packages(p.Org, p.Account, p.Device) {
			c.DropPackages = append(c.DropPackages, id)
		}
	}
	for id, v := range m.volumes {
		if erased != "" && v.Account == erased {
			c.DropVolumes = append(c.DropVolumes, id)
		}
	}
	return m.commit(nil, c)
}

func (m *MemoryStore) RemoveMember(ctx context.Context, org, account string) error {
	match := func(o, a, _ string) bool { return o == org && a == account }
	return afterCommit(ctx, func() error { return m.remove(match, match, "") })
}

func (m *MemoryStore) RemoveAccount(ctx context.Context, account string) error {
	match := func(_, a, _ string) bool { return a == account }
	return afterCommit(ctx, func() error { return m.remove(match, match, account) })
}

func (m *MemoryStore) RemovePackages(ctx context.Context, account, device string) error {
	none := func(_, _, _ string) bool { return false }
	match := func(_, a, d string) bool { return a == account && (device == "" || d == device) }
	return afterCommit(ctx, func() error { return m.remove(none, match, "") })
}

func (m *MemoryStore) Sweep(_ context.Context, cutoff, now int64) (int64, error) {
	m.maintenance.Lock()
	defer m.maintenance.Unlock()
	m.lockWrite()
	defer m.unlockWrite()
	if m.journal != nil && m.journal.broken != nil {
		return 0, m.journal.broken
	}
	next := newRows()
	// Retention changes bodies only. Logs and request positions stay put.
	next.logs = m.logs
	next.requests = m.requests
	var emptied int64
	for log, entries := range m.entries {
		cloned := false
		for i := range entries {
			if b := entries[i].Body; b != nil && b.Ages != 0 && b.Ages < cutoff {
				// Keep the published rows intact until the rewrite succeeds.
				if !cloned {
					entries = slices.Clone(entries)
					cloned = true
				}
				entries[i].Body = nil
				emptied++
			}
		}
		next.entries[log] = entries
	}
	for id, p := range m.packages {
		if p.Expires > now {
			next.packages[id] = p
		}
	}
	for id, h := range m.handouts {
		if _, ok := next.packages[h.Package]; ok {
			next.handouts[id] = h
		}
	}
	maps.Copy(next.volumes, m.volumes)
	for id, v := range next.volumes {
		if v.Account == "" {
			v.Bytes = next.volume(v.Org)
			next.volumes[id] = v
		}
	}
	if m.journal != nil {
		// A sweep also repairs counts and removes orphaned handouts.
		// Both filtered maps are subsets of the originals.
		if !m.retired && emptied == 0 && len(next.packages) == len(m.packages) &&
			len(next.handouts) == len(m.handouts) && maps.Equal(next.volumes, m.volumes) {
			return 0, nil
		}
		if err := m.rewrite(&next); err != nil {
			return 0, err
		}
	}
	m.rows = next
	return emptied, nil
}

// volume counts all that stays of an organisation.
func (r *rows) volume(org string) int64 {
	var n int64
	for _, l := range r.logs {
		if l.Org == org && l.Audience != AudienceDirectory {
			n += rowBytes
		}
	}
	for _, entries := range r.entries {
		for i := range entries {
			e := &entries[i]
			if e.Org != org {
				continue
			}
			n += rowBytes
			if e.Body != nil {
				n += e.Body.Size
			}
		}
	}
	for _, p := range r.packages {
		if p.Org == org {
			n += rowBytes + p.Size
		}
	}
	for _, h := range r.handouts {
		if h.Org == org {
			n += rowBytes
		}
	}
	return n
}
