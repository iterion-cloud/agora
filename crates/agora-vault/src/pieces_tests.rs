use super::*;
use crate::tests::{listed, root, stop_at};
use std::{fs, path::PathBuf, process::Command};

const SECRET: [u8; 32] = [9; 32];
const NAME: &str = "book of the test";

fn create(root: &Path) -> Pieces {
    Pieces::create(root, NAME, &SECRET).unwrap()
}
fn open(root: &Path) -> Result<Pieces, Error> {
    Pieces::open(root, NAME, &SECRET)
}
fn set(key: &str, piece: impl Into<Vec<u8>>) -> Change {
    (key.into(), Some(piece.into()))
}
fn erase(key: &str) -> Change {
    (key.into(), None)
}
fn all(pieces: &Pieces) -> Map {
    pieces.load().unwrap().into_iter().collect()
}
fn bytes(root: &Path) -> Vec<u8> {
    fs::read(root.join(FILE)).unwrap()
}
fn write(root: &Path, bytes: &[u8]) {
    fs::write(root.join(FILE), bytes).unwrap();
}
/// Where each block starts, then the end of the file.
fn blocks(file: &[u8]) -> Vec<usize> {
    let mut at = vec![START];
    while at[at.len() - 1] < file.len() {
        let start = at[at.len() - 1];
        at.push(start + HEAD + head(file, start).unwrap().0);
    }
    at
}
/// A file of four blocks, and what it says after each of them.
fn four() -> (PathBuf, Vec<u8>, Vec<Map>) {
    let root = root();
    let pieces = create(&root);
    let mut states = vec![all(&pieces)];
    for changes in [
        vec![set("letter/1", "one"), set("channel/a", "first")],
        vec![set("letter/2", "two"), erase("letter/1")],
        vec![set("channel/a", "second")],
    ] {
        pieces.store(&changes).unwrap();
        states.push(all(&pieces));
    }
    drop(pieces);
    let file = bytes(&root);
    (root, file, states)
}

#[test]
fn what_was_stored_comes_back() {
    let root = root();
    let pieces = create(&root);
    assert!(all(&pieces).is_empty());
    pieces.store(&[set("b", "2"), set("a", ""), set("c", "3")]).unwrap();
    pieces.store(&[erase("c"), set("b", "4"), erase("not there")]).unwrap();
    let want = vec![("a".to_owned(), Vec::new()), ("b".to_owned(), b"4".to_vec())];
    assert_eq!(pieces.load().unwrap(), want);
    drop(pieces);
    let pieces = open(&root).unwrap();
    assert_eq!(pieces.load().unwrap(), want);
    assert!(!pieces.torn());
    pieces.store(&[set("d", "5")]).unwrap();
    assert_eq!(all(&pieces).len(), 3);
    assert_eq!(listed(&root), [FILE]);
}

#[test]
fn a_book_is_begun_once_and_never_in_silence() {
    let root = root();
    assert!(matches!(open(&root), Err(Error::Missing)));
    let pieces = create(&root);
    assert!(matches!(open(&root), Err(Error::Busy)));
    drop(pieces);
    let before = bytes(&root);
    assert!(matches!(Pieces::create(&root, NAME, &SECRET), Err(Error::Exists)));
    assert_eq!(bytes(&root), before);
}

/// With one block, nothing follows the one that does not open: it is no cut all the same.
#[test]
fn another_key_or_name_opens_nothing_and_changes_nothing() {
    let (root, file, _) = four();
    let alone = file[..blocks(&file)[1]].to_vec();
    for file in [file, alone] {
        write(&root, &file);
        let wrong = [Pieces::open(&root, NAME, &[8; 32]), Pieces::open(&root, "other", &SECRET)];
        for got in wrong {
            assert!(matches!(got, Err(Error::Authentication)), "{got:?}");
        }
        assert_eq!(bytes(&root), file);
    }
}

