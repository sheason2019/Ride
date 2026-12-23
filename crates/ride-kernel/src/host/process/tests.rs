//! The `sys.bash` path end to end: a command runs, its output streams out
//! unframed, and a finished process ends its stream.

use super::*;
use super::{HostProcessEvent as ProcessEvent, HostSpawnRequest as SpawnRequest};

fn request(command: &str, args: &[&str]) -> SpawnRequest {
    SpawnRequest {
        command: command.into(),
        args: args.iter().map(|arg| arg.to_string()).collect(),
        env: std::collections::BTreeMap::new(),
        cwd: None,
    }
}

#[tokio::test]
async fn a_spawned_process_answers_on_its_stdin() {
    let mut stream = spawn_process(
        request("cat", &[]),
        Some(futures::stream::iter(vec!["ping".to_string()])),
    )
    .expect("cat spawns");
    let mut echoed = String::new();
    let mut exit = None;
    while let Some(event) = stream.next().await {
        match event.expect("no error") {
            ProcessEvent::Stdout(text) => echoed.push_str(&text),
            ProcessEvent::Exit(code) => exit = Some(code),
            _ => {}
        }
    }
    assert!(echoed.contains("ping"));
    assert_eq!(exit, Some(0));
}

#[tokio::test]
async fn streams_output_raw_without_framing() {
    let mut stream = spawn_process(
        request("sh", &["-c", "printf 'a\\r\\n\\r\\nb\\n'"]),
        None::<futures::stream::Empty<String>>,
    )
    .expect("sh spawns");
    let mut output = String::new();
    while let Some(event) = stream.next().await {
        if let Ok(ProcessEvent::Stdout(text)) = event {
            output.push_str(&text);
        }
    }
    assert_eq!(output, "a\r\n\r\nb\n");
}

#[tokio::test]
async fn a_finished_process_ends_its_stream() {
    let mut stream = spawn_process(
        request("printf", &["ok"]),
        None::<futures::stream::Empty<String>>,
    )
    .expect("shell spawns");
    let mut exit = None;
    while let Some(event) = stream.next().await {
        if let Ok(ProcessEvent::Exit(code)) = event {
            exit = Some(code);
        }
    }
    assert_eq!(exit, Some(0));
}

#[tokio::test]
async fn passes_env_map_to_spawned_process() {
    let mut req = request("sh", &["-c", "printf %s \"$RIDE_MAP_ENV\""]);
    req.env.insert("RIDE_MAP_ENV".into(), "from-wit-map".into());
    let mut stream =
        spawn_process(req, None::<futures::stream::Empty<String>>).expect("sh spawns with env");
    let mut output = String::new();
    while let Some(event) = stream.next().await {
        if let Ok(ProcessEvent::Stdout(text)) = event {
            output.push_str(&text);
        }
    }
    assert_eq!(output, "from-wit-map");
}
