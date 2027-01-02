package relay_test

import (
	"slices"
	"testing"

	"go.mongodb.org/mongo-driver/v2/bson"

	"github.com/iterion-cloud/agora/relay"
	"github.com/iterion-cloud/agora/relay/internal/loadtest"
	"github.com/iterion-cloud/agora/relay/internal/mongotest"
	"github.com/iterion-cloud/agora/relay/mongostore"
)

// Each front end has its own client. A reader must see writes through either one.
func TestMongoLoad(t *testing.T) {
	connect := mongotest.Servers(t)
	c := loadtest.Config{Devices: 10, Team: 5, Global: 50, Rate: 4, Bytes: 1024, Writers: 2, Seconds: 1, Drain: 10}
	report, err := loadtest.Run(mongotest.Context(t), c, mongostore.New(connect(t)), mongostore.New(connect(t)))
	if err != nil || report.Append.Count != 4 || report.Read.Count != 30 || report.Relays != 2 {
		t.Fatalf("two relay trial failed (%T), %d appends, %d reads", err, report.Append.Count, report.Read.Count)
	}
}

func TestMongoStore(t *testing.T) {
	connect := mongotest.Servers(t)
	relay.RunStoreSuite(t, func(t *testing.T) relay.Store {
		return mongostore.New(connect(t))
	})

	// A tenant purge must find every row in the five original collections.
	db := connect(t)
	names, err := db.ListCollectionNames(mongotest.Context(t), bson.M{})
	mongotest.Check(t, err)
	slices.Sort(names)
	declared := mongostore.Collections()
	slices.Sort(declared)
	want := []string{"agora_entries", "agora_key_handouts", "agora_key_packages", "agora_logs", "agora_volumes"}
	if !slices.Equal(names, want) || !slices.Equal(declared, want) {
		t.Fatal("stored or declared collections differ from the original five")
	}
	for _, name := range names {
		all, err := db.Collection(name).CountDocuments(mongotest.Context(t), bson.M{})
		mongotest.Check(t, err)
		owned, err := db.Collection(name).CountDocuments(mongotest.Context(t), bson.M{"org_id": bson.M{"$gt": ""}})
		mongotest.Check(t, err)
		if all == 0 || all != owned {
			t.Errorf("%s has %d rows, %d of which carry their organisation", name, all, owned)
		}
	}
}

func TestMongoRestoreKeepsNothing(t *testing.T) {
	db := mongotest.Servers(t)(t)
	relay.CheckStoreAfterPurge(t, mongostore.New(db), func() {
		for _, name := range mongostore.Collections() {
			_, err := db.Collection(name).DeleteMany(mongotest.Context(t), bson.M{})
			mongotest.Check(t, err)
		}
	})
}

func TestMongoLastResortAfterACrash(t *testing.T) {
	db := mongotest.Servers(t)(t)
	packages := db.Collection("agora_key_packages")
	relay.CheckInterruptedPublish(t, mongostore.New(db), func(former relay.Package) {
		result, err := packages.UpdateOne(mongotest.Context(t), bson.M{"_id": former.ID}, bson.M{"$set": bson.M{"current": former.Current}})
		mongotest.Check(t, err)
		if result.ModifiedCount != 1 {
			t.Fatal("could not restore the former package's rank")
		}
	})
	ranked, err := packages.CountDocuments(mongotest.Context(t), bson.M{"current": bson.M{"$exists": true}})
	mongotest.Check(t, err)
	if ranked != 1 {
		t.Fatalf("got %d ranked packages, want 1", ranked)
	}
}

// Every read of a wait, an append and a pass goes through an index.
func TestMongoIndexes(t *testing.T) {
	db := mongotest.Servers(t)(t)
	log, first := relay.PrepareIndexQueries(t, mongostore.New(db))
	stock := bson.M{
		"device": first.Device, "last_resort": false, "membership": first.Membership, "expires": bson.M{"$gt": 0},
		"taken_by": bson.M{"$exists": false},
	}
	newest := bson.D{{Key: "log", Value: 1}, {Key: "number", Value: -1}}
	for what, q := range map[string]struct {
		command bson.D
		most    int64
	}{
		"the end of a log": {bson.D{{Key: "find", Value: "agora_entries"}, {Key: "filter", Value: bson.M{"log": log}}, {Key: "sort", Value: bson.M{"number": -1}}, {Key: "limit", Value: 1}}, 1},
		"the ends of logs": {bson.D{{Key: "aggregate", Value: "agora_entries"}, {Key: "cursor", Value: bson.M{}}, {Key: "pipeline", Value: bson.A{
			bson.M{"$match": bson.M{"log": bson.M{"$in": bson.A{log}}}}, bson.M{"$sort": newest},
			bson.M{"$group": bson.M{"_id": "$log", "number": bson.M{"$first": "$number"}, "change": bson.M{"$first": "$change"}, "closing": bson.M{"$first": "$closing"}}},
		}}}, 1},
		"a request":       {bson.D{{Key: "find", Value: "agora_entries"}, {Key: "filter", Value: bson.M{"log": log, "request": "none"}}}, 0},
		"a page":          {bson.D{{Key: "find", Value: "agora_entries"}, {Key: "filter", Value: bson.M{"log": log, "number": bson.M{"$gt": 37, "$lte": 40}}}, {Key: "sort", Value: bson.M{"number": 1}}}, 3},
		"old entries":     {bson.D{{Key: "find", Value: "agora_entries"}, {Key: "filter", Value: bson.M{"body.ages": bson.M{"$lt": 1}}}}, 0},
		"a mark":          {bson.D{{Key: "find", Value: "agora_key_packages"}, {Key: "filter", Value: bson.M{"taken_by": "none"}}}, 0},
		"a directory":     {bson.D{{Key: "find", Value: "agora_logs"}, {Key: "filter", Value: bson.M{"org_id": first.Org, "audience": relay.AudienceDirectory}}}, 0},
		"the last resort": {bson.D{{Key: "find", Value: "agora_key_packages"}, {Key: "filter", Value: bson.M{"device": first.Device, "current": bson.M{"$exists": true}}}, {Key: "sort", Value: bson.M{"current": -1}}, {Key: "limit", Value: 1}}, 1},
		"the stock":       {bson.D{{Key: "count", Value: "agora_key_packages"}, {Key: "query", Value: stock}}, 1},
	} {
		var plan bson.M
		mongotest.Check(t, db.RunCommand(mongotest.Context(t), bson.D{{Key: "explain", Value: q.command}, {Key: "verbosity", Value: "executionStats"}}).Decode(&plan))
		stages, examined := walk(plan)
		if slices.Contains(stages, "COLLSCAN") || examined > q.most {
			t.Errorf("%s: %d documents examined for at most %d, by %v", what, examined, q.most, stages)
		}
	}
}

// walk answers the stages an explanation names, and how many documents they
// examined.
func walk(v any) (stages []string, examined int64) {
	switch v := v.(type) {
	case bson.M:
		for key, value := range v {
			if s, ok := value.(string); ok && key == "stage" {
				stages = append(stages, s)
			}
			if key == "totalDocsExamined" {
				switch n := value.(type) {
				case int32:
					examined = max(examined, int64(n))
				case int64:
					examined = max(examined, n)
				}
			}
			s, n := walk(value)
			stages, examined = append(stages, s...), max(examined, n)
		}
	case bson.D:
		m := bson.M{}
		for _, e := range v {
			m[e.Key] = e.Value
		}
		return walk(m)
	case bson.A:
		for _, value := range v {
			s, n := walk(value)
			stages, examined = append(stages, s...), max(examined, n)
		}
	}
	return stages, examined
}
