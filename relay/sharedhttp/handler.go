// Package sharedhttp exposes only the data plane of one experimental
// federated channel. Mount it on its own private, pinned HTTPS service.
// Administrative operations, pairing and evidence transfer stay out of band.
package sharedhttp

import (
	"bytes"
	"context"
	"crypto/rand"
	"crypto/tls"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"sync"
	"time"

	"github.com/iterion-cloud/agora/relay"
	"github.com/iterion-cloud/agora/relay/federation"
)

const (
	maxChallenges     = 128
	challengeLifetime = 10 * time.Second
	// Admission keys are ML-DSA-87. Device signatures use separate keys.
	signatureSize = 4627
	maxBody       = 4*((relay.MaxEntryBytes+2)/3) + 32<<10
)

// Operation is the exact body signed by the caller. Use SigningBytes to
// encode it. A read or wait includes after and a null note. Only an append
// carries a note. Head is the digest of the signed acceptance event.
type Operation struct {
	Profile   string              `json:"profile"`
	Log       string              `json:"log"`
	Head      string              `json:"head"`
	Action    string              `json:"action"`
	Caller    federation.Identity `json:"caller"`
	Invite    string              `json:"invite"`
	Epoch     uint64              `json:"epoch"`
	After     uint64              `json:"after"`
	Note      *relay.Append       `json:"note"`
	Challenge []byte              `json:"challenge"`
}

type Request struct {
	Operation Operation `json:"operation"`
	Signature []byte    `json:"signature"`
}

// SigningBytes includes an explicit domain separate from admission evidence
// and origin-status checks. Identifiers and message fields are ASCII.
func (op Operation) SigningBytes() ([]byte, error) {
	body, err := json.Marshal(op)
	if err != nil {
		return nil, err
	}
	return append([]byte("agora.federation/request/1-experimental\x00"), body...), nil
}

// VerifyDevice must verify an ML-DSA-87 signature with the independently
// pinned device key of this exact caller and admission. It must also check
// that the device is still enabled. No key is accepted from a request.
type VerifyDevice func(context.Context, federation.Identity, federation.Event, []byte, []byte) error

type Handler struct {
	channel *federation.Channel
	log     string
	verify  VerifyDevice
	mu      sync.Mutex
	issued  map[[32]byte]time.Time
	slots   chan struct{}
}

type checkedRequest struct{}

// Open installs the data-plane verifier inside the channel gate. cfg.Verify
// still approves management operations and enforces local data policy. cfg.Live
// revalidates both operators on every data operation, including wait rechecks.
// The Channel returned is for trusted local management and must not be shared
// with any other handler.
func Open(path string, cfg federation.Config, verify VerifyDevice) (*federation.Channel, *Handler, error) {
	if cfg.Verify == nil || verify == nil {
		return nil, nil, federation.ErrDenied
	}
	h := &Handler{log: cfg.Log, verify: verify, issued: make(map[[32]byte]time.Time), slots: make(chan struct{}, 8)}
	policy := cfg.Verify
	cfg.Verify = func(ctx context.Context, c federation.Check) error {
		switch c.Action {
		case "invite", "accept", "withdraw", "resume":
			return policy(ctx, c)
		case "read", "append", "wait":
			op, ok := ctx.Value(checkedRequest{}).(Operation)
			if !ok || op.Head != c.Event.Digest() || op.Caller != c.Caller || op.Action != c.Action ||
				op.Log != c.Event.Log || op.Invite != c.Event.Invite || op.Epoch != c.Event.Epoch || op.After != c.After {
				return federation.ErrDenied
			}
			if c.Action == "append" {
				// Reconstruct from the actual append under the authority's lock.
				op.Note = &c.Note
			}
			data, err := op.SigningBytes()
			if err != nil {
				return federation.ErrDenied
			}
			if err := h.verify(ctx, c.Caller, c.Event, data, c.Proof); err != nil {
				return err
			}
			return policy(ctx, c)
		default:
			return federation.ErrDenied
		}
	}
	c, err := federation.Open(path, cfg)
	if err != nil {
		return nil, nil, err
	}
	h.channel = c
	return c, h, nil
}

