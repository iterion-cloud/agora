//! The settings of a device: written whole or not at all, and read strictly.

use agora_setup::settings::{Address, Error, Settings, Way};
use serde_json::{Value, json};
use std::{
    fs::{self, File, Permissions},
    io::Read,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
};
use tempfile::TempDir;

fn settings() -> Settings {
    Settings {
        relay: "https://relais.example.org/agora".to_owned().try_into().unwrap(),
        account: "compte-1".try_into().unwrap(),
        device: "0123456789abcdef0123456789abcdef".try_into().unwrap(),
        organisation: "5a".repeat(48).try_into().unwrap(),
        directory: "fedcba9876543210fedcba9876543210".try_into().unwrap(),
        vault: Way::Passphrase,
        token_ends: Some(1_800_000_000u64.try_into().unwrap()),
    }
}

fn document() -> Value {
    json!({
        "format": "agora.setup/0",
        "relay": "https://relais.example.org/agora",
        "account": "compte-1",
        "device": "0123456789abcdef0123456789abcdef",
        "organisation": "5a".repeat(48),
        "directory": "fedcba9876543210fedcba9876543210",
        "vault": "passphrase",
        "token_ends": 1_800_000_000,
    })
}

fn empty() -> TempDir {
    let folder = tempfile::tempdir().unwrap();
    allow(folder.path(), 0o700);
    folder
}

/// A private folder with this file in it.
fn folder(text: &str) -> TempDir {
    let folder = empty();
    fs::write(folder.path().join("setup.json"), text).unwrap();
    allow(&folder.path().join("setup.json"), 0o600);
    folder
}

fn allow(path: &Path, mode: u32) {
    fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn refused(text: &str) -> Error {
    Settings::read(folder(text).path()).expect_err("not the settings of a device")
}

#[test]
fn the_file_is_the_one_of_the_page() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("agora/builder");
    settings().write(&folder).unwrap();
    let text = fs::read(folder.join("setup.json")).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&text).unwrap(), document());
    assert_eq!(Settings::read(&folder).unwrap(), settings());
    assert_eq!(mode(&folder), 0o700);
    assert_eq!(mode(&folder.join("setup.json")), 0o600);
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1, "nothing else is left there");
}

#[test]
fn a_profile_cannot_change_roots_even_if_all_local_identifiers_collide() {
    let first = settings();
    let mut second = Settings { organisation: "6b".repeat(48).try_into().unwrap(), ..settings() };
    let (a, b) = (empty(), empty());
    first.write(a.path()).unwrap();
    let original = fs::read(a.path().join("setup.json")).unwrap();
    // An interrupted replacement must not become the trusted setup.
    let mut next = document();
    next["organisation"] = json!(second.organisation);
    fs::write(a.path().join("setup.next"), next.to_string()).unwrap();
    assert_eq!(Settings::read(a.path()).unwrap(), first);
    assert!(matches!(second.write(a.path()), Err(Error::Taken(_))));
    second.write(b.path()).unwrap();
    // A verified directory move within the second profile is still possible.
    second.directory = "ab".repeat(16).try_into().unwrap();
    second.write(b.path()).unwrap();
    assert_eq!(Settings::read(b.path()).unwrap(), second);
    assert_eq!(Settings::read(a.path()).unwrap(), first);
    assert_eq!(fs::read(a.path().join("setup.json")).unwrap(), original);
}

#[test]
fn a_new_file_takes_the_place_of_the_old_one_whole() {
    let folder = folder(&document().to_string());
    let path = folder.path().join("setup.json");
    let mut old = File::open(&path).unwrap();
    // What an interrupted writing left is neither read nor in the way.
    fs::write(folder.path().join("setup.next"), "{\"format\"").unwrap();
    assert_eq!(Settings::read(folder.path()).unwrap(), settings());
    let new = Settings { vault: Way::Keyring, ..settings() };
    new.write(folder.path()).unwrap();
    assert_eq!(Settings::read(folder.path()).unwrap(), new);
    let mut before = String::new();
    old.read_to_string(&mut before).unwrap();
    assert_eq!(before, document().to_string(), "whoever was reading keeps the old one");
}

#[test]
fn each_missing_or_wrong_value_is_named() {
    let whole = document();
    for name in whole.as_object().unwrap().keys() {
        let mut without = whole.clone();
        without.as_object_mut().unwrap().remove(name);
        let why = refused(&without.to_string());
        assert!(matches!(why, Error::Missing(field) if field == name), "{name}: {why}");
        for value in [json!(null), json!(["a"]), json!(true)] {
            let mut wrong = whole.clone();
            wrong[name] = value;
            let why = refused(&wrong.to_string());
            assert!(matches!(why, Error::Wrong(field, _) if field == name), "{name}: {why}");
            assert!(why.to_string().contains(&format!("`{name}`")), "{why}");
        }
    }
    for (name, value) in [
        ("relay", json!("http://relais.example.org")),
        ("account", json!("")),
        ("device", json!("0123")),
        ("organisation", json!("5A".repeat(48))),
        ("directory", json!("0123")),
        ("vault", json!("none")),
        ("vault", json!({"keyring": null})),
        ("token_ends", json!("1800000000")),
    ] {
        let mut wrong = whole.clone();
        wrong[name] = value;
        let why = refused(&wrong.to_string());
        assert!(matches!(why, Error::Wrong(field, _) if field == name), "{name}: {why}");
    }
}

