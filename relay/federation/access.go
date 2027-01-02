package federation

import (
	"context"
	"errors"
	"fmt"
	"time"

	"github.com/iterion-cloud/agora/relay"
)

// participants is private to the gated relay. Both the account and its
// membership are channel-local projections. No source device, account or
// membership identifier is ever used to find a foreign principal here.
type participants struct{ c *Channel }

func (p participants) Member(_ context.Context, org, account string) (relay.Member, bool, error) {
	c := p.c
	e := c.last()
	if org == c.cfg.Host && c.pending == nil && e.Op == "accept" &&
		(account == e.Local || account == c.cfg.Owner.Device) {
		return relay.Member{ID: account}, true, nil
	}
	return relay.Member{}, false, nil
}

// The private relay exposes no directory, stock or contact lookup.
func (participants) Memberships(context.Context, string) (map[string]string, error) {
	return nil, ErrDenied
}

func (participants) DeviceOwner(context.Context, string, string) (string, bool, error) {
	return "", false, ErrDenied
}

// authorize runs under the same gate as the requested operation.
func (c *Channel) authorize(ctx context.Context, a Access, action string, n relay.Append, after uint64) (relay.Caller, error) {
	var zero relay.Caller
	if _, err := c.begin(ctx); err != nil {
		return zero, err
	}
	e := c.last()
	if e.Op != "accept" || a.Invite != e.Invite || a.Epoch != e.Epoch || after > maxInteger {
		return zero, ErrDenied
	}
	local := c.cfg.Owner.Device
	if a.Caller != c.cfg.Owner {
		if a.Caller != e.guest() || (action == "append" && e.Right != "write") {
			return zero, ErrDenied
		}
		local = e.Local
	}
	q := Check{Action: action, Caller: a.Caller, Event: e, Proof: a.Proof, Note: n, After: after}
	if err := c.verify(ctx, q); err != nil {
		return zero, err
	}
	if err := c.live(ctx, e); err != nil {
		return zero, err
	}
	return relay.Caller{Org: c.cfg.Host, Device: local, Account: local, Membership: local}, nil
}

// Append accepts only an opaque application note. Acknowledgment follows
// the active journal Sync. An uncertain reply can be retried with exactly
// the original request and content while this admission remains current.
func (c *Channel) Append(ctx context.Context, a Access, n relay.Append) (relay.Appended, error) {
	var zero relay.Appended
	if n.Kind != relay.KindNote || !localID.MatchString(n.Request) || n.Cites.Number > maxInteger ||
		!digest.MatchString(n.Cites.Digest) || len(n.Payload) == 0 || len(n.Payload) > relay.MaxEntryBytes {
		return zero, ErrDenied
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	n.Payload = append([]byte(nil), n.Payload...)
	who, err := c.authorize(ctx, a, "append", n, 0)
	if err != nil {
		return zero, err
	}
	head, err := c.head(ctx)
	if err != nil {
		return zero, c.fault(err)
	}
	if head >= maxInteger || n.Cites.Number > head {
		return zero, ErrDenied
	}
	ack, err := c.app.Append(ctx, who, c.cfg.Log, func() (relay.Append, error) { return n, nil })
	if err != nil {
		var refusal *relay.Refusal
		if errors.As(err, &refusal) || errors.Is(err, context.Canceled) || errors.Is(err, context.DeadlineExceeded) {
			return zero, err
		}
		return zero, c.fault(err)
	}
	if ack.Number <= c.last().Cutoff {
		return zero, ErrDenied
	}
	if ack.Number > head {
		c.notify()
	}
	return ack, nil
}

// Read returns application entries of the current admission. The cutoff
// prevents disclosure of prior epochs to a new device on re-entry.
func (c *Channel) Read(ctx context.Context, a Access, after uint64) (relay.Page, error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	who, err := c.authorize(ctx, a, "read", relay.Append{}, after)
	if err != nil {
		return relay.Page{}, err
	}
	return c.app.Read(ctx, who, c.cfg.Log, fmt.Sprintf("after=%d", max(after, c.last().Cutoff)))
}

// Wait watches one admission for at most 30 seconds. Only one wait per
// local device may be outstanding. A change wakes waiters immediately.
// A quiet wait rechecks expiry and live status at least once per second
// while the channel gate is available.
func (c *Channel) Wait(ctx context.Context, a Access, after uint64) (uint64, error) {
	stop := time.NewTimer(30 * time.Second)
	defer stop.Stop()
	tick := time.NewTicker(time.Second)
	defer tick.Stop()
	c.mu.Lock()
	defer c.mu.Unlock()
	var device string
	defer func() {
		if device != "" {
			delete(c.waiting, device)
		}
	}()
	finished := false
	for {
		who, err := c.authorize(ctx, a, "wait", relay.Append{}, after)
		if err != nil {
			return 0, err
		}
		if device == "" {
			if c.waiting[who.Device] {
				return 0, ErrDenied
			}
			device = who.Device
			c.waiting[device] = true
		}
		head, err := c.head(ctx)
		if err != nil {
			return 0, c.fault(err)
		}
		if head != after || finished {
			return head, nil
		}
		wake := c.changed
		c.mu.Unlock()
		select {
		case <-wake:
		case <-tick.C:
		case <-stop.C:
			finished = true
		case <-ctx.Done():
		}
		c.mu.Lock()
		if err = ctx.Err(); err != nil {
			return 0, err
		}
	}
}