func (h *Handler) challenge() []byte {
	h.mu.Lock()
	defer h.mu.Unlock()
	now := time.Now()
	for k, end := range h.issued {
		if !now.Before(end) {
			delete(h.issued, k)
		}
	}
	if len(h.issued) >= maxChallenges {
		return nil
	}
	var nonce [32]byte
	if _, err := rand.Read(nonce[:]); err != nil {
		return nil
	}
	h.issued[nonce] = now.Add(challengeLifetime)
	return nonce[:]
}

func (h *Handler) consume(nonce []byte) bool {
	if len(nonce) != 32 {
		return false
	}
	h.mu.Lock()
	defer h.mu.Unlock()
	key := [32]byte(nonce)
	end, found := h.issued[key]
	delete(h.issued, key)
	return found && time.Now().Before(end)
}

// ServeHTTP accepts canonical JSON only. No account credentials, cookies,
// alternate paths, query parameters, redirects or implicit authentication.
func (h *Handler) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Cache-Control", "no-store")
	if h == nil || h.channel == nil || r.TLS == nil || r.TLS.Version != tls.VersionTLS13 ||
		r.TLS.CurveID != tls.SecP384r1MLKEM1024 || r.TLS.CipherSuite != tls.TLS_AES_256_GCM_SHA384 ||
		r.Method != http.MethodPost || r.URL.RawQuery != "" || r.URL.ForceQuery ||
		r.URL.RawPath != "" || r.URL.User != nil || len(r.Header.Values("Authorization")) != 0 ||
		len(r.Header.Values("Cookie")) != 0 || len(r.Header.Values("Proxy-Authorization")) != 0 {
		w.WriteHeader(http.StatusBadRequest)
		return
	}
	w.Header().Set("Content-Type", "application/json")
	switch r.URL.Path {
	case "/challenge":
		if r.ContentLength != 0 {
			w.WriteHeader(http.StatusBadRequest)
			return
		}
		nonce := h.challenge()
		if nonce == nil {
			w.WriteHeader(http.StatusServiceUnavailable)
			return
		}
		_ = json.NewEncoder(w).Encode(struct {
			Challenge []byte `json:"challenge"`
		}{nonce})
		return
	case "/operate":
	default:
		w.WriteHeader(http.StatusNotFound)
		return
	}
	select {
	case h.slots <- struct{}{}:
		defer func() { <-h.slots }()
	default:
		w.WriteHeader(http.StatusServiceUnavailable)
		return
	}
	if len(r.Header.Values("Content-Type")) != 1 || r.Header.Get("Content-Type") != "application/json" || r.ContentLength > maxBody || len(r.Header.Values("Content-Encoding")) != 0 {
		w.WriteHeader(http.StatusBadRequest)
		return
	}
	raw, err := io.ReadAll(http.MaxBytesReader(w, r.Body, maxBody))
	var request Request
	if err != nil || json.Unmarshal(raw, &request) != nil {
		w.WriteHeader(http.StatusBadRequest)
		return
	}
	// Equality with the one permitted encoding excludes duplicate fields,
	// unknown keys, case folding, non-canonical numbers and trailing data.
	encoded, err := json.Marshal(request)
	op := request.Operation
	if err != nil || !bytes.Equal(raw, encoded) || op.Profile != federation.Profile || op.Log != h.log ||
		len(request.Signature) != signatureSize || (op.Action == "append") != (op.Note != nil) ||
		(op.Note != nil && op.After != 0) || !h.consume(op.Challenge) {
		w.WriteHeader(http.StatusForbidden)
		return
	}
	ctx := context.WithValue(r.Context(), checkedRequest{}, op)
	access := federation.Access{Caller: op.Caller, Invite: op.Invite, Epoch: op.Epoch, Proof: request.Signature}
	var reply any
	switch op.Action {
	case "read":
		reply, err = h.channel.Read(ctx, access, op.After)
	case "append":
		reply, err = h.channel.Append(ctx, access, *op.Note)
	case "wait":
		var head uint64
		head, err = h.channel.Wait(ctx, access, op.After)
		reply = struct {
			Last uint64 `json:"last"`
		}{head}
	default:
		w.WriteHeader(http.StatusBadRequest)
		return
	}
	if err != nil {
		var refusal *relay.Refusal
		switch {
		case errors.Is(err, federation.ErrDenied):
			w.WriteHeader(http.StatusForbidden)
		case errors.As(err, &refusal):
			w.WriteHeader(http.StatusConflict)
		default:
			w.WriteHeader(http.StatusServiceUnavailable)
		}
		return
	}
	_ = json.NewEncoder(w).Encode(reply)
}
