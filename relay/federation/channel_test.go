package federation

import (
	"bytes"
	"context"
	"errors"
	"flag"
	"os"
	"os/exec"
	"path/filepath"
	"testing"
	"time"
)

func wantError(t *testing.T, err, want error) {
	t.Helper()
	if !errors.Is(err, want) {
		t.Fatalf("got %v, want %v", err, want)
	}
}

func join(t testing.TB, c *Channel, id string) Access {
	t.Helper()
	// Both origins deliberately use the same local person, source device
	// and membership identifiers. Only the issuer distinguishes them.
	guest := c.cfg.Owner
	guest.Origin = c.cfg.Peer
	ctx := t.Context()
	i, err := c.Invite(ctx, Invitation{id, guest, "write", 200}, approved)
	check(t, err)
	a, err := c.Accept(ctx, id, guest, approved)
	check(t, err)
	if a.Local != i.Local || a.Local == guest.Device || a.Previous != i.Digest() || a.Epoch != i.Epoch+1 {
		t.Fatal("wrong local allocation or history")
	}
	again, err := c.Accept(ctx, id, guest, approved)
	check(t, err)
	if a != again {
		t.Fatal("admission retry changed the event")
	}
	return Access{guest, id, a.Epoch, approved}
}

func TestChannelIO(t *testing.T) {
	path := filepath.Join(t.TempDir(), "channel")
	cfg := fixture()
	ctx := t.Context()
	c := openChannel(t, path, cfg)
	guest := join(t, c, "first")
	owner := guest
	owner.Caller = cfg.Owner
	first, err := c.Append(ctx, owner, note(1))
	check(t, err)
	second, err := c.Append(ctx, guest, note(1))
	check(t, err)
	if first.Number != 1 || second.Number != 2 {
		t.Fatal("source request IDs collided")
	}
	changed := note(1)
	changed.Payload[0]++
	if _, err = c.Append(ctx, guest, changed); err == nil {
		t.Fatal("reused a request for different bytes")
	}
	check(t, c.Close())
	c = openChannel(t, path, cfg)
	ack, err := c.Append(ctx, guest, note(1))
	check(t, err)
	if ack.Number != second.Number || ack.Time == nil || *ack.Time != *second.Time {
		t.Fatal("acknowledgment changed after restart")
	}
	page, err := c.Read(ctx, guest, 0)
	check(t, err)
	history, err := c.History(0)
	check(t, err)
	if page.Last != 2 || len(page.Entries) != 2 || page.Entries[0].Device != cfg.Owner.Device ||
		page.Entries[1].Device != history[1].Event.Local || !bytes.Equal(page.Entries[1].Payload, note(1).Payload) {
		t.Fatal("wrong order, sender mapping or contents")
	}
	history[1].Host[0] = 0
	history[1].Event.Op = "withdraw"
	again, err := c.History(1)
	check(t, err)
	if again[0].Host[0] != 1 || again[0].Event.Op != "accept" {
		t.Fatal("export leaked mutable state")
	}
	for _, field := range []string{"origin", "device", "membership", "principal", "proof", "epoch", "invitation"} {
		bad := guest
		switch field {
		case "origin":
			bad.Caller.Origin = "unknown"
		case "device":
			bad.Caller.Device = "changed"
		case "membership":
			bad.Caller.Membership = "new"
		case "principal":
			bad.Caller.Principal = "new"
		case "proof":
			bad.Proof = nil
		case "epoch":
			bad.Epoch++
		case "invitation":
			bad.Invite = "changed"
		}
		_, err = c.Read(ctx, bad, 0)
		wantError(t, err, ErrDenied)
		_, err = c.Append(ctx, bad, note(1))
		wantError(t, err, ErrDenied)
	}
	withdrawn, err := c.Withdraw(ctx, "first", guest.Caller, approved)
	check(t, err)
	if withdrawn.Cutoff != 2 {
		t.Fatal("wrong cutoff")
	}
	check(t, c.Close())
	c = openChannel(t, path, cfg)
	_, err = c.Read(ctx, guest, 0)
	wantError(t, err, ErrDenied)
	_, err = c.Resume(ctx, 2, approved)
	check(t, err)
	fresh := join(t, c, "second")
	if c.last().Local == again[0].Event.Local {
		t.Fatal("reused a retired device")
	}
	_, err = c.Read(ctx, guest, 0)
	wantError(t, err, ErrDenied)
	_, err = c.Append(ctx, owner, note(1))
	wantError(t, err, ErrDenied)
	third, err := c.Append(ctx, fresh, note(1))
	check(t, err)
	if third.Number != 3 {
		t.Fatal("retry index leaked across admissions")
	}
	page, err = c.Read(ctx, fresh, 0)
	check(t, err)
	if page.Last != 3 || len(page.Entries) != 1 || page.Entries[0].Number != 3 {
		t.Fatal("re-admission disclosed another epoch")
	}
}

