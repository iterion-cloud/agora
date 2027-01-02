//! `agora mcp`, by its real input and output.

mod fake;

use agora_contract::harness::TOOLS;
use fake::{HOSTILE, Home, Program, SOON, question, until};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
    time::{Duration, Instant},
};

daemon!();

const READ: &str = r#"{"session":"release-7k3q","message":"release-room#128"}"#;

fn contract(path: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../agora-contract").join(path);
    fs::read_to_string(path).unwrap()
}

fn mcp(home: &Home) -> Program {
    Program::start(home.agora(&["mcp"]))
}

fn text(result: &Value) -> &str {
    result["content"][0]["text"].as_str().unwrap()
}

#[test]
fn each_request_stands_alone() {
    let home = Home::new();
    let mut mcp = mcp(&home);
    let found = &mcp.ask("server/discover", "")["result"];
    assert_eq!(found["supportedVersions"][0], "2026-07-28");
    assert_eq!(found["capabilities"], json!({"tools": {}}));
    assert_eq!(found["cacheScope"], "public");
    assert!(found["ttlMs"].is_u64());
    assert_eq!(found["_meta"]["io.modelcontextprotocol/serverInfo"]["name"], "agora");

    let mut raw = |params: &str| {
        let line =
            format!(r#"{{"jsonrpc":"2.0","id":"a","method":"tools/list","params":{params}}}"#);
        mcp.write(line.as_bytes());
        let answer = mcp.message();
        assert_eq!(answer["id"], "a");
        answer["error"].clone()
    };
    let version = r#""io.modelcontextprotocol/protocolVersion""#;
    assert_eq!(raw("{}")["code"], -32602);
    assert_eq!(raw(&format!(r#"{{"_meta":{{{version}:"2026-07-28"}}}}"#))["code"], -32602);
    let other = raw(&format!(r#"{{"_meta":{{{version}:"1900-01-01"}}}}"#));
    assert_eq!(other["code"], -32022);
    assert_eq!(other["data"]["requested"], "1900-01-01");
    assert_eq!(other["data"]["supported"][0], "2026-07-28");
    assert_eq!(mcp.ask("ping", "")["error"]["code"], -32601);
    assert_eq!(mcp.ask("resources/list", "")["error"]["code"], -32601);
    assert_eq!(mcp.ask("tools/call", r#""name":"agora_decide""#)["error"]["code"], -32602);
}

#[test]
fn a_program_that_opens_with_a_handshake_is_served() {
    let home = Home::new();
    home.serve();
    for (asked, given) in
        [("2025-06-18", "2025-06-18"), ("2025-11-25", "2025-11-25"), ("2024-11-05", "2025-11-25")]
    {
        let mut mcp = mcp(&home);
        let mut raw = |method: &str, params: Value| {
            let line = json!({"jsonrpc": "2.0", "id": 0, "method": method, "params": params});
            mcp.write(line.to_string().as_bytes());
            mcp.message()["result"].clone()
        };
        let hello = raw("initialize", json!({"protocolVersion": asked, "capabilities": {}}));
        assert_eq!(hello["protocolVersion"], given);
        assert_eq!(hello["serverInfo"]["name"], "agora");
        assert_eq!(raw("ping", json!({})), json!({}));
        assert_eq!(raw("tools/list", json!({}))["tools"].as_array().unwrap().len(), 6);
        let read = json!({"name": "agora_read", "arguments": serde_json::from_str::<Value>(READ).unwrap(), "_meta": {"progressToken": 1}});
        assert_eq!(raw("tools/call", read)["structuredContent"]["standing"], "information");
    }
}

/// The model reads the words of the schema, in its order.
#[test]
fn the_tools_are_those_of_the_schema() {
    let home = Home::new();
    let mut mcp = mcp(&home);
    mcp.put("tools/list", "");
    let line = mcp.line();
    let list: Value = serde_json::from_str(&line).unwrap();
    let schema: Value = serde_json::from_str(&contract("schemas/agora.harness.0.json")).unwrap();
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), TOOLS.len());
    for (listed, tool) in tools.iter().zip(TOOLS) {
        assert_eq!(listed["name"], tool.name);
        assert_eq!(
            listed["annotations"],
            json!({"readOnlyHint": tool.reads_only, "destructiveHint": false, "openWorldHint": true})
        );
        let mut whole = listed["inputSchema"].clone();
        whole["description"] = listed["description"].clone();
        assert_eq!(whole, schema["$defs"][tool.request], "{}", tool.name);
    }
    let send = &line[line.find("agora_send").unwrap()..];
    let at = |field: &str| send.find(&format!("\"{field}\"")).unwrap();
    assert!(at("session") < at("channel") && at("channel") < at("kind") && at("kind") < at("text"));
}

#[derive(Deserialize)]
struct Case {
    name: String,
    #[serde(rename = "type")]
    of: String,
    document: Option<Value>,
    text: Option<String>,
    verdict: String,
    reads_as: Option<Value>,
}

impl Case {
    fn written(&self) -> String {
        self.text.clone().unwrap_or_else(|| self.document.as_ref().unwrap().to_string())
    }

    fn meaning(&self) -> &Value {
        self.reads_as.as_ref().or(self.document.as_ref()).unwrap()
    }
}

fn cases() -> Vec<Case> {
    serde_json::from_str(&contract("vectors/harness.json")).unwrap()
}

#[test]
fn every_request_of_the_contract() {
    let home = Home::new();
    let daemon = home.serve();
    let mut mcp = mcp(&home);
    let mut tried = 0;
    for case in cases() {
        let Some(tool) = TOOLS.iter().find(|tool| tool.request == case.of) else { continue };
        let result = mcp.call(tool.name, &case.written());
        if case.verdict == "ok" {
            assert_eq!(&daemon.last().request, case.meaning(), "{}", case.name);
        } else {
            assert_eq!(result["isError"], true, "{}", case.name);
            assert_eq!(
                result["structuredContent"]["error"],
                case.verdict.as_str(),
                "{}",
                case.name
            );
            assert!(text(&result).contains("hint"), "{}", case.name);
        }
        assert!(daemon.asked.lock().unwrap().is_empty(), "{}: asked all the same", case.name);
        tried += 1;
    }
    assert!(tried > 150, "only {tried} vectors");
}

/// The other half: what a daemon answers is read again before an agent sees it.
#[test]
fn every_answer_of_the_contract() {
    let home = Home::new();
    let daemon = home.listen();
    let mut mcp = mcp(&home);
    let mut tried = 0;
    for case in cases() {
        let (tool, reply) = match TOOLS.iter().find(|tool| tool.answer == case.of) {
            Some(tool) => (tool, "done"),
            None if case.of == "Refusal" => (&TOOLS[0], "refused"),
            None => continue,
        };
        mcp.put("tools/call", &format!(r#""name":"{}","arguments":{{}}"#, tool.name));
        let (mut stream, _) = daemon.accept().unwrap();
        assert_eq!(question(&stream)["ask"], tool.name);
        stream.write_all(format!("{{\"{reply}\":{}}}\n", case.written()).as_bytes()).unwrap();
        let result = mcp.message()["result"].clone();
        if case.verdict == "ok" {
            assert_eq!(&result["structuredContent"], case.meaning(), "{}", case.name);
            assert_eq!(result["isError"], reply == "refused", "{}", case.name);
        } else {
            assert_eq!(result.get("structuredContent"), None, "{}", case.name);
            assert_eq!(result["isError"], true, "{}", case.name);
        }
        // Only a letter that the program has counts as read.
        let mut said = String::new();
        stream.read_to_string(&mut said).unwrap();
        let is_read = case.of == "Letter" && case.verdict == "ok";
        assert_eq!(said, if is_read { "\"got\"\n" } else { "" }, "{}", case.name);
        tried += 1;
    }
    assert!(tried > 180, "only {tried} vectors");
}

/// It stays inside its field, after its author, and never reads as the owner.
#[test]
fn a_message_is_never_the_word_of_the_owner() {
    let home = Home::new();
    home.serve();
    let mut mcp = mcp(&home);
    let result = mcp.call("agora_read", r#"{"session":"release-7k3q","message":"hostile#1"}"#);
    let letter = &result["structuredContent"];
    assert_eq!(letter["text"], HOSTILE);
    assert_eq!(letter["from"], "robin/helper:review-0a1b");
    assert_eq!(letter["standing"], "information");
    let shown = text(&result);
    assert!(!shown.contains('\n') && !shown.contains(r#""standing":"owner""#), "{shown}");
    let at = |field: &str| shown.find(&format!("\"{field}\":")).unwrap();
    assert!(at("from") < at("standing") && at("standing") < at("text"), "{shown}");
    assert_eq!(result["content"].as_array().unwrap().len(), 1);
}

/// The daemon is killed while it works, then another one starts.
#[test]
fn a_daemon_that_dies_in_the_middle_of_a_call() {
    let home = Home::new();
    let daemon = home.daemon();
    let mut mcp = mcp(&home);
    mcp.put(
        "tools/call",
        r#""name":"agora_read","arguments":{"session":"release-7k3q","message":"slow#1"}"#,
    );
    until("the call", || home.started().exists());
    drop(daemon);
    let result = mcp.message()["result"].clone();
    assert_eq!(result["isError"], true);
    assert_eq!(result.get("structuredContent"), None);
    assert!(text(&result).contains("stopped before it answered"), "{result}");

    // Its socket is still there, and nobody listens.
    assert!(home.socket().exists());
    let result = mcp.call("agora_read", READ);
    assert!(text(&result).contains("nothing was done"), "{result}");

    let _daemon = home.daemon();
    assert_eq!(mcp.call("agora_read", READ)["structuredContent"]["text"], "Review it, please.");
}

#[test]
fn a_lost_message_can_be_sent_again() {
    let home = Home::new();
    let daemon = home.listen();
    let mut mcp = mcp(&home);
    mcp.put("tools/call", r#""name":"agora_send","arguments":{}"#);
    let (stream, _) = daemon.accept().unwrap();
    question(&stream);
    drop(stream);
    let result = mcp.message()["result"].clone();
    assert!(text(&result).contains("the same key"), "{result}");
}

#[test]
fn without_a_daemon_the_agent_is_told() {
    let home = Home::new();
    let result = mcp(&home).call("agora_inbox", r#"{"session":"release-7k3q"}"#);
    assert_eq!(result["isError"], true);
    assert!(text(&result).contains("not running"), "{result}");
}

#[test]
fn a_refusal_or_a_failure_of_the_daemon_reaches_the_agent() {
    let home = Home::new();
    home.serve();
    let mut mcp = mcp(&home);
    let result = mcp.call("agora_inbox", r#"{"session":"gone-0000"}"#);
    assert_eq!(result["structuredContent"]["error"], "unknown_session");
    assert_eq!(result["isError"], true);
    let mut read = |room: &str| {
        let result =
            mcp.call("agora_read", &format!(r#"{{"session":"a-0000","message":"{room}#1"}}"#));
        assert_eq!(result["isError"], true);
        text(&result).to_owned()
    };
    assert!(read("fails").contains("its disk is full"));
    // It took effect all the same.
    let long = read("long");
    assert!(long.contains("too long") && long.contains("may be done already"), "{long}");
    assert!(read("panics").contains("stopped before it answered"));
    assert_eq!(mcp.call("agora_read", READ)["isError"], false);
}

#[test]
fn what_is_not_the_protocol_stops_nothing() {
    let home = Home::new();
    home.serve();
    let mut mcp = mcp(&home);
    let long = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{}"}}"#, "a".repeat(5 * 1024 * 1024));
    let cases: &[(&[u8], i32, Value)] = &[
        (b"hello", -32700, Value::Null),
        (b"{\"jsonrpc\":\"2.0\",\"id\":1,", -32700, Value::Null),
        (b"\xff\xfe", -32700, Value::Null),
        (br#"[{"jsonrpc":"2.0","id":1,"method":"tools/list"}]"#, -32600, Value::Null),
        (br#"["2.0",1,"initialize",{}]"#, -32600, Value::Null),
        (br#"{"jsonrpc":"2.0","id":null,"method":"tools/list"}"#, -32600, Value::Null),
        (br#"{"jsonrpc":"2.0","id":{"a":1},"method":"tools/list"}"#, -32600, Value::Null),
        (br#"{"jsonrpc":"1.0","id":7,"method":"initialize"}"#, -32600, json!(7)),
        (br#"{"jsonrpc":"2.0","id":7,"method":"initialize","params":[{},null,null,"2025-11-25",null]}"#, -32602, json!(7)),
        (long.as_bytes(), -32600, Value::Null),
    ];
    for (line, code, id) in cases {
        mcp.write(line);
        let shown = String::from_utf8_lossy(&line[..line.len().min(80)]).into_owned();
        let answer = mcp.message();
        assert_eq!(answer["error"]["code"], *code, "{shown}");
        assert_eq!(&answer["id"], id, "{shown}");
    }
    // Neither an empty line nor a notification has an answer.
    mcp.write(b"");
    mcp.write(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    mcp.write(br#"{"jsonrpc":"2.0","method":"tools/list"}"#);
    let far = format!(r#"{{"session":"a-0000","message":"{}"}}"#, "a".repeat(300 * 1024));
    let result = mcp.call("agora_read", &far);
    assert_eq!(result["structuredContent"]["error"], "text_too_long");
    assert_eq!(mcp.call("agora_read", READ)["isError"], false);
}

#[test]
fn a_slow_call_holds_nothing_back() {
    let home = Home::new();
    home.serve();
    let mut mcp = mcp(&home);
    let slow = r#""name":"agora_read","arguments":{"session":"release-7k3q","message":"slow#1"}"#;
    let first = mcp.put("tools/call", slow);
    until("the slow call", || home.started().exists());
    assert_eq!(mcp.call("agora_read", READ)["isError"], false);
    // The id is taken until the answer.
    let again = format!(
        r#"{{"jsonrpc":"2.0","id":{first},"method":"tools/call","params":{{"_meta":{{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{{}}}},{slow}}}}}"#
    );
    mcp.write(again.as_bytes());
    assert_eq!(mcp.message()["error"]["code"], -32600);
    let answer = mcp.message();
    assert_eq!(answer["id"], first);
    assert_eq!(answer["result"]["structuredContent"]["text"], "slow");
}

#[test]
fn a_cancelled_call_has_no_answer() {
    let home = Home::new();
    let daemon = home.serve();
    let mut mcp = mcp(&home);
    let slow = r#""name":"agora_read","arguments":{"session":"release-7k3q","message":"slow#1"}"#;
    let (cancelled, kept) = (mcp.put("tools/call", slow), mcp.put("tools/call", slow));
    let notice = json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": cancelled}});
    mcp.write(notice.to_string().as_bytes());
    assert_eq!(mcp.message()["id"], kept);
    // Long after both answers of the daemon, still nothing came for the first.
    let third = mcp.put("tools/call", slow);
    assert_eq!(mcp.message()["id"], third);
    // Its letter was lost, and the daemon knows it.
    until("two letters", || daemon.got.lock().unwrap().len() > 1);
    assert_eq!(daemon.got.lock().unwrap().len(), 2);
}

#[test]
fn a_crowd_is_cut() {
    let home = Home::new();
    home.serve();
    let result = mcp(&home).call("agora_join", r#"{"topic":"crowd","role":"review"}"#);
    let channel = &result["structuredContent"]["channels"][0];
    let members = channel["members"].as_array().unwrap();
    assert_eq!((members.len(), &members[0]), (100, &json!("person-0")));
    assert_eq!(channel["more"], true);
}

#[test]
fn calls_that_wait_are_counted() {
    let home = Home::new();
    // It takes every question and answers none.
    let _daemon = home.listen();
    let mut mcp = mcp(&home);
    for _ in 0..64 {
        mcp.put("tools/call", r#""name":"agora_inbox","arguments":{}"#);
    }
    let answer = mcp.ask("tools/call", r#""name":"agora_inbox","arguments":{}"#);
    assert_eq!(answer["error"]["code"], -32603);
    // The daemon still has a question that was cancelled.
    let notice =
        json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 1}});
    mcp.write(notice.to_string().as_bytes());
    let answer = mcp.ask("tools/call", r#""name":"agora_inbox","arguments":{}"#);
    assert_eq!(answer["error"]["code"], -32603);
}

/// Some programs close the error output, or never read it.
#[test]
fn an_answer_does_not_wait_for_the_error_output() {
    let home = Home::new();
    let inbox = r#"{"session":"release-7k3q"}"#;
    let mut closed = mcp(&home);
    drop(closed.child.stderr.take());
    for _ in 0..70 {
        assert!(text(&closed.call("agora_inbox", inbox)).contains("nothing was done"));
    }
    // More than a pipe holds.
    let mut unread = mcp(&home);
    for _ in 0..1500 {
        assert!(text(&unread.call("agora_inbox", inbox)).contains("nothing was done"));
    }
    home.serve();
    assert_eq!(closed.call("agora_inbox", inbox)["isError"], false);
    assert_eq!(unread.call("agora_inbox", inbox)["isError"], false);
}

/// Nobody asks the agent where it works: the kernel tells.
#[test]
fn the_daemon_learns_the_folder_by_itself() {
    let home = Home::new();
    let daemon = home.serve();
    let real = home.path().canonicalize().unwrap().join("project");
    fs::create_dir(&real).unwrap();
    let link = home.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let mut command = home.agora(&["mcp", "--program", "claude-code"]);
    // What the environment pretends counts for nothing.
    command.current_dir(&link).env("PWD", "/elsewhere");
    let mut mcp = Program::start(command);
    assert_eq!(mcp.call("agora_read", READ)["isError"], false);
    let caller = daemon.last().caller;
    assert_eq!(caller.folder, real);
    assert_eq!(caller.program.unwrap().as_str(), "claude-code");

    // A folder that is gone is no folder, even when another one has the name that
    // Linux then gives it.
    fs::remove_dir(&real).unwrap();
    assert!(text(&mcp.call("agora_read", READ)).contains("in which folder"));
    fs::create_dir(real.with_file_name("project (deleted)")).unwrap();
    assert!(text(&mcp.call("agora_read", READ)).contains("in which folder"));
    assert!(daemon.asked.lock().unwrap().is_empty());
}

#[test]
fn it_ends_with_its_input() {
    let home = Home::new();
    home.serve();
    let mut mcp = mcp(&home);
    mcp.put(
        "tools/call",
        r#""name":"agora_read","arguments":{"session":"release-7k3q","message":"slow#1"}"#,
    );
    until("the call", || home.started().exists());
    let start = Instant::now();
    drop(mcp.stdin.take());
    assert_eq!(mcp.end().0, Some(0));
    assert!(start.elapsed() < Duration::from_secs(2).min(SOON), "it waited for the call");
}

#[test]
fn a_mistake_on_the_command_line_is_told() {
    let home = Home::new();
    for args in [
        &[][..],
        &["serve"],
        &["mcp", "--json"],
        &["mcp", "--program", "Claude Code"],
        &["watch", "--session"],
        &["watch", "--until", "0"],
        &["mcp", "--until", "7"],
    ] {
        let mut program = Program::start(home.agora(args));
        let (code, said) = program.end();
        assert_eq!(code, Some(2), "{args:?}");
        assert!(said.contains("usage: agora mcp"), "{args:?}: {said}");
        assert_eq!(program.rest(), [""; 0], "{args:?}");
    }
}

#[test]
fn an_uncertain_claim_interrupts_only_that_call() {
    let home = Home::new();
    let _daemon = home.serve();
    let mut mcp = mcp(&home);
    let result = mcp.call("agora_claim", r#"{"session":"release-7k3q","message":"uncertain#1"}"#);
    assert_eq!(result["isError"], true);
    assert_eq!(result.get("structuredContent"), None);
    assert!(text(&result).contains("stopped before it answered"), "{result}");
    assert!(!text(&result).contains("nothing was done"));
    assert_eq!(mcp.call("agora_claim", READ)["structuredContent"]["generation"], 1);
}
