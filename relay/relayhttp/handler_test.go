package relayhttp

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"maps"
	"net/http"
	"net/http/httptest"
	"reflect"
	"slices"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/iterion-cloud/agora/relay"
)

const (
	device     = "11111111111111111111111111111111"
	target     = "22222222222222222222222222222222"
	createBody = `{"request":"33333333333333333333333333333333","audience":"members"}`
)

type members map[string]relay.Member

func (m members) Member(_ context.Context, org, account string) (relay.Member, bool, error) {
	row, ok := m[account]
	return row, ok && org == "org", nil
}

func (m members) Memberships(context.Context, string) (map[string]string, error) {
	out := map[string]string{}
	for account, row := range m {
		out[account] = row.ID
	}
	return out, nil
}

func (members) DeviceOwner(_ context.Context, org, id string) (string, bool, error) {
	return "member", org == "org" && id == device, nil
}

func fixture() Config {
	return Config{
		Enabled: true, Store: relay.NewMemoryStore(),
		People: members{"member": {ID: "first"}},
		Limits: relay.Limits{EntryBytes: 200_000, Wait: 30 * time.Second, RetentionDays: 45, RequestsPerMinute: 600, TakesPerMinute: 60, WaitsPerDevice: 1, OrganisationBytes: 1 << 30, DirectoryBytes: 1 << 20},
		Authenticate: func(_ context.Context, token string) (relay.Caller, error) {
			if token != "iag_fixture" {
				return relay.Caller{}, ErrTokenRefused
			}
			return relay.Caller{Org: "org", Account: "member", Device: device, Membership: "first"}, nil
		},
		Admit: func(context.Context, relay.Caller) error { return nil },
		Allow: func(context.Context, RateKey, int64) (time.Duration, error) { return 0, nil },
	}
}

func handler(t *testing.T, cfg Config) *Handler {
	t.Helper()
	h, err := New(cfg)
	if err != nil {
		t.Fatal(err)
	}
	return h
}

func request(method, path, body string) *http.Request {
	r := httptest.NewRequest(method, path, strings.NewReader(body))
	r.Header.Set("Authorization", "Bearer iag_fixture")
	return r
}

func send(h *Handler, r *http.Request) *httptest.ResponseRecorder {
	w := httptest.NewRecorder()
	h.ServeHTTP(w, r)
	return w
}

func refused(t *testing.T, w *httptest.ResponseRecorder, status int, code string) relay.Refusal {
	t.Helper()
	var refusal relay.Refusal
	if w.Code != status || w.Header().Get("Content-Type") != "application/json" || w.Header().Get("Cache-Control") != "no-store" ||
		json.Unmarshal(w.Body.Bytes(), &refusal) != nil || string(refusal.Code) != code || refusal.Text == "" {
		t.Fatalf("HTTP %d, want %d with JSON refusal %s and no-store", w.Code, status, code)
	}
	return refusal
}

