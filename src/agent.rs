//! Agents: an MCP server in the jake window, so a coding agent runs its
//! pipelines in the person's Session, where each shows as an Entry.
//!
//! An agent starts `jake mcp` as its MCP server. That process only relays
//! the agent's stdio to the window over a loopback connection; the window
//! answers the protocol itself. The connection's first line is a token from
//! a file only this user can read, so other programs that find the port
//! can't run pipelines.

use std::io::{BufRead as _, BufReader, Write as _};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use thiserror::Error;

/// The protocol versions jake speaks; the newest is the one it offers a
/// client that asks for another.
const PROTOCOL_VERSIONS: [&str; 3] = ["2024-11-05", "2025-03-26", "2025-06-18"];

/// The one tool, named as Nushell's own MCP server names it.
const TOOL: &str = "evaluate";

/// The most bytes of a result an agent gets back.
const REPLY_LIMIT: usize = 64 * 1024;

/// How long a new connection has to send its token.
const TOKEN_TIMEOUT: Duration = Duration::from_secs(5);

/// What the agent reads about jake when it connects.
const INSTRUCTIONS: &str = "jake is a window running a Nushell session that a person is using. \
The evaluate tool runs Nushell source in that session. Each call shows in the window as an \
Entry the person can read, and the variables, definitions and $env it leaves stay for later \
calls and for the person, who may type in the same session between calls.

Source that only reads and computes runs at once. Source that may change something outside \
jake, such as writing files, running external programs or reaching the network, or that \
defines commands or sets $env, waits until the person runs, edits or declines it. A declined \
call returns an error saying so; don't retry it unchanged.

Values come back as NUON, other output as text. Look commands up with `help <command>` or \
`help commands | where name =~ <word>`.";

/// The tool's description.
const TOOL_DESCRIPTION: &str = "Run Nushell source in the jake window's session, which the \
person sees and shares. Returns the result as NUON, or text for output that isn't a value. \
Source that changes things outside jake waits for the person's approval.";

/// What the agent is told when the person declines a call.
pub const DECLINED: &str = "The person declined to run this source.";

/// Errors serving agents or relaying to the window.
#[derive(Debug, Error)]
pub enum AgentError {
    /// The system has no settings folder to keep the window's address in.
    #[error("jake has no settings folder to keep its agent address in")]
    NoConfigDir,
    /// No window is listening: jake isn't running, or Agents is off.
    #[error("jake isn't running with Settings > Features > Agents on")]
    NotServing,
    /// Reading or writing the address, or the connection, failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Where a running window listens, as `jake mcp` finds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Endpoint {
    port: u16,
    token: String,
}

/// Which agent connection a call came on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ConnectionId(u64);

/// What an agent asks of the window.
#[derive(Debug)]
pub enum AgentEvent {
    /// Run source in the Session.
    Call(Call),
    /// The agent no longer wants the answer to `request`.
    Cancelled {
        /// The connection it came on.
        connection: ConnectionId,
        /// The JSON-RPC id of the call.
        request: Json,
    },
    /// The agent went away; its calls need no answer.
    Gone(ConnectionId),
}

/// Source an agent asked to run, and where its answer goes.
#[derive(Debug)]
pub struct Call {
    /// The Nushell source.
    pub source: String,
    connection: ConnectionId,
    request: Json,
    out: mpsc::Sender<String>,
}

impl Call {
    /// The connection it came on.
    pub fn connection(&self) -> ConnectionId {
        self.connection
    }

    /// Whether it is the call `request` names on `connection`.
    pub fn is(&self, connection: ConnectionId, request: &Json) -> bool {
        self.connection == connection && self.request == *request
    }

    /// Answers the agent with `text`, cut short past [`REPLY_LIMIT`].
    ///
    /// # Arguments
    ///
    /// * `text` - The result.
    /// * `failed` - Whether it is an error, a decline or a stop.
    pub fn answer(self, text: &str, failed: bool) {
        let reply = tool_result(&self.request, &cut(text), failed);
        // A closed connection means the agent is gone and wants nothing.
        let _ = self.out.send(reply.to_string());
    }
}

/// The window's end of the agent connections, listening while it lives.
/// Dropping it stops taking connections and removes the address file.
#[derive(Debug)]
pub struct Server {
    port: u16,
    path: PathBuf,
    stop: Arc<AtomicBool>,
}

