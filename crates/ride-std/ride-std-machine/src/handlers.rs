//! The machine module's channels: the tool catalog and executor on the bus,
//! the exec HTTP forward, the dispatch feed every table's machine runs, and
//! the init that tells this instance what machine it landed on.
//!
//! The dispatch channel speaks one protocol on both subjects. A frame that
//! parses as form-encoded identity opens the peer's link; one that parses as
//! a `DispatchMessage` is a task to run *here* — this machine is the one the
//! URL named — answered upstream as `DispatchResult` frames; one that
//! parses as a `DispatchResult` is an answer for a task this side
//! dispatched, handed to whoever still waits on it. Downstream messages go
//! to the peer over egress, so the pump is identical wherever the module
//! runs.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use futures::StreamExt;
use ride_std_core::channel::{
    DispatchFrame, DispatchMessage, DispatchRequest, DispatchResult, MachineCall, ToolOutputEvent,
};
use ride_std_core::fsmap;
use ride_std_core::identity;
use ride_std_core::tools::{Answer, Caller, Tool, ToolEvent, TypedTool};
use serde_json::{Value, json};

use crate::machines::{Machine, Machines};
use crate::ride::kernel::ride_network_host::{self, Context};
use crate::rt;
use crate::tools;
use ride_std_core::channel::parse_machine_url;

/// The workspace's open: what machine this instance landed on, and where its
/// sandbox is on the host.
pub(crate) const INIT_CHANNEL: &str = "ride-std::machine::init";
/// The bus onion that composes an agent's tool list.
pub(crate) const TOOL_CATALOG: &str = "ride-std::core::tool-catalog";
/// The bus onion that runs one tool call.
pub(crate) const TOOL_EXECUTE: &str = "ride-std::core::tool-execute";
/// The exec HTTP forward: result lines a remote machine posts.
pub(crate) const DELIVER_RESULT_CHANNEL: &str = "ride-std::machine::deliver-result";
/// The dispatch feed, on whichever table this instance serves.
pub(crate) const DISPATCH_CHANNEL: &str = "dispatch";
/// A dropped link: the peer's feed and its owed calls end.
pub(crate) const LINK_GONE_CHANNEL: &str = "link-gone";
/// The instruction-recall chain: every module that owns part of the system
/// prompt appends to it on the way back out.
pub(crate) const MAKE_INSTRUCTION: &str = "ride-std::core::make-instruction";
/// The host socket transport's own channel: a write addressed `to` a peer.
const EGRESS: &str = "egress";

/// The context keys, the host's own, spelled once here.
const PEER: &str = "peer";
const FRAME: &str = "frame";
const RESPONSE: &str = "response";

/// The tools this module claims on the execute onion: everything a machine
/// runs, and the listing of machines. Anything else belongs to the caller's
/// side, and the caller only forwards what this module owns.
const CLAIMED: [&str; 8] = [
    "bash",
    "read",
    "write",
    "edit",
    "grep",
    "glob",
    "instructions",
    "machines",
];

/// How long a dispatched call may take before this side stops waiting: past
/// the longest budget a tool keeps itself, so the tool cuts itself first.
const DISPATCH_BUDGET: Duration = tools::MAX_TIMEOUT.saturating_add(Duration::from_secs(10));

static MACHINES: LazyLock<Machines> = LazyLock::new(Machines::default);
/// The feed pumps this instance runs: one per live machine link.
static FEEDS: LazyLock<Mutex<HashMap<String, rt::AbortGuard>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Where one attached feed sends what it is handed.
///
/// The two are told apart by *how the link was opened*, never by comparing a
/// machine code: a client and the daemon of one host report the same
/// `machine_code`, so an identity line a peer sent says nothing about whether
/// this instance is that peer. Only `init` — which just the daemon's machine
/// module ever hears — makes a link this process's own.
#[derive(Clone)]
enum Link {
    /// The daemon's own feed, attached by `init`: the call that dispatched a
    /// task waits in this very process, so the frames go straight back to it
    /// and nothing is run twice.
    Own,
    /// A peer's feed, opened by the identity line it dialed with: what it is
    /// handed belongs to the machine on the other end, so it travels out to
    /// the address `egress` writes to rather than running here.
    Peer(String),
}

