package relay

import (
	"errors"
	"os"
	"path/filepath"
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

// replaceJournal publishes a complete, synced file on the same filesystem.
// Once renamed, the old journal descriptor must never receive another write.
func replaceJournal(path string, data []byte) error {
	dir := filepath.Dir(path)
	f, err := os.CreateTemp(dir, ".agora-*")
	if err != nil {
		return err
	}
	name := f.Name()
	defer func() { _ = os.Remove(name) }()
	if _, err = f.Write(data); err == nil {
		err = f.Sync()
	}
	if err = errors.Join(err, f.Close()); err != nil {
		return err
	}
	if err = os.Rename(name, path); err != nil {
		return err
	}
	return fsyncDir(dir)
}
