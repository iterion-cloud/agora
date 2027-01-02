package relayhttp

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"testing"

	"github.com/iterion-cloud/agora/relay"
)

type tenantPeople struct{ members }

func (tenantPeople) Member(context.Context, string, string) (relay.Member, bool, error) {
	return relay.Member{ID: "first"}, true, nil
}

func partitionConfig() Config {
	cfg := fixture()
	cfg.Store = nil
	cfg.People = tenantPeople{}
	cfg.Authenticate = func(_ context.Context, token string) (relay.Caller, error) {
		switch token {
		case "iag_a", "iag_b", "iag_unplaced":
			return relay.Caller{Org: token[4:], Device: device, Membership: "first", Account: "member"}, nil
		default:
			return relay.Caller{}, ErrTokenRefused
		}
	}
	return cfg
}

func TestExplicitPlacement(t *testing.T) {
	cfg := partitionConfig()
	for _, invalid := range []map[string]relay.Store{nil, {}, {"": relay.NewMemoryStore()}, {"a": nil}} {
		if _, err := NewPartitioned(cfg, invalid); err == nil {
			t.Fatal("invalid placement accepted")
		}
	}
	if _, err := NewPartitioned(fixture(), map[string]relay.Store{"a": relay.NewMemoryStore()}); err == nil {
		t.Fatal("ambiguous default store")
	}
}

func TestTenantPlacementRestart(t *testing.T) {
	root := t.TempDir()
	var first, second relay.LogView
	for pass := range 2 {
		open := func(org string) *relay.MemoryStore {
			s, err := relay.OpenFile(filepath.Join(root, org))
			if err != nil {
				t.Fatal(err)
			}
			return s
		}
		a, b := open("a"), open("b")
		placement := map[string]relay.Store{"a": a, "b": b}
		h, err := NewPartitioned(partitionConfig(), placement)
		if err != nil {
			t.Fatal(err)
		}
		// Editing the host's map cannot move traffic between live stores.
		placement["a"] = b
		delete(placement, "b")
		call := func(org, method, path, body string) *httptest.ResponseRecorder {
			r := request(method, path, body)
			r.Header.Set("Authorization", "Bearer iag_"+org)
			r.Header.Set("X-Organisation", "b")
			return send(h, r)
		}
		create := func(org string) relay.LogView {
			w := call(org, "POST", "/v0/logs", createBody)
			var v relay.LogView
			if w.Code != http.StatusOK || json.Unmarshal(w.Body.Bytes(), &v) != nil || v.Log == "" {
				t.Fatalf("create on %s returned %d", org, w.Code)
			}
			return v
		}
		x, y := create("a"), create("b")
		if pass == 0 {
			first, second = x, y
		}
		if x != first || y != second || x.Log == y.Log {
			t.Fatal("wrong durable retry identity")
		}
		for org, want := range map[string]relay.LogView{"a": x, "b": y} {
			var list relay.Logs
			w := call(org, "GET", "/v0/logs", "")
			if w.Code != 200 || json.Unmarshal(w.Body.Bytes(), &list) != nil || len(list.Logs) != 1 || list.Logs[0] != want {
				t.Fatal("incomplete or foreign listing")
			}
		}
		for store, org := range map[*relay.MemoryStore]string{a: "a", b: "b"} {
			other := "a"
			if org == "a" {
				other = "b"
			}
			stored, err := store.ListLogs(t.Context(), other, "member")
			if err != nil || len(stored) != 0 {
				t.Fatal("cross-partition write")
			}
		}
		if w := call("a", "GET", "/v0/logs/"+y.Log+"/entries", ""); w.Code != 404 {
			t.Fatal("looked up foreign log")
		}
		if w := call("unplaced", "GET", "/v0/logs", ""); w.Code != 503 || w.Header().Get("Cache-Control") != "no-store" {
			t.Fatal("lost placement presented as an answer")
		}
		if err := a.Close(); err != nil {
			t.Fatal(err)
		}
		// A failed mutation must never be attempted on the remaining store.
		newBody := `{"request":"44444444444444444444444444444444","audience":"members"}`
		if w := call("a", "POST", "/v0/logs", newBody); w.Code != http.StatusInternalServerError {
			t.Fatalf("unexpected response on failed partition: %d", w.Code)
		}
		if create("b") != y {
			t.Fatal("other partition affected by closed writer")
		}
		if err := b.Close(); err != nil {
			t.Fatal(err)
		}
	}
}
