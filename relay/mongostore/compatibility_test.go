package mongostore_test

import (
	"context"
	"encoding/json"
	"io"
	"os"
	"reflect"
	"testing"

	"github.com/iterion-cloud/agora/relay"
	"github.com/iterion-cloud/agora/relay/internal/mongotest"
	"github.com/iterion-cloud/agora/relay/mongostore"
	"go.mongodb.org/mongo-driver/v2/bson"
	"go.mongodb.org/mongo-driver/v2/mongo"
)

// Preserve the actual BSON field types, index key order and partial filters
// of the embedded writer, independently of the current Go struct tags.
func TestMongoCompatibility(t *testing.T) {
	connect := mongotest.Servers(t)
	db := connect(t)
	ctx := mongotest.Context(t)
	raw, err := os.ReadFile("testdata/iterion-v0.json")
	mongotest.Check(t, err)
	var old map[string]struct {
		Indexes []bson.D `bson:"indexes"`
		Rows    []bson.D `bson:"rows"`
	}
	mongotest.Check(t, bson.UnmarshalExtJSON(raw, false, &old))
	// Replace the empty schema in this test's private database with the old one.
	mongotest.Check(t, db.Drop(ctx))
	for _, name := range mongostore.Collections() {
		c := old[name]
		if len(c.Indexes) == 0 || len(c.Rows) == 0 {
			t.Fatalf("missing fixture for %s", name)
		}
		command := bson.D{{Key: "createIndexes", Value: name}, {Key: "indexes", Value: c.Indexes}}
		mongotest.Check(t, db.RunCommand(ctx, command).Err())
		_, err := db.Collection(name).InsertMany(ctx, c.Rows)
		mongotest.Check(t, err)
	}
	// MongoDB rejects any incompatible index redefinition. Check additions too.
	mongotest.Check(t, mongostore.New(db).EnsureSchema(ctx))
	for name, c := range old {
		specs, err := db.Collection(name).Indexes().ListSpecifications(ctx)
		mongotest.Check(t, err)
		if len(specs) != len(c.Indexes)+1 {
			t.Fatalf("unexpected index added to %s", name)
		}
	}
	checkHandoff(t, db, func() *mongo.Database { return connect(t) })
}

// A host may share its identity transaction with the store. A new session
// for either multi-read operation would miss uncommitted changes.
func TestMongoHostTransaction(t *testing.T) {
	db := mongotest.Servers(t)(t)
	s := mongostore.New(db)
	ctx := mongotest.Context(t)
	session, err := db.Client().StartSession()
	mongotest.Check(t, err)
	defer session.EndSession(ctx)
	mongotest.Check(t, session.StartTransaction())
	tx := mongo.NewSessionContext(ctx, session)
	e := relay.Entry{Org: "fixture", Log: "private", Number: 1, Request: "pending"}
	mongotest.Check(t, s.Insert(tx, e))
	head, known, err := s.Tail(tx, e.Log, e.Request)
	mongotest.Check(t, err)
	rows, end, err := s.Page(tx, e.Log, 0, 10, 1024)
	mongotest.Check(t, err)
	if known == nil || known.Number != 1 || head.Last != 1 || head != end || len(rows) != 1 {
		t.Fatal("the host transaction lost its own entry")
	}
	mongotest.Check(t, session.AbortTransaction(ctx))
	head, known, err = s.Tail(ctx, e.Log, e.Request)
	mongotest.Check(t, err)
	if known != nil || head.Last != 0 {
		t.Fatal("the entry survived an aborted transaction")
	}
}

type fixturePeople struct{}

func (fixturePeople) Member(_ context.Context, org, account string) (relay.Member, bool, error) {
	return relay.Member{ID: account + "-membership"}, org == "fixture" && (account == "peer" || account == "owner"), nil
}
func (fixturePeople) Memberships(context.Context, string) (map[string]string, error) {
	return map[string]string{"owner": "owner-membership", "peer": "peer-membership"}, nil
}
func (fixturePeople) DeviceOwner(context.Context, string, string) (string, bool, error) {
	return "", false, nil
}

// The first two entries and the access grant predate the handoff. The
// third entry must have the same retry identity as the file journal.
func checkHandoff(t *testing.T, db *mongo.Database, reopen func() *mongo.Database) {
	t.Helper()
	ctx := mongotest.Context(t)
	f, err := os.Open("../testdata/journal-v0.jsonl")
	mongotest.Check(t, err)
	defer f.Close()
	var expected []relay.Entry
	var log relay.Log
	dec := json.NewDecoder(f)
	for {
		var row struct {
			Logs    []relay.Log
			Entries []relay.Entry
		}
		err := dec.Decode(&row)
		if err == io.EOF {
			break
		}
		mongotest.Check(t, err)
		expected = append(expected, row.Entries...)
		if len(row.Logs) == 1 {
			log = row.Logs[0]
		}
	}
	if len(expected) != 3 || len(log.Places) != 2 {
		t.Fatal("unexpected baseline journal")
	}
	s := mongostore.New(db)
	got, err := s.LogMadeBy(ctx, log.Org, log.Request)
	mongotest.Check(t, err)
	if !reflect.DeepEqual(got, log) {
		t.Fatal("access list changed at handoff")
	}
	rows, head, err := s.Page(ctx, log.ID, 0, 10, 1<<20)
	mongotest.Check(t, err)
	if head.Last != 2 || head.Change != 1 || !reflect.DeepEqual(rows, expected[:2]) {
		t.Fatal("old entries or head changed")
	}
	handout, pkg, err := s.HandedOut(ctx, "handout", log.Created)
	mongotest.Check(t, err)
	if handout == nil || pkg == nil || handout.Package != pkg.ID || pkg.TakenBy != "taken" || string(pkg.Bytes) != "synthetic package" {
		t.Fatal("previous handout lost")
	}
	fits, err := s.Reserve(ctx, log.Org, "", 1, 1566)
	mongotest.Check(t, err)
	if fits {
		t.Fatal("previous volume was not counted")
	}

	appendEntry := func(s *mongostore.Store, account string, e relay.Entry) uint64 {
		t.Helper()
		c := relay.Caller{Org: e.Org, Account: account, Device: e.Body.Device, Membership: account + "-membership"}
		r := relay.NewRelay(s, fixturePeople{}, relay.Limits{EntryBytes: 1 << 20, OrganisationBytes: 1 << 30})
		result, err := r.Append(ctx, c, e.Log, func() (relay.Append, error) {
			b := e.Body
			return relay.Append{Request: b.Request, Kind: b.Kind, Cites: b.Cites, Payload: b.Payload}, nil
		})
		mongotest.Check(t, err)
		if result.Number != uint64(e.Number) || result.Time == nil {
			t.Fatalf("lost position %d", e.Number)
		}
		return *result.Time
	}
	if appendEntry(s, "owner", expected[1]) != uint64(expected[1].Body.Time) {
		t.Fatal("retry changed the old timestamp")
	}
	written := appendEntry(s, "peer", expected[2])
	next := mongostore.New(reopen())
	if appendEntry(next, "peer", expected[2]) != written {
		t.Fatal("retry changed the reply timestamp")
	}
	rows, head, err = next.Page(ctx, log.ID, 0, 10, 1<<20)
	mongotest.Check(t, err)
	expected[2].Body.Time = int64(written)
	expected[2].Body.Ages = int64(written)
	if head.Last != 3 || head.Change != 1 || !reflect.DeepEqual(rows, expected) {
		t.Fatal("reopen changed or duplicated an entry")
	}
}
