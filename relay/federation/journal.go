package federation

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"os"

	"github.com/iterion-cloud/agora/relay"
)

// These names cannot be application log IDs or configured origin IDs.
// The private control stream shares the application's exclusive file lock
// and recovery boundary. It is never registered in the relay's log list.
const control = "federation/control/1"

type binding struct {
	Profile string   `json:"profile"`
	Host    string   `json:"host"`
	Peer    string   `json:"peer"`
	Log     string   `json:"log"`
	Owner   Identity `json:"owner"`
	HostPin string   `json:"host_pin"`
	PeerPin string   `json:"peer_pin"`
	Expires int64    `json:"expires"`
}

type record struct {
	Ended       uint64    `json:"ended,omitempty"`
	PairExpired bool      `json:"pair_expired,omitempty"`
	Pair        *binding  `json:"pair,omitempty"`
	Expired     uint64    `json:"expired,omitempty"`
	Freeze      *Event    `json:"freeze,omitempty"`
	Signed      *Evidence `json:"signed,omitempty"`
}

func (r record) single() bool {
	n := 0
	for _, present := range []bool{r.Pair != nil, r.Freeze != nil, r.Signed != nil, r.PairExpired, r.Expired != 0, r.Ended != 0} {
		if present {
			n++
		}
	}
	return n == 1
}

func (c *Channel) binding() binding {
	return binding{Profile: Profile, Host: c.cfg.Host, Peer: c.cfg.Peer, Log: c.cfg.Log, Owner: c.cfg.Owner,
		HostPin: c.cfg.HostPin, PeerPin: c.cfg.PeerPin, Expires: c.cfg.Expires}
}

func (c *Channel) record(ctx context.Context, r record) error {
	buf, err := json.Marshal(r)
	if err != nil {
		return c.fault(err)
	}
	n := c.records + 1
	key := fmt.Sprintf("%032x", n)
	body := &relay.Body{Device: c.cfg.Owner.Device, Request: key, Kind: relay.KindStatement, Time: c.now(),
		Size: int64(len(buf)), Payload: buf}
	e := relay.Entry{Log: control, Org: control, Number: n, Request: key, Body: body}
	if err = c.store.Insert(ctx, e); err != nil {
		return c.fault(err)
	}
	c.records = n
	return nil
}

func (c *Channel) validate(ctx context.Context, v Evidence) error {
	e := v.Event
	if !c.transition(e) || len(v.Host) != signatureSize ||
		(e.Op == "accept" && len(v.Peer) != signatureSize) || (e.Op != "accept" && len(v.Peer) != 0) {
		return ErrDenied
	}
	if e.protective() != (c.pending != nil) || (c.pending != nil && *c.pending != e) {
		return ErrDenied
	}
	bounded, cancel := context.WithTimeout(ctx, checkDeadline)
	defer cancel()
	if err := c.cfg.Validate(bounded, v.clone()); err != nil || bounded.Err() != nil {
		return ErrDenied
	}
	return nil
}

func (c *Channel) apply(v Evidence) {
	c.history = append(c.history, v)
	c.used[v.Event.Invite] = true
	c.locals[v.Event.Local] = true
	c.pending = nil
}

func (c *Channel) commit(ctx context.Context, e Event) (Event, error) {
	bounded, cancel := context.WithTimeout(ctx, checkDeadline)
	defer cancel()
	v, err := c.cfg.Seal(bounded, e)
	if err != nil || bounded.Err() != nil {
		return Event{}, ErrSuspended
	}
	v = v.clone()
	if v.Event != e {
		return Event{}, ErrDenied
	}
	if err = c.validate(ctx, v); err != nil {
		return Event{}, err
	}
	if !e.protective() {
		now := c.now()
		if now < e.Time || now > maxInteger || ctx.Err() != nil {
			return Event{}, ErrSuspended
		}
		if err = c.checkDeadline(now); err != nil {
			return Event{}, err
		}
		if c.ended || now >= c.cfg.Expires || (e.Op != "resume" && now >= e.Expires) {
			if err = c.expire(ctx, now); err != nil {
				return Event{}, err
			}
			return Event{}, ErrDenied
		}
	}
	if err = c.record(ctx, record{Signed: &v}); err != nil {
		return Event{}, err
	}
	c.apply(v)
	// Signed membership is authoritative. Reconcile this secondary
	// projection again on open, including after a crash in SwapPlace.
	if err = c.reconcile(ctx); err != nil {
		return Event{}, c.fault(err)
	}
	c.notify()
	return e, nil
}

