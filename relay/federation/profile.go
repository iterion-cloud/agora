// Package federation implements the experimental two-operator admission
// profile. It is an opt-in library for isolated trials with synthetic data.
// It exposes neither a listener nor a route into an existing organisation.
package federation

import (
	"context"
	"crypto/sha512"
	"encoding/binary"
	"encoding/hex"
	"errors"
	"regexp"
	"strings"
	"time"

	"github.com/iterion-cloud/agora/relay"
)

const Profile = "agora.federation/1-experimental"

const (
	maxInteger    = 1<<53 - 1
	signatureSize = 4627 // ML-DSA-87
	maxProof      = 64 << 10
	checkDeadline = 2 * time.Second
)

var (
	ErrDenied    = errors.New("agora: shared operation denied")
	ErrSuspended = errors.New("agora: shared operation suspended")
	// ErrWithdrawn signals an authenticated negative status from Live.
	// Timeouts and unavailable status must return a different error.
	ErrWithdrawn = errors.New("agora: admission withdrawn")
	token        = regexp.MustCompile(`^[a-zA-Z0-9._-]{1,128}$`)
	localID      = regexp.MustCompile(`^[0-9a-f]{32}$`)
	digest       = regexp.MustCompile(`^[0-9a-f]{96}$`)
	genesis      = strings.Repeat("0", 96)
)

// Identity names an incarnation at the issuing operator.
type Identity struct {
	Origin     string `json:"origin"`
	Principal  string `json:"principal"`
	Device     string `json:"device"`
	Membership string `json:"membership"`
}

func (i Identity) valid() bool {
	return token.MatchString(i.Origin) && token.MatchString(i.Principal) &&
		token.MatchString(i.Device) && token.MatchString(i.Membership)
}

// Invitation comes from the configured owner of the hosting log.
type Invitation struct {
	ID      string
	Guest   Identity
	Right   string
	Expires int64
}

// Event is one immutable, ordered membership decision. Cutoff is an
// application log position, independent of the admission sequence.
type Event struct {
	Profile    string `json:"profile"`
	Host       string `json:"host"`
	Peer       string `json:"peer"`
	Log        string `json:"log"`
	Seq        uint64 `json:"seq"`
	Previous   string `json:"previous"`
	Op         string `json:"op"`
	Invite     string `json:"invite"`
	Principal  string `json:"principal"`
	Device     string `json:"device"`
	Membership string `json:"membership"`
	Expires    int64  `json:"expires"`
	Right      string `json:"right"`
	Epoch      uint64 `json:"epoch"`
	Local      string `json:"local"`
	Cutoff     uint64 `json:"cutoff"`
	Time       int64  `json:"time"`
}

func (e Event) guest() Identity {
	return Identity{e.Peer, e.Principal, e.Device, e.Membership}
}

func (e Event) protective() bool { return e.Op == "withdraw" || e.Op == "cancel" }

func (e Event) valid() bool {
	switch e.Op {
	case "invite", "accept", "withdraw", "resume", "cancel":
	default:
		return false
	}
	return e.Profile == Profile && token.MatchString(e.Host) && e.Host != e.Peer && localID.MatchString(e.Log) &&
		e.Seq > 0 && e.Seq <= maxInteger && digest.MatchString(e.Previous) &&
		token.MatchString(e.Invite) && e.guest().valid() && e.Expires > 0 && e.Expires <= maxInteger &&
		(e.Right == "read" || e.Right == "write") && e.Epoch <= maxInteger && localID.MatchString(e.Local) &&
		e.Local != e.Device && e.Cutoff <= maxInteger && e.Time >= 0 && e.Time <= maxInteger
}

func fields(parts ...[]byte) []byte {
	var out []byte
	for _, p := range parts {
		out = binary.BigEndian.AppendUint64(out, uint64(len(p)))
		out = append(out, p...)
	}
	return out
}

func number(n uint64) []byte { return binary.BigEndian.AppendUint64(nil, n) }

func (e Event) encoded() []byte {
	return fields([]byte("agora.federation/event/1-experimental"), []byte(e.Profile),
		[]byte(e.Host), []byte(e.Peer), []byte(e.Log), number(e.Seq), []byte(e.Previous),
		[]byte(e.Op), []byte(e.Invite), []byte(e.Principal), []byte(e.Device), []byte(e.Membership),
		number(uint64(e.Expires)), []byte(e.Right), number(e.Epoch), []byte(e.Local), number(e.Cutoff),
		number(uint64(e.Time)))
}

// Digest identifies a history prefix under this version's SHA-384 rule.
func (e Event) Digest() string {
	d := sha512.Sum384(e.encoded())
	return hex.EncodeToString(d[:])
}

// SigningBytes returns the role-specific ML-DSA-87 input. Unknown roles
// and invalid event fields have no such representation.
func (e Event) SigningBytes(role string) []byte {
	if !e.valid() || (role != "host" && role != "peer") {
		return nil
	}
	return fields([]byte("agora.federation/signature/1-experimental"), []byte(role), e.encoded())
}

// Evidence contains public verification material only. Peer is empty
// except on acceptance, where both operators must sign the same event.
type Evidence struct {
	Event Event  `json:"event"`
	Host  []byte `json:"host_signature"`
	Peer  []byte `json:"peer_signature"`
}

func (v Evidence) clone() Evidence {
	return Evidence{v.Event, append([]byte{}, v.Host...), append([]byte{}, v.Peer...)}
}

// Access binds the authenticated caller to one exact admission.
type Access struct {
	Caller Identity
	Invite string
	Epoch  uint64
	Proof  []byte
}

// Check is the complete authorization request. For appends verify the
// exact frame, request and local author. For reads and waits bind After.
// Never pass local account credentials to an operator.
type Check struct {
	Action string
	Caller Identity
	Event  Event
	Proof  []byte
	Note   relay.Append
	After  uint64
}

// Config is trusted host wiring. Only Now is optional. Verify must
// establish caller identity, current authority and local consent for
// the exact action, including verified group readiness on resume. Live
// confirms current status at both origins. Seal issues public evidence.
// Validate verifies both pinned issuers as applicable, even on restart.
// Callbacks run inside the channel gate, must honor context cancellation,
// must not re-enter this channel and must not retain caller-owned data.
type Config struct {
	Host, Peer, Log  string
	Owner            Identity
	HostPin, PeerPin string // Lowercase hex SHA-384 of the respective operator verification keys.
	Expires          int64  // Unix seconds, exclusive upper bound for shared use.
	Verify           func(context.Context, Check) error
	Live             func(context.Context, Event) error
	Seal             func(context.Context, Event) (Evidence, error)
	Validate         func(context.Context, Evidence) error
	Now              func() time.Time
}

func (c Config) valid() bool {
	return c.Owner.valid() && c.Owner.Origin == c.Host && c.Host != c.Peer && token.MatchString(c.Peer) &&
		digest.MatchString(c.HostPin) && digest.MatchString(c.PeerPin) && c.HostPin != c.PeerPin &&
		c.Expires > 0 && c.Expires <= maxInteger &&
		localID.MatchString(c.Log) && localID.MatchString(c.Owner.Device) && c.Verify != nil &&
		c.Live != nil && c.Seal != nil && c.Validate != nil
}
