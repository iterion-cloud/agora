//! `agora mcp`: the six tools, for one program, over its input and its output.
//!
//! The protocol is MCP 2026-07-28, where each request stands alone. A program that
//! opens with `initialize` is served as the versions before it ask.

use crate::{
    link::{Broken, By, Link},
    say::say,
    wire::REQUEST_BYTES,
};
use agora_contract::{
    harness::{Claimed, Error, Joined, Letter, Outcome, Refusal, TOOLS, Tool, Waiting},
    relay::read,
};
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use serde_json::{
    Map, Value, json,
    value::{RawValue, to_raw_value},
};
use std::{
    collections::{BTreeMap, HashMap},
    io::{self, BufRead, Read, Write},
    sync::{Arc, Mutex, MutexGuard},
    thread,
    time::Duration,
};

const SCHEMA: &str = include_str!("../../agora-contract/schemas/agora.harness.0.json");

/// The versions of MCP that are served, the preferred one first. All but the first
/// open with `initialize`.
const VERSIONS: [&str; 3] = ["2026-07-28", "2025-11-25", "2025-06-18"];

/// The most one message of the program weighs. More than a question to the daemon,
/// so that arguments that are too long get an answer.
const LINE_BYTES: usize = 4 * 1024 * 1024;

/// How many calls wait for the daemon at once.
const CALLS: usize = 64;

/// How long a call waits for the daemon. Some programs give up after a minute.
const PATIENCE: Duration = Duration::from_secs(45);

/// How long a program may keep the list of tools, in milliseconds.
const FRESH: u32 = 3_600_000;

const PARSE: i32 = -32700;
const INVALID_REQUEST: i32 = -32600;
const UNKNOWN_METHOD: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;
const INTERNAL: i32 = -32603;
const UNSUPPORTED_VERSION: i32 = -32022;

#[derive(Deserialize)]
struct Message<'a> {
    jsonrpc: Option<String>,
    /// An `id` that is null is a mistake. One that is absent makes a notification.
    #[serde(default, deserialize_with = "given")]
    id: Option<Value>,
    method: Option<String>,
    #[serde(borrow)]
    params: Option<&'a RawValue>,
}

fn given<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

/// What the methods below read of their parameters.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Params<'a> {
    #[serde(default, rename = "_meta")]
    meta: Meta,
    name: Option<String>,
    #[serde(borrow)]
    arguments: Option<&'a RawValue>,
    protocol_version: Option<String>,
    request_id: Option<Value>,
}

#[derive(Default, Deserialize)]
struct Meta {
    #[serde(rename = "io.modelcontextprotocol/protocolVersion")]
    version: Option<String>,
    #[serde(rename = "io.modelcontextprotocol/clientCapabilities")]
    capabilities: Option<Map<String, Value>>,
}

/// An error of the protocol. What a tool refuses is not one.
struct Wrong {
    code: i32,
    message: &'static str,
    data: Option<Value>,
}

fn wrong(code: i32, message: &'static str) -> Wrong {
    Wrong { code, message, data: None }
}

/// The definition of a request in the schema. A keyword that is not here stops the
/// server, rather than being left out of what the model reads.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Definition {
    description: String,
    r#type: Box<RawValue>,
    properties: Box<RawValue>,
    required: Option<Box<RawValue>>,
    additional_properties: Box<RawValue>,
}

/// One tool in the list. The definition keeps the order of the schema, for the
/// model, and its description is the one of the tool.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    name: &'static str,
    description: String,
    input_schema: Input,
    annotations: Value,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Input {
    r#type: Box<RawValue>,
    properties: Box<RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    required: Option<Box<RawValue>>,
    additional_properties: Box<RawValue>,
}

/// The result of a tool.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Called {
    content: [Value; 1],
    #[serde(skip_serializing_if = "Option::is_none")]
    structured_content: Option<Box<RawValue>>,
    is_error: bool,
}

/// What every result carries.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Complete<T> {
    #[serde(flatten)]
    body: T,
    result_type: &'static str,
    #[serde(rename = "_meta")]
    meta: Value,
}

struct Shared {
    output: Box<dyn Write + Send>,
    /// The calls that wait for the daemon, by their `id`, with a number of ours: a
    /// program may use an `id` again after it cancelled the call.
    calls: HashMap<String, u64>,
    /// How many questions the daemon still has, those of the cancelled calls included.
    waiting: usize,
    last: u64,
}

struct Mcp {
    link: Link,
    tools: Box<RawValue>,
    shared: Mutex<Shared>,
}

