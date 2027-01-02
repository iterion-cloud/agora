// Package loadtest exercises the relay with disposable devices and opaque notes.
// It has no client credentials, network listener or production host.
package loadtest

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"errors"
	"fmt"
	randv2 "math/rand/v2"
	"time"

	"github.com/iterion-cloud/agora/relay"
)

// Config uses seconds and integer percentages. The seed only determines traffic.
type Config struct {
	Devices      int    `json:"devices"`
	Team         int    `json:"team_size"`
	Global       int    `json:"global_percent"`
	Rate         int    `json:"notes_per_second"`
	Bytes        int    `json:"payload_bytes"`
	Writers      int    `json:"writers"`
	Queue        int    `json:"queue_capacity"`
	Backpressure bool   `json:"backpressure"`
	NoReaders    bool   `json:"no_readers"`
	Stagger      bool   `json:"stagger"`
	Seed         uint64 `json:"seed"`
	Warmup       int    `json:"warmup_seconds"`
	Seconds      int    `json:"seconds"`
	Drain        int    `json:"drain_seconds"`
	Pause        int    `json:"reader_pause_seconds"`
}

func (c Config) validate() error {
	switch {
	case c.Devices < 1 || c.Devices > 10000 || c.Team < 1 || c.Devices%c.Team != 0:
		return errors.New("use 1–10000 devices and a positive team size dividing the device count")
	case c.Global < 0 || c.Global > 100 || c.Rate < 0 || c.Rate > 100000:
		return errors.New("use 0–100 percent global traffic and 0–100000 notes/s")
	case c.Bytes < 8 || c.Bytes > relay.MaxEntryBytes || c.Writers < 1 || c.Writers > 256:
		return errors.New("use 8 bytes to 8 MiB per note and 1–256 writers")
	case c.Queue < 0 || c.Queue > 65536:
		return errors.New("use a queue of 1–65536 jobs or zero for twice the writer count")
	case c.NoReaders && (c.Stagger || c.Pause != 0):
		return errors.New("reader pause and stagger require readers")
	case c.Stagger && c.Warmup == 0:
		return errors.New("stagger requires at least one second of warmup")
	case c.Seconds < 1 || c.Seconds > 3600 || c.Warmup < 0 || c.Warmup > 600 || c.Drain < 1 || c.Drain > 600:
		return errors.New("use 1–3600 seconds, 0–600 warmup and 1–600 drain seconds")
	case c.Pause < 0 || c.Pause > c.Seconds || (c.Pause > 0 && c.Devices%10 != 0) || c.Pause > 0 && c.Warmup > 0:
		return errors.New("reader pause requires a multiple of ten devices, no warmup and a duration within the run")
	}
	// Each grant journals the whole access list again. Budget for those
	// copies, metadata and the base64 expansion of journalled notes.
	setup := int64(c.Devices+1) * 1024
	if c.Team != c.Devices {
		setup += int64(c.Devices) * int64(c.Team+1) / 2 * 128
	}
	rows := int64(c.Warmup+c.Seconds) * int64(c.Rate) * int64(4*((c.Bytes+2)/3)+1024)
	if setup+rows > 1<<30 {
		return errors.New("more than 1 GiB of estimated journal data, reduce team size, rate, duration or payload size")
	}
	return nil
}

type population struct {
	devices  []relay.Caller
	accounts map[string]string
	owners   map[string]string
}

func (p population) Member(_ context.Context, org, account string) (relay.Member, bool, error) {
	id, ok := p.accounts[account]
	return relay.Member{ID: id}, org == "lab" && ok, nil
}
func (p population) Memberships(_ context.Context, org string) (map[string]string, error) {
	if org != "lab" {
		return nil, nil
	}
	return p.accounts, nil
}
func (p population) DeviceOwner(_ context.Context, org, device string) (string, bool, error) {
	account, ok := p.owners[device]
	return account, org == "lab" && ok, nil
}
func identifier() string {
	var id [16]byte
	rand.Read(id[:])
	return hex.EncodeToString(id[:])
}
func people(n int) population {
	p := population{make([]relay.Caller, n), make(map[string]string, n), make(map[string]string, n)}
	for i := range p.devices {
		name := fmt.Sprintf("member%d", i)
		p.devices[i] = relay.Caller{Org: "lab", Account: name, Device: identifier(), Membership: name}
		p.accounts[name] = name
		p.owners[p.devices[i].Device] = name
	}
	return p
}

// Log zero reaches everyone. Each device also watches its team's log.
func makeLogs(ctx context.Context, r *relay.Relay, devices []relay.Caller, team int) ([]string, error) {
	logs := make([]string, 1+len(devices)/team)
	for i := range logs {
		if err := ctx.Err(); err != nil {
			return nil, err
		}
		first := max(0, (i-1)*team)
		audience := relay.AudienceMembers
		if i == 0 || team == len(devices) {
			audience = relay.AudienceOrganisation
		}
		v, err := r.Create(ctx, devices[first], relay.CreateLog{Request: identifier(), Audience: audience})
		if err != nil {
			return nil, err
		}
		logs[i] = v.Log
		if audience == relay.AudienceMembers {
			for _, member := range devices[first+1 : first+team] {
				if err := ctx.Err(); err != nil {
					return nil, err
				}
				err = r.Grant(ctx, devices[first], v.Log, member.Account, func() (relay.Role, error) { return relay.RoleMember, nil })
				if err != nil {
					return nil, err
				}
			}
		}
	}
	return logs, nil
}

// Use a separate stream per traffic direction. Neither global writes nor
// returning readers should all land on one instance by construction.
func (c Config) routes(count, servers int, stream uint64) []int {
	rng := randv2.New(randv2.NewPCG(c.Seed, stream))
	routes := make([]int, count)
	for i := range routes {
		routes[i] = rng.IntN(servers)
	}
	return routes
}

type note struct {
	author, log int
	request     string
	offset      time.Duration
}

// Spread global traffic across each block of 100 arrivals. Author selection
// depends on the seed alone, never on the speed of the relay.
func (c Config) schedule() []note {
	rng := randv2.New(randv2.NewPCG(c.Seed, 0))
	notes := make([]note, (c.Seconds+c.Warmup)*c.Rate)
	for i := range notes {
		a := rng.IntN(c.Devices)
		log := 1 + a/c.Team
		if (i+1)*c.Global/100 != i*c.Global/100 {
			log = 0
		}
		notes[i] = note{a, log, identifier(), time.Duration(i) * time.Second / time.Duration(c.Rate)}
	}
	return notes
}
