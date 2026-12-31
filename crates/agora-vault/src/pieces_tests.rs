use super::*;
use crate::tests::{fail, listed, meanwhile, root, steps, stop_at};
use std::{fs, path::PathBuf, process::Command};

/// What a disk answers when it is full, and when it fails.
const ENOSPC: i32 = 28;
const EIO: i32 = 5;

type Model = BTreeMap<String, Vec<u8>>;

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
fn all(pieces: &Pieces) -> Model {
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
fn four() -> (PathBuf, Vec<u8>, Vec<Model>) {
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

#[test]
fn after_a_sync_that_failed_only_opening_again_helps() {
    let root = root();
    let pieces = create(&root);
    pieces.store(&[set("a", "1")]).unwrap();
    fail(Some(("stored", EIO)));
    assert!(matches!(pieces.store(&[set("a", "2")]), Err(Error::Reopen)));
    fail(None);
    assert!(matches!(pieces.store(&[set("a", "3")]), Err(Error::Reopen)));
    assert!(matches!(pieces.load(), Err(Error::Reopen)));
    drop(pieces);
    let pieces = open(&root).unwrap();
    assert!(["1", "2"].iter().any(|one| all(&pieces)["a"] == one.as_bytes()));
}

/// A file that is open to read only refuses to be written and to be cut.
#[test]
fn a_write_that_cannot_be_undone_asks_to_open_again() {
    let root = root();
    let pieces = create(&root);
    pieces.state().log.file = File::open(root.join(FILE)).unwrap();
    assert!(matches!(pieces.store(&[set("a", "1")]), Err(Error::Reopen)));
    assert!(matches!(pieces.store(&[set("a", "1")]), Err(Error::Reopen)));
}

/// Each block is on the disk before the answer, and a new file before it takes its place.
#[test]
fn what_reaches_the_disk_comes_in_order() {
    let root = root();
    steps();
    let pieces = create(&root);
    let opened = ["held", "written", "synced", "renamed", "placed"];
    let new = &opened[1..];
    assert_eq!(steps(), opened);
    pieces.store(&[set("a", "1")]).unwrap();
    assert_eq!(steps(), ["appended", "stored"]);
    pieces.store(&[set("a", vec![0; 3 << 20])]).unwrap();
    steps();
    pieces.store(&[set("a", "1")]).unwrap();
    assert_eq!(steps(), new);
    drop(pieces);
    drop(open(&root).unwrap());
    assert_eq!(steps(), opened);
}

/// Run an ignored test on its own, under these limits of the shell.
fn limited(limits: &str, test: &str) {
    let line = format!("{limits}; exec \"$0\" --exact pieces::tests::{test} --ignored");
    let program = std::env::current_exe().unwrap();
    let run = Command::new("sh").args(["-c", &line]).arg(program).output().unwrap();
    let said = String::from_utf8_lossy(&run.stdout);
    assert!(run.status.success() && said.contains("1 passed"), "{said}");
}

/// A write stops half way, as on a full disk.
#[test]
fn a_disk_that_is_full_changes_nothing() {
    limited("trap '' XFSZ; ulimit -f 8", "full");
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
    // The same for a whole new file, which gives its room back.
    let large = [("a".to_owned(), vec![2; 20_000].into())].into();
    let mut state = pieces.state();
    let state = &mut *state;
    let new = Log::begin(&mut state.dir, NAME, &state.secret, &large, false);
    assert!(matches!(new, Err(Error::Io(_))));
    assert_eq!(bytes(&root), before);
    assert_eq!(listed(&root), [FILE]);
    state.store(&[set("b", "3")]).unwrap();
    assert_eq!(state.read().unwrap().len(), 2);
}

/// A new file finds no room: the change goes to the one in place, and the next new file waits
/// until that one has doubled.
#[test]
fn a_small_change_needs_little_room() {
    for point in ["written", "synced"] {
        let root = root();
        let pieces = create(&root);
        pieces.store(&[set("large", vec![1; 3 << 20])]).unwrap();
        steps();
        fail(Some((point, ENOSPC)));
        pieces.store(&[erase("large"), set("agents", "stop")]).unwrap();
        assert_eq!(listed(&root), [FILE]);
        assert!(steps().contains(&"written".to_owned()));
        pieces.store(&[set("b", "2")]).unwrap();
        assert_eq!(steps(), ["appended", "stored"]);
        let len = bytes(&root).len();
        while bytes(&root).len() < 2 * len - 600_000 {
            pieces.store(&[set("b", vec![2; 500_000])]).unwrap();
        }
        assert!(!steps().contains(&"written".to_owned()));
        fail(None);
        for _ in 0..2 {
            pieces.store(&[set("b", vec![2; 500_000])]).unwrap();
        }
        pieces.store(&[set("b", "3")]).unwrap();
        assert!(steps().contains(&"placed".to_owned()));
        assert!(bytes(&root).len() < 2_000_000);
        assert_eq!(pieces.state().patience, 0);
        assert_eq!(pieces.state().short, 0);
        drop(pieces);
        let want = [("agents".to_owned(), b"stop".to_vec()), ("b".to_owned(), b"3".to_vec())];
        assert_eq!(open(&root).unwrap().load().unwrap(), want);
        // Any other error of a new file is one of `store`.
        let pieces = open(&root).unwrap();
        pieces.store(&[set("large", vec![1; 3 << 20])]).unwrap();
        fail(Some((point, EIO)));
        assert!(matches!(pieces.store(&[erase("large")]), Err(Error::Io(_))));
        assert_eq!(listed(&root), [FILE]);
        fail(None);
    }
}

/// Erasing leaves less to write, so the room is asked for again.
#[test]
fn erasing_gives_the_room_back() {
    let root = root();
    let pieces = create(&root);
    pieces.store(&[set("large", vec![0; 3 << 20])]).unwrap();
    fail(Some(("written", ENOSPC)));
    for n in 1..4 {
        pieces.store(&[set("large", vec![n; 3 << 20])]).unwrap();
    }
    steps();
    pieces.store(&[set("a", "1")]).unwrap();
    assert_eq!(steps(), ["appended", "stored"]);
    fail(None);
    assert!(bytes(&root).len() > 9 << 20);
    pieces.store(&[erase("large")]).unwrap();
    assert!(bytes(&root).len() < 1_000);
    assert_eq!(all(&pieces)["a"], b"1");
}

/// A change in place needs no other descriptor. `ENFILE` and `EMFILE` say that none is left.
#[test]
fn a_change_needs_no_new_descriptor() {
    for code in [23, 24] {
        let root = root();
        let pieces = create(&root);
        pieces.store(&[set("large", vec![1; 3 << 20])]).unwrap();
        fail(Some(("no written", code)));
        pieces.store(&[erase("large"), set("agents", "stop")]).unwrap();
        fail(None);
        assert_eq!(all(&pieces)["agents"], b"stop");
    }
}

#[test]
fn a_rename_that_is_refused_changes_nothing_and_leaves_no_file() {
    let root = root();
    let pieces = create(&root);
    pieces.store(&[set("large", vec![1; 3 << 20])]).unwrap();
    let before = bytes(&root);
    fail(Some(("no renamed", EIO)));
    assert!(matches!(pieces.store(&[erase("large")]), Err(Error::Io(_))));
    assert_eq!(bytes(&root), before);
    fail(Some(("no renamed", ENOSPC)));
    pieces.store(&[erase("large"), set("a", "1")]).unwrap();
    fail(None);
    assert_eq!(listed(&root), [FILE]);
    assert_eq!(all(&pieces).len(), 1);
}

/// `/dev/null` cannot be synced, on Linux or on macOS.
#[test]
fn what_cannot_be_synced_says_so() {
    let null = File::open("/dev/null").unwrap();
    for change in [false, true] {
        assert!(durable("a name", &null, change).is_err());
    }
}

/// An end that nobody could read may be a stop. It is said until something is written after it.
#[test]
fn a_torn_end_is_said_until_a_change_is_stored() {
    let (root, mut file, states) = four();
    *file.last_mut().unwrap() ^= 1;
    write(&root, &file);
    // The file has taken its place each time, and the program does not hear what `torn` says.
    for point in ["renamed", "placed"] {
        fail(Some((point, EIO)));
        assert!(matches!(open(&root), Err(Error::Reopen)));
        fail(None);
        stop_at(point, || _ = open(&root));
    }
    for _ in 0..2 {
        let pieces = open(&root).unwrap();
        assert!(pieces.torn());
        assert_eq!(all(&pieces), states[2]);
        // A change that is refused is none.
        fail(Some(("appended", ENOSPC)));
        assert!(matches!(pieces.store(&[set("alert", "1")]), Err(Error::Io(_))));
        fail(None);
        // So is a call without any.
        pieces.store(&[]).unwrap();
        assert_eq!(all(&pieces), states[2]);
    }
    let pieces = open(&root).unwrap();
    pieces.store(&[set("alert", "1")]).unwrap();
    pieces.store(&[set("b", "2")]).unwrap();
    assert_eq!(all(&pieces).len(), states[2].len() + 2);
    drop(pieces);
    assert!(!open(&root).unwrap().torn());
}

/// On a network, a rename can be done and answer an error.
#[test]
fn a_new_file_that_may_be_in_place_asks_to_open_again() {
    for point in ["renamed", "placed"] {
        let root = root();
        let pieces = create(&root);
        pieces.store(&[set("large", vec![1; 3 << 20])]).unwrap();
        fail(Some((point, EIO)));
        assert!(matches!(pieces.store(&[erase("large"), set("a", "1")]), Err(Error::Reopen)));
        fail(None);
        assert!(matches!(pieces.store(&[set("a", "2")]), Err(Error::Reopen)));
        drop(pieces);
        assert_eq!(all(&open(&root).unwrap())["a"], b"1");
    }
}

/// The program writes into the file that it made. Its name can be given to another one.
#[test]
fn no_change_goes_to_a_file_that_left_its_place() {
    let ways: [fn(&Path, &[u8]); 3] = [
        |root, copy| {
            fs::copy(root.join(FILE), root.join("copy")).unwrap();
            fs::write(root.join("copy"), copy).unwrap();
            fs::rename(root.join("copy"), root.join(FILE)).unwrap();
        },
        |root, _| fs::remove_file(root.join(FILE)).unwrap(),
        write,
    ];
    for (n, way) in ways.into_iter().enumerate() {
        // The first file has another length, then the same.
        for same in [false, true] {
            let root = root();
            let pieces = create(&root);
            let mut copy = bytes(&root);
            pieces.store(&[set("a", "1")]).unwrap();
            if same {
                copy = bytes(&root);
            }
            way(&root, &copy);
            let said = pieces.store(&[set("a", "2")]);
            // The same bytes in the same file are the same book.
            let right = matches!(said, Err(Error::Damaged | Error::Missing));
            assert_eq!(right, !(same && n == 2), "{n}: {said:?}");
        }
    }
}

/// Past its own length and number, a block that was cut holds random bytes, or nothing. Only its
/// head can look like another block, whatever its length and the place of the cut.
#[test]
fn a_large_change_that_is_cut_is_a_cut() {
    for len in [(8_u32 << 20) + 30, (16 << 20) + 30] {
        let head = [&[0; SEAL][..], &len.to_be_bytes(), &1_u64.to_be_bytes()].concat();
        let mut file = head;
        file.resize(SEAL + HEAD + len as usize, 0);
        for cut in (0..=len as usize).step_by(1 << 20) {
            assert!(!follows(&file[..file.len() - cut], SEAL, 1), "{len} without {cut}");
        }
    }
    // The end of what was written, then zeros, reads as a block of number 0.
    let mut file = [&[0; SEAL][..], &64_u32.to_be_bytes(), &1_u64.to_be_bytes()].concat();
    file.extend([7; 12]);
    file.extend([0, 0, 0, SEAL as u8]);
    file.resize(200, 0);
    assert!(!follows(&file, SEAL, 1));
    let root = root();
    drop(create(&root));
    let head = [&((16_u32 << 20) + 30).to_be_bytes()[..], &1_u64.to_be_bytes()].concat();
    let mut cut = [bytes(&root), head].concat();
    cut.resize(cut.len() + 6_000_000, 0);
    write(&root, &cut);
    assert!(open(&root).unwrap().torn());
}

/// One block holds every piece, so a book that is too large could never be opened again.
#[test]
fn a_book_that_no_block_can_hold_is_refused() {
    let root = root();
    let pieces = create(&root);
    pieces.state().most = 1 << 20;
    pieces.store(&[set("a", vec![1; 500_000])]).unwrap();
    let before = bytes(&root);
    assert!(matches!(pieces.store(&[set("b", vec![1; 600_000])]), Err(Error::TooLarge)));
    assert_eq!(bytes(&root), before);
    // Nor does a file grow without end on a full disk.
    fail(Some(("written", ENOSPC)));
    let end = (0..20).find_map(|_| pieces.store(&[set("a", vec![2; 500_000])]).err());
    fail(None);
    assert!(matches!(end, Some(Error::Io(_))), "{end:?}");
    assert!(bytes(&root).len() as u64 <= LONGEST << 20);
}

/// 4 GiB of zeros, for a program that has 1.
#[test]
fn another_file_takes_no_memory() {
    limited("ulimit -v 1000000", "zeros");
}
#[test]
#[ignore = "another_file_takes_no_memory runs it, with a limit"]
fn zeros() {
    let root = root();
    drop(create(&root));
    File::create(root.join(FILE)).unwrap().set_len(4 << 30).unwrap();
    assert!(matches!(open(&root), Err(Error::Format)));
}

/// Looks for the text in the whole memory of a program that runs nothing else, after each step:
/// the next one could take the place of what stayed.
#[cfg(target_os = "linux")]
#[test]
fn no_piece_stays_in_memory() {
    limited("true", "wiped");
}
#[cfg(target_os = "linux")]
#[test]
#[ignore = "no_piece_stays_in_memory runs it, alone"]
fn wiped() {
    use zeroize::Zeroize;
    // The text is written nowhere as it is.
    let mask: Vec<u8> = (0..48).map(|n| n * 5 + 1).collect();
    let text = || mask.iter().map(|b| b ^ 0x5a);
    // It is there from the start, and takes the place of nothing.
    let mut part = vec![0; 1 << 20];
    let mut found = || {
        let maps = fs::read_to_string("/proc/self/maps").unwrap();
        let memory = File::open("/proc/self/mem").unwrap();
        let mut found = 0;
        for line in maps.lines().filter(|line| line.contains(" rw")) {
            let (start, end) = line.split(' ').next().unwrap().split_once('-').unwrap();
            let [mut at, end] = [start, end].map(|n| u64::from_str_radix(n, 16).unwrap());
            while at + 48 <= end {
                let part = &mut part[..(end - at).min(1 << 20) as usize];
                if memory.read_exact_at(part, at).is_err() {
                    break;
                }
                found += part.windows(48).filter(|w| w.iter().copied().eq(text())).count();
                at += part.len() as u64 - 47;
            }
        }
        part.zeroize();
        part.resize(1 << 20, 0);
        found
    };
    let changes = || -> Vec<Change> {
        let piece = || text().cycle().take(48 * 100).collect::<Vec<_>>();
        (0..20).map(|n| set(&format!("k/{n}"), piece())).collect()
    };
    let wipe = |mut changes: Vec<Change>| changes.iter_mut().for_each(|(_, p)| p.zeroize());

    let root = root();
    let pieces = create(&root);
    let given = changes();
    assert!(found() >= 2000);
    wipe(given);
    // What is freed may be taken again at once, or not: it depends on the size.
    for count in [1, 2, 3, 5, 8, 13, 20] {
        let given = changes();
        pieces.store(&given[..count]).unwrap();
        wipe(given);
        assert_eq!(found(), 0, "after a change of {count}");
    }
    let given = changes();
    for _ in 0..20 {
        pieces.store(&given).unwrap();
        if pieces.state().log.next == 1 {
            break;
        }
    }
    assert_eq!(pieces.state().log.next, 1);
    wipe(given);
    assert_eq!(found(), 0, "after a new file");
    drop(pieces);
    let pieces = open(&root).unwrap();
    assert_eq!(found(), 0, "after an opening");
    wipe(pieces.load().unwrap().into_iter().map(|(key, piece)| (key, Some(piece))).collect());
    assert_eq!(found(), 0, "after a reading");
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
        let mut model = Model::new();
        let mut torn = false;
        for _ in 0..60 {
            let mut changes = BTreeMap::new();
            for _ in 0..=draw.below(4) {
                let len = [0, 3, 500, 400_000][draw.below(4)];
                let piece = (draw.below(3) > 0).then(|| vec![draw.below(256) as u8; len]);
                changes.insert(format!("k/{}", draw.below(8)), piece);
            }
            let changes: Vec<Change> = changes.into_iter().collect();
            let mut next = model.clone();
            for (key, piece) in changes.clone() {
                match piece {
                    Some(piece) => next.insert(key, piece),
                    None => next.remove(&key),
                };
            }
            let length = pieces.state().log.end as usize;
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
                    torn = pieces.torn();
                    continue;
                }
                1 => {
                    drop(pieces);
                    let point = ["created", "written", "synced", "renamed"][draw.below(4)];
                    stop_at(point, || _ = open(&root));
                    pieces = open(&root).unwrap();
                    assert_eq!(pieces.torn(), torn);
                    seen[2] += 1;
                }
                _ => {
                    pieces.store(&changes).unwrap();
                    model = next;
                    torn = false;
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

/// A change in place needs no other descriptor, even when a new file is due.
#[test]
fn a_change_goes_in_place_when_no_descriptor_is_left() {
    limited("ulimit -n 64", "none_left");
}
#[test]
#[ignore = "a_change_goes_in_place_when_no_descriptor_is_left runs it, with a limit"]
fn none_left() {
    let root = root();
    let pieces = create(&root);
    pieces.store(&[set("large", vec![1; 3 << 20])]).unwrap();
    let mut held = Vec::new();
    while let Ok(file) = File::open("/dev/null") {
        held.push(file);
    }
    pieces.store(&[erase("large"), set("agents", "stop")]).unwrap();
    drop(held);
    assert_eq!(all(&pieces)["agents"], b"stop");
}

/// A new file takes its time to find no room, and the one in place can leave meanwhile.
#[test]
fn no_change_goes_to_a_file_that_left_while_a_new_one_was_tried() {
    let root = root();
    let pieces = create(&root);
    pieces.store(&[set("large", vec![1; 3 << 20])]).unwrap();
    let (copy, file) = (root.join("copy"), root.join(FILE));
    fs::copy(&file, &copy).unwrap();
    fail(Some(("written", ENOSPC)));
    meanwhile("written", move || fs::rename(copy, file).unwrap());
    let said = pieces.store(&[erase("large"), set("agents", "stop")]);
    fail(None);
    assert!(matches!(said, Err(Error::Damaged)), "{said:?}");
}

/// The first change after an end that nobody could read may write a new file. It holds the alert.
#[test]
fn a_new_file_ends_what_torn_says() {
    let root = root();
    let pieces = create(&root);
    pieces.store(&[set("large", vec![1; 3 << 20])]).unwrap();
    pieces.store(&[set("agents", "stop")]).unwrap();
    drop(pieces);
    let mut file = bytes(&root);
    *file.last_mut().unwrap() ^= 1;
    write(&root, &file);
    let pieces = open(&root).unwrap();
    assert!(pieces.torn());
    steps();
    pieces.store(&[erase("large"), set("alert", "1")]).unwrap();
    assert!(steps().contains(&"placed".to_owned()));
    drop(pieces);
    assert!(!open(&root).unwrap().torn());
}

/// On a full disk, only a book that lost half of its size is worth another try.
#[test]
fn a_full_disk_is_not_asked_again_for_little() {
    let root = root();
    let pieces = create(&root);
    pieces.store(&[set("small", "1"), set("large", vec![0; 3 << 20])]).unwrap();
    fail(Some(("written", ENOSPC)));
    for n in 1..4 {
        pieces.store(&[set("large", vec![n; 3 << 20])]).unwrap();
    }
    steps();
    pieces.store(&[erase("small")]).unwrap();
    fail(None);
    assert_eq!(steps(), ["appended", "stored"]);
}