/// Where a running task's frames go.
enum Reply {
    /// The call waiting in this process, through the machine registry.
    Here,
    /// Whoever sent the task, at the address its frame came from. A `None`
    /// address means the one link this instance holds: a client never learns
    /// the daemon's name in its own hub, and only ever speaks on the
    /// connection it dialed.
    Over(Option<String>),
}

/// Whether `init` attached this instance's own feed — the one channel in the
/// split that only the daemon's machine module ever hears. It is the whole of
/// what tells the daemon apart from a client on the same host, whose machine
/// module also runs dispatched tasks but never serves a feed of its own.
static OWN_FEED: AtomicBool = AtomicBool::new(false);

/// The tasks a dispatch frame arriving over the wire started here, by task
/// id: what a cancel names, and what a dropped link takes down with it.
static RUNNING: LazyLock<Mutex<HashMap<String, rt::AbortGuard>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// The one entry point: every channel in this bundle's `listens`.
pub(crate) async fn handle(channel: &str, ctx: &Context) -> Result<(), String> {
    rt::ensure_pump_started();
    match channel {
        INIT_CHANNEL => init(ctx),
        TOOL_CATALOG => catalog(ctx).await,
        TOOL_EXECUTE => execute(ctx).await,
        DELIVER_RESULT_CHANNEL => deliver_result(ctx),
        DISPATCH_CHANNEL => dispatch_feed(ctx),
        LINK_GONE_CHANNEL => link_gone(ctx).await,
        MAKE_INSTRUCTION => make_instruction(ctx).await,
        crate::info_line::PROMPT_EXTRA => crate::info_line::prompt_extra(ctx).await,
        crate::info_line::PROMPT_INGEST => crate::info_line::prompt_ingest(ctx).await,
        crate::info_line::PROVIDER_STREAM => crate::info_line::provider_stream(ctx).await,
        other => Err(format!("the machine module does not listen on `{other}`")),
    }
}

/// The instance is retiring: every feed pump and dispatched task stops.
pub(crate) fn cancel_all() {
    for (_, guard) in FEEDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .drain()
    {
        guard.abort();
    }
    // A direct task the daemon itself dispatched is not on any feed; it lives
    // only in RUNNING. Leaving it would keep the process alive past teardown.
    for (_, guard) in RUNNING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .drain()
    {
        guard.abort();
    }
}

/// The machine this instance serves: identity from the open, sandbox mapped,
/// and the daemon's own link attached so a call that names this very machine
/// runs here like any other. Idempotent: the registry replaces the link by
/// connect id, and the old pump ends when its feed's senders drop.
fn init(ctx: &Context) -> Result<(), String> {
    let frame: Value = serde_json::from_slice(&ctx.get_value(FRAME).unwrap_or_default())
        .map_err(|err| err.to_string())?;
    let bundle_host_dir = frame["bundle_host_dir"].as_str().unwrap_or_default();
    let machine = frame["machine_code"].as_str().unwrap_or_default();
    let os = frame["host_os"].as_str().unwrap_or_default();
    let arch = frame["host_arch"].as_str().unwrap_or_default();
    identity::set_host_identity(machine.to_string(), os.to_string(), arch.to_string());
    fsmap::set_bundle_host_dir(bundle_host_dir.into());
    // This instance serves the daemon's own feed: told here, once, because
    // nothing else it hears can tell it apart from a client on that same host.
    OWN_FEED.store(true, Ordering::Release);
    attach_feed(
        &identity::connect_id(),
        Some(&identity::machine_code()),
        bundle_host_dir,
        os,
        arch,
        Link::Own,
    );
    Ok(())
}