// Keep the Iterion baseline independent of what the adapter registers.
func TestRouteInventory(t *testing.T) {
	const (
		small   = 64 << 10
		payload = small + 266_668 // 200,000 bytes encoded as padded base64
	)
	want := map[string]struct {
		request, response, query, statuses string
		limit                              int64
	}{
		"GET /versions":                          {"", "Versions", "", "200 400 401 403 429", small},
		"GET /v0/relay":                          {"", "Hello", "", "200 400 401 403 429", small},
		"GET /v0/logs":                           {"", "Logs", "all:boolean", "200 400 401 403 429", small},
		"POST /v0/logs":                          {"CreateLog", "LogView", "", "200 400 401 403 409 429 507", small},
		"DELETE /v0/logs/{log}":                  {"", "", "", "204 400 401 403 404 429", small},
		"GET /v0/logs/{log}/entries":             {"", "Page", "after:integer", "200 400 401 403 404 429", small},
		"POST /v0/logs/{log}/entries":            {"Append", "Appended", "", "200 400 401 403 404 409 413 429 507", payload},
		"POST /v0/wait":                          {"Wait", "Ready", "", "200 400 401 403 429 503", small},
		"GET /v0/logs/{log}/access":              {"", "Access", "", "200 400 401 403 404 429", small},
		"PUT /v0/logs/{log}/access/{account}":    {"Grant", "", "", "204 400 401 403 404 429", small},
		"DELETE /v0/logs/{log}/access/{account}": {"", "", "", "204 400 401 403 404 429", small},
		"GET /v0/key-packages":                   {"", "Stock", "", "200 400 401 403 429", small},
		"POST /v0/key-packages":                  {"Publish", "Stock", "", "200 400 401 403 413 429 507", payload},
		"POST /v0/key-packages/take":             {"Take", "Taken", "", "200 400 401 403 404 409 429 507", small},
	}
	cfg := fixture()
	cfg.BasePath = "/api/agora/"
	disabled := false
	cfg.Admit = func(context.Context, relay.Caller) error {
		if disabled {
			return ErrNotEnabled
		}
		return nil
	}
	h := handler(t, cfg)
	name := func(v any) string {
		if v == nil {
			return ""
		}
		return reflect.TypeOf(v).Name()
	}
	for _, route := range h.Routes() {
		suffix, ok := strings.CutPrefix(route.Pattern, "/api/agora")
		key := route.Method + " " + suffix
		expected, exists := want[key]
		if !ok || !exists {
			t.Fatalf("unexpected route %s", key)
		}
		delete(want, key)
		t.Run(key, func(t *testing.T) {
			var query []string
			for _, p := range route.Query {
				query = append(query, p.Name+":"+p.Type)
			}
			if name(route.Request) != expected.request || name(route.Response) != expected.response ||
				strings.Join(query, ",") != expected.query || route.BodyLimit != expected.limit || route.Description == "" {
				t.Error("route shape changed")
			}
			statuses := []string{strconv.Itoa(route.ResponseStatus)}
			for _, s := range slices.Sorted(maps.Keys(route.Errors)) {
				statuses = append(statuses, strconv.Itoa(s))
			}
			if got := strings.Join(statuses, " "); got != expected.statuses {
				t.Errorf("statuses %q, want %q", got, expected.statuses)
			}
			path := strings.NewReplacer("{log}", target, "{account}", "other").Replace(route.Pattern)
			disabled = true
			anonymous := request(route.Method, path, "")
			anonymous.Header.Del("Authorization")
			refused(t, send(h, anonymous), 401, "token_refused")
			refused(t, send(h, request(route.Method, path, "")), 403, "not_enabled")
			disabled = false
			// Exercise the real HTTP limit irrespective of body validity.
			r := request(route.Method, path, "")
			r.ContentLength = expected.limit + 1
			w := send(h, r)
			if expected.limit == small {
				refused(t, w, 400, "malformed")
			} else if refused(t, w, 413, "entry_too_large").Setting != "entry_bytes" {
				t.Error("oversized payload lost its setting")
			}
		})
	}
	if len(want) != 0 {
		t.Errorf("missing routes: %v", slices.Sorted(maps.Keys(want)))
	}
}

func TestDisabledAndInvalidHosts(t *testing.T) {
	h := handler(t, Config{})
	if len(h.Routes()) != 0 || send(h, request("GET", "/versions", "")).Code != 404 {
		t.Fatal("disabled host exposed a route")
	}
	for _, p := range []string{"not-absolute", "//", "/../escape", "/a//b", "/{host}", "/name?query"} {
		cfg := fixture()
		cfg.BasePath = p
		if _, err := New(cfg); err == nil {
			t.Errorf("accepted invalid mount %q", p)
		}
	}
	for _, omit := range []func(*Config){
		func(c *Config) { c.Authenticate = nil }, func(c *Config) { c.Admit = nil }, func(c *Config) { c.Allow = nil },
		func(c *Config) { c.People = nil }, func(c *Config) { c.Store = nil }, func(c *Config) { c.Limits.EntryBytes = relay.MaxEntryBytes + 1 },
	} {
		cfg := fixture()
		omit(&cfg)
		if _, err := New(cfg); err == nil {
			t.Error("accepted incomplete host")
		}
	}
}

