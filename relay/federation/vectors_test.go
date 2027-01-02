package federation

import (
	"bytes"
	"context"
	"crypto/sha512"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/iterion-cloud/agora/relay"
)

func check(t testing.TB, err error) {
	t.Helper()
	if err != nil {
		t.Fatal(err)
	}
}

func vector(t *testing.T, name string, v any) {
	t.Helper()
	file, err := os.Open(filepath.Join("..", "..", "federation", "vectors", name+".json"))
	check(t, err)
	defer file.Close()
	d := json.NewDecoder(file)
	d.DisallowUnknownFields()
	check(t, d.Decode(v))
	if d.Decode(new(any)) != io.EOF {
		t.Fatal("trailing data")
	}
}

func TestEventVector(t *testing.T) {
	var v struct {
		Event  Event  `json:"event"`
		Digest string `json:"digest"`
		Host   string `json:"host_input_digest"`
		Peer   string `json:"peer_input_digest"`
	}
	vector(t, "event", &v)
	if v.Event.Digest() != v.Digest {
		t.Fatal("event digest differs")
	}
	for role, want := range map[string]string{"host": v.Host, "peer": v.Peer} {
		d := sha512.Sum384(v.Event.SigningBytes(role))
		if hex.EncodeToString(d[:]) != want {
			t.Fatalf("wrong signing input for %s", role)
		}
	}
}

// Post-verification vectors inject verifier results. No test proof can
// stand in for a credential outside this package's test binary.
var approved = []byte("fixture consent")

func fixture() Config {
	return Config{
		Host: "a", Peer: "b", Log: strings.Repeat("a", 32), Owner: Identity{"a", "owner", strings.Repeat("b", 32), "member"},
		HostPin: strings.Repeat("1", 96), PeerPin: strings.Repeat("2", 96), Expires: 10000,
		Verify: func(_ context.Context, q Check) error {
			if !bytes.Equal(q.Proof, approved) {
				return ErrDenied
			}
			return nil
		},
		Live: func(context.Context, Event) error { return nil },
		Now:  func() time.Time { return time.Unix(100, 0) },
		Seal: func(_ context.Context, e Event) (Evidence, error) {
			v := Evidence{Event: e, Host: bytes.Repeat([]byte{1}, signatureSize)}
			if e.Op == "accept" {
				v.Peer = bytes.Repeat([]byte{2}, signatureSize)
			}
			return v, nil
		},
		Validate: func(_ context.Context, v Evidence) error {
			if !bytes.Equal(v.Host, bytes.Repeat([]byte{1}, signatureSize)) ||
				(v.Event.Op == "accept" && !bytes.Equal(v.Peer, bytes.Repeat([]byte{2}, signatureSize))) {
				return ErrDenied
			}
			return nil
		},
	}
}

func openChannel(t testing.TB, path string, cfg Config) *Channel {
	t.Helper()
	c, err := Open(path, cfg)
	check(t, err)
	t.Cleanup(func() { _ = c.Close() })
	return c
}

func note(i int) relay.Append {
	return relay.Append{Kind: relay.KindNote, Request: fmt.Sprintf("%032x", i),
		Cites: relay.Position{Digest: genesis}, Payload: []byte{0xc3, 0x83, 0x01, byte(i)}}
}

type step struct {
	Op, Invite, Principal, Device, Membership, Right, Expect string
	Expires, Now                                             int64
	Epoch                                                    uint64
	Live, Consent                                            bool
}

func TestAdmissionVectors(t *testing.T) {
	var suite struct {
		Profile, Host, Peer, Log string
		Cases                    []struct {
			Name  string
			Steps []json.RawMessage
		}
	}
	vector(t, "admission", &suite)
	cfg := fixture()
	if suite.Profile != Profile || suite.Host != cfg.Host || suite.Peer != cfg.Peer || suite.Log != cfg.Log || len(suite.Cases) == 0 {
		t.Fatal("wrong vector binding")
	}
	fields := map[string]string{
		"invite": "invite principal device membership right expires",
		"accept": "invite principal device membership live consent",
		"append": "invite epoch live", "read": "invite epoch live", "withdraw": "invite", "resume": "epoch live",
	}
	for _, test := range suite.Cases {
		t.Run(test.Name, func(t *testing.T) {
			var s step
			var guest Identity
			cfg := fixture()
			cfg.Now = func() time.Time { return time.Unix(s.Now, 0) }
			cfg.Live = func(context.Context, Event) error {
				if !s.Live {
					return ErrSuspended
				}
				return nil
			}
			path := filepath.Join(t.TempDir(), "channel")
			c := openChannel(t, path, cfg)
			ctx := t.Context()
			for i, raw := range test.Steps {
				var object map[string]json.RawMessage
				check(t, json.Unmarshal(raw, &object))
				s = step{}
				check(t, json.Unmarshal(raw, &s))
				for _, name := range strings.Fields("op expect now " + fields[s.Op]) {
					if data, ok := object[name]; !ok || bytes.Equal(data, []byte("null")) {
						t.Fatalf("missing field %s", name)
					}
					delete(object, name)
				}
				if len(object) != 0 {
					t.Fatal("unknown trace field")
				}
				who := Identity{cfg.Peer, s.Principal, s.Device, s.Membership}
				access := Access{guest, s.Invite, s.Epoch, approved}
				var err error
				var got string
				switch s.Op {
				case "invite":
					_, err = c.Invite(ctx, Invitation{s.Invite, who, s.Right, s.Expires}, approved)
					got = "invited"
				case "accept":
					proof := approved
					if !s.Consent {
						proof = []byte("missing")
					}
					_, err = c.Accept(ctx, s.Invite, who, proof)
					if err == nil {
						guest = who
					}
					got = "admitted"
				case "append":
					_, err = c.Append(ctx, access, note(i+1))
					got = "allowed"
				case "read":
					_, err = c.Read(ctx, access, 0)
					got = "allowed"
				case "withdraw":
					var result Event
					result, err = c.Withdraw(ctx, s.Invite, cfg.Owner, approved)
					got = "frozen"
					if result.Op == "cancel" {
						got = "cancelled"
					}
				case "resume":
					_, err = c.Resume(ctx, s.Epoch, approved)
					got = "resumed"
				default:
					t.Fatal("unknown operation")
				}
				switch {
				case errors.Is(err, ErrDenied):
					got = "denied"
				case errors.Is(err, ErrSuspended):
					got = "suspended"
				case err != nil:
					t.Fatal(err)
				}
				if got != s.Expect {
					t.Fatalf("step %d %s: got %s, expected %s", i, s.Op, got, s.Expect)
				}
				before, err := c.History(0)
				check(t, err)
				check(t, c.Close())
				c = openChannel(t, path, cfg)
				after, err := c.History(0)
				check(t, err)
				if !reflect.DeepEqual(before, after) {
					t.Fatalf("history changed after step %d", i)
				}
			}
		})
	}
}
