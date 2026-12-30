//! Which agent of the account `agora mcp` and `agora watch` speak to.

mod fake;

use fake::{Home, Program, until};
use std::{fs, process::Stdio};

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
    fs::write(home.path().join(".local/state/agora/notes"), "").unwrap();
    fs::create_dir(home.path().join(".local/state/agora/Old.1")).unwrap();
    let inbox = r#"{"session":"release-7k3q"}"#;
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