func TestStrictRoutes(t *testing.T) {
	cfg := fixture()
	cfg.BasePath = "/custom"
	h := handler(t, cfg)
	if w := send(h, request("GET", "/versions", "")); w.Code != 404 {
		t.Error("route escaped mount")
	}
	for _, pair := range [][2]string{
		{"GET", "/custom"}, {"GET", "/custom/"}, {"GET", "/custom//versions"}, {"GET", "/custom/v1/relay"},
		{"HEAD", "/custom/v0/relay"}, {"POST", "/custom/versions"}, {"PATCH", "/custom/v0/logs"},
		{"GET", "/custom/v0/logs?all=false"}, {"GET", "/custom/v0/logs?all=true&all=true"},
	} {
		r := request(pair[0], pair[1], "")
		refused(t, send(h, r), 400, "malformed")
		r.Header.Del("Authorization")
		refused(t, send(h, r), 401, "token_refused")
	}
	for _, s := range []string{
		strings.Replace(createBody, "{", `{"audience":"members",`, 1),
		strings.Replace(createBody, "request", "Request", 1),
		strings.Replace(createBody, "{", `{"extra":true,`, 1),
		createBody + createBody,
	} {
		refused(t, send(h, request("POST", "/custom/v0/logs", s)), 400, "malformed")
	}
}

func TestCallerStanding(t *testing.T) {
	cfg := fixture()
	h := handler(t, cfg)
	for _, header := range [][]string{nil, {"Basic iag_fixture"}, {"Bearer invalid"}, {"Bearer iag_unknown"}, {"Bearer iag_fixture", "Bearer iag_fixture"}} {
		r := request("GET", "/versions", "")
		r.Header["Authorization"] = header
		r.Header.Set("Cookie", "device=iag_fixture")
		refused(t, send(h, r), 401, "token_refused")
	}
	rows := cfg.People.(members)
	check := func() *httptest.ResponseRecorder { return send(h, request("GET", "/v0/logs?all=true", "")) }
	refused(t, check(), 403, "not_allowed")
	rows["member"] = relay.Member{ID: "first", Administrator: true}
	if check().Code != 200 {
		t.Error("promotion not reflected")
	}
	delete(rows, "member")
	refused(t, check(), 401, "token_refused")
	rows["member"] = relay.Member{ID: "second", Administrator: true}
	refused(t, check(), 401, "token_refused")
	// An unavailable host dependency is not a revoked token. No diagnostic
	// from the host should be visible in the reply.
	cfg.Authenticate = func(context.Context, string) (relay.Caller, error) {
		return relay.Caller{}, errors.New("private diagnostic")
	}
	w := send(handler(t, cfg), request("GET", "/versions", ""))
	if w.Code != 500 || strings.Contains(w.Body.String(), "private diagnostic") {
		t.Error("unexpected host failure response")
	}
}

// readFunc permits a test to interrupt an upload at an exact byte boundary.
type readFunc func([]byte) (int, error)

func (f readFunc) Read(p []byte) (int, error) { return f(p) }

