package federation

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"errors"
	"os"
	"sync"
	"time"

	"github.com/iterion-cloud/agora/relay"
)

// Channel is the sole gate to both streams. No other listener or Store
// handle may mutate this journal. The gate orders checks, data commits,
// cutoff selection and durable freezes. Waiters sleep outside the gate.
type Channel struct {
	mu             sync.Mutex
	cfg            Config
	store          *relay.MemoryStore
	app            *relay.Relay
	history        []Evidence
	used           map[string]bool
	locals         map[string]bool
	records        int64
	pending        *Event
	expired        uint64 // Sequence of the last pending invitation observed expired.
	pairExpired    bool
	ended          bool // Unresolved freeze reached the host's closure deadline.
	failed, closed bool
	changed        chan struct{}
	waiting        map[string]bool
}

// Open creates or restores a dedicated, exclusively locked journal. The
// caller supplies a private path and pins the same two identities on reuse.
func Open(path string, cfg Config) (*Channel, error) {
	if !cfg.valid() || path == "" {
		return nil, ErrDenied
	}
	if cfg.Now == nil {
		cfg.Now = time.Now
	}
	store, err := relay.OpenFile(path)
	if err != nil {
		return nil, err
	}
	c := &Channel{cfg: cfg, store: store, used: map[string]bool{}, locals: map[string]bool{cfg.Owner.Device: true},
		changed: make(chan struct{}), waiting: map[string]bool{}}
	c.app = relay.NewRelay(store, participants{c}, relay.Limits{EntryBytes: relay.MaxEntryBytes, OrganisationBytes: 1 << 30})
	ctx := context.Background()
	if err = c.restore(ctx, path); err == nil {
		err = c.expire(ctx, c.now())
		// Keep supervision available across a signer outage. While a
		// durable freeze is pending, begin retries it before any work.
		if errors.Is(err, ErrSuspended) && c.pending != nil && !c.failed {
			err = nil
		}
	}
	if err != nil {
		return nil, errors.Join(err, store.Close())
	}
	return c, nil
}

// Close releases this process's handle. It does not grant, expire or
// withdraw membership. Pending waits return without further disclosure.
func (c *Channel) Close() error {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.closed {
		return os.ErrClosed
	}
	c.closed = true
	c.notify()
	return c.store.Close()
}

func (c *Channel) notify() {
	close(c.changed)
	c.changed = make(chan struct{})
}

func (c *Channel) available() error {
	if c.closed {
		return os.ErrClosed
	}
	if c.failed {
		return ErrSuspended
	}
	return nil
}

func (c *Channel) fault(err error) error {
	c.failed = true
	c.notify()
	return errors.Join(ErrSuspended, err)
}

func (c *Channel) last() Event {
	if n := len(c.history); n > 0 {
		return c.history[n-1].Event
	}
	return Event{}
}

// History is a trusted local management export. Verify access separately
// before disclosing the membership history. Returned bytes are owned by
// the caller. No partially signed transition is ever exported.
func (c *Channel) History(after uint64) ([]Evidence, error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if err := c.available(); err != nil {
		return nil, err
	}
	if c.pending != nil {
		return nil, ErrSuspended
	}
	if after > uint64(len(c.history)) {
		return nil, ErrDenied
	}
	result := make([]Evidence, 0, uint64(len(c.history))-after)
	for _, v := range c.history[after:] {
		result = append(result, v.clone())
	}
	return result, nil
}

func (c *Channel) now() int64 { return c.cfg.Now().Unix() }

// FreezeStatus is a local supervisor signal. It contains no identities.
// Escalate after one minute. End shared service permanently at 15 minutes.
type FreezeStatus struct {
	Frozen, Escalate, Ended bool
	Since                   int64
}

func (c *Channel) frozen() Event {
	if c.pending != nil {
		return *c.pending
	}
	if e := c.last(); e.Op == "withdraw" {
		return e
	}
	return Event{}
}

// FreezeStatus can be polled by a local supervisor even while the signer
// is unavailable. The same deadline is enforced on recovery and access.
func (c *Channel) FreezeStatus() (FreezeStatus, error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if err := c.available(); err != nil {
		return FreezeStatus{}, err
	}
	now := c.now()
	if err := c.expire(context.Background(), now); err != nil && !(errors.Is(err, ErrSuspended) && c.pending != nil && !c.failed) {
		return FreezeStatus{}, err
	}
	e := c.frozen()
	if e.Seq == 0 {
		return FreezeStatus{}, nil
	}
	return FreezeStatus{Frozen: true, Since: e.Time, Escalate: c.ended || now >= e.Time+60, Ended: c.ended}, nil
}

