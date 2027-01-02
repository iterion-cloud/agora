package sharedhttp

import (
	"bufio"
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"encoding/base64"
	"encoding/json"
	"io"
	"math/big"
	"net"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"testing"
	"time"
)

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

// A live Rust TLS client holds the connection while its local device signs
// the challenge. The test only transfers canonical request/response bytes.
func exchange(t *testing.T, h *Handler, sign func([]byte) []byte, out any) {
	t.Helper()
	server := httptest.NewUnstartedServer(h)
	server.TLS = loopbackTLS(t)
	server.Config.ReadHeaderTimeout = 5 * time.Second
	server.Config.ReadTimeout = 10 * time.Second
	server.Config.WriteTimeout = 45 * time.Second
	server.StartTLS()
	defer server.Close()
	bin := filepath.Join(filepath.Dir(os.Getenv("AGORA_TEST_FEDERATION")), "federation-link")
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, bin)
	cmd.Env = []string{}
	stdin, err := cmd.StdinPipe()
	requireOK(t, err)
	stdout, err := cmd.StdoutPipe()
	requireOK(t, err)
	requireOK(t, cmd.Start())
	defer func() {
		_ = stdin.Close()
		if cmd.Wait() != nil {
			t.Error("private HTTPS client failed")
		}
	}()
	port := server.Listener.Addr().(*net.TCPAddr).Port
	requireOK(t, json.NewEncoder(stdin).Encode(command{"port": port, "root": server.Certificate().Raw}))
	reader := bufio.NewReader(stdout)
	line, err := reader.ReadString('\n')
	requireOK(t, err)
	nonce, err := base64.StdEncoding.DecodeString(line)
	requireOK(t, err)
	data := sign(nonce)
	_, err = stdin.Write(append(data, '\n'))
	requireOK(t, err)
	requireOK(t, json.NewDecoder(io.LimitReader(reader, 16<<20)).Decode(out))
}
