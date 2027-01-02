package storage

import (
	"context"
	"time"
)

// Observer lets the load test measure the actual store, including any local
// optimisations lost by wrapping its Store interface. Hooks must be safe to
// call concurrently and must never call back into the store.
type Observer struct {
	HeadRead func()
	Conflict func()
	Sync     func(time.Duration)
	// Group reports the physical note count once per successful file sync,
	// including singletons. A mixed group uses one measured note's observer.
	Group func(int)
}

type observerKey struct{}

func WithObserver(ctx context.Context, o *Observer) context.Context {
	return context.WithValue(ctx, observerKey{}, o)
}

// Observation returns nil outside a measured operation.
func Observation(ctx context.Context) *Observer {
	o, _ := ctx.Value(observerKey{}).(*Observer)
	return o
}