func (c *Channel) checkDeadline(now int64) error {
	if e := c.frozen(); e.Seq != 0 && !c.ended && now >= e.Time+900 {
		if err := c.record(context.Background(), record{Ended: e.Seq}); err != nil {
			return err
		}
		c.ended = true
		c.notify()
	}
	return nil
}

// Every decision goes through the same transition rules at issue time
// and at recovery. Only a withdrawal can move the application's cutoff.
func (c *Channel) transition(e Event) bool {
	l := c.last()
	if !e.valid() || e.Host != c.cfg.Host || e.Peer != c.cfg.Peer || e.Log != c.cfg.Log ||
		e.Expires > c.cfg.Expires || (!e.protective() && (c.ended || c.pairExpired || e.Time >= c.cfg.Expires)) ||
		e.Seq != l.Seq+1 || e.Time < l.Time || e.Cutoff < l.Cutoff {
		return false
	}
	previous := genesis
	if l.Seq > 0 {
		previous = l.Digest()
	}
	if e.Previous != previous {
		return false
	}
	if e.Op == "invite" {
		return (l.Seq == 0 || l.Op == "resume" || l.Op == "cancel" || (l.Op == "invite" && e.Time >= l.Expires)) &&
			!c.used[e.Invite] && !c.locals[e.Local] &&
			e.Epoch == l.Epoch && e.Cutoff == l.Cutoff && e.Time < e.Expires
	}
	want := l
	want.Previous, want.Seq, want.Time, want.Op = previous, l.Seq+1, e.Time, e.Op
	switch e.Op {
	case "accept":
		if l.Op != "invite" || e.Time >= l.Expires || c.expired == l.Seq {
			return false
		}
		want.Epoch++
	case "cancel":
		if l.Op != "invite" {
			return false
		}
	case "withdraw":
		if l.Op != "accept" {
			return false
		}
		want.Cutoff = e.Cutoff
	case "resume":
		if l.Op != "withdraw" || e.Time >= l.Time+900 {
			return false
		}
		want.Epoch++
	default:
		return false
	}
	return e == want
}

func (c *Channel) next(op string, now int64) Event {
	e := c.last()
	if e.Seq == 0 {
		e = Event{Profile: Profile, Host: c.cfg.Host, Peer: c.cfg.Peer, Log: c.cfg.Log, Previous: genesis}
	} else {
		e.Previous = e.Digest()
	}
	e.Seq++
	e.Time = now
	e.Op = op
	return e
}

func (c *Channel) verify(ctx context.Context, q Check) error {
	if len(q.Proof) == 0 || len(q.Proof) > maxProof {
		return ErrDenied
	}
	bounded, cancel := context.WithTimeout(ctx, checkDeadline)
	defer cancel()
	q.Proof = append([]byte(nil), q.Proof...)
	q.Note.Payload = append([]byte(nil), q.Note.Payload...)
	err := c.cfg.Verify(bounded, q)
	if bounded.Err() != nil || errors.Is(err, ErrSuspended) {
		return ErrSuspended
	}
	if err != nil {
		return ErrDenied
	}
	return nil
}

func (c *Channel) live(ctx context.Context, e Event) error {
	bounded, cancel := context.WithTimeout(ctx, checkDeadline)
	defer cancel()
	err := c.cfg.Live(bounded, e)
	if errors.Is(err, ErrWithdrawn) && (c.last().Op == "accept" || c.last().Op == "invite") {
		if _, err = c.freeze(context.WithoutCancel(ctx), max(c.now(), e.Time)); err != nil {
			return err
		}
		return ErrDenied
	}
	if err != nil || bounded.Err() != nil {
		return ErrSuspended
	}
	now := c.now()
	if now < e.Time || now > maxInteger {
		return ErrSuspended
	}
	if e.Op == "accept" && now >= e.Expires {
		if err := c.expire(ctx, now); err != nil {
			return err
		}
		return ErrDenied
	}
	return nil
}

func (c *Channel) begin(ctx context.Context) (int64, error) {
	if err := c.available(); err != nil {
		return 0, err
	}
	now := c.now()
	if now < c.last().Time || now > maxInteger {
		return 0, ErrSuspended
	}
	return now, c.expire(ctx, now)
}

func (c *Channel) expire(ctx context.Context, now int64) error {
	if err := c.checkDeadline(now); err != nil {
		return err
	}
	if now >= c.cfg.Expires && !c.pairExpired {
		if err := c.record(context.WithoutCancel(ctx), record{PairExpired: true}); err != nil {
			return err
		}
		c.pairExpired = true
	}
	if c.pending != nil {
		_, err := c.commit(context.WithoutCancel(ctx), *c.pending)
		if err != nil {
			return err
		}
	}
	if c.pairExpired {
		now = max(now, c.cfg.Expires)
	}
	l := c.last()
	if !c.pairExpired && l.Op == "invite" && now >= l.Expires && c.expired != l.Seq {
		// Once observed expired it stays expired, even across a clock
		// rollback and a restart. No unaccepted guest needs excluding.
		if err := c.record(context.WithoutCancel(ctx), record{Expired: l.Seq}); err != nil {
			return err
		}
		c.expired = l.Seq
	}
	if l.Op == "accept" && now >= l.Expires {
		_, err := c.freeze(context.WithoutCancel(ctx), now)
		return err
	}
	return nil
}

