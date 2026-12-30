package mongostore

import (
	"errors"
	"strings"
	"testing"

	"go.mongodb.org/mongo-driver/v2/mongo"

	"github.com/iterion-cloud/agora/relay"
)

func TestDriverErrors(t *testing.T) {
	cause := errors.New("synthetic driver detail")
	err := failed("read a page", cause)
	if !errors.Is(err, cause) || !strings.Contains(err.Error(), "read a page") || strings.Contains(err.Error(), cause.Error()) {
		t.Fatal("a driver error must name the operation and keep its cause private")
	}
	if failed("find a log", mongo.ErrNoDocuments) != relay.ErrNotFound {
		t.Fatal("missing row must return ErrNotFound")
	}
}