/// Serves one program until its input ends. A call that still waits then is
/// dropped, since nobody reads its answer.
pub fn serve(
    link: Link,
    mut input: impl BufRead,
    output: impl Write + Send + 'static,
) -> io::Result<()> {
    let shared = Shared { output: Box::new(output), calls: HashMap::new(), waiting: 0, last: 0 };
    let mcp = Arc::new(Mcp { link, tools: tools()?, shared: Mutex::new(shared) });
    let (mut line, mut legacy) = (Vec::new(), false);
    loop {
        line.clear();
        let most = LINE_BYTES as u64 + 1;
        input.by_ref().take(most).read_until(b'\n', &mut line)?;
        if line.is_empty() {
            return Ok(());
        }
        if line.len() as u64 == most && !line.ends_with(b"\n") {
            while !line.is_empty() && !line.ends_with(b"\n") {
                line.clear();
                input.by_ref().take(most).read_until(b'\n', &mut line)?;
            }
            mcp.fail(None, wrong(INVALID_REQUEST, "this message is too long"))?;
        } else if !line.trim_ascii().is_empty() {
            mcp.take(&line, &mut legacy)?;
        }
    }
}

fn tools() -> io::Result<Box<RawValue>> {
    #[derive(Deserialize)]
    struct Schema {
        #[serde(rename = "$defs")]
        defs: BTreeMap<String, Box<RawValue>>,
    }
    let schema: Schema = serde_json::from_str(SCHEMA)?;
    let list = TOOLS.iter().map(|tool| {
        // The protocol wants each message on one line. In JSON, a line break is
        // never part of a text.
        let lines: Vec<&str> = schema.defs[tool.request].get().lines().map(str::trim).collect();
        let of: Definition = serde_json::from_str(&lines.join(" "))?;
        Ok(Listed {
            name: tool.name,
            description: of.description,
            input_schema: Input {
                r#type: of.r#type,
                properties: of.properties,
                required: of.required,
                additional_properties: of.additional_properties,
            },
            // Nothing is erased. The words of others come in, and those of the agent go out.
            annotations: json!({
                "readOnlyHint": tool.reads_only,
                "destructiveHint": false,
                "openWorldHint": true,
            }),
        })
    });
    Ok(to_raw_value(&list.collect::<Result<Vec<_>, serde_json::Error>>()?)?)
}

/// `[...]` would pass for the fields of an object, in their order.
fn object(bytes: &[u8]) -> bool {
    bytes.trim_ascii_start().starts_with(b"{")
}

impl Mcp {
    fn shared(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().expect("nothing panics while it writes")
    }

    fn write(shared: &mut Shared, message: &impl Serialize) -> io::Result<()> {
        let mut line = serde_json::to_vec(message)?;
        line.push(b'\n');
        shared.output.write_all(&line)?;
        shared.output.flush()
    }

    fn fail(&self, id: Option<&Value>, wrong: Wrong) -> io::Result<()> {
        let mut error = json!({ "code": wrong.code, "message": wrong.message });
        if let Some(data) = wrong.data {
            error["data"] = data;
        }
        let mut message = json!({ "jsonrpc": "2.0", "error": error });
        if let Some(id) = id {
            message["id"] = id.clone();
        }
        Self::write(&mut self.shared(), &message)
    }

