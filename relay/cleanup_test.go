package relay

import (
	"context"
	"path/filepath"
	"testing"
)

func TestIdentityCleanupAfterCommit(t *testing.T) {
	for _, file := range []bool{false, true} {
		for _, op := range []string{"member", "account", "device"} {
			backend := "memory"
			if file {
				backend = "file"
			}
			t.Run(backend+"/"+op, func(t *testing.T) {
				path := filepath.Join(t.TempDir(), "state", "log")
				s := NewMemoryStore()
				if file {
					s = open(t, path)
				}
				done(t, s.CreateLog(t.Context(), Log{ID: "log", Org: "org", Request: "request", Places: []Place{{Account: "member"}}}))
				done(t, s.AddPackage(t.Context(), Package{ID: "package", Org: "org", Account: "member", Device: "device", Expires: 12}, 0))

				remove := func(ctx context.Context) error {
					switch op {
					case "account":
						return s.RemoveAccount(ctx, "member")
					case "member":
						return s.RemoveMember(ctx, "org", "member")
					default:
						return s.RemovePackages(ctx, "member", "device")
					}
				}
				check := func(store *MemoryStore, committed bool) {
					t.Helper()
					_, present := store.packages["package"]
					granted := len(store.logs["log"].Places) == 1
					wantPackage := !committed
					wantAccess := !committed || op == "device"
					if present != wantPackage || granted != wantAccess {
						t.Fatalf("committed=%v, package present=%v, access granted=%v", committed, present, granted)
					}
				}
				// Abort the first attempt by discarding its callback. The next
				// transaction must register its own cleanup and observe the old state.
				for _, commit := range []bool{false, true} {
					var callbacks []func() error
					ctx := WithAfterCommit(t.Context(), func(cleanup func() error) { callbacks = append(callbacks, cleanup) })
					done(t, remove(ctx))
					if len(callbacks) != 1 {
						t.Fatalf("registered %d cleanups, want 1", len(callbacks))
					}
					check(s, false)
					if file {
						check(onDisk(t, path), false)
					}
					if commit {
						done(t, callbacks[0]())
					}
				}
				check(s, true)
				if file {
					check(onDisk(t, path), true)
				}
			})
		}
	}
}