#[test]
fn a_file_cut_anywhere_keeps_every_whole_change() {
    let (root, file, states) = four();
    let blocks = blocks(&file);
    assert_eq!(blocks.len(), 5);
    for end in 0..=file.len() {
        write(&root, &file[..end]);
        let whole = blocks[1..].iter().filter(|start| **start <= end).count();
        let got = open(&root);
        if whole == 0 {
            assert!(matches!(got, Err(Error::Format | Error::Authentication)), "{end}: {got:?}");
            assert_eq!(bytes(&root), &file[..end]);
            continue;
        }
        let got = got.unwrap();
        assert_eq!(all(&got), states[whole - 1], "{end}");
        assert_eq!(got.torn(), !blocks.contains(&end), "{end}");
        // What was cut is gone for good.
        got.store(&[set("later", "x")]).unwrap();
        drop(got);
        let again = open(&root).unwrap();
        assert!(!again.torn() && all(&again).contains_key("later"), "{end}");
    }
}

/// A power cut can leave a file with its full length and nothing in its last block.
#[test]
fn an_end_of_zeros_is_a_cut() {
    let (root, mut file, states) = four();
    let start = blocks(&file)[3];
    file[start..].fill(0);
    write(&root, &file);
    let got = open(&root).unwrap();
    assert!(got.torn());
    assert_eq!(all(&got), states[2]);
}

#[test]
fn an_altered_byte_never_goes_for_a_whole_file() {
    let (root, file, states) = four();
    let blocks = blocks(&file);
    for at in 0..file.len() {
        for bit in [0x01, 0x80] {
            let mut altered = file.clone();
            altered[at] ^= bit;
            write(&root, &altered);
            let got = open(&root);
            match blocks.iter().filter(|start| **start <= at).count() {
                0 | 1 => {
                    let right = matches!(got, Err(Error::Format | Error::Authentication));
                    assert!(right, "{at}: {got:?}");
                }
                // Nothing tells the last change from one that was cut.
                4 => {
                    let got = got.unwrap();
                    assert!(got.torn(), "{at}");
                    assert_eq!(all(&got), states[2], "{at}");
                    continue;
                }
                _ => assert!(matches!(got, Err(Error::Damaged)), "{at}: {got:?}"),
            }
            assert_eq!(bytes(&root), altered, "{at}");
        }
    }
}

#[test]
fn blocks_keep_their_order_and_their_file() {
    let (root, file, states) = four();
    let at = blocks(&file);
    let part = |n: usize| &file[at[n]..at[n + 1]];
    let head = &file[..at[1]];
    let removed = [head, part(1), part(3)].concat();
    let second_removed = [head, part(2), part(3)].concat();
    let swapped = [head, part(2), part(1), part(3)].concat();
    let twice = [head, part(1), part(1), part(2), part(3)].concat();
    for wrong in [removed, second_removed, swapped, twice] {
        write(&root, &wrong);
        let got = open(&root);
        assert!(matches!(got, Err(Error::Damaged)), "{got:?}");
    }

    // The same number, in the same file, after another past: an older copy that went on.
    let (salt, first) = (&file[FORMAT.len()..START], at[2]);
    let key = file_key(&secret(&SECRET), salt, NAME).unwrap();
    let mut other = file[..first].to_vec();
    let body = encode([("letter/2", Some(&b"other"[..]))].into_iter()).unwrap();
    seal(&mut other, &key, 2, &body).unwrap();
    write(&root, &other);
    assert_eq!(all(&open(&root).unwrap())["letter/2"], b"other");
    write(&root, &[&other, part(3)].concat());
    let got = open(&root).unwrap();
    assert!(got.torn());
    assert_eq!(all(&got)["channel/a"], b"first");
    assert_ne!(states[3]["channel/a"], b"first");
}

/// Old pieces leave the file when it opens, and no two files share a key.
#[test]
fn opening_writes_a_new_file_with_the_pieces_alone() {
    let (root, file, states) = four();
    drop(open(&root).unwrap());
    let new = bytes(&root);
    let size = states[3].iter().map(|(key, piece)| size(key, piece)).sum::<u64>() as usize;
    assert_eq!(new.len(), START + HEAD + size + SEAL);
    assert_ne!(new[FORMAT.len()..START], file[FORMAT.len()..START]);
}

