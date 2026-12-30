//go:build windows

package relay

import (
	"errors"
	"os"
	"path/filepath"
	"strings"

	"golang.org/x/sys/windows"
)

// fsyncDir flushes a directory's entries to disk on Windows.
//
// os.Open returns a read-only handle, and FlushFileBuffers refuses one with
// ERROR_ACCESS_DENIED. Every atomic write then failed after its rename had
// already published the file. FlushFileBuffers needs FILE_WRITE_DATA or
// FILE_APPEND_DATA; on a directory these are the rights to add a file and to
// add a subdirectory. fsyncDir asks for FILE_WRITE_DATA, which an atomic file
// write has just exercised in that directory, and FILE_FLAG_BACKUP_SEMANTICS
// opens a directory without any privilege. GENERIC_WRITE would also ask for
// attribute and subdirectory rights a create-only ACL withholds. A caller
// that only renamed a subdirectory into dir exercised the other right: a
// directory whose ACL grants add-subdirectory alone (a system drive's root
// for a standard user) refuses this open. A file system that cannot
// flush a directory (ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED) makes it a
// best-effort no-op, as EINVAL/ENOTSUP do on the other platforms.
func fsyncDir(dir string) error {
	name, err := windows.UTF16PtrFromString(windowsLongPath(dir, filepath.Abs))
	if err != nil {
		return &os.PathError{Op: "open", Path: dir, Err: err}
	}
	h, err := windows.CreateFile(name, windows.FILE_WRITE_DATA,
		windows.FILE_SHARE_READ|windows.FILE_SHARE_WRITE|windows.FILE_SHARE_DELETE,
		nil, windows.OPEN_EXISTING, windows.FILE_FLAG_BACKUP_SEMANTICS, 0)
	if err != nil {
		return &os.PathError{Op: "open", Path: dir, Err: err}
	}
	syncErr := windows.FlushFileBuffers(h)
	closeErr := windows.CloseHandle(h)
	if syncErr != nil {
		if errors.Is(syncErr, windows.ERROR_INVALID_FUNCTION) || errors.Is(syncErr, windows.ERROR_NOT_SUPPORTED) {
			return closeErr
		}
		return &os.PathError{Op: "sync", Path: dir, Err: syncErr}
	}
	return closeErr
}

// windowsMaxDirPath is MAX_PATH less room for an 8.3 file name: the length
// of an absolute path from which the os package prefixes it before handing
// it to Windows (os.addExtendedPrefix keeps a path shorter than 248).
const windowsMaxDirPath = 248

// windowsLongPath returns the name the os package would hand Windows for p:
// p itself when it already carries an extended or device prefix, or when its
// absolute form is shorter than windowsMaxDirPath (or cannot be resolved,
// in which case the open reports the failure on p), and the extended form
// of that absolute path otherwise. It measures the absolute path because a
// short relative name under a deep working directory is long too.
func windowsLongPath(p string, abs func(string) (string, error)) string {
	if hasExtendedPrefix(p) {
		return p
	}
	a, err := abs(p)
	if err != nil || len(a) < windowsMaxDirPath {
		return p
	}
	return windowsExtendedPath(a)
}

// windowsExtendedPath returns the \\?\ form of the absolute Windows path abs:
// \\?\UNC\server\share\… for a UNC path, and abs itself when it already
// carries an extended or device prefix. A working directory that is itself
// in \\?\ form makes filepath.Abs return such a path for a relative name.
func windowsExtendedPath(abs string) string {
	if hasExtendedPrefix(abs) {
		return abs
	}
	if strings.HasPrefix(abs, `\\`) {
		return `\\?\UNC\` + abs[2:]
	}
	return `\\?\` + abs
}

// hasExtendedPrefix reports a path os would pass through unprefixed:
// \??\, or \\?\ and \\.\ written with either separator.
func hasExtendedPrefix(p string) bool {
	if len(p) < 4 {
		return false
	}
	if p[:4] == `\??\` {
		return true
	}
	sep := func(c byte) bool { return c == '\\' || c == '/' }
	return sep(p[0]) && sep(p[1]) && (p[2] == '?' || p[2] == '.') && sep(p[3])
}

func tryLock(f *os.File) error {
	err := windows.LockFileEx(windows.Handle(f.Fd()), windows.LOCKFILE_EXCLUSIVE_LOCK|windows.LOCKFILE_FAIL_IMMEDIATELY, 0, 1, 0, &windows.Overlapped{})
	if errors.Is(err, windows.ERROR_LOCK_VIOLATION) || errors.Is(err, windows.ERROR_IO_PENDING) {
		return ErrFileLockBusy
	}
	return err
}