// Invite reserves an unguessable non-reassigned local device before the
// guest constructs any frames. Only the configured host owner may invite.
func (c *Channel) Invite(ctx context.Context, i Invitation, proof []byte) (Event, error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	now, err := c.begin(ctx)
	if err != nil {
		return Event{}, err
	}
	if i.Guest.Origin != c.cfg.Peer {
		return Event{}, ErrDenied
	}
	e := c.next("invite", now)
	e.Invite, e.Principal, e.Device, e.Membership = i.ID, i.Guest.Principal, i.Guest.Device, i.Guest.Membership
	e.Right, e.Expires = i.Right, i.Expires
	var raw [16]byte
	if _, err = rand.Read(raw[:]); err != nil {
		return Event{}, err
	}
	e.Local = hex.EncodeToString(raw[:])
	if !c.transition(e) {
		return Event{}, ErrDenied
	}
	if err = c.verify(ctx, Check{Action: e.Op, Caller: c.cfg.Owner, Event: e, Proof: proof}); err != nil {
		return Event{}, err
	}
	return c.commit(ctx, e)
}

// Accept requires the exact issuer, device, membership and consent.
// Current status and caller authorization are checked again on retries.
func (c *Channel) Accept(ctx context.Context, id string, caller Identity, proof []byte) (Event, error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	now, err := c.begin(ctx)
	if err != nil {
		return Event{}, err
	}
	e := c.last()
	if id != e.Invite || caller != e.guest() || (e.Op != "invite" && e.Op != "accept") {
		return Event{}, ErrDenied
	}
	retry := e.Op == "accept"
	if !retry {
		e = c.next("accept", now)
		e.Epoch++
		if !c.transition(e) {
			return Event{}, ErrDenied
		}
	}
	if err = c.verify(ctx, Check{Action: e.Op, Caller: caller, Event: e, Proof: proof}); err != nil {
		return Event{}, err
	}
	if err = c.live(ctx, e); err != nil {
		return Event{}, err
	}
	if retry {
		return e, nil
	}
	return c.commit(ctx, e)
}

// Withdraw is possible even with no live status at the peer. The caller
// must prove a host exclusion or an originating operator withdrawal.
func (c *Channel) Withdraw(ctx context.Context, id string, caller Identity, proof []byte) (Event, error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if err := c.available(); err != nil {
		return Event{}, err
	}
	if err := c.checkDeadline(c.now()); err != nil {
		return Event{}, err
	}
	e := c.last()
	if (e.Op != "accept" && e.Op != "invite" && !e.protective()) || id != e.Invite ||
		(caller != c.cfg.Owner && caller != e.guest()) {
		return Event{}, ErrDenied
	}
	if err := c.verify(ctx, Check{Action: "withdraw", Caller: caller, Event: e, Proof: proof}); err != nil {
		return Event{}, err
	}
	if e.protective() {
		return e, nil
	}
	return c.freeze(context.WithoutCancel(ctx), max(c.now(), e.Time))
}

func (c *Channel) freeze(ctx context.Context, now int64) (Event, error) {
	if c.pending == nil {
		head, err := c.head(ctx)
		if err != nil {
			return Event{}, c.fault(err)
		}
		op := "withdraw"
		if c.last().Op == "invite" {
			op = "cancel"
		}
		e := c.next(op, now)
		e.Cutoff = head
		if !c.transition(e) {
			return Event{}, c.fault(ErrDenied)
		}
		// Persist the freeze before depending on an available host signer.
		if err = c.record(ctx, record{Freeze: &e}); err != nil {
			return Event{}, err
		}
		c.pending = &e
		c.notify()
	}
	return c.commit(ctx, *c.pending)
}

// Resume requires a verified exclusion by the remaining member device.
// It only permits a new invitation. It never restores an old admission.
func (c *Channel) Resume(ctx context.Context, epoch uint64, proof []byte) (Event, error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	now, err := c.begin(ctx)
	if err != nil {
		return Event{}, err
	}
	e := c.next("resume", now)
	e.Epoch = epoch
	if !c.transition(e) {
		return Event{}, ErrDenied
	}
	if err = c.verify(ctx, Check{Action: e.Op, Caller: c.cfg.Owner, Event: e, Proof: proof}); err != nil {
		return Event{}, err
	}
	if err = c.live(ctx, e); err != nil {
		return Event{}, err
	}
	return c.commit(ctx, e)
}