impl Server {
    /// Starts listening on a loopback port and writes where, with a new
    /// token, for `jake mcp` to find.
    ///
    /// # Arguments
    ///
    /// * `events` - Where agents' calls go.
    ///
    /// # Errors
    ///
    /// Returns an error when the port, the address file or the thread
    /// can't be had.
    pub fn start(events: async_channel::Sender<AgentEvent>) -> Result<Self, AgentError> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let endpoint = Endpoint {
            port,
            token: new_token()?,
        };
        let path = endpoint_path()?;
        write_endpoint(&path, &endpoint)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        thread::Builder::new()
            .name("jake-agents".into())
            .spawn(move || accept(&listener, &endpoint.token, &events, &stopped))?;
        Ok(Self { port, path, stop })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Another jake may have written its own address since.
        if read_endpoint(&self.path).is_ok_and(|endpoint| endpoint.port == self.port) {
            let _ = std::fs::remove_file(&self.path);
        }
        // Wakes the accept loop, so it sees `stop`.
        let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port));
    }
}

/// Relays an agent's MCP messages between this process's stdio and the
/// running window, for `jake mcp`, until either side closes.
///
/// # Errors
///
/// Returns [`AgentError::NotServing`] when no window is listening, or an
/// I/O error from the relay.
pub fn relay() -> Result<(), AgentError> {
    let endpoint = read_endpoint(&endpoint_path()?).map_err(|_| AgentError::NotServing)?;
    let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, endpoint.port))
        .map_err(|_| AgentError::NotServing)?;
    stream.set_nodelay(true)?;
    let mut to_window = stream.try_clone()?;
    writeln!(to_window, "{}", endpoint.token)?;
    thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut to_window);
        let _ = to_window.shutdown(Shutdown::Write);
    });
    // `&TcpStream` reads too, so the stream needn't be cloned again.
    std::io::copy(&mut &stream, &mut std::io::stdout().lock())?;
    Ok(())
}

/// Where the window writes its address: beside the settings file.
fn endpoint_path() -> Result<PathBuf, AgentError> {
    crate::settings::Settings::path()
        .map(|path| path.with_file_name("agent.json"))
        .map_err(|_| AgentError::NoConfigDir)
}

fn read_endpoint(path: &Path) -> std::io::Result<Endpoint> {
    let text = std::fs::read_to_string(path)?;
    serde_json::from_str(&text).map_err(std::io::Error::other)
}

/// Writes the address so only this user can read it, since it holds the
/// token.
fn write_endpoint(path: &Path, endpoint: &Endpoint) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // A mode only applies to a file being made, so an old one goes first.
    let _ = std::fs::remove_file(path);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    file.write_all(serde_json::to_string(endpoint)?.as_bytes())
}

/// 128 random bits as hex.
fn new_token() -> std::io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|err| std::io::Error::other(err.to_string()))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Takes connections until `stop` is set, serving each on its own thread.
fn accept(
    listener: &TcpListener,
    token: &str,
    events: &async_channel::Sender<AgentEvent>,
    stop: &AtomicBool,
) {
    for (number, stream) in (1..).zip(listener.incoming()) {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let Ok(stream) = stream else {
            continue;
        };
        let connection = ConnectionId(number);
        let (token, events) = (token.to_string(), events.clone());
        let spawned = thread::Builder::new()
            .name("jake-agent".into())
            .spawn(move || {
                if let Err(err) = serve(stream, &token, connection, &events) {
                    log::warn!("an agent connection ended: {err}");
                }
                let _ = events.send_blocking(AgentEvent::Gone(connection));
            });
        if let Err(err) = spawned {
            log::error!("could not serve an agent: {err}");
        }
    }
}

/// Answers one connection's messages, one JSON-RPC message a line, after
/// its first line, which must be the token.
fn serve(
    stream: TcpStream,
    token: &str,
    connection: ConnectionId,
    events: &async_channel::Sender<AgentEvent>,
) -> std::io::Result<()> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(TOKEN_TIMEOUT))?;
    let mut lines = BufReader::new(stream.try_clone()?).lines();
    if lines.next().transpose()?.as_deref() != Some(token) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "the connection's token was wrong",
        ));
    }
    stream.set_read_timeout(None)?;
    // Answers to calls arrive from the UI thread in any order, so one
    // thread writes them all; it ends once every sender is gone.
    let (out, replies) = mpsc::channel::<String>();
    let mut writer = stream;
    thread::spawn(move || {
        for reply in replies {
            if writeln!(writer, "{reply}").is_err() {
                break;
            }
        }
    });
    for line in lines {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let handling = match serde_json::from_str::<Json>(&line) {
            Ok(message) => handle(&message),
            Err(err) => Handling::Reply(error(&Json::Null, -32700, &err.to_string())),
        };
        match handling {
            Handling::Reply(reply) => {
                let _ = out.send(reply.to_string());
            }
            Handling::Run { request, source } => {
                let call = Call {
                    source,
                    connection,
                    request,
                    out: out.clone(),
                };
                if let Err(async_channel::SendError(AgentEvent::Call(call))) =
                    events.send_blocking(AgentEvent::Call(call))
                {
                    call.answer("jake's window has closed.", true);
                }
            }
            Handling::Cancel(request) => {
                let _ = events.send_blocking(AgentEvent::Cancelled {
                    connection,
                    request,
                });
            }
            Handling::Ignore => {}
        }
    }
    Ok(())
}

