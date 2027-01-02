// Package relayhttp serves the agora.relay/0 routes. The host owns the
// listener, device credentials, identity policy and rate limiter.
package relayhttp

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"math"
	"net/http"
	"path"
	"strconv"
	"strings"
	"time"

	"github.com/iterion-cloud/agora/relay"
)

// Authentication and admission hooks return these errors for expected
// refusals. Other failures must not make a client discard a valid token.
var (
	ErrTokenRefused = errors.New("this route takes a live device token")
	ErrNotEnabled   = errors.New("this organisation has not enabled Agora")
)

// Scope distinguishes independent rate limits.
type Scope string

const (
	Requests Scope = "requests"
	TakesBy  Scope = "takes_by"
	TakesOf  Scope = "takes_of"
)

// RateKey counts requests and takes by device. A take is also charged to
// its target in the caller's organisation, before looking up that device.
type RateKey struct {
	Scope  Scope
	Org    string // set only for TakesOf
	Device string
}

// Config supplies the host side of the contract. Hooks must be safe to
// call concurrently. A disabled handler has no routes and needs no hooks.
type Config struct {
	Enabled  bool
	BasePath string // literal mount point, empty or "/" for the root
	Store    relay.Store
	People   relay.People
	Limits   relay.Limits

	// Authenticate verifies the complete device token (without "Bearer ").
	// Return its pinned Org, Account, Device and Membership. The handler
	// reloads the administrator role from People on every admission.
	Authenticate func(context.Context, string) (relay.Caller, error)
	// Admit checks current device, account and organisation standing.
	// It runs after reading the body and again after a successful wait.
	Admit func(context.Context, relay.Caller) error
	// Allow charges one request against the given per-minute limit. Return
	// zero to admit, or the positive delay before a retry is permitted.
	Allow func(context.Context, RateKey, int64) (time.Duration, error)
	// Close Draining to finish pending waits and reject new ones.
	Draining <-chan struct{}
}

// Handler serves one relay endpoint. Mount the whole base path, including unknown
// methods and paths, to keep refusals in the relay's vocabulary.
type Handler struct {
	cfg           Config
	core          *relay.Relay
	organisations map[string]*relay.Relay
	mux           *http.ServeMux
}

// New builds a handler with one set of limits for HTTP and the relay.
func New(cfg Config) (*Handler, error) {
	return newHandler(cfg, nil)
}

// NewPartitioned pins each organisation to one store for the lifetime of
// the handler. All its logs, quota reservations, handouts, access changes
// and retries stay together. The host must coordinate placement and
// maintenance across front ends. There is deliberately no fallback store.
func NewPartitioned(cfg Config, placement map[string]relay.Store) (*Handler, error) {
	if cfg.Enabled && (cfg.Store != nil || len(placement) == 0) {
		return nil, errors.New("relayhttp: expected explicit placement and no default store")
	}
	return newHandler(cfg, placement)
}

func newHandler(cfg Config, placement map[string]relay.Store) (*Handler, error) {
	if !cfg.Enabled {
		return &Handler{}, nil
	}
	cfg.BasePath = strings.TrimSuffix(cfg.BasePath, "/")
	if p := cfg.BasePath; p != "" && (p == "/" || !strings.HasPrefix(p, "/") || path.Clean(p) != p || strings.ContainsAny(p, "{}?#% \t\r\n")) {
		return nil, errors.New("relayhttp: expected a literal absolute base path")
	}
	if (cfg.Store == nil && placement == nil) || cfg.People == nil || cfg.Authenticate == nil || cfg.Admit == nil || cfg.Allow == nil {
		return nil, errors.New("relayhttp: missing store, people, authentication, admission or rate limiter")
	}
	l := cfg.Limits
	if l.EntryBytes < 1 || l.EntryBytes > relay.MaxEntryBytes || l.Wait <= 0 || l.WaitsPerDevice < 1 ||
		l.RequestsPerMinute < 1 || l.TakesPerMinute < 1 || l.OrganisationBytes < 1 || l.DirectoryBytes < 1 || l.RetentionDays < 1 {
		return nil, errors.New("relayhttp: invalid relay limits")
	}
	h := &Handler{cfg: cfg, mux: http.NewServeMux()}
	if placement == nil {
		h.core = relay.NewRelay(cfg.Store, cfg.People, l)
	} else {
		h.organisations = make(map[string]*relay.Relay, len(placement))
		for org, store := range placement {
			if org == "" || store == nil {
				return nil, errors.New("relayhttp: missing organisation or partition")
			}
			h.organisations[org] = relay.NewRelay(store, cfg.People, l)
		}
	}
	for _, route := range h.Routes() {
		h.mux.HandleFunc(route.Method+" "+route.Pattern, func(w http.ResponseWriter, r *http.Request) {
			h.serve(w, r, route)
		})
	}
	return h, nil
}

func (h *Handler) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Cache-Control", "no-store")
	base := h.cfg.BasePath
	if !h.cfg.Enabled || (r.URL.Path != base && !strings.HasPrefix(r.URL.Path, base+"/")) {
		http.NotFound(w, r)
		return
	}
	// ServeMux also accepts HEAD for GET and redirects unclean paths.
	// Neither is a relay route. Authenticate even for an unknown route.
	_, pattern := h.mux.Handler(r)
	if !strings.HasPrefix(pattern, r.Method+" ") || path.Clean(r.URL.EscapedPath()) != r.URL.EscapedPath() {
		h.serve(w, r, Route{BodyLimit: smallBody})
		return
	}
	h.mux.ServeHTTP(w, r)
}