func TestUploadAdmission(t *testing.T) {
	cfg := fixture()
	live := true
	initial := cfg.Authenticate
	cfg.Authenticate = func(ctx context.Context, s string) (relay.Caller, error) {
		if !live {
			return relay.Caller{}, ErrTokenRefused
		}
		return initial(ctx, s)
	}
	h := handler(t, cfg)
	r := request("POST", "/v0/logs", createBody)
	r.Body = io.NopCloser(readFunc(func(p []byte) (int, error) {
		live = false
		return copy(p, createBody), io.EOF
	}))
	refused(t, send(h, r), 401, "token_refused")
	r = request("POST", "/v0/logs", createBody)
	r.Body = io.NopCloser(readFunc(func([]byte) (int, error) {
		t.Fatal("read an unauthenticated body")
		return 0, io.EOF
	}))
	refused(t, send(h, r), 401, "token_refused")
	live = true
	r = request("POST", "/v0/logs", createBody)
	r.Body = io.NopCloser(readFunc(func(p []byte) (int, error) { return copy(p, createBody), io.ErrUnexpectedEOF }))
	refused(t, send(h, r), 400, "malformed")
	r = request("POST", "/v0/logs", createBody)
	r.ContentLength++
	refused(t, send(h, r), 400, "malformed")
	w := send(h, request("GET", "/v0/logs", ""))
	var logs relay.Logs
	if w.Code != 200 || json.Unmarshal(w.Body.Bytes(), &logs) != nil || len(logs.Logs) != 0 {
		t.Fatal("an interrupted or revoked upload committed a log")
	}
}

func TestChunkedLimits(t *testing.T) {
	h := handler(t, fixture())
	padded := strings.Repeat(" ", (64<<10)-len(createBody)) + createBody
	if w := send(h, request("POST", "/v0/logs", padded)); w.Code != 200 {
		t.Fatalf("largest small body: HTTP %d", w.Code)
	}
	over := request("POST", "/v0/logs", " "+padded)
	over.ContentLength = -1
	refused(t, send(h, over), 400, "malformed")
	over = request("POST", "/v0/key-packages", strings.Repeat("x", (64<<10)+266_669))
	over.ContentLength = -1
	refused(t, send(h, over), 413, "entry_too_large")
}

func TestRateScopes(t *testing.T) {
	take := fmt.Sprintf(`{"request":%q,"device":%q}`, device, target)
	keys := []RateKey{{Scope: Requests, Device: device}, {Scope: TakesBy, Device: device}, {Scope: TakesOf, Org: "org", Device: target}}
	for i, denied := range keys {
		t.Run(string(denied.Scope), func(t *testing.T) {
			cfg := fixture()
			var charged []RateKey
			cfg.Allow = func(_ context.Context, key RateKey, rate int64) (time.Duration, error) {
				charged = append(charged, key)
				if (key.Scope == Requests && rate != 600) || (key.Scope != Requests && rate != 60) {
					t.Error("wrong quota")
				}
				if key == denied {
					return 1500 * time.Millisecond, nil
				}
				return 0, nil
			}
			h := handler(t, cfg)
			w := send(h, request("POST", "/v0/key-packages/take", take))
			refusal := refused(t, w, 429, "rate_exceeded")
			want := "takes_per_minute"
			if i == 0 {
				want = "requests_per_minute"
			}
			if !slices.Equal(charged, keys[:i+1]) || refusal.Setting != want || w.Header().Get("Retry-After") != "2" {
				t.Error("incorrect rate scope, setting or retry delay")
			}
		})
	}
}

// observedStore signals that the relay has entered Wait and acquired its
// per-device slot. The tests need no sleeps or changes to the relay clock.
type observedStore struct {
	relay.Store
	polling, release chan struct{}
}

func (s *observedStore) Heads(ctx context.Context, ids []string) (map[string]relay.Head, error) {
	if s.polling != nil {
		select {
		case s.polling <- struct{}{}:
		default:
		}
		select {
		case <-s.release:
		case <-ctx.Done():
			return nil, ctx.Err()
		}
	}
	return s.Store.Heads(ctx, ids)
}