#[test]
fn a_token_that_never_ends_is_written_so() {
    let folder = empty();
    let never = Settings { token_ends: None, ..settings() };
    never.write(folder.path()).unwrap();
    let text = fs::read(folder.path().join("setup.json")).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&text).unwrap()["token_ends"], json!("never"));
    assert_eq!(Settings::read(folder.path()).unwrap(), never);
}

#[test]
fn nothing_is_forgiven() {
    let mut more = document();
    more["token"] = json!("a token");
    let why = refused(&more.to_string());
    assert!(matches!(&why, Error::Unknown(name) if name == "token"), "{why}");
    assert!(!why.to_string().contains("a token"), "{why}");
    let mut later = document();
    later["format"] = json!("agora.setup/1");
    assert!(matches!(refused(&later.to_string()), Error::Format(f) if f == "agora.setup/1"));
    let twice = document().to_string().replacen('{', "{\"vault\":\"keyring\",", 1);
    assert!(matches!(refused(&twice), Error::Json(_)));
    assert!(matches!(refused("[]"), Error::Json(_)));
    assert!(matches!(refused(""), Error::Json(_)));
}

#[test]
fn what_other_accounts_can_use_is_refused() {
    let folder = folder(&document().to_string());
    let path = folder.path().join("setup.json");
    let open = |at: &Path| {
        let why = Settings::read(folder.path()).expect_err("open to others");
        assert!(matches!(&why, Error::Open(path) if path == at), "{why}");
    };
    allow(&path, 0o640);
    open(&path);
    allow(&path, 0o602);
    open(&path);
    allow(&path, 0o600);
    allow(folder.path(), 0o710);
    open(folder.path());
    let written = settings().write(folder.path());
    assert!(matches!(written, Err(Error::Open(path)) if path == folder.path()));
    allow(folder.path(), 0o700);
    assert_eq!(Settings::read(folder.path()).unwrap(), settings());
    // A link leaves the folder.
    fs::rename(&path, folder.path().join("elsewhere")).unwrap();
    symlink(folder.path().join("elsewhere"), &path).unwrap();
    open(&path);
    // Private, and not a file.
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    allow(&path, 0o700);
    open(&path);
}

#[test]
fn a_link_is_not_the_folder_of_a_device() {
    let folder = folder(&document().to_string());
    let elsewhere = empty();
    let link = elsewhere.path().join("agora");
    symlink(folder.path(), &link).unwrap();
    assert!(matches!(Settings::read(&link), Err(Error::Open(path)) if path == link));
    assert!(matches!(settings().write(&link), Err(Error::Open(path)) if path == link));
    let file = folder.path().join("setup.json");
    assert!(matches!(Settings::read(&file), Err(Error::Open(path)) if path == file));
    // The system would go through the link.
    for end in ["agora/", "agora/."] {
        let through = elsewhere.path().join(end);
        assert!(matches!(Settings::read(&through), Err(Error::Open(path)) if path == link));
        assert!(matches!(settings().write(&through), Err(Error::Open(path)) if path == link));
    }
}

#[test]
fn the_settings_of_another_device_stay() {
    let folder = folder(&document().to_string());
    let device = "ffffffffffffffffffffffffffffffff".try_into().unwrap();
    let other = Settings { device, ..settings() };
    let why = other.write(folder.path());
    assert!(matches!(&why, Err(Error::Taken(there)) if *there == settings().device), "{why:?}");
    assert_eq!(Settings::read(folder.path()).unwrap(), settings());
    // Nor is a file replaced that says nothing of its device.
    let path = folder.path().join("setup.json");
    fs::write(&path, "{").unwrap();
    assert!(matches!(settings().write(folder.path()), Err(Error::Json(_))));
    assert_eq!(fs::read_to_string(&path).unwrap(), "{");
}

#[test]
fn nothing_there_is_not_a_failure_of_the_disk() {
    let folder = empty();
    assert!(matches!(Settings::read(folder.path()), Err(Error::Absent)));
    assert!(matches!(Settings::read(&folder.path().join("nobody")), Err(Error::Absent)));
}

#[test]
fn an_address_is_a_server_and_a_path() {
    for (typed, kept) in [
        ("https://relais.example.org/", "https://relais.example.org"),
        ("https://relais.example.org:8443/agora//", "https://relais.example.org:8443/agora"),
        ("https://[::1]", "https://[::1]"),
    ] {
        assert_eq!(Address::try_from(typed.to_owned()).unwrap().as_str(), kept);
    }
    let long = format!("https://{}", "a".repeat(249));
    for typed in [
        "",
        "relais.example.org",
        "http://relais.example.org",
        "https://",
        "https:///agora",
        "https://someone@relais.example.org",
        "https://relais.example.org?a",
        "https://relais.example.org#a",
        "https://relais.example.org/a b",
        "https://rel\u{430}is.example.org",
        &long,
    ] {
        assert!(Address::try_from(typed.to_owned()).is_err(), "{typed}");
    }
}
