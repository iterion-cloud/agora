package mongostore_test

import (
	"errors"
	"os"
	"regexp"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"go.mongodb.org/mongo-driver/v2/bson"
	"go.mongodb.org/mongo-driver/v2/mongo"

	"github.com/iterion-cloud/agora/relay"
	"github.com/iterion-cloud/agora/relay/internal/mongotest"
	"github.com/iterion-cloud/agora/relay/mongostore"
)

// Only the disposable cluster's launcher opts into electing a new primary.
// Check the exact seed list before connecting and the server's view before
// stepping down. Never echo connection details, even on a failed check.
func disposableSet(t *testing.T) (string, []string) {
	t.Helper()
	switch os.Getenv("AGORA_TEST_MONGO_FAILOVER") {
	case "":
		t.Skip("failover requires a dedicated three-member test replica set")
	case "1":
	default:
		t.Fatal("invalid failover opt-in")
	}
	name := os.Getenv("AGORA_TEST_MONGO_REPLICA_SET")
	seeds, scheme := strings.CutPrefix(os.Getenv("AGORA_TEST_MONGO_URI"), "mongodb://")
	seeds, suffix := strings.CutSuffix(seeds, "/?replicaSet="+name)
	hosts := strings.Split(seeds, ",")
	if !scheme || !suffix || !regexp.MustCompile(`^agora-test-[0-9a-f]{16}$`).MatchString(name) || len(hosts) != 3 {
		t.Fatal("expected the launcher's three-member replica set")
	}
	local := regexp.MustCompile(`^(127\.0\.0\.1|localhost):[1-9][0-9]{0,4}$`)
	slices.Sort(hosts)
	for i, host := range hosts {
		if !local.MatchString(host) || i > 0 && hosts[i-1] == host {
			t.Fatal("expected three distinct loopback endpoints")
		}
	}
	return name, hosts
}

func electPrimary(t *testing.T, admin *mongo.Database, name string, hosts []string) {
	t.Helper()
	ctx := mongotest.Context(t)
	primary := func(previous string) string {
		t.Helper()
		for {
			var hello struct {
				SetName           string   `bson:"setName"`
				Me                string   `bson:"me"`
				Hosts             []string `bson:"hosts"`
				Passives          []string `bson:"passives"`
				Arbiters          []string `bson:"arbiters"`
				IsWritablePrimary bool     `bson:"isWritablePrimary"`
			}
			err := admin.RunCommand(ctx, bson.D{{Key: "hello", Value: 1}}).Decode(&hello)
			if err == nil {
				slices.Sort(hello.Hosts)
				if hello.SetName != name || !slices.Equal(hello.Hosts, hosts) ||
					!slices.Contains(hosts, hello.Me) || len(hello.Passives)+len(hello.Arbiters) != 0 {
					t.Fatal("the server does not belong to the disposable replica set")
				}
				if hello.IsWritablePrimary && hello.Me != previous {
					return hello.Me
				}
			}
			select {
			case <-ctx.Done():
				t.Fatal("timed out waiting for the expected writable primary")
			case <-time.After(100 * time.Millisecond):
			}
		}
	}
	before := primary("")
	// No force. A secondary must catch up before taking over.
	err := admin.RunCommand(ctx, bson.D{{Key: "replSetStepDown", Value: 60}}).Err()
	mongotest.Check(t, err)
	primary(before)
}