    fn give(shared: &mut Shared, id: &Value, body: impl Serialize) -> io::Result<()> {
        #[derive(Serialize)]
        struct Response<'a, T> {
            jsonrpc: &'static str,
            id: &'a Value,
            result: Complete<T>,
        }
        let server = json!({ "name": "agora", "version": env!("CARGO_PKG_VERSION") });
        let meta = json!({ "io.modelcontextprotocol/serverInfo": server });
        let result = Complete { body, result_type: "complete", meta };
        Self::write(shared, &Response { jsonrpc: "2.0", id, result })
    }

    /// One message of the program.
    fn take(self: &Arc<Self>, line: &[u8], legacy: &mut bool) -> io::Result<()> {
        let message = match serde_json::from_slice::<Message>(line) {
            Ok(message) if object(line) => message,
            Err(e) if !e.is_data() => return self.fail(None, wrong(PARSE, "this is not JSON")),
            _ => return self.fail(None, wrong(INVALID_REQUEST, "this is not one message")),
        };
        let id = message.id.as_ref().filter(|id| id.is_string() || id.is_i64() || id.is_u64());
        let params = match message.params {
            None => Ok(Params::default()),
            Some(raw) if object(raw.get().as_bytes()) => serde_json::from_str(raw.get()),
            Some(_) => Err(serde::de::Error::custom("not an object")),
        };
        match (id, message.id.is_some(), message.method) {
            // A notification has no answer, not even an error.
            (None, false, method) => {
                let cancelled = method.as_deref() == Some("notifications/cancelled");
                if let (true, Ok(Params { request_id: Some(id), .. })) = (cancelled, params) {
                    self.shared().calls.remove(&id.to_string());
                }
                Ok(())
            }
            (Some(id), _, Some(method)) if message.jsonrpc.as_deref() == Some("2.0") => {
                let answered = match params {
                    Ok(params) => self.answer(id, &method, params, legacy)?,
                    Err(_) => Err(wrong(INVALID_PARAMS, "the parameters cannot be read")),
                };
                answered.or_else(|e| self.fail(Some(id), e))
            }
            _ => self.fail(id, wrong(INVALID_REQUEST, "this is not a request of JSON-RPC 2.0")),
        }
    }

    fn answer(
        self: &Arc<Self>,
        id: &Value,
        method: &str,
        params: Params,
        legacy: &mut bool,
    ) -> io::Result<Result<(), Wrong>> {
        if method == "initialize" {
            *legacy = true;
            let asked = params.protocol_version.as_deref();
            let version = VERSIONS[1..].iter().find(|v| Some(**v) == asked);
            let body = json!({
                "protocolVersion": version.unwrap_or(&VERSIONS[1]),
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "agora", "version": env!("CARGO_PKG_VERSION") },
            });
            return Self::give(&mut self.shared(), id, body).map(Ok);
        }
        if let Err(e) = version(&params.meta, *legacy) {
            return Ok(Err(e));
        }
        let body = match method {
            // The versions that have it want an empty result, and their clients check it.
            "ping" if *legacy => {
                let pong = json!({ "jsonrpc": "2.0", "id": id, "result": {} });
                return Self::write(&mut self.shared(), &pong).map(Ok);
            }
            "server/discover" => json!({
                "supportedVersions": VERSIONS,
                "capabilities": { "tools": {} },
                "ttlMs": FRESH,
                "cacheScope": "public",
            }),
            "tools/list" => {
                #[derive(Serialize)]
                #[serde(rename_all = "camelCase")]
                struct List<'a> {
                    tools: &'a RawValue,
                    ttl_ms: u32,
                    cache_scope: &'static str,
                }
                let list = List { tools: &self.tools, ttl_ms: FRESH, cache_scope: "public" };
                return Self::give(&mut self.shared(), id, list).map(Ok);
            }
            "tools/call" => return self.call(id, params),
            _ => return Ok(Err(wrong(UNKNOWN_METHOD, "this server has no such method"))),
        };
        Self::give(&mut self.shared(), id, body).map(Ok)
    }

    /// Asks the daemon on a thread, so that a slow answer holds nothing else back.
    fn call(self: &Arc<Self>, id: &Value, params: Params) -> io::Result<Result<(), Wrong>> {
        let tool = TOOLS.iter().find(|tool| Some(tool.name) == params.name.as_deref());
        let Some(tool) = tool else {
            return Ok(Err(wrong(INVALID_PARAMS, "this server has no such tool")));
        };
        let arguments = params.arguments.unwrap_or(RawValue::NULL).to_owned();
        let mut shared = self.shared();
        if shared.calls.contains_key(&id.to_string()) {
            return Ok(Err(wrong(INVALID_REQUEST, "another call has this id")));
        }
        if shared.waiting >= CALLS {
            return Ok(Err(wrong(INTERNAL, "too many calls wait at once")));
        }
        shared.last += 1;
        shared.waiting += 1;
        let ours = shared.last;
        shared.calls.insert(id.to_string(), ours);
        drop(shared);
        let (mcp, to) = (self.clone(), id.clone());
        let started = thread::Builder::new().spawn(move || {
            let (called, note, letter) = mcp.ask(tool, arguments);
            let mut has_it = false;
            let mut shared = mcp.shared();
            shared.waiting -= 1;
            // Nothing goes out for a call that was cancelled.
            if shared.calls.get(&to.to_string()) == Some(&ours) {
                shared.calls.remove(&to.to_string());
                // When it does not read its answers, there is nobody to tell.
                has_it = Self::give(&mut shared, &to, called).is_ok();
            }
            drop(shared);
            if let Some(by) = letter.filter(|_| has_it) {
                by.got();
            }
            if let Some(line) = note {
                say(&format!("agora mcp: {line}"));
            }
        });
        if started.is_err() {
            let mut shared = self.shared();
            shared.waiting -= 1;
            shared.calls.remove(&id.to_string());
            return Ok(Err(wrong(INTERNAL, "this machine has no thread left for this call")));
        }
        Ok(Ok(()))
    }

    /// The answer for the agent, a line for the error output, and what a letter came by.
    fn ask(&self, tool: &Tool, arguments: Box<RawValue>) -> (Called, Option<String>, Option<By>) {
        // What wraps the arguments in the question takes a few bytes.
        if arguments.get().len() > REQUEST_BYTES - 256 {
            let hint = "These arguments are far too long: a text takes up to 16 KiB.".into();
            return (refused(&Refusal { error: Error::TextTooLong, hint }), None, None);
        }
        let (mut note, mut letter) = (None, None);
        let called = match self.link.ask(tool.name, arguments, PATIENCE) {
            Ok(Ok((document, by))) => match again(tool, document.get().as_bytes()) {
                Some(document) => {
                    letter = (tool.answer == "Letter").then_some(by);
                    called(document, false)
                }
                None => said(format!("The answer of Agora cannot be read. {UNGIVEN}")),
            },
            Ok(Err(refusal)) => refused(&refusal),
            Err(Broken::Unreachable(e)) => {
                note = Some(format!("{}: {e}", self.link.path.display()));
                said(
                    "Agora is not running on this machine: nothing was done. Go on with your \
                     work, and try again later."
                        .into(),
                )
            }
            Err(Broken::Lost(e)) => {
                note = Some(e.to_string());
                said(format!("Agora stopped before it answered. {}", after(tool)))
            }
            Err(Broken::Failed(why)) => said(format!("Agora could not do it: {why}.")),
            Err(Broken::TooLong) => {
                said(format!("The answer of Agora is too long to be given. {UNGIVEN}"))
            }
        };
        (called, note, letter)
    }
}