func TestBindingAndEvidence(t *testing.T) {
	path := filepath.Join(t.TempDir(), "channel")
	cfg := fixture()
	c := openChannel(t, path, cfg)
	join(t, c, "first")
	if other, err := Open(path, cfg); err == nil {
		other.Close()
		t.Fatal("admitted a second writer")
	}
	check(t, c.Close())
	for _, change := range []func(*Config){
		func(x *Config) { x.Owner.Membership = "new" },
		func(x *Config) { x.Host = "other"; x.Owner.Origin = x.Host },
		func(x *Config) { x.Peer = "other" },
		func(x *Config) { x.PeerPin = genesis },
		func(x *Config) { x.HostPin = genesis },
		func(x *Config) { x.HostPin = x.PeerPin },
		func(x *Config) { x.Expires++ },
		func(x *Config) { x.Log = x.Owner.Device },
		func(x *Config) { x.Seal = nil },
		func(x *Config) { x.Live = nil },
		func(x *Config) { x.Verify = nil },
		func(x *Config) { x.Validate = nil },
		func(x *Config) { x.Validate = func(context.Context, Evidence) error { return ErrDenied } },
	} {
		bad := cfg
		change(&bad)
		_, err := Open(path, bad)
		wantError(t, err, ErrDenied)
	}
	c = openChannel(t, path, cfg)
	check(t, c.Close())
	raw, err := os.ReadFile(path)
	check(t, err)
	if bytes.Contains(raw, approved) {
		t.Fatal("operation proof persisted")
	}
}

func TestWrongSeal(t *testing.T) {
	ctx := t.Context()
	for _, change := range []func(*Evidence){
		func(v *Evidence) { v.Peer = nil },
		func(v *Evidence) { v.Event.Device = "other" },
		func(v *Evidence) { v.Host[0] ^= 1 },
	} {
		cfg := fixture()
		seal := cfg.Seal
		cfg.Seal = func(ctx context.Context, e Event) (Evidence, error) {
			v, err := seal(ctx, e)
			if e.Op == "accept" {
				change(&v)
			}
			return v, err
		}
		c := openChannel(t, filepath.Join(t.TempDir(), "channel"), cfg)
		guest := Identity{"b", "user", "device", "m"}
		_, err := c.Invite(ctx, Invitation{"i", guest, "read", 200}, approved)
		check(t, err)
		_, err = c.Accept(ctx, "i", guest, approved)
		wantError(t, err, ErrDenied)
		if c.last().Op != "invite" {
			t.Fatal("invalid evidence advanced the log")
		}
	}
}

func TestPartitionAndStatusLoss(t *testing.T) {
	path := filepath.Join(t.TempDir(), "channel")
	cfg := fixture()
	var status error
	cfg.Live = func(context.Context, Event) error { return status }
	ctx := t.Context()
	c := openChannel(t, path, cfg)
	a := join(t, c, "i")
	status = context.DeadlineExceeded
	_, err := c.Read(ctx, a, 0)
	wantError(t, err, ErrSuspended)
	_, err = c.Append(ctx, a, note(1))
	wantError(t, err, ErrSuspended)
	status = nil
	ack, err := c.Append(ctx, a, note(1))
	check(t, err)
	if ack.Number != 1 {
		t.Fatal("committed across a partition")
	}
	status = ErrWithdrawn
	_, err = c.Append(ctx, a, note(2))
	wantError(t, err, ErrDenied)
	if c.last().Op != "withdraw" || c.last().Cutoff != 1 {
		t.Fatal("lost authoritative withdrawal")
	}
	status = nil
	check(t, c.Close())
	c = openChannel(t, path, cfg)
	_, err = c.Append(ctx, a, note(1))
	wantError(t, err, ErrDenied)
}