func (c *Channel) restore(ctx context.Context, path string) error {
	page, head, err := c.store.Page(ctx, control, 0, 64, 1<<20)
	if err != nil {
		return err
	}
	if head.Closed {
		return ErrDenied
	}
	if head.Last == 0 {
		info, err := os.Stat(path)
		if err != nil {
			return err
		}
		if info.Size() != 0 {
			return ErrDenied
		}
		b := c.binding()
		if err = c.record(ctx, record{Pair: &b}); err != nil {
			return err
		}
	}
	for c.records < head.Last {
		if len(page) == 0 {
			return ErrDenied
		}
		for _, e := range page {
			if err = c.restoreRow(ctx, e); err != nil {
				return err
			}
		}
		if c.records < head.Last {
			page, _, err = c.store.Page(ctx, control, c.records, 64, 1<<20)
			if err != nil {
				return err
			}
		}
	}
	n, err := c.head(ctx)
	if err != nil {
		return err
	}
	e := c.last()
	if n < e.Cutoff || (e.Op != "accept" && n != e.Cutoff) || (c.pending != nil && c.pending.Cutoff != n) {
		return ErrDenied
	}
	return c.reconcile(ctx)
}

func (c *Channel) restoreRow(ctx context.Context, e relay.Entry) error {
	if e.Number != c.records+1 || e.Org != control || e.Log != control || e.Body == nil ||
		e.Body.Kind != relay.KindStatement || e.Body.Device != c.cfg.Owner.Device ||
		e.Request != fmt.Sprintf("%032x", e.Number) || e.Body.Request != e.Request ||
		e.Body.Size != int64(len(e.Body.Payload)) {
		return ErrDenied
	}
	var row record
	if json.Unmarshal(e.Body.Payload, &row) != nil || !row.single() {
		return ErrDenied
	}
	// Internal records have a single representation. Reject unknown or
	// duplicate fields, nulls and conflicting record variants on recovery.
	expected, err := json.Marshal(row)
	if err != nil || !bytes.Equal(expected, e.Body.Payload) {
		return ErrDenied
	}
	switch {
	case c.records == 0:
		if row.Pair == nil || *row.Pair != c.binding() {
			return ErrDenied
		}
	case row.Pair != nil:
		return ErrDenied
	case row.Ended != 0:
		if c.ended || c.frozen().Seq != row.Ended {
			return ErrDenied
		}
		c.ended = true
	case row.PairExpired:
		if c.pairExpired {
			return ErrDenied
		}
		c.pairExpired = true
	case row.Expired != 0:
		if c.last().Op != "invite" || c.pairExpired ||
			c.last().Seq != row.Expired || c.expired == row.Expired {
			return ErrDenied
		}
		c.expired = row.Expired
	case row.Freeze != nil:
		if c.pending != nil || !row.Freeze.protective() ||
			!c.transition(*row.Freeze) {
			return ErrDenied
		}
		c.pending = row.Freeze
	case row.Signed != nil:
		if row.Signed.Peer == nil {
			return ErrDenied
		}
		if err = c.validate(ctx, *row.Signed); err != nil {
			return err
		}
		c.apply(*row.Signed)
	default:
		return ErrDenied
	}
	c.records++
	return nil
}

func (c *Channel) head(ctx context.Context) (uint64, error) {
	h, _, err := c.store.Tail(ctx, c.cfg.Log, "")
	if err != nil {
		return 0, err
	}
	if h.Closed || h.Last < 0 || h.Last > maxInteger || h.Change != 0 {
		return 0, ErrDenied
	}
	return uint64(h.Last), nil
}

func place(device string, role relay.Role) relay.Place {
	return relay.Place{Account: device, Membership: device, Role: role}
}

func (c *Channel) reconcile(ctx context.Context) error {
	id := c.cfg.Log
	owner := place(c.cfg.Owner.Device, relay.RoleAdministrator)
	logs, err := c.store.Logs(ctx, c.cfg.Host, owner.Account, []string{id})
	if err != nil {
		return err
	}
	l, exists := logs[id]
	if !exists {
		if c.records != 1 {
			return ErrDenied
		}
		return c.store.CreateLog(ctx, relay.Log{ID: id, Org: c.cfg.Host, Audience: relay.AudienceMembers,
			Request: id, Places: []relay.Place{owner}, Created: c.now()})
	}
	if l.Audience != relay.AudienceMembers || len(l.Places) != 1 || l.Places[0] != owner {
		return ErrDenied
	}
	places, err := c.store.Places(ctx, id)
	if err != nil {
		return err
	}
	active := c.last()
	guest := place(active.Local, relay.RoleMember)
	needed := active.Op == "accept" && c.pending == nil
	for _, p := range places {
		if p == owner {
			continue
		}
		if needed && p == guest {
			needed = false
			continue
		}
		if !c.locals[p.Account] || p.Account == owner.Account || p != place(p.Account, relay.RoleMember) {
			return ErrDenied
		}
		if err = c.store.SwapPlace(ctx, id, &p, nil, nil); err != nil {
			return err
		}
	}
	if needed {
		return c.store.SwapPlace(ctx, id, nil, &guest, nil)
	}
	return nil
}
