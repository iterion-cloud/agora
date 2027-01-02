package relay

import (
	"errors"
	"flag"
	"os"
	"os/exec"
	"path/filepath"
	"testing"
)

func stagedRewrite(t *testing.T, s *MemoryStore) string {
	t.Helper()
	f, err := os.CreateTemp(filepath.Dir(s.journal.path), rewritePrefix)
	done(t, err)
	if !markRewrite(f.Name(), s.journal.lock, os.Link) {
		done(t, f.Close())
		t.Skip("filesystem cannot link the two rewrite markers")
	}
	data, err := encodeChanges([]change{{Logs: []Log{{ID: "new", Org: "org"}}}})
	done(t, err)
	_, err = f.Write(data)
	done(t, err)
	done(t, f.Sync())
	done(t, f.Close())
	return f.Name()
}

func absent(t *testing.T, name string) {
	t.Helper()
	if _, err := os.Lstat(name); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("unexpected survivor %s: %v", filepath.Base(name), err)
	}
}

// Stop a writer with the lock still held on either side of the rename. A
// reader starting afterwards must see exactly one generation, with no
// remaining links to the unpublished or published data.
func TestFileInterruptedRewrite(t *testing.T) {
	const code = 57
	if args := flag.Args(); len(args) == 3 && args[0] == "crash-rewrite" {
		s := open(t, args[1])
		name := stagedRewrite(t, s)
		if args[2] == "new" {
			done(t, s.journal.closeFile())
			done(t, os.Rename(name, args[1]))
		}
		os.Exit(code)
	}
	for _, want := range []string{"old", "new"} {
		t.Run(want, func(t *testing.T) {
			dir := t.TempDir()
			path := filepath.Join(dir, "journal")
			s := open(t, path)
			done(t, s.CreateLog(t.Context(), Log{ID: "old", Org: "org"}))
			done(t, s.Close())
			program, err := os.Executable()
			done(t, err)
			cmd := exec.CommandContext(t.Context(), program, "-test.run=^TestFileInterruptedRewrite$", "--", "crash-rewrite", path, want)
			var exit *exec.ExitError
			if err := cmd.Run(); !errors.As(err, &exit) || exit.ExitCode() != code {
				if err == nil {
					t.Skip("child skipped the hard-link test")
				}
				t.Fatalf("child did not exit at rename: %v", err)
			}
			next := open(t, path)
			if _, ok := next.logs[want]; !ok || len(next.logs) != 1 {
				t.Fatal("wrong journal generation")
			}
			files, err := os.ReadDir(dir)
			done(t, err)
			if len(files) != 2 || files[0].Name() != "journal" || files[1].Name() != "journal.lock" {
				t.Fatal("stale rewrite or missing lock")
			}
			if _, err := OpenFile(path); !errors.Is(err, ErrFileLockBusy) {
				t.Fatal("lost the lock during cleanup")
			}
		})
	}
}

func TestFileRewriteOwnership(t *testing.T) {
	dir := t.TempDir()
	path := filepath.Join(dir, "one")
	first := open(t, path)
	second := open(t, filepath.Join(dir, "two"))
	stale := stagedRewrite(t, first)
	other := stagedRewrite(t, second)
	replaced := stagedRewrite(t, first)
	done(t, os.Remove(replaced))
	done(t, os.WriteFile(replaced, []byte("foreign"), journalPerm))
	legacy := filepath.Join(dir, ".agora-123")
	done(t, os.WriteFile(legacy, []byte("legacy"), journalPerm))
	ambiguous := stagedRewrite(t, first)
	done(t, os.Remove(ambiguous)) // neither the original nor the live journal
	leftover := stagedRewrite(t, first)
	done(t, os.Remove(leftover))
	done(t, os.Remove(leftover+".copy"))
	if _, err := OpenFile(path); !errors.Is(err, ErrFileLockBusy) {
		t.Fatal("expected a busy journal")
	}
	done(t, first.Close())
	done(t, os.WriteFile(path, []byte("broken\n"), journalPerm))
	if _, err := OpenFile(path); err == nil {
		t.Fatal("expected a corrupt journal")
	}
	_, err := os.Stat(stale)
	done(t, err)
	done(t, os.WriteFile(path, nil, journalPerm))
	open(t, path)
	for _, name := range []string{stale, stale + ".owner", stale + ".copy", leftover + ".owner"} {
		absent(t, name)
	}
	for _, name := range []string{legacy, other, other + ".owner", other + ".copy", replaced, replaced + ".copy", ambiguous + ".copy", ambiguous + ".owner"} {
		_, err := os.Lstat(name)
		done(t, err)
	}
}

func TestFileRewriteSymlinks(t *testing.T) {
	path := filepath.Join(t.TempDir(), "journal")
	s := open(t, path)
	for _, suffix := range []string{"", ".owner", ".copy"} {
		name := stagedRewrite(t, s)
		point := map[string]string{"": name + ".copy", ".owner": path + ".lock", ".copy": name}[suffix]
		done(t, os.Remove(name+suffix))
		done(t, os.Symlink(point, name+suffix))
		done(t, s.Close())
		s = open(t, path)
		for _, file := range []string{name, name + ".owner", name + ".copy"} {
			_, err := os.Lstat(file)
			done(t, err)
		}
	}
}

func TestFileRewriteWithoutHardLinks(t *testing.T) {
	dir := t.TempDir()
	path := filepath.Join(dir, "journal")
	s := open(t, path)
	for _, fail := range []int{1, 2} {
		f, err := os.CreateTemp(dir, rewritePrefix)
		done(t, err)
		calls := 0
		linked := markRewrite(f.Name(), s.journal.lock, func(from, to string) error {
			calls++
			if calls == fail {
				return os.ErrPermission
			}
			return os.Link(from, to)
		})
		if linked {
			t.Fatal("a failed link was treated as successful")
		}
		done(t, f.Close())
		absent(t, f.Name()+".owner")
		absent(t, f.Name()+".copy")
		done(t, s.Close())
		s = open(t, path)
		_, err = os.Stat(f.Name())
		done(t, err)
	}
}