func TestExpirySurvivesClockRollback(t *testing.T) {
	ctx := t.Context()
	cfg := fixture()
	cfg.Expires = 1000
	now := int64(100)
	cfg.Now = func() time.Time { return time.Unix(now, 0) }
	guest := Identity{"b", "user", "device", "m"}
	path := filepath.Join(t.TempDir(), "channel")
	c := openChannel(t, path, cfg)
	_, err := c.Invite(ctx, Invitation{"too-late", guest, "read", cfg.Expires + 1}, approved)
	wantError(t, err, ErrDenied)
	_, err = c.Invite(ctx, Invitation{"i", guest, "read", 200}, approved)
	check(t, err)
	now = 200
	_, err = c.Accept(ctx, "i", guest, approved)
	wantError(t, err, ErrDenied)
	check(t, c.Close())
	now = 150
	c = openChannel(t, path, cfg)
	_, err = c.Accept(ctx, "i", guest, approved)
	wantError(t, err, ErrDenied)
	now = 201
	_, err = c.Invite(ctx, Invitation{"j", guest, "read", 400}, approved)
	check(t, err)
	_, err = c.Accept(ctx, "j", guest, approved)
	check(t, err)
	now = 400
	_, err = c.Read(ctx, Access{guest, "j", 1, approved}, 0)
	wantError(t, err, ErrDenied)
	if c.last().Op != "withdraw" {
		t.Fatal("expiration did not freeze an active admission")
	}
	now = cfg.Expires
	_, err = c.Resume(ctx, 2, approved)
	wantError(t, err, ErrDenied)
	check(t, c.Close())
	now = 401
	c = openChannel(t, path, cfg)
	_, err = c.Resume(ctx, 2, approved)
	wantError(t, err, ErrDenied)
}

func TestSigningOutagePreservesFreeze(t *testing.T) {
	ctx := t.Context()
	cfg := fixture()
	seal := cfg.Seal
	outage := true
	cfg.Seal = func(ctx context.Context, e Event) (Evidence, error) {
		if outage && e.Op == "withdraw" {
			return Evidence{}, context.DeadlineExceeded
		}
		return seal(ctx, e)
	}
	path := filepath.Join(t.TempDir(), "channel")
	c := openChannel(t, path, cfg)
	a := join(t, c, "i")
	_, err := c.Withdraw(ctx, "i", cfg.Owner, approved)
	wantError(t, err, ErrSuspended)
	_, err = c.History(0)
	wantError(t, err, ErrSuspended)
	_, err = c.Append(ctx, a, note(1))
	wantError(t, err, ErrSuspended)
	check(t, c.Close())
	c = openChannel(t, path, cfg)
	info, err := c.FreezeStatus()
	check(t, err)
	if !info.Frozen {
		t.Fatal("lost freeze while signer offline")
	}
	_, err = c.Read(ctx, a, 0)
	wantError(t, err, ErrSuspended)
	check(t, c.Close())
	outage = false
	c = openChannel(t, path, cfg)
	_, err = c.Append(ctx, a, note(1))
	wantError(t, err, ErrDenied)
	if c.last().Op != "withdraw" || c.last().Cutoff != 0 {
		t.Fatal("pending withdrawal lost or appends committed during outage")
	}
}

func TestFreezeEscalationAndPersistentDeadline(t *testing.T) {
	ctx := t.Context()
	cfg := fixture()
	now := int64(100)
	cfg.Now = func() time.Time { return time.Unix(now, 0) }
	path := filepath.Join(t.TempDir(), "channel")
	c := openChannel(t, path, cfg)
	join(t, c, "i")
	s, err := c.FreezeStatus()
	check(t, err)
	if s.Frozen {
		t.Fatal("unexpected freeze")
	}
	_, err = c.Withdraw(ctx, "i", cfg.Owner, approved)
	check(t, err)
	for _, delay := range []int64{0, 59, 60, 899} {
		now = 100 + delay
		s, err = c.FreezeStatus()
		check(t, err)
		if !s.Frozen || s.Since != 100 || s.Ended || s.Escalate != (delay >= 60) {
			t.Fatalf("unexpected status at %d seconds: %+v", delay, s)
		}
	}
	check(t, c.Close())
	now = 1000
	c = openChannel(t, path, cfg)
	_, err = c.Resume(ctx, 2, approved)
	wantError(t, err, ErrDenied)
	check(t, c.Close())
	now = 101
	c = openChannel(t, path, cfg)
	s, err = c.FreezeStatus()
	check(t, err)
	if !s.Frozen || !s.Escalate || !s.Ended || s.Since != 100 {
		t.Fatal("deadline lost on restart")
	}
	_, err = c.Resume(ctx, 2, approved)
	wantError(t, err, ErrDenied)
	_, err = c.Withdraw(ctx, "i", cfg.Owner, approved)
	check(t, err)
}