/// The same call would end the same way, and a second `agora_join` opens a second session.
const UNGIVEN: &str = "What you asked for may be done already. Do not ask for it again: tell your \
                       owner that Agora has a defect.";

/// Which version this request speaks. After `initialize`, a request says nothing.
fn version(meta: &Meta, legacy: bool) -> Result<(), Wrong> {
    match meta.version.as_deref() {
        None if legacy => Ok(()),
        Some(asked) if !VERSIONS.contains(&asked) => Err(Wrong {
            code: UNSUPPORTED_VERSION,
            message: "Unsupported protocol version",
            data: Some(json!({ "supported": VERSIONS, "requested": asked })),
        }),
        Some(_) if meta.capabilities.is_some() => Ok(()),
        _ => Err(wrong(INVALID_PARAMS, "_meta lacks the protocol version or the capabilities")),
    }
}

/// What the agent does when nobody knows whether its call took effect.
fn after(tool: &Tool) -> &'static str {
    match tool.name {
        "agora_send" => {
            "Your message may have left. If you gave it a key, send it again with the same key: \
             nothing is written twice. Without a key, it could be written twice."
        }
        "agora_join" => "Call it again.",
        _ => "It may be done already. You can call it again with the same arguments.",
    }
}

/// Reads the answer again as what the tool promises, and writes only that. Who
/// speaks comes before what they say.
fn again(tool: &Tool, document: &[u8]) -> Option<String> {
    fn typed<T: DeserializeOwned + Serialize>(document: &[u8]) -> Option<String> {
        serde_json::to_string(&read::<T>(document).ok()?).ok()
    }
    match tool.answer {
        "Joined" => typed::<Joined>(document),
        "Waiting" => typed::<Waiting>(document),
        "Letter" => typed::<Letter>(document),
        "Outcome" => typed::<Outcome>(document),
        "Claimed" => typed::<Claimed>(document),
        _ => None,
    }
}

fn text(text: &str) -> [Value; 1] {
    [json!({ "type": "text", "text": text })]
}

/// A document, as structured content and as text.
fn called(document: String, is_error: bool) -> Called {
    let content = text(&document);
    let structured = RawValue::from_string(document).expect("it was just written as JSON");
    Called { content, structured_content: Some(structured), is_error }
}

fn refused(refusal: &Refusal) -> Called {
    called(serde_json::to_string(refusal).expect("a refusal is plain JSON"), true)
}

/// A sentence of ours: the format has no document for a client that is not there.
fn said(sentence: String) -> Called {
    Called { content: text(&sentence), structured_content: None, is_error: true }
}