/// What jake does with one message from an agent.
#[derive(Debug, PartialEq)]
enum Handling {
    /// Send this reply now.
    Reply(Json),
    /// Run this source, answering `request` once it has run.
    Run { request: Json, source: String },
    /// Stop waiting to answer `request`.
    Cancel(Json),
    /// A notification, or a reply to the client's own request: no answer.
    Ignore,
}

fn handle(message: &Json) -> Handling {
    let method = message.get("method").and_then(Json::as_str);
    if method == Some("notifications/cancelled") {
        return message
            .pointer("/params/requestId")
            .cloned()
            .map_or(Handling::Ignore, Handling::Cancel);
    }
    let (Some(method), Some(id)) = (method, message.get("id")) else {
        return Handling::Ignore;
    };
    match method {
        "initialize" => Handling::Reply(result(id, initialize(message))),
        "ping" => Handling::Reply(result(id, json!({}))),
        "tools/list" => Handling::Reply(result(id, json!({ "tools": [tool()] }))),
        "tools/call" => match call_source(message) {
            Ok(source) => Handling::Run {
                request: id.clone(),
                source,
            },
            Err(message) => Handling::Reply(error(id, -32602, &message)),
        },
        _ => Handling::Reply(error(id, -32601, &format!("jake has no method {method}"))),
    }
}

/// The answer to `initialize`: the client's protocol version when jake
/// speaks it, else jake's newest.
fn initialize(message: &Json) -> Json {
    let asked = message
        .pointer("/params/protocolVersion")
        .and_then(Json::as_str);
    let newest = PROTOCOL_VERSIONS[PROTOCOL_VERSIONS.len() - 1];
    let version = asked
        .filter(|asked| PROTOCOL_VERSIONS.contains(asked))
        .unwrap_or(newest);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": {} },
        "serverInfo": { "name": "jake", "version": env!("CARGO_PKG_VERSION") },
        "instructions": INSTRUCTIONS,
    })
}

fn tool() -> Json {
    json!({
        "name": TOOL,
        "description": TOOL_DESCRIPTION,
        "inputSchema": {
            "type": "object",
            "properties": {
                "input": { "type": "string", "description": "The Nushell source code to evaluate" }
            },
            "required": ["input"],
        },
    })
}

/// The source a `tools/call` asks to run, or what is wrong with the call.
fn call_source(message: &Json) -> Result<String, String> {
    let name = message.pointer("/params/name").and_then(Json::as_str);
    if name != Some(TOOL) {
        return Err(format!(
            "jake has no tool {}",
            name.unwrap_or("without a name")
        ));
    }
    message
        .pointer("/params/arguments/input")
        .and_then(Json::as_str)
        .map(str::to_string)
        .ok_or_else(|| "evaluate needs `input`, the source to run".to_string())
}