func TestWithdrawalOrdersAppendAndEndsWait(t *testing.T) {
	ctx := t.Context()
	path := filepath.Join(t.TempDir(), "channel")
	cfg := fixture()
	verify := cfg.Verify
	started, proceed, waiting := make(chan struct{}), make(chan struct{}), make(chan struct{})
	cfg.Verify = func(ctx context.Context, q Check) error {
		switch q.Action {
		case "append":
			close(started)
			select {
			case <-proceed:
			case <-ctx.Done():
				return ctx.Err()
			}
		case "wait":
			select {
			case <-waiting:
			default:
				close(waiting)
			}
		}
		return verify(ctx, q)
	}
	c := openChannel(t, path, cfg)
	a := join(t, c, "i")
	appended := make(chan error, 1)
	go func() { _, err := c.Append(ctx, a, note(1)); appended <- err }()
	<-started
	if c.mu.TryLock() {
		c.mu.Unlock()
		t.Fatal("append released the channel gate")
	}
	frozen := make(chan error, 1)
	go func() { _, err := c.Withdraw(ctx, "i", cfg.Owner, approved); frozen <- err }()
	close(proceed)
	check(t, <-appended)
	check(t, <-frozen)
	if c.last().Cutoff != 1 {
		t.Fatal("concurrent append escaped cutoff")
	}
	_, err := c.Resume(ctx, 2, approved)
	check(t, err)
	a = join(t, c, "j")
	finished := make(chan error, 1)
	go func() { _, err := c.Wait(ctx, a, 1); finished <- err }()
	<-waiting
	_, err = c.Wait(ctx, a, 1)
	wantError(t, err, ErrDenied)
	_, err = c.Withdraw(ctx, "j", cfg.Owner, approved)
	check(t, err)
	select {
	case err = <-finished:
		wantError(t, err, ErrDenied)
	case <-time.After(2 * time.Second):
		t.Fatal("withdrawal left a wait outstanding")
	}
}

// Exit after a durable application commit without returning its receipt,
// or while the host signer is unavailable after the local freeze.
func TestProcessRecovery(t *testing.T) {
	const interrupted = 73
	ctx := t.Context()
	cfg := fixture()
	args := flag.Args()
	if len(args) == 3 && args[0] == "federation-child" {
		path, phase := args[1], args[2]
		seal := cfg.Seal
		cfg.Seal = func(ctx context.Context, e Event) (Evidence, error) {
			if e.Op == "withdraw" {
				os.Exit(interrupted)
			}
			return seal(ctx, e)
		}
		c := openChannel(t, path, cfg)
		if phase == "ack" {
			a := join(t, c, "i")
			_, err := c.Append(ctx, a, note(1))
			check(t, err)
			os.Exit(interrupted)
		}
		_, err := c.Withdraw(ctx, "i", cfg.Owner, approved)
		t.Fatalf("withdrawal unexpectedly returned: %v", err)
	}
	path := filepath.Join(t.TempDir(), "channel")
	program, err := os.Executable()
	check(t, err)
	guest := cfg.Owner
	guest.Origin = cfg.Peer
	a := Access{guest, "i", 1, approved}
	for _, phase := range []string{"ack", "freeze"} {
		bounded, cancel := context.WithTimeout(ctx, 20*time.Second)
		cmd := exec.CommandContext(bounded, program, "-test.run=^TestProcessRecovery$", "--", "federation-child", path, phase)
		var exit *exec.ExitError
		err = cmd.Run()
		cancel()
		if !errors.As(err, &exit) || exit.ExitCode() != interrupted {
			t.Fatalf("unexpected child exit at %s: %v", phase, err)
		}
		c := openChannel(t, path, cfg)
		ack, err := c.Append(ctx, a, note(1))
		if phase == "ack" {
			check(t, err)
			if ack.Number != 1 {
				t.Fatal("lost the original request")
			}
		} else {
			wantError(t, err, ErrDenied)
			if c.last().Op != "withdraw" || c.last().Cutoff != 1 {
				t.Fatal("lost the persisted freeze")
			}
		}
		check(t, c.Close())
	}
}