func (h *Handler) serve(w http.ResponseWriter, r *http.Request, route Route) {
	c, body, err := h.prepare(w, r, route.BodyLimit)
	if err != nil {
		writeError(w, err)
		return
	}
	if route.run == nil {
		writeError(w, malformed("there is no such route"))
		return
	}
	if h.organisations != nil {
		// Select only after revalidating the caller. Never take a route
		// from a URL, a log identifier or a client-supplied header.
		core := h.organisations[c.Org]
		if core == nil {
			// A missing placement is an infrastructure failure. Avoid
			// presenting it as an empty list or a loss of access.
			writeJSON(w, http.StatusServiceUnavailable, map[string]string{"error": "organisation placement unavailable"})
			return
		}
		local := *h
		local.core = core
		h = &local
	}
	answer, err := route.run(h, r, c, body)
	switch {
	case err != nil:
		writeError(w, err)
	case route.ResponseStatus == http.StatusNoContent:
		w.WriteHeader(http.StatusNoContent)
	default:
		writeJSON(w, route.ResponseStatus, answer)
	}
}

func (h *Handler) authenticate(r *http.Request) (relay.Caller, error) {
	values := r.Header.Values("Authorization")
	if len(values) != 1 {
		return relay.Caller{}, ErrTokenRefused
	}
	token, ok := strings.CutPrefix(values[0], "Bearer ")
	token = strings.TrimSpace(token)
	if !ok || !strings.HasPrefix(token, "iag_") || len(token) == 4 || strings.ContainsAny(token, " \t\r\n,") {
		return relay.Caller{}, ErrTokenRefused
	}
	c, err := h.cfg.Authenticate(r.Context(), token)
	if err != nil {
		return relay.Caller{}, err
	}
	if c.Org == "" || c.Account == "" || c.Device == "" || c.Membership == "" {
		return relay.Caller{}, ErrTokenRefused
	}
	return c, nil
}

// Re-reading a credential must never switch identities mid-request.
func (h *Handler) admit(r *http.Request, c relay.Caller, verifyAgain bool) (relay.Caller, error) {
	if verifyAgain {
		now, err := h.authenticate(r)
		if err != nil {
			return relay.Caller{}, err
		}
		if now.Org != c.Org || now.Account != c.Account || now.Device != c.Device || now.Membership != c.Membership {
			return relay.Caller{}, ErrTokenRefused
		}
	}
	m, present, err := h.cfg.People.Member(r.Context(), c.Org, c.Account)
	if err != nil {
		return relay.Caller{}, err
	}
	if !present || m.ID != c.Membership {
		return relay.Caller{}, ErrTokenRefused
	}
	c.Administrator = m.Administrator
	return c, h.cfg.Admit(r.Context(), c)
}

func (h *Handler) prepare(w http.ResponseWriter, r *http.Request, limit int64) (relay.Caller, []byte, error) {
	c, err := h.authenticate(r)
	if err != nil {
		return c, nil, err
	}
	if err := h.charge(r.Context(), RateKey{Scope: Requests, Device: c.Device}); err != nil {
		return c, nil, err
	}
	hasBody := r.Body != nil && r.Body != http.NoBody
	var body []byte
	if r.ContentLength > limit {
		return c, nil, tooLarge(limit)
	}
	if hasBody {
		body, err = io.ReadAll(http.MaxBytesReader(w, r.Body, limit))
		var over *http.MaxBytesError
		if errors.As(err, &over) {
			return c, nil, tooLarge(limit)
		}
	}
	if err != nil || (r.ContentLength > 0 && int64(len(body)) != r.ContentLength) || r.Context().Err() != nil {
		return c, nil, malformed("the body could not be read")
	}
	c, err = h.admit(r, c, hasBody)
	return c, body, err
}

func (h *Handler) charge(ctx context.Context, key RateKey) error {
	perMinute, setting := h.cfg.Limits.RequestsPerMinute, relay.SettingRequestsPerMinute
	if key.Scope != Requests {
		perMinute, setting = h.cfg.Limits.TakesPerMinute, relay.SettingTakesPerMinute
	}
	delay, err := h.cfg.Allow(ctx, key, perMinute)
	if err != nil {
		return err
	}
	if delay < 0 {
		return errors.New("relayhttp: negative retry delay")
	}
	if delay > 0 {
		return &relay.Refusal{Code: relay.CodeRateExceeded, Text: "too many requests: ask again later", Setting: setting, RetryAfter: delay}
	}
	return nil
}

func malformed(text string) error {
	return &relay.Refusal{Code: relay.CodeMalformed, Text: text}
}

func tooLarge(limit int64) error {
	if limit > smallBody {
		return relay.EntryTooLarge()
	}
	return malformed("the body is larger than this route takes")
}

func writeError(w http.ResponseWriter, err error) {
	var refusal *relay.Refusal
	switch {
	case errors.Is(err, ErrTokenRefused):
		refusal = &relay.Refusal{Code: relay.CodeTokenRefused, Text: ErrTokenRefused.Error()}
	case errors.Is(err, ErrNotEnabled):
		refusal = &relay.Refusal{Code: relay.CodeNotEnabled, Text: ErrNotEnabled.Error()}
	case !errors.As(err, &refusal) || refusal == nil || refusal.Status() == 0:
		writeJSON(w, http.StatusInternalServerError, map[string]string{"error": "internal server error"})
		return
	}
	if refusal.Code == relay.CodeRateExceeded {
		w.Header().Set("Retry-After", strconv.Itoa(max(1, int(math.Ceil(refusal.RetryAfter.Seconds())))))
	}
	writeJSON(w, refusal.Status(), refusal)
}

func writeJSON(w http.ResponseWriter, status int, v any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(v)
}