// Both clients choose the same next number on the old primary. They race to
// write it on the new one, with a retention pass and a departure behind them.
func TestReplicaFailover(t *testing.T) {
	name, hosts := disposableSet(t)
	connect := mongotest.Servers(t)
	db := connect(t)
	a, b := mongostore.New(db), mongostore.New(connect(t))
	ctx := mongotest.Context(t)
	const org, log = "fixture", "log"
	owner := relay.Place{Account: "owner", Membership: "current", Role: relay.RoleAdministrator}
	old := relay.Place{Account: "peer", Membership: "before", Role: relay.RoleMember}
	mongotest.Check(t, a.CreateLog(ctx, relay.Log{
		ID: log, Org: org, Audience: relay.AudienceMembers, Request: "create", Places: []relay.Place{owner, old},
	}))
	entry := func(request string, at int64) relay.Entry {
		return relay.Entry{
			Org: org, Log: log, Request: "request-" + request, Content: "content-" + request, Change: 1,
			Body: &relay.Body{Device: "writer", Request: request, Kind: relay.KindNote, Time: at, Ages: at, Size: 1, Payload: []byte("x")},
		}
	}
	first := entry("first", 1)
	first.Number, first.Body.Kind = 1, relay.KindChange
	mongotest.Check(t, a.Insert(ctx, first))
	n, err := b.Sweep(ctx, 2, 2)
	mongotest.Check(t, err)
	if n != 1 {
		t.Fatal("retention did not empty the first entry")
	}
	mongotest.Check(t, a.RemoveMember(ctx, org, old.Account))
	writers := [2]relay.Store{a, b}
	next := [2]relay.Entry{entry("left", 2), entry("right", 2)}
	for i, s := range writers {
		head, _, err := s.Tail(ctx, log, next[i].Request)
		mongotest.Check(t, err)
		next[i].Number = head.Last + 1
	}

	electPrimary(t, db.Client().Database("admin"), name, hosts)
	ctx = mongotest.Context(t)
	var writes sync.WaitGroup
	var result [2]error
	for i, s := range writers {
		writes.Go(func() { result[i] = s.Insert(ctx, next[i]) })
	}
	writes.Wait()
	winner, loser := 0, 1
	if result[1] == nil {
		winner, loser = 1, 0
	}
	mongotest.Check(t, result[winner])
	if !errors.Is(result[loser], relay.ErrTaken) {
		t.Fatal("the next number must be claimed exactly once")
	}
	head, known, err := writers[loser].Tail(ctx, log, next[loser].Request)
	mongotest.Check(t, err)
	if head.Last != 2 || head.Change != 1 || known != nil {
		t.Fatal("the losing writer did not see the winning append")
	}
	next[loser].Number = head.Last + 1
	mongotest.Check(t, writers[loser].Insert(ctx, next[loser]))

	for _, s := range writers {
		rows, head, err := s.Page(ctx, log, 0, 10, 1024)
		mongotest.Check(t, err)
		if head.Last != 3 || len(rows) != 3 || rows[0].Body != nil || rows[1].Body == nil || rows[2].Body == nil {
			t.Fatal("the new primary lost the retention boundary or the end of the log")
		}
		for i, want := range []relay.Entry{first, next[winner], next[loser]} {
			_, known, err := s.Tail(ctx, log, want.Request)
			mongotest.Check(t, err)
			if rows[i].Number != int64(i+1) || rows[i].Request != want.Request ||
				known == nil || known.Number != rows[i].Number || known.Content != want.Content {
				t.Fatal("a retry no longer identifies its original entry")
			}
		}
	}
	// A delayed retry of the emptied entry cannot claim a free number.
	first.Number = 4
	if !errors.Is(b.Insert(ctx, first), relay.ErrTaken) {
		t.Fatal("a retry of the emptied entry was not refused at a new number")
	}

	// A new place requires the old one to be gone. A delayed cleanup from
	// the former membership must not be able to remove the new one.
	back := old
	back.Membership = "after"
	mongotest.Check(t, b.SwapPlace(ctx, log, nil, &back, nil))
	if !errors.Is(a.SwapPlace(ctx, log, &old, nil, nil), relay.ErrTaken) {
		t.Fatal("a stale removal was not refused after rejoining")
	}
	places, err := b.Places(ctx, log)
	mongotest.Check(t, err)
	if len(places) != 2 || !slices.Contains(places, owner) || !slices.Contains(places, back) {
		t.Fatal("the new membership did not survive the stale removal")
	}
}
