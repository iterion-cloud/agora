// Package storage shares the accounting format and retry policy of Agora stores.
package storage

import (
	"context"
	"errors"
	"fmt"
	mathrand "math/rand/v2"
	"time"
)

// RowBytes counts a row even after its content has expired.
const RowBytes = 512

// Counted is a volume and what it is of.
type Counted struct {
	Org     string `bson:"org_id" json:"org_id"`
	Account string `bson:"account" json:"account,omitempty"`
	Bytes   int64  `bson:"bytes" json:"bytes"`
}

// CountKey identifies an organisation or account volume in every store.
func CountKey(org, account string) string { return org + "/" + account }

// Turns retries step while it reports a competing write.
func Turns(ctx context.Context, conflict error, step func() error) error {
	pause := 2 * time.Millisecond
	for {
		err := step()
		if !errors.Is(err, conflict) {
			return err
		}
		if o := Observation(ctx); o != nil && o.Conflict != nil {
			o.Conflict()
		}
		select {
		case <-ctx.Done():
			return fmt.Errorf("agora: other writes kept coming first: %w", ctx.Err())
		case <-time.After(mathrand.N(pause)):
		}
		pause = min(2*pause, 200*time.Millisecond)
	}
}
