package relay

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

// Stop after WriteAt, before the selected active journal Sync returns. Keep
// ReadAt available to exercise reads of the committed prefix on this file.
type pausedSyncFile struct {
	*os.File
	entered, resume chan struct{}
	skip            int
	read            atomic.Bool
	fail            bool
}

func (f *pausedSyncFile) Sync() error {
	f.skip--
	if f.skip == -1 {
		close(f.entered)
		<-f.resume
		if f.fail {
			return errCrash
		}
	}
	return f.File.Sync()
}

func (f *pausedSyncFile) ReadAt(buf []byte, off int64) (int, error) {
	f.read.Store(true)
	return f.File.ReadAt(buf, off)
}

func pauseActiveSync(t *testing.T, s *MemoryStore, skip int, fail bool, write func() error) (*pausedSyncFile, func(), <-chan error) {
	t.Helper()
	f := &pausedSyncFile{File: s.journal.file.(*os.File), entered: make(chan struct{}), resume: make(chan struct{}), fail: fail, skip: skip}
	s.journal.file = f
	resume := sync.OnceFunc(func() { close(f.resume) })
	t.Cleanup(resume)
	result := make(chan error, 1)
	go func() { result <- write() }()
	select {
	case <-f.entered:
	case err := <-result:
		t.Fatalf("write finished without Sync: %v", err)
	case <-time.After(10 * time.Second):
		t.Fatal("write did not reach Sync")
	}
	if s.writer.TryLock() {
		s.writer.Unlock()
		t.Fatal("writer lock released before Sync returned")
	}
	return f, resume, result
}

