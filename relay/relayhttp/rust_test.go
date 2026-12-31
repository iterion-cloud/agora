package relayhttp_test

import (
	"bytes"
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
	"fmt"
	"math/big"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"sync"
	"testing"
	"time"

	"github.com/iterion-cloud/agora/relay"
	"github.com/iterion-cloud/agora/relay/relayhttp"
)

// Only synthetic identities live here. Each test owns a fresh relay.
type seats map[string]relay.Caller

func (s seats) Member(_ context.Context, org, account string) (relay.Member, bool, error) {
	for _, c := range s {
		if c.Org == org && c.Account == account {
			return relay.Member{ID: c.Membership, Administrator: c.Administrator}, true, nil
		}
	}
	return relay.Member{}, false, nil
}
func (s seats) Memberships(_ context.Context, org string) (map[string]string, error) {
	out := map[string]string{}
	for _, c := range s {
		if c.Org == org {
			out[c.Account] = c.Membership
		}
	}
	return out, nil
}
func (s seats) DeviceOwner(_ context.Context, org, device string) (string, bool, error) {
	for _, c := range s {
		if c.Org == org && c.Device == device {
			return c.Account, true, nil
		}
	}
	return "", false, nil
}

const mount = "/workspace/messages"

func (s seats) handler(t *testing.T) http.Handler {
	t.Helper()
	h, err := relayhttp.New(relayhttp.Config{
		Enabled: true, BasePath: mount, Store: relay.NewMemoryStore(), People: s,
		Limits: relay.Limits{EntryBytes: 1 << 20, Wait: 30 * time.Second, RetentionDays: 45, RequestsPerMinute: 600, TakesPerMinute: 60, WaitsPerDevice: 16, OrganisationBytes: 5 << 30, DirectoryBytes: 16 << 20},
		Authenticate: func(_ context.Context, token string) (relay.Caller, error) {
			if c, ok := s[token]; ok {
				return c, nil
			}
			return relay.Caller{}, relayhttp.ErrTokenRefused
		},
		Admit: func(_ context.Context, c relay.Caller) error {
			if c.Org == "disabled" {
				return relayhttp.ErrNotEnabled
			}
			return nil
		},
		// The rate limiter has its own tests. The two clients run without delays.
		Allow: func(context.Context, relayhttp.RateKey, int64) (time.Duration, error) { return 0, nil },
	})
	if err != nil {
		t.Fatal(err)
	}
	return h
}

func rustProgram(t *testing.T, name string) string {
	t.Helper()
	path := os.Getenv(name)
	if path == "" {
		if os.Getenv("AGORA_TEST_CLIENT") != "" || os.Getenv("AGORA_TEST_CONFORMANCE") != "" {
			t.Fatalf("missing %s", name)
		}
		t.Skip("run relay/scripts/test-http.sh to exercise both Rust programs")
	}
	return path
}

// No environment, raw responses or child diagnostics pass into a test log.
func rustReport(t *testing.T, cmd *exec.Cmd) []byte {
	t.Helper()
	report, err := cmd.Output()
	if err != nil {
		if cmd.ProcessState == nil {
			t.Fatal("could not start the Rust program")
		}
		t.Fatalf("Rust program exited with status %d", cmd.ProcessState.ExitCode())
	}
	return report
}

func TestRustConformance(t *testing.T) {
	program := rustProgram(t, "AGORA_TEST_CONFORMANCE")
	users := seats{}
	tokens := map[string]string{}
	add := func(seat, org, account string, admin bool) {
		token := "iag_" + rand.Text()
		tokens[seat] = token
		users[token] = relay.Caller{Org: org, Account: account, Device: fmt.Sprintf("%032x", len(tokens)), Membership: org + "-" + account, Administrator: admin}
	}
	add("administrator", "one", "admin", true)
	add("first", "one", "first", false)
	add("first_again", "one", "first", false)
	add("second", "one", "second", false)
	add("third", "one", "third", false)
	add("outsider", "two", "outside", true)
	add("off", "disabled", "off", true)
	server := httptest.NewServer(users.handler(t))
	defer server.Close()
	data, err := json.Marshal(map[string]any{"address": server.URL + mount, "tokens": tokens})
	if err != nil {
		t.Fatal(err)
	}
	config := filepath.Join(t.TempDir(), "target.json")
	if err := os.WriteFile(config, data, 0600); err != nil {
		t.Fatal(err)
	}
	cmd := exec.CommandContext(t.Context(), program, config)
	cmd.Env = []string{}
	report := rustReport(t, cmd)
	passed := bytes.Count(report, []byte("ok      "))
	if passed < 31 || !bytes.HasSuffix(bytes.TrimSpace(report), fmt.Appendf(nil, "\n%d of %d checks pass", passed, passed)) {
		t.Fatalf("incomplete checker report (%d checks)", passed)
	}
	t.Logf("agora.relay/0: %d checks passed", passed)
}

// Give the actual HTTPS client a private test trust anchor. Its transport
// settings for certificate verification and hybrid key exchange stay intact.
func loopbackTLS(t *testing.T) *tls.Config {
	t.Helper()
	key, err := ecdsa.GenerateKey(elliptic.P384(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	now := time.Now()
	leaf := &x509.Certificate{
		SerialNumber: big.NewInt(1), NotBefore: now.Add(-time.Minute), NotAfter: now.Add(time.Hour),
		IPAddresses: []net.IP{net.IPv4(127, 0, 0, 1), net.IPv6loopback},
		KeyUsage:    x509.KeyUsageDigitalSignature, ExtKeyUsage: []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth},
	}
	der, err := x509.CreateCertificate(rand.Reader, leaf, leaf, &key.PublicKey, key)
	if err != nil {
		t.Fatal(err)
	}
	return &tls.Config{MinVersion: tls.VersionTLS13, CurvePreferences: []tls.CurveID{tls.SecP384r1MLKEM1024}, Certificates: []tls.Certificate{{Certificate: [][]byte{der}, PrivateKey: key}}}
}

func TestRustClient(t *testing.T) {
	program := rustProgram(t, "AGORA_TEST_CLIENT")
	dir := t.TempDir()
	token := "iag_" + rand.Text()
	users := seats{}
	handler := users.handler(t)
	// The Rust fixture creates its device locally and supplies the public ID
	// before its first request. The server already owns the token and account.
	enroll := sync.OnceValue(func() bool {
		id, err := os.ReadFile(filepath.Join(dir, "device"))
		if err != nil || len(id) != 32 {
			return false
		}
		users[token] = relay.Caller{Org: "one", Account: "author", Device: string(id), Membership: "current", Administrator: true}
		return true
	})
	server := httptest.NewUnstartedServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if !enroll() {
			w.WriteHeader(http.StatusForbidden)
			return
		}
		handler.ServeHTTP(w, r)
	}))
	server.TLS = loopbackTLS(t)
	server.StartTLS()
	defer server.Close()
	for file, data := range map[string][]byte{"address": []byte(server.URL + mount), "token": []byte(token), "authority.der": server.Certificate().Raw} {
		if err := os.WriteFile(filepath.Join(dir, file), data, 0600); err != nil {
			t.Fatal(err)
		}
	}
	cmd := exec.CommandContext(t.Context(), program, "--exact", "send_and_read_back", "--ignored")
	cmd.Env = []string{"AGORA_TEST_CLIENT_DIR=" + dir}
	report := rustReport(t, cmd)
	if !bytes.Contains(report, []byte("test send_and_read_back ... ok")) {
		t.Fatal("the HTTPS client test did not run")
	}
}