/// The tool catalog, as the half that is appended on the way back out.
///
/// This module is the *first* listener on `ride-std::core::tool-catalog` —
/// mounted at order 0, ahead of the workspace's — so it is entered first and
/// leaves last. That is what makes its contribution the appended half: `next`
/// walks on to the workspace listener, which writes the specs of the tools it
/// owns into the chain's response, and this module adds the dispatch tools
/// (each taking the machine URL it runs at) and the listing of machines on top
/// of what came back.
///
/// Being first is exactly why the order is easy to get wrong: answering before
/// `next` writes a `response` from this module alone, the workspace's listener
/// never runs, and the model is handed this module's tools and nothing else —
/// a catalogue that still streams a plausible answer, which is why nothing but
/// a test on the wire catches it.
///
/// A sub-agent is offered no `instructions`: that tool is how a person talks
/// to an agent of their own.
async fn catalog(ctx: &Context) -> Result<(), String> {
    // Whatever this module has to add, it adds to what the chain already
    // answered. `next` first, then read back: a listener ahead of this one
    // that wrote a `response` is the half this module is appending to.
    ctx.next().await?;
    let mut record: Value = serde_json::from_slice(&ctx.get_value(RESPONSE).unwrap_or_default())
        .or_else(|_| serde_json::from_slice(&ctx.get_value(FRAME).unwrap_or_default()))
        .map_err(|err| err.to_string())?;
    let agent_id = record["agent_id"].as_str().unwrap_or_default().to_string();
    let vision = record["vision"].as_bool().unwrap_or(false);
    let subagent = record["subagent"].as_bool().unwrap_or(false);
    let caller = Caller {
        agent_id: agent_id.clone(),
        vision,
        subagent,
        cwd: None,
    };
    let mut listed = record["specs"].as_array().cloned().unwrap_or_default();
    for tool in dispatch_tools(&caller, subagent) {
        if let Ok(spec) = serde_json::to_value(SpecJson::of(&tool.spec())) {
            listed.push(spec);
        }
    }
    record["specs"] = Value::Array(listed);
    ctx.set_value(
        RESPONSE,
        serde_json::to_vec(&record)
            .map_err(|err| err.to_string())?
            .as_slice(),
    );
    Ok(())
}

/// One tool call: a dispatch tool runs where its input says, its output
/// streaming to the workspace as it happens. The caller only forwards what
/// this module owns.
async fn execute(ctx: &Context) -> Result<(), String> {
    let mut record: Value = serde_json::from_slice(&ctx.get_value(FRAME).unwrap_or_default())
        .map_err(|err| err.to_string())?;
    let agent_id = record["agent_id"].as_str().unwrap_or_default().to_string();
    let call_id = record["call_id"].as_str().unwrap_or_default().to_string();
    let tool_name = record["tool_name"].as_str().unwrap_or_default().to_string();
    if !CLAIMED.contains(&tool_name.as_str()) {
        // Never claimed: the loop in the agent module emits every call, and
        // the tools this module does not own belong to the workspace, whose
        // listener follows this one on the chain. Pass the frame on.
        ctx.next().await?;
        return Ok(());
    }
    let vision = record["vision"].as_bool().unwrap_or(false);
    let subagent = record["subagent"].as_bool().unwrap_or(false);
    let output_sink = record["output_sink"].as_str().map(str::to_string);
    let mut input: Value = serde_json::from_str(record["arguments_json"].as_str().unwrap_or("{}"))
        .unwrap_or(Value::Null);
    let outcome = match run_claimed(
        &agent_id,
        &call_id,
        vision,
        subagent,
        tool_name.clone(),
        &mut input,
        output_sink.as_deref(),
    )
    .await
    {
        Ok(blocks) => (
            serde_json::to_string(&blocks).unwrap_or_else(|_| "[]".into()),
            false,
        ),
        Err(message) => (message.to_string(), true),
    };
    record["content_json"] = Value::String(outcome.0);
    record["is_error"] = Value::Bool(outcome.1);
    ctx.set_value(
        RESPONSE,
        serde_json::to_vec(&record)
            .map_err(|err| err.to_string())?
            .as_slice(),
    );
    Ok(())
}