fn result(id: &Json, result: Json) -> Json {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error(id: &Json, code: i64, message: &str) -> Json {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn tool_result(id: &Json, text: &str, failed: bool) -> Json {
    result(
        id,
        json!({ "content": [{ "type": "text", "text": text }], "isError": failed }),
    )
}

/// `text`, or its first [`REPLY_LIMIT`] bytes with a note saying so.
fn cut(text: &str) -> std::borrow::Cow<'_, str> {
    if text.len() <= REPLY_LIMIT {
        return text.into();
    }
    let end = (0..=REPLY_LIMIT)
        .rev()
        .find(|&index| text.is_char_boundary(index))
        .unwrap_or(0);
    format!(
        "{}\n\n(cut at {} KiB of {} KiB; narrow it with select, where or first)",
        &text[..end],
        REPLY_LIMIT / 1024,
        text.len() / 1024
    )
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(method: &str, params: Json) -> Json {
        json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params })
    }

    #[test]
    fn initialize_offers_tools_in_a_version_the_client_speaks() {
        let asked = handle(&request(
            "initialize",
            json!({ "protocolVersion": "2025-03-26" }),
        ));
        let unknown = handle(&request(
            "initialize",
            json!({ "protocolVersion": "1999-01-01" }),
        ));

        let Handling::Reply(asked) = asked else {
            panic!("no reply: {asked:?}");
        };
        assert_eq!(asked["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(asked["result"]["capabilities"], json!({ "tools": {} }));
        assert_eq!(asked["id"], 7);
        let Handling::Reply(unknown) = unknown else {
            panic!("no reply: {unknown:?}");
        };
        assert_eq!(unknown["result"]["protocolVersion"], "2025-06-18");
    }

    #[test]
    fn the_one_tool_takes_source_as_input() {
        let listed = handle(&request("tools/list", json!({})));
        let called = handle(&request(
            "tools/call",
            json!({ "name": "evaluate", "arguments": { "input": "ls" } }),
        ));
        let other = handle(&request(
            "tools/call",
            json!({ "name": "rm", "arguments": {} }),
        ));
        let empty = handle(&request("tools/call", json!({ "name": "evaluate" })));

        let Handling::Reply(listed) = listed else {
            panic!("no reply: {listed:?}");
        };
        assert_eq!(listed["result"]["tools"][0]["name"], "evaluate");
        assert_eq!(
            listed["result"]["tools"][0]["inputSchema"]["required"],
            json!(["input"])
        );
        assert_eq!(
            called,
            Handling::Run {
                request: json!(7),
                source: "ls".to_string()
            }
        );
        for wrong in [other, empty] {
            let Handling::Reply(wrong) = wrong else {
                panic!("no reply: {wrong:?}");
            };
            assert_eq!(wrong["error"]["code"], -32602);
        }
    }

    #[test]
    fn notifications_get_no_answer_and_cancels_name_their_call() {
        let initialized = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        let cancelled = json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": { "requestId": 3 },
        });
        let client_reply = json!({ "jsonrpc": "2.0", "id": 1, "result": {} });

        assert_eq!(handle(&initialized), Handling::Ignore);
        assert_eq!(handle(&client_reply), Handling::Ignore);
        assert_eq!(handle(&cancelled), Handling::Cancel(json!(3)));
        assert_eq!(
            handle(&request("ping", json!({}))),
            Handling::Reply(result(&json!(7), json!({})))
        );
        let Handling::Reply(unknown) = handle(&request("resources/list", json!({}))) else {
            panic!("no reply");
        };
        assert_eq!(unknown["error"]["code"], -32601);
    }

    #[test]
    fn long_results_are_cut_on_a_character() {
        let long = "é".repeat(REPLY_LIMIT);

        let cut = cut(&long);

        assert!(cut.len() < REPLY_LIMIT + 100);
        assert!(cut.ends_with("narrow it with select, where or first)"));
        assert_eq!(super::cut("short"), "short");
    }

    #[test]
    fn a_connection_with_the_token_runs_calls_and_one_without_is_refused() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
        let port = listener.local_addr().expect("address").port();
        let (events, received) = async_channel::unbounded();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        thread::spawn(move || accept(&listener, "secret", &events, &stopped));

        let mut wrong = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("connect");
        writeln!(wrong, "guess").expect("write");
        let mut agent = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("connect");
        writeln!(agent, "secret").expect("write");
        let call = request(
            "tools/call",
            json!({ "name": "evaluate", "arguments": { "input": "1 + 1" } }),
        );
        writeln!(agent, "{call}").expect("write");

        // The refused connection only says it went.
        let mut calls = Vec::new();
        while calls.is_empty() {
            match received.recv_blocking().expect("an event") {
                AgentEvent::Call(call) => calls.push(call),
                AgentEvent::Gone(_) | AgentEvent::Cancelled { .. } => {}
            }
        }
        let call = calls.remove(0);
        assert_eq!(call.source, "1 + 1");
        call.answer("2", false);
        let mut reply = String::new();
        BufReader::new(&agent).read_line(&mut reply).expect("read");
        let reply: Json = serde_json::from_str(&reply).expect("json");
        assert_eq!(reply["id"], 7);
        assert_eq!(reply["result"]["content"][0]["text"], "2");
        assert_eq!(reply["result"]["isError"], false);
        stop.store(true, Ordering::Relaxed);
    }
}