func TestActiveSyncVisibility(t *testing.T) {
	for _, op := range []string{"writer", "access", "compact", "sweep", "close", "failure"} {
		t.Run(op, func(t *testing.T) {
			ctx := t.Context()
			path := filepath.Join(t.TempDir(), "journal")
			s := open(t, path)
			old := Place{Account: "reader", Membership: "old"}
			replacement := Place{Account: "reader", Membership: "new"}
			log := Log{Org: "org", ID: "log", Request: "log", Audience: AudienceMembers, Places: []Place{old}}
			done(t, s.CreateLog(ctx, log))
			a, b, c := backgroundEntry(1, "a", 8192), backgroundEntry(2, "b", 17), backgroundEntry(3, "c", 31)
			done(t, s.Insert(ctx, a))

			// Check the public request index, heads and access list alongside
			// the payloads. A pending request must not be visible even to Tail.
			check := func(store *MemoryStore, place Place, want ...Entry) error {
				head := want[len(want)-1].Head()
				page, h, err := store.Page(ctx, log.ID, 0, 10, 1<<20)
				if err != nil || h != head || !reflect.DeepEqual(page, want) {
					return fmt.Errorf("Page returned %d rows, head %+v, error %v, want the prefix through %d", len(page), h, err, head.Last)
				}
				for i, entry := range []Entry{a, b, c} {
					var expected *Entry
					if i < len(want) {
						expected = &want[i]
					}
					h, got, err := store.Tail(ctx, log.ID, entry.Request)
					if err != nil || h != head || !reflect.DeepEqual(got, expected) {
						return fmt.Errorf("Tail(%q) disagrees with Page: head %+v, error %v", entry.Request, h, err)
					}
				}
				ids := []string{log.ID}
				heads, err := store.Heads(ctx, ids)
				if err != nil || !reflect.DeepEqual(heads, map[string]Head{log.ID: head}) {
					return fmt.Errorf("Heads disagrees with Page: %+v, %v", heads, err)
				}
				logs, err := store.Logs(ctx, log.Org, place.Account, ids)
				l := log
				l.Places = []Place{place}
				if err != nil || !reflect.DeepEqual(logs, map[string]Log{log.ID: l}) {
					return fmt.Errorf("unexpected access list: %+v, %v", logs, err)
				}
				return nil
			}

			fail := op == "failure"
			f, resume, first := pauseActiveSync(t, s, 0, fail, func() error { return s.Insert(ctx, b) })
			// A queued writer must not hold the readers' lock while waiting.
			started := make(chan struct{})
			next := make(chan error, 1)
			go func() {
				close(started)
				switch op {
				case "writer":
					next <- s.Insert(ctx, c)
				case "access", "failure":
					next <- s.SwapPlace(ctx, log.ID, &old, &replacement, nil)
				case "compact":
					next <- s.Compact()
				case "sweep":
					n, err := s.Sweep(ctx, 3, 0)
					if err == nil && n != 2 {
						err = fmt.Errorf("Sweep emptied %d entries, want 2", n)
					}
					next <- err
				case "close":
					next <- s.Close()
				}
			}()
			<-started
			read := make(chan error, 1)
			go func() { read <- check(s, old, a) }()
			select {
			case err := <-read:
				done(t, err)
			case <-time.After(10 * time.Second):
				t.Fatal("read blocked behind journal Sync")
			}
			if !f.read.Load() {
				t.Fatal("cold Page did not read the file")
			}
			select {
			case err := <-first:
				t.Fatalf("write answered before Sync: %v", err)
			case err := <-next:
				t.Fatalf("%s overtook the pending write: %v", op, err)
			default:
			}

			resume()
			want, place := []Entry{a, b}, old
			if fail {
				for _, result := range []<-chan error{first, next} {
					if err := <-result; !errors.Is(err, errCrash) {
						t.Fatalf("write after failed Sync: %v, want the journal error", err)
					}
				}
				done(t, check(s, old, a))
			} else {
				done(t, <-first)
				done(t, <-next)
				switch op {
				case "writer":
					want = append(want, c)
				case "access":
					place = replacement
				case "sweep":
					want[0].Body, want[1].Body = nil, nil
				}
				if op != "close" {
					done(t, check(s, place, want...))
				}
			}
			if op != "close" {
				done(t, s.Close())
			}
			// Even on failure the complete unsynced line survived in this
			// file. Only recovery can make it visible and answer retries.
			reopened := open(t, path)
			done(t, check(reopened, place, want...))
			retry := b
			retry.Number = int64(len(want)) + 1
			if err := reopened.Insert(ctx, retry); !errors.Is(err, ErrTaken) {
				t.Fatalf("replayed request was not recognized: %v", err)
			}
		})
	}
}

// An append admitted during another note's Sync must use the newly
// published head without losing or duplicating a note.
func TestActiveSyncConcurrentNotes(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal")
	s := open(t, path)
	b := newBench(t, s)
	log := b.log(b.first, AudienceMembers)
	a, c := an(KindNote, 0), an(KindNote, 0)
	var firstAck, nextAck Appended
	_, resume, first := pauseActiveSync(t, s, 0, false, func() error {
		var err error
		firstAck, err = b.add(b.first, log, a)
		return err
	})
	peer := b.over(s)
	started := make(chan struct{})
	next := make(chan error, 1)
	go func() {
		var err error
		nextAck, err = peer.Append(t.Context(), b.first, log, func() (Append, error) {
			close(started)
			return c, nil
		})
		next <- err
	}()
	<-started
	select {
	case err := <-first:
		t.Fatalf("first note answered before Sync: %v", err)
	case err := <-next:
		t.Fatalf("second note overtook the first: %v", err)
	default:
	}
	resume()
	done(t, <-first)
	done(t, <-next)
	same(t, "first note", firstAck.Number, uint64(1))
	same(t, "second note", nextAck.Number, uint64(2))
	done(t, s.Close())
	b.relay = b.over(open(t, path))
	same(t, "first retry", b.added(b.first, log, a).Number, firstAck.Number)
	same(t, "second retry", b.added(b.first, log, c).Number, nextAck.Number)
	same(t, "one row per note", b.page(b.first, log, 0).Last, uint64(2))
}