func TestCancelledWriteLeavesChannelUsable(t *testing.T) {
	cfg := fixture()
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	var cancelAtFinalCheck, armed bool
	cfg.Live = func(context.Context, Event) error { armed = cancelAtFinalCheck; return nil }
	cfg.Now = func() time.Time {
		// End the client request after the final live check and before staging.
		if armed {
			cancel()
			armed = false
		}
		return time.Unix(100, 0)
	}
	c := openChannel(t, filepath.Join(t.TempDir(), "channel"), cfg)
	a := join(t, c, "i")
	cancelAtFinalCheck = true
	_, err := c.Append(ctx, a, note(1))
	wantError(t, err, context.Canceled)
	cancelAtFinalCheck = false
	ack, err := c.Append(t.Context(), a, note(2))
	check(t, err)
	if ack.Number != 1 {
		t.Fatal("cancelled entry was committed")
	}
	e, err := c.Withdraw(t.Context(), "i", cfg.Owner, approved)
	check(t, err)
	if e.Cutoff != 1 {
		t.Fatal("withdrawal missed the next commit")
	}
}

func TestWithdrawnBeforeRedemption(t *testing.T) {
	for _, byStatus := range []bool{false, true} {
		cfg := fixture()
		path := filepath.Join(t.TempDir(), "channel")
		ctx := t.Context()
		guest := cfg.Owner
		guest.Origin = cfg.Peer
		unavailable := true
		seal := cfg.Seal
		cfg.Seal = func(ctx context.Context, e Event) (Evidence, error) {
			if e.Op == "cancel" && unavailable {
				return Evidence{}, ErrSuspended
			}
			return seal(ctx, e)
		}
		cfg.Live = func(context.Context, Event) error {
			if byStatus && unavailable {
				return ErrWithdrawn
			}
			return nil
		}
		c := openChannel(t, path, cfg)
		_, err := c.Invite(ctx, Invitation{"i", guest, "write", 200}, approved)
		check(t, err)
		if byStatus {
			_, err = c.Accept(ctx, "i", guest, approved)
		} else {
			_, err = c.Withdraw(ctx, "i", guest, approved)
		}
		wantError(t, err, ErrSuspended)
		check(t, c.Close())
		unavailable = false
		c = openChannel(t, path, cfg)
		if e := c.last(); e.Op != "cancel" || e.Epoch != 0 || e.Cutoff != 0 {
			t.Fatal("missed pending cancellation")
		}
		_, err = c.Accept(ctx, "i", guest, approved)
		wantError(t, err, ErrDenied)
		join(t, c, "fresh")
	}
}

func TestSupervisedExpirySurvivesRollback(t *testing.T) {
	for _, active := range []bool{false, true} {
		cfg := fixture()
		now := int64(100)
		cfg.Now = func() time.Time { return time.Unix(now, 0) }
		path := filepath.Join(t.TempDir(), "channel")
		c := openChannel(t, path, cfg)
		guest := cfg.Owner
		guest.Origin = cfg.Peer
		if active {
			join(t, c, "i")
		} else {
			_, err := c.Invite(t.Context(), Invitation{"i", guest, "write", 200}, approved)
			check(t, err)
		}
		now = 200
		status, err := c.FreezeStatus()
		check(t, err)
		if status.Frozen != active {
			t.Errorf("expired grant freeze = %t, active = %t", status.Frozen, active)
		}
		check(t, c.Close())
		now = 150
		c = openChannel(t, path, cfg)
		if active {
			_, err = c.Read(t.Context(), Access{guest, "i", 1, approved}, 0)
		} else {
			_, err = c.Accept(t.Context(), "i", guest, approved)
		}
		if err == nil {
			t.Errorf("revived expired grant, active = %t", active)
		}
	}
}

func TestPairingExpiryWhileFreezeSignerUnavailable(t *testing.T) {
	cfg := fixture()
	cfg.Expires = 250
	now := int64(100)
	cfg.Now = func() time.Time { return time.Unix(now, 0) }
	seal := cfg.Seal
	offline := true
	cfg.Seal = func(ctx context.Context, e Event) (Evidence, error) {
		if e.Op == "withdraw" && offline {
			return Evidence{}, ErrSuspended
		}
		return seal(ctx, e)
	}
	path := filepath.Join(t.TempDir(), "channel")
	c := openChannel(t, path, cfg)
	join(t, c, "i")
	now = 110
	_, err := c.Withdraw(t.Context(), "i", cfg.Owner, approved)
	wantError(t, err, ErrSuspended)
	check(t, c.Close())
	now = 250
	c = openChannel(t, path, cfg)
	info, err := c.FreezeStatus()
	check(t, err)
	if !info.Frozen {
		t.Fatal("missing freeze")
	}
	check(t, c.Close())
	now = 120
	offline = false
	c = openChannel(t, path, cfg)
	if _, err = c.Resume(t.Context(), 2, approved); err == nil {
		t.Fatal("pairing revived after expiry while frozen")
	}
}
