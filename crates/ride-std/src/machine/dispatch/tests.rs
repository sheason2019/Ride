use std::time::{Duration, Instant};

use crate::ai::ContentBlock;
use crate::workspace::tools::{Caller, ToolOutputDelta};
use futures::StreamExt;
use serde_json::json;
use tokio::sync::mpsc::UnboundedReceiver;

use super::run;
use super::serve_own_client;
use super::server::{Attachment, UnknownTask};
use super::{Call, DispatchFrame, DispatchStream, Machines, Message, Request};

fn bash(command: &str) -> Call {
    Call {
        caller: Caller {
            agent_id: "a".into(),
            vision: false,
            subagent: false,
            cwd: None,
        },
        tool: "bash".into(),
        input: json!({ "command": command }),
    }
}

/// `connect_id`'s feed, working in `/work` on Linux.
fn attach(machines: &Machines, connect_id: &str) -> (Attachment, UnboundedReceiver<Message>) {
    machines.attach(connect_id, None, "/work", "linux", "x86_64")
}

/// A feed of `machine`, working in `/work` on Linux.
fn machine(
    machines: &Machines,
    connect_id: &str,
    machine: &str,
) -> (Attachment, UnboundedReceiver<Message>) {
    machines.attach(connect_id, Some(machine), "/work", "linux", "x86_64")
}

fn stdout(text: &str) -> DispatchFrame {
    DispatchFrame::OutputDelta(ToolOutputDelta::Stdout(text.into()))
}

fn done() -> DispatchFrame {
    DispatchFrame::Done(vec![ContentBlock::Text { text: "ok".into() }])
}

/// A call's frames, folded: its stdout, and how it ended.
async fn settle(mut frames: DispatchStream) -> (String, DispatchFrame) {
    let mut out = String::new();
    while let Some(frame) = frames.next().await {
        match frame {
            DispatchFrame::OutputDelta(ToolOutputDelta::Stdout(text)) => out.push_str(&text),
            DispatchFrame::OutputDelta(ToolOutputDelta::Stderr(_)) => {}
            terminal => return (out, terminal),
        }
    }
    panic!("the frames ended without a terminal frame");
}

/// A client served in this process: `serve` runs the calls placed on
/// `connect_id`, and every frame goes back through `deliver`, the path its
/// posts take. Dropping the returned attachment closes the feed.
fn host(machines: &Machines, connect_id: &str) -> Attachment {
    super::serve_feed(machines, connect_id, None, "/work")
}

/// The next message a feed receives, which must be a call.
async fn next_call(inbox: &mut UnboundedReceiver<Message>) -> Request {
    match tokio::time::timeout(Duration::from_secs(5), inbox.recv()).await {
        Ok(Some(Message::Dispatch(request))) => request,
        other => panic!("expected a dispatch, got {other:?}"),
    }
}

async fn next_cancel(inbox: &mut UnboundedReceiver<Message>) -> String {
    match tokio::time::timeout(Duration::from_secs(5), inbox.recv()).await {
        Ok(Some(Message::Cancel { task_id })) => task_id,
        other => panic!("expected a cancel, got {other:?}"),
    }
}

/// A declared identifier — the one a phone's framework gave — is kept once,
/// as it came, and neither a later declaration nor blank text moves it.
///
/// This touches the process's one `DECLARED`, so it is the only test that
/// does: whichever value it leaves there folds into the same code every
/// reader of `machine_code` sees, which the feed-path test already checks by
/// equality.
#[test]
fn a_declared_identifier_is_kept_once() {
    super::declare_machine("   ");
    assert_eq!(super::DECLARED.get(), None, "blank text declares nothing");
    super::declare_machine("  aabbcc  ");
    assert_eq!(
        super::DECLARED.get().map(String::as_str),
        Some("aabbcc"),
        "a declaration is trimmed and kept"
    );
    super::declare_machine("later");
    assert_eq!(
        super::DECLARED.get().map(String::as_str),
        Some("aabbcc"),
        "a second declaration changes nothing"
    );
}

/// A connection's id is short enough to write into a URL, and two draws do
/// not land on one: it is what tells the clients of a machine apart.
#[test]
fn a_connect_id_is_short_and_drawn_afresh() {
    let one = super::draw_connect_id();
    let other = super::draw_connect_id();
    assert_eq!(one.len(), 8, "{one}");
    assert!(one.chars().all(|ch| ch.is_ascii_hexdigit()), "{one}");
    assert_ne!(one, other, "two draws name two machines");
}

#[tokio::test]
async fn a_call_to_a_connection_that_is_not_live_fails_by_its_id() {
    let machines = Machines::default();
    let frames = machines.dispatch("c9", bash("echo hi"), Duration::from_secs(1));
    let (_, end) = settle(frames).await;
    assert!(
        matches!(&end, DispatchFrame::Error(e) if e.contains("c9")),
        "{end:?}"
    );
}