// A wrapper still uses Reserve followed by Insert. The retry must not
// reserve a second time when the first caller has filled the quota.
func TestActiveSyncAdmission(t *testing.T) {
	for _, op := range []string{"create", "package", "change", "wrapped note"} {
		t.Run(op, func(t *testing.T) {
			ctx := t.Context()
			path := filepath.Join(t.TempDir(), "journal")
			s := open(t, path)
			b := newBench(t, s)
			var send func(*Relay, func()) error
			limit := int64(rowBytes)
			switch op {
			case "create":
				n := CreateLog{Request: id(), Audience: AudienceMembers}
				send = func(r *Relay, entered func()) error {
					_, err := r.Create(ctx, b.first, n)
					return err
				}
			case "package":
				n := Publish{Packages: []NewPackage{{Package: []byte("x"), Expires: uint64(b.relay.clock() + 60)}}}
				limit++
				send = func(r *Relay, entered func()) error {
					_, err := r.Publish(ctx, b.first, n)
					return err
				}
			default:
				log := b.log(b.first, AudienceMembers)
				n := an(KindChange, 0)
				if op == "wrapped note" {
					n.Kind = KindNote
				}
				limit += rowBytes + int64(len(n.Payload))
				send = func(r *Relay, entered func()) error {
					_, err := r.Append(ctx, b.first, log, func() (Append, error) {
						entered()
						return n, nil
					})
					return err
				}
			}
			relayFor := func(store Store) *Relay {
				if op == "wrapped note" {
					store = struct{ Store }{store}
				}
				r := b.over(store)
				r.limits.OrganisationBytes = limit
				return r
			}
			// Let the reservation complete, then pause the actual insert.
			ignore := func() {}
			_, resume, first := pauseActiveSync(t, s, 1, false, func() error { return send(relayFor(s), ignore) })
			info, err := os.Stat(path)
			done(t, err)
			started, retry := make(chan struct{}), make(chan error, 1)
			// Signal from inside the retry. Create and Publish read the
			// clock before lookup. Append requests its body first.
			entered := sync.OnceFunc(func() { close(started) })
			r := relayFor(s)
			if op == "create" || op == "package" {
				now := r.now
				r.now = func() time.Time { entered(); return now() }
			}
			go func() { retry <- send(r, entered) }()
			select {
			case <-started:
			case err := <-retry:
				t.Fatalf("retry finished before admission: %v", err)
			case <-time.After(10 * time.Second):
				t.Fatal("retry did not enter the relay")
			}
			resume()
			done(t, <-first)
			done(t, <-retry)
			same(t, "no double reservation", s.journal.size, info.Size())
			same(t, "exact quota", s.volume(b.org), limit)
			done(t, s.Close())
			again := open(t, path)
			done(t, send(relayFor(again), ignore))
			same(t, "unchanged on replay", again.journal.size, info.Size())
			same(t, "quota after replay", again.volume(b.org), limit)
		})
	}
}

// A membership change must become effective at publication even when
// the previous contents were put in the payload cache during its Sync.
func TestActiveSyncRevocation(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal")
	s := open(t, path)
	b := newBench(t, s)
	log := b.log(b.first, AudienceMembers)
	done(t, b.grant(b.first, log, b.second, RoleMember))
	b.added(b.first, log, an(KindNote, 0))
	_, resume, result := pauseActiveSync(t, s, 0, false, func() error {
		return b.relay.Remove(t.Context(), b.first, log, b.second.Account)
	})
	same(t, "before removal", b.page(b.second, log, 0).Last, uint64(1))
	resume()
	done(t, <-result)
	b.unreadable(b.second, log)
	done(t, s.Close())
	b.relay = b.over(open(t, path))
	b.unreadable(b.second, log)
	same(t, "owner still reads", b.page(b.first, log, 0).Last, uint64(1))
}