/// Run a claimed tool: the `machines` listing answers from the registry; a
/// dispatch tool runs at the machine its input names, its output streaming
/// to the workspace while it goes.
async fn run_claimed(
    agent_id: &str,
    call_id: &str,
    vision: bool,
    subagent: bool,
    tool_name: String,
    input: &mut Value,
    output_sink: Option<&str>,
) -> Answer {
    if tool_name == "machines" {
        let outcome = MachinesListing {
            machines: MACHINES.list(),
        };
        return Ok(text_list(
            serde_json::to_string(&outcome).unwrap_or_else(|_| "[]".into()),
        ));
    }
    let named = input.as_object_mut().and_then(|o| o.remove(TARGET_FIELD));
    let target = match named {
        Some(Value::String(text)) => text,
        _ => {
            return Err(format!(
                "这个工具需要 `{TARGET_FIELD}`：给出机器 URL，形如 `mq7f3a@a1b2:/a/dir`"
            )
            .into());
        }
    };
    let (connection, path) = match parse_machine_url(&target) {
        Ok(parsed) => parsed,
        Err(err) => return Err(err.into()),
    };
    let caller = Caller {
        agent_id: agent_id.to_string(),
        vision,
        subagent,
        cwd: Some(path.into()),
    };
    let call = MachineCall {
        caller,
        tool: tool_name,
        input: input.clone(),
    };
    let mut frames = MACHINES.dispatch(&connection, call, DISPATCH_BUDGET);
    let mut answer: Option<Answer> = None;
    while let Some(frame) = frames.next().await {
        match frame {
            DispatchFrame::OutputDelta(delta) => {
                emit_output(agent_id, call_id, delta, output_sink).await;
            }
            DispatchFrame::Done(blocks) => {
                answer = Some(Ok(blocks));
                break;
            }
            DispatchFrame::Error(message) => {
                answer = Some(Err(message.into()));
                break;
            }
        }
    }
    answer.unwrap_or_else(|| Err("the dispatched call ended without an answer".into()))
}

fn text_list(text: String) -> Vec<ride_std_core::types::ContentBlock> {
    vec![ride_std_core::types::ContentBlock::Text { text }]
}

/// Push one increment of a dispatched call's output to the caller-named sink.
async fn emit_output(
    agent_id: &str,
    call_id: &str,
    delta: ride_std_core::types::ToolOutputDelta,
    output_sink: Option<&str>,
) {
    let Some(sink) = output_sink else {
        return;
    };
    let event = ToolOutputEvent {
        agent_id: agent_id.to_string(),
        call_id: call_id.to_string(),
        delta,
    };
    let ctx = Context::new();
    let _ = ride_std_core::frame::emit_event(sink, &event, &ctx).await;
}

/// Deliver result lines a remote machine posted to the tasks they name. The
/// request and reply are pure domain DTOs — the HTTP status and body belong to
/// the caller, not this module.
fn deliver_result(ctx: &Context) -> Result<(), String> {
    use ride_std_core::channel::MachineDeliverRequest;
    let request: MachineDeliverRequest =
        serde_json::from_slice(&ctx.get_value(FRAME).unwrap_or_default())
            .map_err(|err| err.to_string())?;
    let mut accepted = None;
    for line in &request.lines {
        match deliver_line(line.as_bytes()) {
            Ok(true) => {
                accepted = Some(true);
                break;
            }
            Ok(false) => {}
            Err(message) => {
                ctx.set_value(
                    RESPONSE,
                    serde_json::to_vec(&serde_json::json!({ "accepted": false, "error": message }))
                        .map_err(|err| err.to_string())?
                        .as_slice(),
                );
                return Ok(());
            }
        }
    }
    let ok = match accepted {
        Some(yes) => yes,
        None => deliver_eof(
            &request.task_id,
            request.tail.as_deref().unwrap_or("").as_bytes(),
        ),
    };
    ctx.set_value(
        RESPONSE,
        serde_json::to_vec(&serde_json::json!({ "accepted": ok }))
            .map_err(|err| err.to_string())?
            .as_slice(),
    );
    Ok(())
}

