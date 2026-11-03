use std::time::{Duration, Instant};

use futures::StreamExt;
use ride_ai::ContentBlock;
use ride_runtime::tools::{Caller, ToolOutputDelta};
use serde_json::json;
use tokio::sync::mpsc::UnboundedReceiver;

use super::run;
use super::serve_own_client;
use super::server::{Attachment, STALE_AFTER, UnknownTask};
use super::{Call, Connections, Frame, FrameStream, Message, Request};

fn bash(command: &str) -> Call {
    Call {
        caller: Caller {
            agent_id: "a".into(),
            vision: false,
            subagent: false,
            narrator: false,
            cwd: None,
        },
        tool: "bash".into(),
        input: json!({ "command": command }),
    }
}

/// `connect_id`'s feed, working in `/work` on Linux.
fn attach(connections: &Connections, connect_id: &str) -> (Attachment, UnboundedReceiver<Message>) {
    connections.attach(connect_id, None, "/work", "linux", "x86_64", "/home/.ride")
}

/// A feed of `machine`, working in `/work` on Linux.
fn machine(
    connections: &Connections,
    connect_id: &str,
    machine: &str,
) -> (Attachment, UnboundedReceiver<Message>) {
    connections.attach(
        connect_id,
        Some(machine),
        "/work",
        "linux",
        "x86_64",
        "/home/.ride",
    )
}

fn stdout(text: &str) -> Frame {
    Frame::OutputDelta(ToolOutputDelta::Stdout(text.into()))
}

fn done() -> Frame {
    Frame::Done(vec![ContentBlock::Text { text: "ok".into() }])
}

/// A call's frames, folded: its stdout, and how it ended.
async fn settle(mut frames: FrameStream) -> (String, Frame) {
    let mut out = String::new();
    while let Some(frame) = frames.next().await {
        match frame {
            Frame::OutputDelta(ToolOutputDelta::Stdout(text)) => out.push_str(&text),
            Frame::OutputDelta(ToolOutputDelta::Stderr(_)) => {}
            terminal => return (out, terminal),
        }
    }
    panic!("the frames ended without a terminal frame");
}

