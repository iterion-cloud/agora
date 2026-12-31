package relay

import (
	"testing"
	"time"
)

// These helpers let external store tests use the same actors and assertions
// as the memory and file tests without adding test hooks to the library.
func RunStoreSuite(t *testing.T, connect func(*testing.T) Store) {
	t.Helper()
	runSuite(t, connect(t), connect)
	talk(t, connect(t))
}

// CheckStoreAfterPurge exercises a client whose state is ahead of a restore.
func CheckStoreAfterPurge(t *testing.T, s Store, purge func()) {
	t.Helper()
	b, _, answers := talk(t, s)
	log, directory := answers["create"].(string), answers["hello"].(Hello).Directory
	purge()
	b.unreadable(b.first, log)
	b.unreadable(b.first, directory)
	_, err := b.take(b.first, id(), b.second)
	refused(t, err, CodeNoKeyPackage)
	same(t, "the volume", b.volume(""), 0)
	hello, err := b.relay.Hello(ctx(t), b.first)
	if must(t, hello, err).Directory == directory {
		t.Fatal("the former directory is back")
	}
	next := b.log(b.first, AudienceMembers)
	same(t, "the first number of the channel opened again", b.added(b.first, next, an(KindChange, 0)).Number, 1)
}

// CheckInterruptedPublish simulates a crash between publishing a new package
// and clearing the previous one's rank. Retrying finishes the interrupted work.
func CheckInterruptedPublish(t *testing.T, s Store, restoreRank func(Package)) {
	t.Helper()
	b := newBench(t, s)
	b.publish(b.first, time.Hour, true)
	former, err := s.LastResort(ctx(t), b.first.Device, b.first.Membership, b.relay.clock())
	done(t, err)
	if former == nil {
		t.Fatal("first publication has no current package")
	}
	next := b.publish(b.first, time.Hour, true)[0]
	restoreRank(*former)
	got, err := b.take(b.second, id(), b.first)
	same(t, "the last resort", must(t, got, err).Package, next)
	_, err = b.relay.Publish(ctx(t), b.first, Publish{[]NewPackage{{next, uint64(b.relay.clock() + 3600), true}}})
	done(t, err)
}

// PrepareIndexQueries supplies a populated log, key packages and a handout.
func PrepareIndexQueries(t *testing.T, s Store) (string, Caller) {
	t.Helper()
	b := newBench(t, s)
	log := b.log(b.first, AudienceMembers)
	for range 40 {
		b.added(b.first, log, an(KindCheckpoint, 0))
	}
	b.publish(b.first, time.Hour, false, true)
	_, err := b.take(b.second, id(), b.first)
	done(t, err)
	return log, b.first
}