/// One result line: a frame, delivered to the task it names; `Ok(true)` says
/// it was terminal.
fn deliver_line(line: &[u8]) -> Result<bool, String> {
    let Ok(result) = serde_json::from_slice::<DispatchResult>(line) else {
        return Ok(false);
    };
    let terminal = result.frame.is_terminal();
    MACHINES
        .deliver(&result.task_id, result.frame)
        .map_err(|err| err.to_string())?;
    Ok(terminal)
}

/// The body's tail, and the end of the remote's stream with it.
fn deliver_eof(task_id: &str, buffer: &[u8]) -> bool {
    match deliver_line(buffer) {
        Ok(true) => true,
        Ok(false) => MACHINES
            .deliver(
                task_id,
                DispatchFrame::Error("the client's stream ended".into()),
            )
            .is_ok(),
        Err(_) => false,
    }
}

/// The dispatch feed's `handle`: one protocol on both subjects, told apart by
/// what the frame parses as.
///
/// * A `DispatchResult` is an answer for a task this side dispatched, handed
///   to whoever still waits on it.
/// * A `DispatchMessage` is a task (or the cancel of one) for a machine this
///   instance serves. Whether that means *run it here* or *carry it to the
///   peer it names* is decided by which link it arrived on, never by a
///   machine code: `init` is the only thing that attaches the daemon's own
///   feed, and everything else this module hears arrived over a dialed link.
/// * Anything else is the form-encoded identity line that opens a peer's
///   feed: the link registers, and what the peer dispatches through it is
///   carried out to the peer, not run here.
fn dispatch_feed(ctx: &Context) -> Result<(), String> {
    let text = String::from_utf8(ctx.get_value(FRAME).unwrap_or_default())
        .map_err(|err| err.to_string())?;
    let peer = String::from_utf8(ctx.get_value(PEER).unwrap_or_default())
        .map_err(|err| err.to_string())?;
    if let Ok(result) = serde_json::from_str::<DispatchResult>(&text) {
        // An answer for a task this side dispatched.
        let _ = MACHINES.deliver(&result.task_id, result.frame);
        return Ok(());
    }
    if let Ok(message) = serde_json::from_str::<DispatchMessage>(&text) {
        if own_feed() {
            // The daemon's own feed: the call that dispatched this task waits
            // in this very process, so the task runs here and every frame goes
            // straight back to that call.
            run_message(message, Reply::Here);
        } else {
            // A client's feed: everything on it was dispatched to *this*
            // machine, so it runs here and every frame travels home over the
            // one link this instance holds.
            run_message(message, Reply::Over(None));
        }
        return Ok(());
    }

    // Otherwise it is the identity line that opens the feed.
    let mut machine = String::new();
    let mut cwd = String::new();
    let mut os = String::new();
    let mut arch = String::new();
    for (key, value) in form_urlencoded::parse(text.as_bytes()) {
        match key.as_ref() {
            "machine" => machine = value.into_owned(),
            "cwd" => cwd = value.into_owned(),
            "os" => os = value.into_owned(),
            "arch" => arch = value.into_owned(),
            _ => {}
        }
    }
    let connect_id = peer.rsplit('@').next().unwrap_or(&peer).to_string();
    // What this feed writes back goes to the address the peer registered
    // itself under when it dialed — the address `egress` resolves.
    attach_feed(
        &connect_id,
        Some(&machine),
        &cwd,
        &os,
        &arch,
        Link::Peer(peer),
    );
    Ok(())
}