/// A client served in this process: `serve` runs the calls placed on
/// `connect_id`, and every frame goes back through `deliver`, the path its
/// posts take. Dropping the returned attachment closes the feed.
fn host(connections: &Connections, connect_id: &str) -> Attachment {
    super::serve_feed(connections, connect_id, None, "/work", "/home/.ride")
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

#[tokio::test]
async fn a_call_to_a_connection_that_is_not_live_fails_by_its_id() {
    let connections = Connections::default();
    let frames = connections.dispatch("c9", bash("echo hi"), Duration::from_secs(1));
    let (_, end) = settle(frames).await;
    assert!(
        matches!(&end, Frame::Error(e) if e.contains("c9")),
        "{end:?}"
    );
}

#[tokio::test]
async fn the_call_reaches_its_connection_with_its_budget() {
    let connections = Connections::default();
    let (_feed, mut inbox) = attach(&connections, "c1");
    let _frames = connections.dispatch("c1", bash("echo hi"), Duration::from_secs(5));
    let request = next_call(&mut inbox).await;
    assert_eq!(request.call, bash("echo hi"));
    assert_eq!(request.timeout_ms, 5_000);
}

#[tokio::test]
async fn frames_from_the_client_reach_the_caller() {
    let connections = Connections::default();
    let (_feed, mut inbox) = attach(&connections, "c1");
    let frames = connections.dispatch("c1", bash("echo hi"), Duration::from_secs(5));
    let caller = tokio::spawn(settle(frames));

    let request = next_call(&mut inbox).await;
    connections
        .deliver(&request.task_id, stdout("hi\n"))
        .unwrap();
    connections.deliver(&request.task_id, done()).unwrap();

    let (out, end) = caller.await.unwrap();
    assert_eq!(out, "hi\n");
    assert_eq!(end, done());
}

#[tokio::test]
async fn a_call_past_its_budget_times_out_and_is_cancelled() {
    let connections = Connections::default();
    let (_feed, mut inbox) = attach(&connections, "c1");
    let frames = connections.dispatch("c1", bash("yes"), Duration::from_millis(300));
    let caller = tokio::spawn(settle(frames));

    let request = next_call(&mut inbox).await;
    connections
        .deliver(&request.task_id, stdout("y\n"))
        .unwrap();

    let started = Instant::now();
    let (out, end) = caller.await.unwrap();
    assert_eq!(out, "y\n");
    assert_eq!(end, Frame::Error("dispatch timed out after 300ms".into()));
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(next_cancel(&mut inbox).await, request.task_id);
    assert!(matches!(
        connections.deliver(&request.task_id, stdout("late")),
        Err(UnknownTask)
    ));
}

#[tokio::test]
async fn dropping_the_stream_cancels_the_call_on_its_connection() {
    let connections = Connections::default();
    let (_feed, mut inbox) = attach(&connections, "c1");
    let frames = connections.dispatch("c1", bash("sleep 600"), Duration::from_secs(60));

    let request = next_call(&mut inbox).await;
    drop(frames);

    assert_eq!(next_cancel(&mut inbox).await, request.task_id);
    assert!(matches!(
        connections.deliver(&request.task_id, stdout("late")),
        Err(UnknownTask)
    ));
}

#[tokio::test]
async fn closing_the_feed_fails_the_calls_it_carried() {
    let connections = Connections::default();
    let (feed, mut inbox) = attach(&connections, "c1");
    let frames = connections.dispatch("c1", bash("sleep 600"), Duration::from_secs(60));
    let caller = tokio::spawn(settle(frames));

    let _request = next_call(&mut inbox).await;
    drop(feed);

    let (_, end) = caller.await.unwrap();
    assert_eq!(end, Frame::Error("connection closed".into()));
    assert!(
        tokio::time::timeout(Duration::from_secs(5), inbox.recv())
            .await
            .expect("the inbox must close with the feed")
            .is_none()
    );
}

#[tokio::test]
async fn a_call_stays_on_its_feed_while_a_newer_one_takes_the_routing() {
    let connections = Connections::default();
    let (_old, mut old_inbox) = attach(&connections, "c1");
    let frames = connections.dispatch("c1", bash("echo hi"), Duration::from_secs(5));
    let caller = tokio::spawn(settle(frames));

    let request = next_call(&mut old_inbox).await;
    let (_new, _new_inbox) = attach(&connections, "c1");
    connections
        .deliver(&request.task_id, stdout("still mine\n"))
        .unwrap();
    connections.deliver(&request.task_id, done()).unwrap();

    let (out, end) = caller.await.unwrap();
    assert_eq!(out, "still mine\n");
    assert_eq!(end, done());
}

#[tokio::test]
async fn the_list_holds_each_live_connection_with_where_its_tools_run() {
    let connections = Connections::default();
    let (feed, _inbox) = attach(&connections, "c1");
    let (_other, _other_inbox) = machine(&connections, "c2", "m2");

    let listed = connections.list();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].connect_id, "c1");
    assert_eq!(listed[0].machine, "");
    assert_eq!(listed[0].cwd, "/work");
    assert_eq!(listed[0].os, "linux");
    assert_eq!(listed[0].arch, "x86_64");
    assert_eq!(listed[1].machine, "m2");

    drop(feed);
    assert!(
        !connections.list().iter().any(|c| c.connect_id == "c1"),
        "a connection whose feed is gone is no longer listed"
    );
}

#[tokio::test]
async fn a_machines_newest_connection_serves_its_calls() {
    let connections = Connections::default();
    let (_old, mut old_inbox) = machine(&connections, "c1", "m1");
    let (_new, mut new_inbox) = machine(&connections, "c2", "m1");

    // The newer connection of the machine takes the routing: a restarted
    // client picks the machine's calls up where the old one left them.
    let _frames = connections.dispatch("m1", bash("echo hi"), Duration::from_secs(5));
    assert!(old_inbox.try_recv().is_err(), "the older feed is bypassed");
    next_call(&mut new_inbox).await;

    // With the newer connection gone, the older one still up serves again.
    drop(_new);
    drop(new_inbox);
    let _frames = connections.dispatch("m1", bash("echo hi"), Duration::from_secs(5));
    next_call(&mut old_inbox).await;
}

#[tokio::test]
async fn a_machine_with_no_live_connection_fails_by_its_name() {
    let connections = Connections::default();
    let (feed, _inbox) = machine(&connections, "c1", "m1");
    assert_eq!(
        connections
            .resolve("m1")
            .map(|resolved| resolved.connect_id),
        Some("c1".into())
    );
    drop(feed);
    assert_eq!(connections.resolve("m1"), None);
    let (_, end) =
        settle(connections.dispatch("m1", bash("echo hi"), Duration::from_secs(1))).await;
    assert!(
        matches!(&end, Frame::Error(e) if e.contains("m1")),
        "{end:?}"
    );
}

#[tokio::test]
async fn a_connection_is_still_reachable_by_its_connect_id() {
    let connections = Connections::default();
    let (_feed, mut inbox) = machine(&connections, "c1", "m1");
    let _frames = connections.dispatch("c1", bash("echo hi"), Duration::from_secs(5));
    next_call(&mut inbox).await;
}

