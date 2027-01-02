package sharedhttp

import (
	"bytes"
	"context"
	"encoding/json"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/iterion-cloud/agora/relay"
	"github.com/iterion-cloud/agora/relay/federation"
)

type command map[string]any
type response struct {
	OK            bool
	OperatorKey   string          `json:"operator_key"`
	DeviceKey     string          `json:"device_key"`
	StatusRequest json.RawMessage `json:"status_request"`
	Head          string
	Epoch         uint64
	HostPin       string `json:"host_pin"`
	PeerPin       string `json:"peer_pin"`
	Proof         federation.Evidence
	Signature     []byte
	Payload       []byte
}

type operator struct {
	t      *testing.T
	step   func(command) response
	remote func(command) response
}

// Each Rust process owns one operator, one device and one encrypted store.
// Neither private keys nor note plaintext cross the pipes.
func witness(t *testing.T) *operator {
	t.Helper()
	bin := os.Getenv("AGORA_TEST_FEDERATION")
	if bin == "" {
		t.Skip("run task test:federation for the Rust witness")
	}
	if !filepath.IsAbs(bin) {
		t.Fatal("expected absolute path to the federation witness")
	}
	ctx, cancel := context.WithTimeout(context.Background(), 90*time.Second)
	t.Cleanup(cancel)
	cmd := exec.CommandContext(ctx, bin)
	cmd.Env = []string{}
	stdin, err := cmd.StdinPipe()
	requireOK(t, err)
	stdout, err := cmd.StdoutPipe()
	requireOK(t, err)
	requireOK(t, cmd.Start())
	t.Cleanup(func() {
		_ = stdin.Close()
		if cmd.Wait() != nil {
			t.Error("witness exited abnormally")
		}
	})
	enc, dec := json.NewEncoder(stdin), json.NewDecoder(stdout)
	// HTTPS verification runs in the loopback server's goroutine.
	var mu sync.Mutex
	step := func(q command) response {
		t.Helper()
		mu.Lock()
		defer mu.Unlock()
		var reply response
		if enc.Encode(q) != nil || dec.Decode(&reply) != nil {
			t.Errorf("witness stopped during %v", q["op"])
			return response{}
		}
		return reply
	}
	return &operator{t: t, step: step}
}

// One operation can pause once for a live status from the opposite
// operator. Only forward the challenge and the minimal status reply.
func (w *operator) call(q command) response {
	w.t.Helper()
	r := w.step(q)
	needsStatus := q["op"] == "wire" || q["op"] == "encrypt" || q["op"] == "decrypt"
	if r.StatusRequest == nil {
		if needsStatus && r.OK {
			w.t.Errorf("missing remote status check during %s", q["op"])
		}
		return r
	}
	if !needsStatus || q["live"] == false {
		w.t.Errorf("unexpected remote status check during %s", q["op"])
		w.step(command{"ok": false})
		return response{}
	}
	status := w.remote(command{"op": "status", "challenge": r.StatusRequest})
	reply := command{"ok": status.OK}
	if status.OK {
		if len(status.Signature) != signatureSize {
			w.t.Error("missing remote status signature")
		}
		reply["signature"] = status.Signature
	}
	result := w.step(reply)
	if status.StatusRequest != nil || result.StatusRequest != nil {
		w.t.Fatal("nested status check")
	}
	if !status.OK && result.OK {
		w.t.Fatal("continued without remote status")
	}
	return result
}

func (w *operator) must(q command) response {
	w.t.Helper()
	r := w.call(q)
	if !r.OK {
		w.t.Fatalf("witness rejected %s", q["op"])
	}
	return r
}