func TestWaitLifecycle(t *testing.T) {
	for _, event := range []string{"drain", "revoke", "disable", "cancel"} {
		t.Run(event, func(t *testing.T) {
			cfg := fixture()
			store := &observedStore{Store: cfg.Store, release: make(chan struct{})}
			cfg.Store = store
			drain := make(chan struct{})
			cfg.Draining = drain
			cfg.Admit = func(context.Context, relay.Caller) error {
				select {
				case <-store.release:
					switch event {
					case "revoke":
						return ErrTokenRefused
					case "disable":
						return ErrNotEnabled
					}
				default:
				}
				return nil
			}
			h := handler(t, cfg)
			w := send(h, request("POST", "/v0/logs", createBody))
			var log relay.LogView
			if w.Code != 200 || json.Unmarshal(w.Body.Bytes(), &log) != nil || log.Log == "" {
				t.Fatal("could not create fixture log")
			}
			// Creation also reads the head. Start observing only now.
			store.polling = make(chan struct{}, 1)
			after := 0
			if event == "revoke" || event == "disable" {
				// A mismatched head would disclose the log position immediately.
				after = 1
			}
			waiting := func() *http.Request {
				return request("POST", "/v0/wait", fmt.Sprintf(`{"after":{%q:%d}}`, log.Log, after))
			}
			ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
			defer cancel()
			done := make(chan *httptest.ResponseRecorder, 1)
			go func() { done <- send(h, waiting().WithContext(ctx)) }()
			select {
			case <-store.polling:
			case <-done:
				t.Fatal("wait returned without polling")
			case <-ctx.Done():
				t.Fatal("wait did not start")
			}
			if event == "cancel" {
				cancel()
			} else {
				full := send(h, waiting().WithContext(ctx))
				if refused(t, full, 429, "rate_exceeded").Setting != "waits_per_device" || full.Header().Get("Retry-After") != "1" {
					t.Fatal("concurrent wait lacks its own limit")
				}
				if event == "drain" {
					close(drain)
				}
				close(store.release)
			}
			select {
			case reply := <-done:
				switch event {
				case "drain":
					var ready relay.Ready
					if reply.Code != 200 || json.Unmarshal(reply.Body.Bytes(), &ready) != nil || len(ready.Logs)+len(ready.Unavailable) != 0 {
						t.Fatal("draining failed to release a pending wait")
					}
					refused(t, send(h, waiting()), 503, "draining")
				case "revoke":
					refused(t, reply, 401, "token_refused")
				case "disable":
					refused(t, reply, 403, "not_enabled")
				case "cancel":
					if reply.Code == 200 {
						t.Fatal("cancelled wait returned a successful response")
					}
				}
			case <-time.After(5 * time.Second):
				t.Fatal("wait did not end")
			}
		})
	}
}

func TestStructuredRefusals(t *testing.T) {
	cfg := fixture()
	cfg.Limits.OrganisationBytes = 1100 // room for the log and one short entry
	h := handler(t, cfg)
	w := send(h, request("POST", "/v0/logs", createBody))
	var log relay.LogView
	if w.Code != 200 || json.Unmarshal(w.Body.Bytes(), &log) != nil || log.Log == "" {
		t.Fatal("could not create fixture log")
	}
	path := "/v0/logs/" + log.Log
	appendToLog := func(id, kind string, position int) *httptest.ResponseRecorder {
		body := fmt.Sprintf(`{"request":%q,"kind":%q,"cites":{"number":%d,"digest":%q},"payload":"YQ=="}`, id, kind, position, strings.Repeat("0", 96))
		return send(h, request("POST", path+"/entries", body))
	}
	if appendToLog(device, "change", 0).Code != 200 {
		t.Fatal("could not append first change")
	}
	stale := appendToLog(target, "note", 0)
	refused(t, stale, 409, "stale_note")
	var fields map[string]any
	if json.Unmarshal(stale.Body.Bytes(), &fields) != nil || fields["last_change"] != float64(1) {
		t.Error("stale note lacks last_change")
	}
	full := appendToLog(target, "note", 1)
	if refused(t, full, 507, "volume_exceeded").Setting != "organisation_bytes" {
		t.Error("volume refusal lacks setting")
	}
	closed := send(h, request("DELETE", path, ""))
	if closed.Code != 204 || closed.Body.Len() != 0 {
		t.Error("closing a log must return an empty 204")
	}
	refused(t, appendToLog(target, "note", 1), 409, "log_closed")
	// A malformed append reveals nothing about a log the caller cannot see.
	refused(t, send(h, request("POST", "/v0/logs/"+target+"/entries", "{}")), 404, "unknown_log")
}