#[tokio::test]
async fn a_call_runs_the_tool_through_a_hosted_client() {
    let connections = Connections::default();
    let _host = host(&connections, "c1");
    let frames = connections.dispatch("c1", bash("echo hello"), Duration::from_secs(5));
    let (out, end) = settle(frames).await;
    assert!(out.contains("hello"));
    assert!(matches!(end, Frame::Done(_)), "{end:?}");
}

#[tokio::test]
async fn a_tool_the_machine_lacks_fails_by_name() {
    let mut call = bash("echo hi");
    call.tool = "list_agents".into();
    let (_, end) = settle(run(call, Duration::from_secs(5))).await;
    assert!(
        matches!(&end, Frame::Error(e) if e.contains("list_agents")),
        "{end:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn dropping_a_hosted_call_kills_the_child() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let command = format!("echo $$ > {}; exec sleep 60", pid_file.display());
    let connections = Connections::default();
    let _host = host(&connections, "c1");
    let mut frames = connections.dispatch("c1", bash(&command), Duration::from_secs(60));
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

#[tokio::test]
async fn a_link_gone_quiet_is_taken_down_and_served_no_calls() {
    let connections = Connections::default();
    let (feed, mut inbox) = machine(&connections, "c1", "the-mac");
    assert_eq!(connections.list().len(), 1);

    // The link goes quiet past every heartbeat: it is taken down wherever
    // its socket stands, and its feed ends with it.
    connections.sweep(Instant::now() + STALE_AFTER + Duration::from_secs(1));
    assert!(connections.list().is_empty(), "the stale link is gone");
    assert!(
        inbox.recv().await.is_none(),
        "the feed's inbox closed with the link"
    );

    let (_, mut frames) = settle(
        connections
            .dispatch("the-mac", bash("echo hi"), Duration::from_secs(60))
            .boxed(),
    )
    .await;
    assert!(
        matches!(frames, Frame::Error(ref text) if text.contains("not online")),
        "a swept machine answers offline, not with a wait: {frames:?}"
    );
    drop(feed);
}

#[tokio::test]
async fn a_heartbeat_keeps_a_quiet_link_alive() {
    let connections = Connections::default();
    let (_feed, _inbox) = machine(&connections, "c1", "the-mac");

    // One heartbeat's worth of quiet passes: the link stands.
    connections.sweep(Instant::now() + Duration::from_secs(30));
    assert_eq!(connections.list().len(), 1, "a quiet beat is not death");

    // The heartbeat lands: the word resets the clock, so a sweep a second
    // short of the whole window that followed it keeps the link.
    assert!(connections.ping("c1"));
    connections.sweep(Instant::now() + STALE_AFTER - Duration::from_secs(1));
    assert_eq!(connections.list().len(), 1, "the word renewed the link");

    // A ping nothing answers: no link of that connection stands.
    assert!(!connections.ping("c2"));
}

/// A call's whole budget, for a test that expects it to come back.
const BUDGET: Duration = Duration::from_secs(10);

#[tokio::test]
async fn the_daemon_serves_itself_as_one_machine_among_the_others() {
    // The server's own client holds a feed like a client process does, so a
    // call to the daemon's machine travels the road every other call
    // travels: no branch in dispatch, and the sweeper holds that feed to
    // the same heartbeat as the rest.
    let connections = Connections::default();
    let root = tempfile::tempdir().unwrap();
    let own = serve_own_client(
        &connections,
        "c-server",
        "linux-x86_64-own",
        &root.path().display().to_string(),
        &root.path().display().to_string(),
    );
    let listed = connections.list();
    let server = listed
        .iter()
        .find(|link| link.connect_id == "c-server")
        .expect("the server's own link is listed");
    assert_eq!(server.role, "server");
    assert_eq!(server.machine, "linux-x86_64-own");
    assert!(listed.iter().filter(|link| link.role == "client").count() == 0);

    // A call named by the machine runs here, in this process, through the
    // feed the daemon holds for itself.
    let (out, ended) =
        settle(connections.dispatch("linux-x86_64-own", bash("echo hi"), BUDGET)).await;
    assert!(out.contains("hi"), "{out:?} {ended:?}");
    assert!(matches!(ended, Frame::Done(_)), "{ended:?}");

    // And it is a link like the others: taken down when it goes quiet.
    connections.sweep(Instant::now() + STALE_AFTER + Duration::from_secs(1));
    assert!(connections.list().is_empty());
    drop(own);
}