#[tokio::test]
async fn the_call_reaches_its_connection_with_its_budget() {
    let machines = Machines::default();
    let (_feed, mut inbox) = attach(&machines, "c1");
    let _frames = machines.dispatch("c1", bash("echo hi"), Duration::from_secs(5));
    let request = next_call(&mut inbox).await;
    assert_eq!(request.call, bash("echo hi"));
    assert_eq!(request.timeout_ms, 5_000);
}

#[tokio::test]
async fn frames_from_the_client_reach_the_caller() {
    let machines = Machines::default();
    let (_feed, mut inbox) = attach(&machines, "c1");
    let frames = machines.dispatch("c1", bash("echo hi"), Duration::from_secs(5));
    let caller = tokio::spawn(settle(frames));

    let request = next_call(&mut inbox).await;
    machines.deliver(&request.task_id, stdout("hi\n")).unwrap();
    machines.deliver(&request.task_id, done()).unwrap();

    let (out, end) = caller.await.unwrap();
    assert_eq!(out, "hi\n");
    assert_eq!(end, done());
}

#[tokio::test]
async fn a_call_past_its_budget_times_out_and_is_cancelled() {
    let machines = Machines::default();
    let (_feed, mut inbox) = attach(&machines, "c1");
    let frames = machines.dispatch("c1", bash("yes"), Duration::from_millis(300));
    let caller = tokio::spawn(settle(frames));

    let request = next_call(&mut inbox).await;
    machines.deliver(&request.task_id, stdout("y\n")).unwrap();

    let started = Instant::now();
    let (out, end) = caller.await.unwrap();
    assert_eq!(out, "y\n");
    assert_eq!(
        end,
        DispatchFrame::Error("dispatch timed out after 300ms".into())
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(next_cancel(&mut inbox).await, request.task_id);
    assert!(matches!(
        machines.deliver(&request.task_id, stdout("late")),
        Err(UnknownTask)
    ));
}

#[tokio::test]
async fn dropping_the_stream_cancels_the_call_on_its_connection() {
    let machines = Machines::default();
    let (_feed, mut inbox) = attach(&machines, "c1");
    let frames = machines.dispatch("c1", bash("sleep 600"), Duration::from_secs(60));

    let request = next_call(&mut inbox).await;
    drop(frames);

    assert_eq!(next_cancel(&mut inbox).await, request.task_id);
    assert!(matches!(
        machines.deliver(&request.task_id, stdout("late")),
        Err(UnknownTask)
    ));
}

#[tokio::test]
async fn closing_the_feed_fails_the_calls_it_carried() {
    let machines = Machines::default();
    let (feed, mut inbox) = attach(&machines, "c1");
    let frames = machines.dispatch("c1", bash("sleep 600"), Duration::from_secs(60));
    let caller = tokio::spawn(settle(frames));

    let _request = next_call(&mut inbox).await;
    drop(feed);

    let (_, end) = caller.await.unwrap();
    assert_eq!(end, DispatchFrame::Error("connection closed".into()));
    assert!(
        tokio::time::timeout(Duration::from_secs(5), inbox.recv())
            .await
            .expect("the inbox must close with the feed")
            .is_none()
    );
}

#[tokio::test]
async fn a_call_stays_on_its_feed_while_a_newer_one_takes_the_routing() {
    let machines = Machines::default();
    let (_old, mut old_inbox) = attach(&machines, "c1");
    let frames = machines.dispatch("c1", bash("echo hi"), Duration::from_secs(5));
    let caller = tokio::spawn(settle(frames));

    let request = next_call(&mut old_inbox).await;
    let (_new, _new_inbox) = attach(&machines, "c1");
    machines
        .deliver(&request.task_id, stdout("still mine\n"))
        .unwrap();
    machines.deliver(&request.task_id, done()).unwrap();

    let (out, end) = caller.await.unwrap();
    assert_eq!(out, "still mine\n");
    assert_eq!(end, done());
}

#[tokio::test]
async fn the_list_holds_each_live_connection_with_where_its_tools_run() {
    let machines = Machines::default();
    let (feed, _inbox) = attach(&machines, "c1");
    let (_other, _other_inbox) = machine(&machines, "c2", "m2");

    let listed = machines.list();
    assert_eq!(listed.len(), 2);
    // A client that declared no code stands as its own machine, named by its
    // id; the one that declared one is named by it.
    assert_eq!(listed[0].machine, "c1@c1:/work");
    assert_eq!(listed[0].os, "linux");
    assert_eq!(listed[0].arch, "x86_64");
    assert_eq!(listed[1].machine, "m2@c2:/work");

    drop(feed);
    assert_eq!(
        machines.list().len(),
        1,
        "a machine whose feed is gone is no longer listed"
    );
}

/// Two clients of one machine are two feeds of it, and a call names the one
/// it runs on: nothing routes by the machine's newest feed.
#[tokio::test]
async fn a_call_reaches_the_connection_it_names() {
    let machines = Machines::default();
    let (_one, mut one_inbox) = machine(&machines, "c1", "m1");
    let (_other, mut other_inbox) = machine(&machines, "c2", "m1");

    let _frames = machines.dispatch("c2", bash("echo hi"), Duration::from_secs(5));
    assert!(
        one_inbox.try_recv().is_err(),
        "the other connection is not used"
    );
    next_call(&mut other_inbox).await;

    let _frames = machines.dispatch("c1", bash("echo hi"), Duration::from_secs(5));
    next_call(&mut one_inbox).await;
}

/// A connection that is gone fails by its id, and its machine's name is not
/// another way to reach it.
#[tokio::test]
async fn a_connection_that_is_gone_fails_by_its_id() {
    let machines = Machines::default();
    let (feed, _inbox) = machine(&machines, "c1", "m1");
    assert_eq!(machines.list().len(), 1);
    drop(feed);
    assert!(machines.list().is_empty());
    let (_, end) = settle(machines.dispatch("c1", bash("echo hi"), Duration::from_secs(1))).await;
    assert!(
        matches!(&end, DispatchFrame::Error(e) if e.contains("c1")),
        "{end:?}"
    );
    // The machine alone names no place to run.
    let (_, end) = settle(machines.dispatch("m1", bash("echo hi"), Duration::from_secs(1))).await;
    assert!(
        matches!(&end, DispatchFrame::Error(_)),
        "a machine is not a connection: {end:?}"
    );
}

#[tokio::test]
async fn a_connection_is_still_reachable_by_its_connect_id() {
    let machines = Machines::default();
    let (_feed, mut inbox) = machine(&machines, "c1", "m1");
    let _frames = machines.dispatch("c1", bash("echo hi"), Duration::from_secs(5));
    next_call(&mut inbox).await;
}

#[tokio::test]
async fn a_call_runs_the_tool_through_a_hosted_client() {
    let machines = Machines::default();
    let _host = host(&machines, "c1");
    let frames = machines.dispatch("c1", bash("echo hello"), Duration::from_secs(5));
    let (out, end) = settle(frames).await;
    assert!(out.contains("hello"));
    assert!(matches!(end, DispatchFrame::Done(_)), "{end:?}");
}

#[tokio::test]
async fn a_tool_the_machine_lacks_fails_by_name() {
    let mut call = bash("echo hi");
    call.tool = "list_agents".into();
    let (_, end) = settle(run(call, Duration::from_secs(5))).await;
    assert!(
        matches!(&end, DispatchFrame::Error(e) if e.contains("list_agents")),
        "{end:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn dropping_a_hosted_call_kills_the_child() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let command = format!("echo $$ > {}; exec sleep 60", pid_file.display());
    let machines = Machines::default();
    let _host = host(&machines, "c1");
    let mut frames = machines.dispatch("c1", bash(&command), Duration::from_secs(60));
    let _ = tokio::time::timeout(Duration::from_millis(200), frames.next()).await;

    let mut pid = None;
    for _ in 0..200 {
        if let Ok(text) = std::fs::read_to_string(&pid_file)
            && let Ok(p) = text.trim().parse::<u32>()
        {
            pid = Some(p);
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let pid = pid.expect("child never wrote its pid");
    drop(frames);

    for _ in 0..200 {
        let alive = std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        if !alive {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("process {pid} survived the dropped call");
}

/// A call's whole budget, for a test that expects it to come back.
const BUDGET: Duration = Duration::from_secs(10);

#[tokio::test]
async fn the_daemon_serves_itself_as_one_machine_among_the_others() {
    let machines = Machines::default();
    let root = tempfile::tempdir().unwrap();
    let own = serve_own_client(
        &machines,
        "c-server",
        "mq7f3a",
        &root.path().display().to_string(),
    );
    let listed = machines.list();
    let server = listed
        .iter()
        .find(|machine| machine.machine.starts_with("mq7f3a@c-server:"))
        .expect("the server's own link is listed");
    assert!(server.machine.starts_with("mq7f3a@"), "{}", server.machine);

    // A call named by the server's own connection runs here, in this
    // process, through the feed the daemon holds for itself.
    let (out, ended) = settle(machines.dispatch("c-server", bash("echo hi"), BUDGET)).await;
    assert!(out.contains("hi"), "{out:?} {ended:?}");
    assert!(matches!(ended, DispatchFrame::Done(_)), "{ended:?}");

    drop(own);
    assert!(machines.list().is_empty());
}