/// Whether this instance serves the daemon's own feed.
fn own_feed() -> bool {
    OWN_FEED.load(Ordering::Acquire)
}

/// Attach `connect_id`'s feed: the link registers, and `link` says what
/// becomes of the tasks the other side dispatches through it. Dropping the
/// pump drops the attachment, and with it the calls the link owed.
fn attach_feed(
    connect_id: &str,
    machine: Option<&str>,
    cwd: &str,
    os: &str,
    arch: &str,
    link: Link,
) {
    let (feed, inbox) = MACHINES.attach(connect_id, machine, cwd, os, arch);
    let guard = rt::spawn_abortable(async move {
        // The attachment lives with the pump: a link that drops ends the
        // pump, and what the link owed ends with it.
        let _feed = feed;
        serve_feed(inbox, link).await;
    });
    // A link that reopens under the same connect id replaces its feed: the
    // pump it replaces ends now, or it would serve a link nobody reads and
    // keep the attachment — and the calls owed on it — alive for good.
    if let Some(old) = FEEDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(connect_id.to_string(), guard)
    {
        old.abort();
    }
}

/// The serve loop one feed runs. A peer's feed belongs to the machine on the
/// other end, so what it is handed is carried out to that machine; a feed
/// this process owns runs its tasks here. Either way a feed that ends takes
/// every runner it still owed down with it.
async fn serve_feed(mut inbox: tokio::sync::mpsc::UnboundedReceiver<DispatchMessage>, link: Link) {
    let mut running: HashMap<String, rt::AbortGuard> = HashMap::new();
    while let Some(message) = inbox.recv().await {
        match &link {
            Link::Peer(to) => forward(to, &message).await,
            Link::Own => match message {
                DispatchMessage::Dispatch(request) => {
                    let task_id = request.task_id.clone();
                    let guard = rt::spawn_abortable(async move {
                        run_dispatched(request, Reply::Here).await;
                    });
                    running.insert(task_id, guard);
                }
                DispatchMessage::Cancel { task_id } => {
                    if let Some(guard) = running.remove(&task_id) {
                        guard.abort();
                    }
                }
            },
        }
    }
    for (_, guard) in running {
        guard.abort();
    }
}

/// Hand `message` to `to` over the dispatch feed: how a task reaches the
/// machine it was dispatched to, and how the cancel of one reaches its runner
/// there.
async fn forward(to: &str, message: &DispatchMessage) {
    let Ok(text) = serde_json::to_string(message) else {
        return;
    };
    emit_to(Some(to), &text).await;
}

/// Start a task this instance's feed carries, or end the one a cancel names.
/// `reply` is where its frames go.
fn run_message(message: DispatchMessage, reply: Reply) {
    let mut running = RUNNING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    match message {
        DispatchMessage::Dispatch(request) => {
            let task_id = request.task_id.clone();
            let guard = rt::spawn_abortable(async move {
                run_dispatched(request, reply).await;
            });
            running.insert(task_id, guard);
        }
        DispatchMessage::Cancel { task_id } => {
            if let Some(guard) = running.remove(&task_id) {
                guard.abort();
            }
        }
    }
}

/// One task against this machine's tools, its frames answered where they
/// belong. Each frame leaves as a `DispatchResult` naming its task when it has
/// to cross a wire: a bare frame names nothing, and the far side could not
/// tell which call it answers.
async fn run_dispatched(request: DispatchRequest, reply: Reply) {
    let task_id = request.task_id.clone();
    let budget = budget(&request);
    let mut frames = crate::dispatch::run(request.call, budget);
    while let Some(frame) = frames.next().await {
        let to = match &reply {
            Reply::Here => {
                let _ = MACHINES.deliver(&task_id, frame);
                continue;
            }
            // An addressed peer, or — with no address — the one link this
            // instance holds, which the transport writes to by default.
            Reply::Over(to) => to.as_deref(),
        };
        let Ok(text) = serde_json::to_string(&DispatchResult {
            task_id: task_id.clone(),
            frame,
        }) else {
            break;
        };
        if !emit_to(to, &text).await {
            break;
        }
    }
}

