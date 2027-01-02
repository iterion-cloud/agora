package sharedhttp

import (
	"bytes"
	"context"
	"crypto/tls"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/iterion-cloud/agora/relay"
	"github.com/iterion-cloud/agora/relay/federation"
)

var (
	owner    = federation.Identity{Origin: "a", Principal: "owner", Device: strings.Repeat("2", 32), Membership: "own"}
	guest    = federation.Identity{Origin: "b", Principal: "u", Device: owner.Device, Membership: "m1"}
	logID    = strings.Repeat("1", 32)
	approval = []byte("synthetic-local-approval")
)

func requireOK(t *testing.T, err error) {
	t.Helper()
	if err != nil {
		t.Fatal(err)
	}
}

func config() federation.Config {
	return federation.Config{Host: owner.Origin, Peer: guest.Origin, Log: logID, Owner: owner,
		HostPin: strings.Repeat("a", 96), PeerPin: strings.Repeat("b", 96), Expires: 9999,
		Now: func() time.Time { return time.Unix(100, 0) },
		Verify: func(_ context.Context, c federation.Check) error {
			switch c.Action {
			case "read", "append", "wait":
				return nil
			case "accept", "invite", "withdraw", "resume":
				if bytes.Equal(c.Proof, approval) {
					return nil
				}
			}
			return federation.ErrDenied
		},
		Live: func(context.Context, federation.Event) error { return nil },
		// Synthetic authority only for the HTTP boundary tests.
		Seal: func(_ context.Context, e federation.Event) (federation.Evidence, error) {
			v := federation.Evidence{Event: e, Host: make([]byte, signatureSize), Peer: []byte{}}
			if e.Op == "accept" {
				v.Peer = make([]byte, signatureSize)
			}
			return v, nil
		},
		Validate: func(context.Context, federation.Evidence) error { return nil },
	}
}

func post(path string, body []byte) *http.Request {
	r := httptest.NewRequest(http.MethodPost, "https://trial.invalid"+path, bytes.NewReader(body))
	r.TLS.Version = tls.VersionTLS13
	r.TLS.CurveID = tls.SecP384r1MLKEM1024
	r.TLS.CipherSuite = tls.TLS_AES_256_GCM_SHA384
	r.Header.Add("Content-Type", "application/json")
	return r
}

func send(t *testing.T, h http.Handler, r *http.Request, status int, out any) {
	t.Helper()
	w := httptest.NewRecorder()
	h.ServeHTTP(w, r)
	if w.Code != status || w.Header().Get("Cache-Control") != "no-store" {
		t.Fatalf("%s got %d, want %d with no-store", r.URL.Path, w.Code, status)
	}
	if status != 200 && w.Body.Len() != 0 {
		t.Fatal("body on refusal")
	}
	if out != nil {
		requireOK(t, json.Unmarshal(w.Body.Bytes(), out))
	}
}

func fresh(t *testing.T, h http.Handler) []byte {
	t.Helper()
	var reply struct{ Challenge []byte }
	send(t, h, post("/challenge", nil), 200, &reply)
	if len(reply.Challenge) != 32 {
		t.Fatal("bad challenge")
	}
	return reply.Challenge
}

func wire(t *testing.T, request Request) []byte {
	t.Helper()
	raw, err := json.Marshal(request)
	requireOK(t, err)
	return raw
}

func forAdmission(e federation.Event, who federation.Identity, action string, n *relay.Append) Operation {
	return Operation{Profile: federation.Profile, Log: e.Log, Head: e.Digest(), Caller: who, Action: action, Invite: e.Invite, Epoch: e.Epoch, Note: n}
}

func TestPrivateDataPlane(t *testing.T) {
	cfg := config()
	policy := cfg.Verify
	allowed := true
	cfg.Verify = func(ctx context.Context, c federation.Check) error {
		if !allowed {
			return federation.ErrDenied
		}
		return policy(ctx, c)
	}
	var signed []byte
	verifier := func(_ context.Context, _ federation.Identity, _ federation.Event, data, proof []byte) error {
		if !bytes.Equal(signed, data) || !bytes.Equal(proof, make([]byte, signatureSize)) {
			return federation.ErrDenied
		}
		return nil
	}
	path := filepath.Join(t.TempDir(), "channel")
	if _, _, err := Open(path, cfg, nil); err == nil {
		t.Fatal("nil verifier")
	}
	c, h, err := Open(path, cfg, verifier)
	requireOK(t, err)
	defer c.Close()
	_, err = c.Invite(t.Context(), federation.Invitation{ID: "i1", Guest: guest, Right: "write", Expires: 500}, approval)
	requireOK(t, err)
	e, err := c.Accept(t.Context(), "i1", guest, approval)
	requireOK(t, err)
	makeRead := func() Request {
		op := forAdmission(e, guest, "read", nil)
		op.Challenge = fresh(t, h)
		signed, err = op.SigningBytes()
		requireOK(t, err)
		return Request{Operation: op, Signature: make([]byte, signatureSize)}
	}
	run := func(r Request, want int) { t.Helper(); send(t, h, post("/operate", wire(t, r)), want, nil) }
	r := makeRead()
	run(r, 200)
	run(r, 403)
	for _, tamper := range []func(*Request){
		func(r *Request) { r.Operation.After++ },
		func(r *Request) { r.Operation.Head = strings.Repeat("0", 96) },
		func(r *Request) { r.Operation.Caller = owner },
		func(r *Request) { r.Operation.Invite = "i2" },
		func(r *Request) { r.Operation.Epoch++ },
		func(r *Request) { r.Operation.Profile = "agora.relay/0" },
		func(r *Request) { r.Operation.Note = &relay.Append{} },
		func(r *Request) { r.Signature[0]++ },
	} {
		r = makeRead()
		tamper(&r)
		run(r, 403)
	}
	r = makeRead()
	h.issued[[32]byte(r.Operation.Challenge)] = time.Now().Add(-time.Second)
	run(r, 403)
	allowed = false
	run(makeRead(), 403)
	allowed = true
	r = makeRead()
	raw := wire(t, r)
	for _, prefix := range []string{" ", `{"operation":null,`[1:], `"unknown":0,`} {
		body := append([]byte("{"+prefix), raw[1:]...)
		send(t, h, post("/operate", body), 403, nil)
	}
	r.Operation.Action = "withdraw"
	run(r, 400)
	if _, err = c.Read(t.Context(), federation.Access{Caller: guest, Invite: e.Invite, Epoch: 1, Proof: make([]byte, signatureSize)}, 0); err == nil {
		t.Fatal("gate bypass")
	}
	for _, alter := range []func(*http.Request){
		func(r *http.Request) { r.TLS = nil },
		func(r *http.Request) { r.TLS.Version = tls.VersionTLS12 },
		func(r *http.Request) { r.TLS.CurveID = tls.CurveP384 },
		func(r *http.Request) { r.TLS.CipherSuite = tls.TLS_AES_128_GCM_SHA256 },
		func(r *http.Request) { r.Header.Add("Cookie", "") },
		func(r *http.Request) { r.Header.Add("Authorization", "") },
		func(r *http.Request) { r.Method = http.MethodGet },
		func(r *http.Request) { r.URL.RawQuery = "a=b" },
		func(r *http.Request) { r.ContentLength = 1 },
	} {
		q := post("/challenge", nil)
		alter(q)
		send(t, h, q, 400, nil)
	}
	for len(h.issued) < maxChallenges {
		fresh(t, h)
	}
	send(t, h, post("/challenge", nil), 503, nil)
}
