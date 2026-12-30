// Package mongotest provides disposable databases for replica set tests.
package mongotest

import (
	"context"
	"os"
	"testing"
	"time"

	"go.mongodb.org/mongo-driver/v2/bson"
	"go.mongodb.org/mongo-driver/v2/mongo"
	"go.mongodb.org/mongo-driver/v2/mongo/options"

	"github.com/iterion-cloud/agora/relay/mongostore"
)

// Check reports the error type only. Driver messages may include connection details.
func Check(t *testing.T, err error) {
	t.Helper()
	if err != nil {
		t.Fatalf("MongoDB operation failed (%T)", err)
	}
}

// Context bounds a database operation by both the test and a local timeout.
func Context(t *testing.T) context.Context {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), 30*time.Second)
	t.Cleanup(cancel)
	return ctx
}

// Servers creates one disposable database. Each call to the returned function
// connects a separate client to it, as another relay process would.
func Servers(t *testing.T) func(*testing.T) *mongo.Database {
	t.Helper()
	uri := os.Getenv("AGORA_TEST_MONGO_URI")
	if uri == "" {
		if os.Getenv("AGORA_TEST_MONGO_FAILOVER") == "1" {
			t.Fatal("AGORA_TEST_MONGO_URI is required for the failover tests")
		}
		t.Skip("set AGORA_TEST_MONGO_URI to run the MongoDB tests")
	}
	name := "agora_test_" + bson.NewObjectID().Hex()
	connect := func(t *testing.T) *mongo.Database {
		t.Helper()
		client, err := mongo.Connect(options.Client().ApplyURI(uri))
		Check(t, err)
		t.Cleanup(func() {
			ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
			defer cancel()
			if err := client.Disconnect(ctx); err != nil {
				t.Errorf("disconnecting MongoDB client failed (%T)", err)
			}
		})
		return client.Database(name)
	}
	db := connect(t)
	t.Cleanup(func() {
		ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
		defer cancel()
		if err := db.Drop(ctx); err != nil {
			t.Errorf("dropping disposable MongoDB database failed (%T)", err)
		}
	})
	for range 2 {
		Check(t, mongostore.New(db).EnsureSchema(Context(t)))
	}
	return connect
}