fn budget(request: &DispatchRequest) -> Duration {
    Duration::from_millis(request.timeout_ms.max(1))
}

/// Write one frame on the dispatch feed's channel, to `peer` when it names
/// one, or to the single live link this instance holds when it does not — a
/// client's machine module never learns the daemon's address, and only ever
/// speaks on the connection it dialed.
async fn emit_to(peer: Option<&str>, text: &str) -> bool {
    let ctx = Context::new();
    ctx.set_value("channel", DISPATCH_CHANNEL.as_bytes());
    ctx.set_value("frame", text.as_bytes());
    if let Some(peer) = peer {
        ctx.set_value("to", peer.as_bytes());
    }
    ride_network_host::emit(EGRESS.to_string(), &ctx)
        .await
        .is_ok()
}

/// A link dropped: its feed pump ends — the attachment and the calls owed on
/// it drop with the pump — and the workspace's own cleanup runs after.
async fn link_gone(ctx: &Context) -> Result<(), String> {
    let peer = String::from_utf8(ctx.get_value(PEER).unwrap_or_default())
        .map_err(|err| err.to_string())?;
    let connect_id = peer.rsplit('@').next().unwrap_or(&peer).to_string();
    if let Some(guard) = FEEDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&connect_id)
    {
        guard.abort();
    }
    ctx.next().await?;
    Ok(())
}

/// The dispatch tools, made for `caller`, each claiming the machine it runs
/// at beside its own input; the listing of machines rides along.
fn dispatch_tools(caller: &Caller, subagent: bool) -> Vec<Box<dyn Tool>> {
    tools::tools(caller)
        .into_iter()
        .filter(|tool| !subagent || tool.spec().name != tools::INSTRUCTIONS_TOOL)
        .map(|tool| {
            Box::new(crate::dispatched::Dispatched::new(
                tool.as_ref(),
                MACHINES.clone(),
                caller.clone(),
            )) as Box<dyn Tool>
        })
        .chain(std::iter::once(Box::new(MachinesTool) as Box<dyn Tool>))
        .collect()
}

/// The `machines` listing as a tool: where every live dispatch goes.
struct MachinesTool;

impl TypedTool for MachinesTool {
    const NAME: &'static str = "machines";
    const DESCRIPTION: &'static str = "列出这次调用可以 dispatch 到的地方。每个 dispatch 工具\
        （`bash`/`read`/`write`/`edit`/`grep`/`glob`/`instructions`）都要一个 `machine` 参数，\
        写成机器 URL：`<machine-code>@<random-id>:<machine-path>`。这里每条的 `machine` 字段就是\
        可以直接写进调用的完整 URL。同一台机器开了多个连接时，每一条是一个 `random-id`，\
        用哪条就调哪条。运行 daemon 的机器本身也在这张表里，同样用 URL 调用。";
    type Input = NoInput;

    fn execute(&self, _: NoInput) -> futures::stream::BoxStream<'_, ToolEvent> {
        let outcome = MachinesListing {
            machines: MACHINES.list(),
        };
        let answer: Answer = Ok(text_list(
            serde_json::to_string(&outcome).unwrap_or_else(|_| "[]".into()),
        ));
        futures::stream::once(async move { ToolEvent::Done(answer) }).boxed()
    }
}

/// The machines listing's outcome type, spelled the way the tool result reads.
#[derive(serde::Serialize)]
struct MachinesListing {
    machines: Vec<Machine>,
}

/// A spec as the catalog carries it.
struct SpecJson;

impl SpecJson {
    fn of(spec: &ride_std_core::types::ToolSpec) -> Value {
        json!({
            "name": spec.name,
            "description": spec.description,
            "input_schema_json":
                serde_json::to_string(&spec.input_schema).unwrap_or_else(|_| "{}".into()),
        })
    }
}

