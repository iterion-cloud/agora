//! Which agent of the account `agora mcp` and `agora watch` speak to.

mod fake;

use fake::{Home, Program, until};
use std::{
    fs::{self, Permissions},
    os::unix::fs::{PermissionsExt, symlink},
    process::Stdio,
};

#[test]
fn each_agent_has_its_daemon() {
    let home = Home::new();
    let says = |args: &[&str]| {
        let output = home.bare(args).stdin(Stdio::null()).output().unwrap();
        (output.status.code(), String::from_utf8(output.stderr).unwrap())
    };
    for command in ["mcp", "watch"] {
        let (code, said) = says(&[command]);
        assert_eq!(code, Some(1));
        assert!(said.contains("has no agent yet"), "{said}");
    }

    let first = home.serve_as("first");
    // Neither is an agent.
    fs::write(home.path().join(".local/state/agora/notes.txt"), "").unwrap();
    fs::create_dir(home.path().join(".local/state/agora/Old.1")).unwrap();
    let inbox = r#"{"session":"release-7k3q"}"#;
    Program::start(home.bare(&["mcp"])).call("agora_inbox", inbox);
    first.last();

    // One that the page has begun to add is none yet.
    fs::create_dir(home.folder_of("begun")).unwrap();
    Program::start(home.bare(&["mcp"])).call("agora_inbox", inbox);
    first.last();

    // One whose daemon is stopped counts.
    home.agent("second");
    for command in ["mcp", "watch"] {
        let (code, said) = says(&[command]);
        assert_eq!(code, Some(1));
        assert!(said.contains("--agent: first, second"), "{said}");
    }
    let second = home.serve_as("second");
    Program::start(home.bare(&["mcp", "--agent", "second"])).call("agora_inbox", inbox);
    second.last();
    let _watch = Program::start(home.bare(&["watch", "--agent", "second"]));
    until("the watch", || !second.asked.lock().unwrap().is_empty());
    assert!(first.asked.lock().unwrap().is_empty());

    for name in ["../second", "/second", "", "Second", "."] {
        let (code, said) = says(&["mcp", "--agent", name]);
        assert_eq!(code, Some(2), "{name}");
        assert!(said.contains("--agent: expected"), "{said}");
    }
}

/// Left out in silence, it would leave another agent alone, and chosen.
#[test]
fn what_has_the_name_of_an_agent_is_one_or_is_said() {
    let home = Home::new();
    home.agent("first");
    let second = home.socket_of("second").parent().unwrap().to_owned();
    let says = |args: &[&str]| {
        let output = home.bare(args).stdin(Stdio::null()).output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
        String::from_utf8(output.stderr).unwrap()
    };
    let told = |why: &str| {
        assert!(says(&["mcp"]).contains("Say which agent, with --agent"));
        let said = says(&["connect", "claude-code", "--yes", "--agent", "frist"]);
        assert!(said.contains("no agent frist here, and"), "{said}");
        for args in [&["mcp"][..], &["mcp", "--agent", "second"], &["watch", "--agent", "second"]] {
            let said = says(args);
            assert!(
                said.contains("second\" is no agent") && said.contains(why),
                "{args:?}: {said}"
            );
        }
        let said = says(&["connect", "claude-code", "--yes", "--agent", "second"]);
        assert!(said.contains("second\" is no agent"), "{said}");
    };
    symlink("first", &second).unwrap();
    told("it is not a folder");
    fs::remove_file(&second).unwrap();
    symlink("nowhere", &second).unwrap();
    told("it is not a folder");
    fs::remove_file(&second).unwrap();
    fs::write(&second, "").unwrap();
    told("it is not a folder");
    fs::remove_file(&second).unwrap();
    home.agent("second");
    fs::set_permissions(&second, Permissions::from_mode(0o000)).unwrap();
    told("Permission denied");
    fs::set_permissions(&second, Permissions::from_mode(0o700)).unwrap();
}

/// What is broken beside it does not hold an agent that is named.
#[test]
fn a_named_agent_does_not_depend_on_the_others() {
    let home = Home::new();
    home.agent("first");
    fs::write(home.path().join(".local/state/agora/log"), "").unwrap();
    for args in
        [&["mcp", "--agent", "first"][..], &["connect", "claude-code", "--yes", "--agent", "first"]]
    {
        let output = home.bare(args).stdin(Stdio::null()).output().unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
    }
}