func TestRustWitness(t *testing.T) {
	host, peer := witness(t), witness(t)
	host.remote, peer.remote = peer.step, host.step
	a := host.must(command{"op": "start", "role": "host"})
	b := peer.must(command{"op": "start", "role": "peer"})
	if a.OperatorKey == "" || b.OperatorKey == "" || a.OperatorKey == b.OperatorKey ||
		a.DeviceKey == "" || b.DeviceKey == "" || a.DeviceKey == b.DeviceKey {
		t.Fatal("expected independent operators and devices")
	}
	cfg := config()
	pair := func(local *operator, remote response) response {
		t.Helper()
		return local.must(command{"op": "init", "host": cfg.Host, "peer": cfg.Peer, "log": cfg.Log, "expires": cfg.Expires,
			"remote_operator_key": remote.OperatorKey, "remote_device_key": remote.DeviceKey})
	}
	left, right := pair(host, b), pair(peer, a)
	if left.HostPin == "" || left.PeerPin == "" || left.HostPin == left.PeerPin ||
		left.HostPin != right.HostPin || left.PeerPin != right.PeerPin {
		t.Fatal("inconsistent operator pins")
	}
	cfg.HostPin, cfg.PeerPin = left.HostPin, left.PeerPin
	localPolicy := cfg.Verify
	cfg.Verify = func(ctx context.Context, check federation.Check) error {
		if err := localPolicy(ctx, check); err != nil {
			return err
		}
		if check.Action != "resume" {
			return nil
		}
		r := host.must(command{"op": "ready", "now": cfg.Now().Unix(), "event": check.Event})
		if len(r.Signature) != signatureSize || !host.call(command{"op": "verifyready", "now": cfg.Now().Unix(), "event": check.Event, "signature": r.Signature}).OK {
			return federation.ErrDenied
		}
		changed := check.Event
		changed.Cutoff++
		if host.call(command{"op": "verifyready", "now": cfg.Now().Unix(), "event": changed, "signature": r.Signature}).OK {
			t.Fatal("readiness reused after a different cutoff")
		}
		return nil
	}
	online := true
	cfg.Live = func(context.Context, federation.Event) error {
		if !online {
			return federation.ErrSuspended
		}
		return nil
	}
	cfg.Seal = func(_ context.Context, e federation.Event) (federation.Evidence, error) {
		q := command{"op": "seal", "now": cfg.Now().Unix(), "event": e}
		if e.Op == "accept" {
			consent := peer.must(command{"op": "consent", "now": cfg.Now().Unix(), "event": e})
			if len(consent.Signature) != signatureSize || consent.Head != e.Previous {
				t.Fatal("invalid peer consent or premature advance")
			}
			q["consent"] = consent.Signature
		}
		r := host.must(q)
		if r.Head != e.Previous {
			t.Fatal("witness advanced before host commit")
		}
		return r.Proof, nil
	}
	var declined federation.Event
	cfg.Validate = func(_ context.Context, v federation.Evidence) error {
		if v.Event.Invite == "abandon" {
			declined = v.Event
			return federation.ErrDenied
		}
		if !host.call(command{"op": "validate", "proof": v}).OK {
			return federation.ErrDenied
		}
		return nil
	}
	sender := func(id federation.Identity) *operator {
		if id == owner {
			return host
		}
		return peer
	}
	role := func(id federation.Identity) string {
		if sender(id) == host {
			return "host"
		}
		return "peer"
	}
	verify := func(_ context.Context, id federation.Identity, _ federation.Event, data, proof []byte) error {
		if !host.call(command{"op": "check", "sender": role(id), "data": data, "signature": proof}).OK {
			return federation.ErrDenied
		}
		return nil
	}
	path := filepath.Join(t.TempDir(), "channel")
	var c *federation.Channel
	var h *Handler
	open := func() (response, response) {
		t.Helper()
		var err error
		var a, b response
		if c != nil {
			requireOK(t, c.Close())
			a = host.must(command{"op": "reopen"})
			b = peer.must(command{"op": "reopen"})
			if online && (a.Head == "" || a.Head != b.Head || a.Epoch != b.Epoch) {
				t.Fatal("different histories after reopen")
			}
		}
		c, h, err = Open(path, cfg, verify)
		requireOK(t, err)
		return a, b
	}
	open()
	defer func() {
		if c != nil {
			requireOK(t, c.Close())
		}
	}()
	ctx := t.Context()
	observe := func(e federation.Event, err error) federation.Event {
		t.Helper()
		requireOK(t, err)
		history, err := c.History(e.Seq - 1)
		requireOK(t, err)
		if len(history) != 1 || history[0].Event != e {
			t.Fatal("wrong committed prefix")
		}
		q := command{"op": "observe", "proof": history[0]}
		a := host.must(q)
		if a.Epoch != e.Epoch || a.Head != e.Digest() {
			t.Fatal("host did not observe the committed event")
		}
		if !online {
			// The host can withdraw locally during a partition. Leave
			// the peer's store untouched until it catches up from History.
			return e
		}
		b := peer.must(q)
		if b.Epoch != a.Epoch || b.Head != a.Head {
			t.Fatal("different history at the two operators")
		}
		if e.Op == "accept" {
			if len(b.Payload) == 0 {
				t.Fatal("missing peer package")
			}
			welcome := host.must(command{"op": "invite", "package": b.Payload})
			if len(welcome.Payload) == 0 {
				t.Fatal("missing host welcome")
			}
			peer.must(command{"op": "join", "welcome": welcome.Payload})
			host.must(command{"op": "acknowledge", "package": b.Payload})
		}
		return e
	}
	admit := func(id string, member federation.Identity) federation.Event {
		t.Helper()
		observe(c.Invite(ctx, federation.Invitation{ID: id, Guest: member, Right: "write", Expires: 500}, approval))
		return observe(c.Accept(ctx, id, member, approval))
	}
	// A rejected private proposal must neither advance the observed prefix
	// nor wedge the signer. Check that the host committed no successor.
	if _, err := c.Invite(ctx, federation.Invitation{ID: "abandon", Guest: guest, Right: "read", Expires: 400}, approval); err == nil {
		t.Fatal("unapproved invitation")
	}
	before, err := c.History(0)
	requireOK(t, err)
	if len(before) != 0 || declined.Seq != 1 {
		t.Fatal("uncommitted evidence escaped")
	}
	host.must(command{"op": "abandon", "event": declined})
	observe(c.Invite(ctx, federation.Invitation{ID: "cancelled", Guest: guest, Right: "read", Expires: 400}, approval))
	observe(c.Withdraw(ctx, "cancelled", owner, approval))
	open()
	if _, err := c.Accept(ctx, "cancelled", guest, approval); err == nil {
		t.Fatal("revived cancelled invitation")
	}
	e := admit("i1", guest)
	proofs, err := c.History(0)
	requireOK(t, err)
	proofs[3].Event.Principal = "other"
	if cfg.Validate(ctx, proofs[3]) == nil {
		t.Fatal("altered admission")
	}
	sign := func(op Operation) Request {
		t.Helper()
		op.Challenge = fresh(t, h)
		data, err := op.SigningBytes()
		requireOK(t, err)
		r := sender(op.Caller).must(command{"op": "prove", "sender": role(op.Caller), "data": data})
		if len(r.Signature) != signatureSize {
			t.Fatal("missing request signature")
		}
		return Request{Operation: op, Signature: r.Signature}
	}
	run := func(r Request, want int, out any) {
		t.Helper()
		send(t, h, post("/operate", wire(t, r)), want, out)
	}
	request := strings.Repeat("3", 32)
	crypto := func(e federation.Event, sender federation.Identity, payload []byte) command {
		q := command{"op": "encrypt", "sender": role(sender), "request": request, "now": 100, "log": e.Log,
			"invite": e.Invite, "principal": e.Principal, "device": e.Device, "membership": e.Membership, "epoch": e.Epoch, "live": online}
		q["cites"] = relay.Position{Digest: strings.Repeat("0", 96)}
		if payload != nil {
			q["op"] = "decrypt"
			q["payload"] = payload
		}
		return q
	}
	note := func(e federation.Event, id federation.Identity) *relay.Append {
		t.Helper()
		payload := sender(id).must(crypto(e, id, nil)).Payload
		if len(payload) == 0 {
			t.Fatal("missing encrypted note")
		}
		return &relay.Append{Request: request, Kind: relay.KindNote, Cites: relay.Position{Digest: strings.Repeat("0", 96)}, Payload: payload}
	}
	https := func(id federation.Identity, note *relay.Append, after uint64, out any) {
		t.Helper()
		exchange(t, h, func(nonce []byte) []byte {
			q := command{"op": "wire", "caller": id, "sender": role(id), "nonce": nonce, "now": 100}
			if note != nil {
				q["note"] = note
			}
			if after != 0 {
				q["after"] = after
			}
			r := sender(id).must(q)
			if len(r.Payload) == 0 {
				t.Fatal("missing HTTPS request")
			}
			return r.Payload
		}, out)
	}
	// Local connectivity is up, but the other operator cannot answer.
	queried := false
	host.remote = func(command) response {
		queried = true
		return response{}
	}
	blocked := host.call(crypto(e, owner, nil))
	host.remote = peer.step
	if !queried || blocked.OK || len(blocked.Payload) != 0 {
		t.Fatal("expected suspension on missing peer status")
	}
	first := note(e, owner)
	second := note(e, guest)
	var ack1, ack2, retry relay.Appended
	https(owner, first, 0, &ack1)
	op := forAdmission(e, guest, "append", second)
	bad := sign(op)
	altered := *second
	altered.Payload = bytes.Clone(second.Payload)
	altered.Payload[0] ^= 1
	bad.Operation.Note = &altered
	run(bad, 403, nil)
	good := sign(op)
	run(good, 200, &ack2)
	run(good, 403, nil)
	if ack1.Number != 1 || ack2.Number != 2 {
		t.Fatal("cross-origin collision")
	}
	open()
	run(sign(op), 200, &retry)
	if retry.Number != 2 || retry.Time == nil || ack2.Time == nil || *retry.Time != *ack2.Time {
		t.Fatal("lost reply changed durable outcome")
	}
	var head struct{ Last uint64 }
	run(sign(forAdmission(e, guest, "wait", nil)), 200, &head)
	if head.Last != 2 {
		t.Fatal("incorrect head")
	}
	var page relay.Page
	read := forAdmission(e, guest, "read", nil)
	https(guest, nil, 0, &page)
	if page.Last != 2 || len(page.Entries) != 2 || page.Entries[0].Device != owner.Device || page.Entries[1].Device != e.Local ||
		!bytes.Equal(page.Entries[0].Payload, first.Payload) || !bytes.Equal(page.Entries[1].Payload, second.Payload) {
		t.Fatal("wrong history or author")
	}
	changedCitation := crypto(e, owner, page.Entries[0].Payload)
	changedCitation["cites"] = relay.Position{Number: 1, Digest: strings.Repeat("4", 96)}
	if peer.call(changedCitation).OK {
		t.Fatal("altered citation accepted")
	}
	decrypt := crypto(e, owner, page.Entries[0].Payload)
	peer.must(decrypt)
	host.must(crypto(e, guest, page.Entries[1].Payload))
	open()
	if peer.call(decrypt).OK {
		t.Fatal("consumed ciphertext accepted twice")
	}
	online = false
	run(sign(read), 503, nil)
	run(sign(op), 503, nil)
	if peer.call(crypto(e, guest, nil)).OK {
		t.Fatal("encryption under partition")
	}
	frozen := observe(c.Withdraw(ctx, "i1", owner, approval))
	if frozen.Cutoff != 2 {
		t.Fatal("bad cutoff")
	}
	frozenHost, stalePeer := open()
	if frozenHost.Head != frozen.Digest() || frozenHost.Epoch != frozen.Epoch ||
		stalePeer.Head != e.Digest() || stalePeer.Epoch != e.Epoch {
		t.Fatal("partition did not preserve the two distinct histories")
	}
	online = true
	// Connectivity returns before the missing evidence arrives. The stale
	// peer still has a group and must ask the frozen host for live status.
	refused := false
	peer.remote = func(q command) response {
		r := host.step(q)
		refused = q["op"] == "status" && !r.OK && len(r.Signature) == 0
		return r
	}
	stale := peer.call(crypto(e, guest, nil))
	peer.remote = host.step
	if !refused || stale.OK || len(stale.Payload) != 0 {
		t.Fatal("expected frozen host to block encryption by the stale peer")
	}
	run(sign(op), 403, nil)
	missing, err := c.History(e.Seq)
	requireOK(t, err)
	if len(missing) != 1 || missing[0].Event != frozen {
		t.Fatal("missing withdrawal after host restart")
	}
	caughtUp := peer.must(command{"op": "observe", "proof": missing[0]})
	if caughtUp.Head != frozenHost.Head || caughtUp.Epoch != frozenHost.Epoch {
		t.Fatal("peer failed to catch up before resume")
	}
	observe(c.Resume(ctx, 2, approval))
	next := guest
	next.Membership = "m2"
	freshEvent := admit("i2", next)
	if freshEvent.Local == e.Local || freshEvent.Epoch != 3 {
		t.Fatal("reused old grant")
	}
	run(sign(read), 403, nil)
	run(sign(forAdmission(freshEvent, guest, "read", nil)), 403, nil)
	run(sign(forAdmission(freshEvent, next, "read", nil)), 200, &page)
	if len(page.Entries) != 0 || page.Last != 2 {
		t.Fatal("exposed earlier epoch")
	}
	if peer.call(crypto(freshEvent, owner, first.Payload)).OK {
		t.Fatal("old group still usable")
	}
	third := note(freshEvent, next)
	var ack3 relay.Appended
	https(next, third, 0, &ack3)
	run(sign(forAdmission(freshEvent, next, "append", third)), 200, &retry)
	run(sign(forAdmission(freshEvent, owner, "read", nil)), 200, &page)
	if ack3.Number != 3 || retry.Number != 3 || len(page.Entries) != 1 || page.Entries[0].Number != 3 {
		t.Fatal("readmission did not resume")
	}
	var latest relay.Page
	https(owner, nil, frozen.Cutoff, &latest)
	if latest.Last != 3 || len(latest.Entries) != 1 || latest.Entries[0].Number != 3 ||
		latest.Entries[0].Device != freshEvent.Local || !bytes.Equal(latest.Entries[0].Payload, third.Payload) {
		t.Fatal("wrong HTTPS history after readmission")
	}
	host.must(crypto(freshEvent, next, latest.Entries[0].Payload))
}