/// No input at all: the tool takes none.
#[derive(Debug, Clone, Default, schemars::JsonSchema, serde::Deserialize)]
pub struct NoInput;

/// The input field that names where a call runs.
const TARGET_FIELD: &str = "machine";

// ---- The machine's half of the system prompt ----
//
// These paragraphs describe the tools this module owns and the rules/skills
// on the machine it serves. They are appended on the `make-instruction`
// onion, so their owner is the machine — not the workspace's static settings.

const MACHINES_PROMPT: &str = r##"## 机器
`bash`、`read`、`write`、`edit`、`grep`、`glob` 和 `instructions` 都要求一个 `machine` 参数，写成一个机器 URL：`<machine-code>@<random-id>:<machine-path>`，例如 `mq7f3a@a1b2:/home/user/work`。没有它，任何工具都跑不起来。
`machine-code` 是那台机器自己的短码，`random-id` 指定那台机器上的哪个连接（同一台机器开了多个就靠它区分），`machine-path` 是执行的目录。三段都必填，缺一不可；URL 整体在这些工具的 `machine` 参数里不可省略。
第一次用工具之前，先调 `machines` 拿到可用的 URL：它每条的 `machine` 字段就是可以直接写进调用的完整 URL。运行 daemon 的机器本身也在列表里，同样用 URL 调用。"##;

const INSTRUCTIONS_PROMPT: &str = r##"## 配置与技能
在第一次任务开始前，先用 `instructions` 读一遍你执行目录的规则：它给出该目录及其上级目录里的 `AGENTS.md` 和 `.agents/skills` 技能列表。越近的文件越说了算，机器级 `~/.agents/AGENTS.md` 排在最前；技能沿目录向上收到仓库根，同名时最近的赢。需要某个技能的正文时，用 `read` 打开列表给出的 path。压缩之后，如果这些配置可能已被压缩掉，视需要重新读取。"##;

/// This machine's own rules and skills, read fresh every turn (never cached,
/// so a disk change is seen by the next turn) through the host-path mapping
/// that wasm needs to reach the real `~/.agents`.
fn machine_section() -> String {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|home| fsmap::host_fs_path(&PathBuf::from(home)).join(".agents"));
    let Some(home) = home else {
        return String::new();
    };
    let rules = std::fs::read_to_string(home.join("AGENTS.md"))
        .ok()
        .map(|body| body.trim().to_string())
        .filter(|body| !body.is_empty());
    let mut skills = ride_std_core::docs::skills_under(&[home.join("skills")]);
    for skill in &mut skills {
        skill.path = fsmap::unmap_host_path(&skill.path);
    }
    let catalog = ride_std_core::docs::skills_catalog(&skills);
    let mut parts = Vec::new();
    if let Some(rules) = rules {
        parts.push(format!("## 本机规则\n{rules}"));
    }
    if !catalog.is_empty() {
        parts.push(format!("## 本机技能\n{catalog}"));
    }
    parts.join("\n\n")
}

/// Append this machine's paragraphs to the instruction chain. Every listener
/// uses the same `unwind_chain` shape: `next` first, then add to what the
/// inner listeners already wrote.
async fn make_instruction(ctx: &Context) -> Result<(), String> {
    use ride_std_core::channel::MakeInstructionFrame;
    ride_std_core::frame::unwind_chain(ctx, |frame: &mut MakeInstructionFrame| {
        frame.instructions.push(MACHINES_PROMPT.to_string());
        frame
            .instructions
            .push(crate::info_line::INFO_LINE_PROMPT.to_string());
        if !frame.subagent {
            frame.instructions.push(INSTRUCTIONS_PROMPT.to_string());
        }
        let section = machine_section();
        if !section.is_empty() {
            frame.instructions.push(section);
        }
    })
    .await
}