#[test]
fn the_file_stays_within_twice_its_pieces() {
    let root = root();
    let pieces = create(&root);
    let mut rewritten = 0;
    let mut before = 0;
    for n in 0..60_u8 {
        pieces.store(&[set("large", vec![n; 200_000]), set(&format!("n/{n}"), [n])]).unwrap();
        let len = bytes(&root).len() as u64;
        let live = pieces.state().sizes.values().sum::<u64>();
        assert!(len <= 2 * live + SPARE, "{len} for {live}");
        rewritten += u8::from(len < before);
        before = len;
    }
    assert!((3..30).contains(&rewritten), "{rewritten}");
    assert_eq!(all(&pieces).len(), 61);
    assert_eq!(all(&pieces)["large"], vec![59; 200_000]);
}

#[test]
fn a_change_names_each_key_once() {
    let root = root();
    let pieces = create(&root);
    pieces.store(&[set(&"k".repeat(KEY), "1")]).unwrap();
    let before = bytes(&root);
    let twice = [set("a", "1"), set("b", "2"), erase("a")];
    for wrong in [&twice[..], &[set("a", "1"), set(&"k".repeat(KEY + 1), "1")]] {
        assert!(matches!(pieces.store(wrong), Err(Error::Key)));
    }
    assert_eq!(bytes(&root), before);
}

#[test]
fn the_file_shows_neither_a_key_nor_a_piece() {
    let root = root();
    let pieces = create(&root);
    pieces.store(&[set("channel/visible", "a text to hide")]).unwrap();
    let same = [set("k", "same")];
    pieces.store(&same).unwrap();
    pieces.store(&same).unwrap();
    let file = bytes(&root);
    for text in ["channel", "visible", "a text", NAME] {
        assert!(!file.windows(text.len()).any(|w| w == text.as_bytes()), "{text}");
    }
    let at = blocks(&file);
    assert_ne!(file[at[2] + 12..at[2] + HEAD], file[at[3] + 12..at[3] + HEAD]);
}

/// `/dev/null` cannot be synced, as a file on a failing disk.
#[test]
fn after_a_sync_that_failed_only_opening_again_helps() {
    let root = root();
    let pieces = create(&root);
    pieces.store(&[set("a", "1")]).unwrap();
    let null = File::options().write(true).open("/dev/null").unwrap();
    let file = std::mem::replace(&mut pieces.state().log.file, null);
    assert!(matches!(pieces.store(&[set("a", "2")]), Err(Error::Reopen)));
    pieces.state().log.file = file;
    assert!(matches!(pieces.store(&[set("a", "3")]), Err(Error::Reopen)));
    assert!(matches!(pieces.load(), Err(Error::Reopen)));
    drop(pieces);
    assert_eq!(all(&open(&root).unwrap())["a"], b"1");
}

/// `/dev/full` refuses to be written and to be cut.
#[test]
fn a_write_that_cannot_be_undone_asks_to_open_again() {
    let root = root();
    let pieces = create(&root);
    pieces.state().log.file = File::options().write(true).open("/dev/full").unwrap();
    assert!(matches!(pieces.store(&[set("a", "1")]), Err(Error::Reopen)));
    assert!(matches!(pieces.store(&[set("a", "1")]), Err(Error::Reopen)));
}

/// The shell limits the size of a file, so a write stops half way as on a full disk.
#[test]
fn a_disk_that_is_full_changes_nothing() {
    let limited = "trap '' XFSZ; ulimit -f 8; exec \"$0\" --exact pieces::tests::full --ignored";
    let program = std::env::current_exe().unwrap();
    let run = Command::new("sh").args(["-c", limited]).arg(program).output().unwrap();
    let said = String::from_utf8_lossy(&run.stdout);
    assert!(run.status.success() && said.contains("1 passed"), "{said}");
}
#[test]
#[ignore = "a_disk_that_is_full_changes_nothing runs it, with a limit"]
fn full() {
    let root = root();
    let pieces = create(&root);
    pieces.store(&[set("a", "1")]).unwrap();
    let before = bytes(&root);
    for _ in 0..2 {
        assert!(matches!(pieces.store(&[set("a", vec![2; 20_000])]), Err(Error::Io(_))));
        assert_eq!(bytes(&root), before);
    }
    // The same for a whole new file.
    let large = [("a".to_owned(), vec![2; 20_000])].into();
    let mut state = pieces.state();
    let state = &mut *state;
    let new = Log::begin(&mut state.dir, NAME, &state.secret, &large);
    assert!(matches!(new, Err(Error::Io(_))));
    assert_eq!(bytes(&root), before);
    state.store(&[set("b", "3")]).unwrap();
    assert_eq!(state.read().unwrap().len(), 2);
}

