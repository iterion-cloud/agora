package relay

import (
	"errors"
	"os"
	"path/filepath"
	"strings"
)

// ErrFileLockBusy means another writer already holds the journal.
var ErrFileLockBusy = errors.New("journal is already locked")

// Keep the lock file across opens. Unlinking it would let another writer
// lock a different inode while the first writer still owns this one.
func lockJournal(path string) (*os.File, error) {
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return nil, err
	}
	f, err := os.OpenFile(path, os.O_CREATE|os.O_RDWR, journalPerm)
	if err != nil {
		return nil, err
	}
	if err := tryLock(f); err != nil {
		return nil, errors.Join(err, f.Close())
	}
	return f, nil
}

const rewritePrefix = ".agora-rewrite-"

// Two extra names, no extra data. Only the held lock can identify the
// owner. The copy link lets recovery detect a substituted temporary.
// Set both up before writing. Without hard links, keep the old behaviour:
// remove our temporary on return, leave crash recovery to the operator.
func markRewrite(name string, lock *os.File, link func(string, string) error) bool {
	if err := link(lock.Name(), name+".owner"); err != nil {
		return false
	}
	if err := link(name, name+".copy"); err != nil {
		_ = os.Remove(name + ".owner")
		return false
	}
	return true
}

func unmarkRewrite(name string) {
	if os.Remove(name+".copy") == nil {
		_ = os.Remove(name + ".owner")
	}
}

// discardRewrites runs only after successful recovery under the sibling
// lock. Removal is best effort. Never follow links, infer ownership from
// names alone or discard an ambiguous survivor of an interrupted cleanup.
func discardRewrites(f, lock *os.File) {
	owner, err := lock.Stat()
	if err != nil {
		return
	}
	active, err := f.Stat()
	if err != nil || os.SameFile(active, owner) {
		return
	}
	dir := filepath.Dir(f.Name())
	files, err := os.ReadDir(dir)
	if err != nil {
		return
	}
	changed := false
	for _, file := range files {
		base, ok := strings.CutSuffix(file.Name(), ".owner")
		if !ok || !strings.HasPrefix(base, rewritePrefix) {
			continue
		}
		name := filepath.Join(dir, base)
		marker, err := os.Lstat(name + ".owner")
		if err != nil || !marker.Mode().IsRegular() || !os.SameFile(marker, owner) {
			continue
		}
		target, err := os.Lstat(name)
		alias, aliasErr := os.Lstat(name + ".copy")
		missing := errors.Is(err, os.ErrNotExist)
		if missing && errors.Is(aliasErr, os.ErrNotExist) {
			_ = os.Remove(name + ".owner")
			changed = true
			continue
		}
		if aliasErr != nil || !alias.Mode().IsRegular() || os.SameFile(alias, owner) {
			continue
		}
		if missing {
			// A completed rename leaves the copy link on the live journal.
			if !os.SameFile(alias, active) {
				continue
			}
		} else {
			if err != nil || !target.Mode().IsRegular() || !os.SameFile(alias, target) || os.SameFile(alias, active) {
				continue
			}
			if os.Remove(name) != nil {
				continue
			}
		}
		unmarkRewrite(name)
		changed = true
	}
	if changed {
		_ = fsyncDir(dir)
	}
}

// replaceJournal publishes a complete, synced file on the same filesystem.
// Once renamed, the old journal descriptor must never receive another write.
func (j *journal) replaceJournal(write func(*os.File) error) error {
	path, lock := j.path, j.lock
	dir := filepath.Dir(path)
	f, err := os.CreateTemp(dir, rewritePrefix)
	if err != nil {
		return err
	}
	name := f.Name()
	marked := markRewrite(name, lock, os.Link)
	published := false
	defer func() {
		if !published && os.Remove(name) == nil && marked {
			unmarkRewrite(name)
		}
	}()
	if err = write(f); err == nil {
		err = f.Sync()
	}
	if err = errors.Join(err, f.Close()); err != nil {
		return err
	}
	// Keep the old descriptor for reads until the candidate is complete.
	// Windows requires closing it before replacing the file. The sibling
	// lock excludes writers throughout, including while reopening.
	if err = j.closeFile(); err != nil {
		return err
	}
	if err = os.Rename(name, path); err != nil {
		return err
	}
	published = true
	if marked {
		unmarkRewrite(name)
	}
	return fsyncDir(dir)
}