#[test]
fn a_file_changed_under_the_program_is_seen() {
    let (root, file, _) = four();
    let pieces = open(&root).unwrap();
    write(&root, &file);
    assert!(matches!(pieces.load(), Err(Error::Damaged)));
}

struct Draw(u64);
impl Draw {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

/// Changes, ends of the program and cuts at random, against a map in memory. `STORIES` gives
/// another number of them.
#[test]
fn stories_at_random() {
    let stories = std::env::var("STORIES").map_or(6, |n| n.parse().unwrap());
    let mut draw = Draw(0x4167_6f72_6133);
    let mut seen = [0; 4];
    for _ in 0..stories {
        let root = root();
        let mut pieces = create(&root);
        let mut model = Map::new();
        for _ in 0..60 {
            let mut changes = BTreeMap::new();
            for _ in 0..=draw.below(4) {
                let len = [0, 3, 500, 400_000][draw.below(4)];
                let piece = (draw.below(3) > 0).then(|| vec![draw.below(256) as u8; len]);
                changes.insert(format!("k/{}", draw.below(8)), piece);
            }
            let changes: Vec<Change> = changes.into_iter().collect();
            let mut next = model.clone();
            apply(&mut next, changes.iter().cloned());
            let length = bytes(&root).len();
            let block = pieces.state().log.block(&changes).unwrap().len();
            let live = next.iter().map(|(key, piece)| size(key, piece)).sum::<u64>();
            // Otherwise `store` writes a new file.
            let grows = (length + block) as u64 <= 2 * live + SPARE;
            match draw.below(if grows { 6 } else { 2 }) {
                0 => {
                    let whole = ["created", "written", "synced", "renamed"][draw.below(4)];
                    let point = if grows { "appended" } else { whole };
                    stop_at(point, || _ = pieces.store(&changes));
                    if grows {
                        assert!(matches!(pieces.load(), Err(Error::Reopen)));
                    }
                    drop(pieces);
                    if grows && draw.below(2) == 0 {
                        // The disk had only a part of it.
                        let file = bytes(&root);
                        write(&root, &file[..length + draw.below(block)]);
                    }
                    pieces = open(&root).unwrap();
                    let now = all(&pieces);
                    assert!(now == model || now == next);
                    seen[usize::from(grows)] += 1;
                    model = now;
                    continue;
                }
                1 => {
                    drop(pieces);
                    let point = ["created", "written", "synced", "renamed"][draw.below(4)];
                    stop_at(point, || _ = open(&root));
                    pieces = open(&root).unwrap();
                    assert!(!pieces.torn());
                    seen[2] += 1;
                }
                _ => {
                    pieces.store(&changes).unwrap();
                    model = next;
                    seen[3] += 1;
                }
            }
            assert!(all(&pieces) == model);
        }
    }
    assert!(seen.iter().all(|n| *n > 0), "{seen:?}");
}

#[test]
fn several_threads_store_at_once() {
    let root = root();
    let pieces = create(&root);
    std::thread::scope(|s| {
        for n in 0..4 {
            let pieces = &pieces;
            s.spawn(move || {
                for i in 0..10 {
                    pieces.store(&[set(&format!("{n}/{i}"), "x")]).unwrap();
                }
            });
        }
    });
    drop(pieces);
    assert_eq!(all(&open(&root).unwrap()).len(), 40);
}
