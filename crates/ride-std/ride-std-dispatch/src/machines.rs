//! The machines this instance can name — itself, and every peer the kernel
//! announced on `ride-kernel::machine::join` and has not taken back on
//! `ride-kernel::machine::leave` — and what is said of them: the `machine`
//! parameter every tool here takes, and the `machines` listing.

use crate::ride::kernel::sys;
use crate::ride::std_provider::types::{ToolDisplayMeta, ToolDisplayStyle, ToolSpec};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

/// The input field that names where a call runs.
pub const TARGET_FIELD: &str = "machine";
/// The kernel's built-in events about the machines linked to this hub.
pub const JOIN: &str = "ride-kernel::machine::join";
pub const LEAVE: &str = "ride-kernel::machine::leave";

/// What a machine says of itself: the frame of `machine::join`, and what
/// `sys::env` says of this one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub machine_code: String,
    pub cwd: String,
    pub os: String,
    pub arch: String,
}

/// One machine: what it is, and the uid its link is known by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Machine {
    pub identity: Identity,
    pub uid: String,
}

impl Machine {
    /// The address a call names: `<machine-code>@<connect-id>:<directory>`.
    pub fn url(&self) -> String {
        format!("{}:{}", self.uid, self.identity.cwd)
    }
}

/// This machine, as `sys::env` knows it.
pub fn own() -> Machine {
    let env = sys::env();
    Machine {
        uid: format!("{}@{}", env.machine_code, env.connect_id),
        identity: Identity {
            machine_code: env.machine_code,
            cwd: env.cwd,
            os: env.os,
            arch: env.arch,
        },
    }
}

static MACHINES: LazyLock<Mutex<HashMap<String, Machine>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn lock() -> std::sync::MutexGuard<'static, HashMap<String, Machine>> {
    MACHINES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `init`: this instance is a machine of its own — a call naming it never
/// leaves, so it is listed like any other.
pub fn init() {
    let own = own();
    lock().insert(own.uid.clone(), own);
}

/// `ride-kernel::machine::join`: `peer` arrived, saying `frame` of itself.
pub fn joined(peer: &str, frame: &[u8]) {
    if let Ok(identity) = serde_json::from_slice::<Identity>(frame) {
        lock().insert(
            peer.to_string(),
            Machine {
                identity,
                uid: peer.to_string(),
            },
        );
    }
}

/// `ride-kernel::machine::leave`: `peer` is gone from the listing.
pub fn left(peer: &str) {
    lock().remove(peer);
}

/// The `machines` listing: one entry per machine, by address.
pub fn list() -> Vec<Value> {
    let mut listed: Vec<Machine> = lock().values().cloned().collect();
    listed.sort_by_key(Machine::url);
    listed
        .into_iter()
        .map(|machine| {
            json!({
                "machine": machine.url(),
                "os": machine.identity.os,
                "arch": machine.identity.arch,
            })
        })
        .collect()
}

/// Reads `<machine-code>@<connect-id>:<directory>` as the machine to place a
/// call on and the directory it works in. Everything after the first `:` is
/// the directory, so a drive letter or a colon inside one is not a separator.
pub fn parse_machine_url(text: &str) -> Result<(String, String), String> {
    let text = text.trim();
    let (uid, cwd) = text.split_once(':').ok_or_else(|| {
        format!("`{text}` names no directory: `<machine-code>@<connect-id>:<directory>`")
    })?;
    let (code, connect) = uid.split_once('@').ok_or_else(|| {
        format!("`{text}` names no connection: `<machine-code>@<connect-id>:<directory>`")
    })?;
    if code.trim().is_empty() || connect.trim().is_empty() {
        return Err(format!(
            "`{text}` names no machine: `<machine-code>@<connect-id>:<directory>`"
        ));
    }
    if cwd.trim().is_empty() {
        return Err(format!("`{text}` names no directory after `:`"));
    }
    Ok((uid.to_string(), cwd.to_string()))
}

/// Adds the machine URL to a tool's input schema, as the field a call must
/// name. A tool here is a dispatch tool by this alone: the schema says where
/// it runs, and `execute` reads the answer off the call.
pub fn place(schema: &str) -> String {
    let Ok(mut schema) = serde_json::from_str::<Value>(schema) else {
        return schema.to_string();
    };
    let Some(object) = schema.as_object_mut() else {
        return schema.to_string();
    };
    let Some(properties) = object.get_mut("properties").and_then(Value::as_object_mut) else {
        return schema.to_string();
    };
    properties.insert(
        TARGET_FIELD.into(),
        json!({
            "type": "string",
            "description": "在哪里执行，写成一个机器 URL：`<machine-code>@<connect-id>:<directory>`，\
                 例如 `mq7f3a@a1b2:/home/user/work`。`machine-code` 是机器自己的短码，\
                 `connect-id` 指定那台机器上的哪个连接，`directory` 是执行的目录。三段都\
                 必填，缺一不可。可用的机器与目录由 `machines` 列出。"
        }),
    );
    let required = object
        .entry("required")
        .or_insert_with(|| Value::Array(Vec::new()));
    if let Some(required) = required.as_array_mut()
        && !required.iter().any(|field| field == TARGET_FIELD)
    {
        required.push(json!(TARGET_FIELD));
    }
    schema.to_string()
}

/// The `machines` tool: lists the machines, taking nothing.
pub fn machines_spec() -> ToolSpec {
    ToolSpec {
        name: "machines".into(),
        description: "列出当前已连接的机器及其目录。".into(),
        input_schema_json: r#"{"type":"object","properties":{},"additionalProperties":false}"#
            .into(),
        display: Some(ToolDisplayMeta {
            verb: Some("machines".into()),
            style: ToolDisplayStyle::Code,
            tail_preview: false,
            summary_key: None,
            location_key: None,
        }),
    }
}

/// The catalog, as the chain carried it: the six tools with the machine URL
/// placed in each, and `machines` beside them.
pub fn offered(specs: &mut [ToolSpec]) {
    for spec in specs
        .iter_mut()
        .filter(|spec| crate::CLAIMED.contains(&spec.name.as_str()))
    {
        spec.input_schema_json = place(&spec.input_schema_json);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The registry is one for the whole test binary, so a test names only
    /// the entries it added, by a uid of its own.
    const MINE: &str = "test-code@machines-tests";

    fn identity(cwd: &str) -> Vec<u8> {
        serde_json::to_vec(&Identity {
            machine_code: "test-code".into(),
            cwd: cwd.into(),
            os: "linux".into(),
            arch: "x86_64".into(),
        })
        .unwrap()
    }

    #[test]
    fn a_machine_url_names_a_link_and_a_directory() {
        let (uid, cwd) = parse_machine_url(" mq7f3a@a1b2:/home/user/work ").unwrap();
        assert_eq!(uid, "mq7f3a@a1b2");
        assert_eq!(cwd, "/home/user/work");
    }

    #[test]
    fn a_machine_url_keeps_everything_after_the_first_colon_whole() {
        // A drive letter, and a colon inside the directory, are not separators.
        let (uid, cwd) = parse_machine_url("code@conn:C:\\work: odd").unwrap();
        assert_eq!(uid, "code@conn");
        assert_eq!(cwd, "C:\\work: odd");
    }

    #[test]
    fn a_machine_url_with_a_part_missing_names_what_is_missing() {
        for (text, missing) in [
            ("code@conn", "directory"),
            ("code@conn:", "directory"),
            ("code:/dir", "connection"),
            ("@conn:/dir", "machine"),
            ("code@:/dir", "machine"),
        ] {
            let err = parse_machine_url(text).unwrap_err();
            assert!(err.contains(missing), "{text}: {err}");
        }
    }

    #[test]
    fn the_machine_url_is_placed_as_a_field_a_call_must_name() {
        let placed = place(
            r#"{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}"#,
        );
        let schema: Value = serde_json::from_str(&placed).unwrap();
        assert_eq!(schema["properties"]["path"]["type"], "string");
        assert_eq!(schema["properties"][TARGET_FIELD]["type"], "string");
        assert!(
            schema["properties"][TARGET_FIELD]["description"]
                .as_str()
                .unwrap()
                .contains("<machine-code>@<connect-id>:<directory>")
        );
        assert_eq!(schema["required"], json!(["path", "machine"]));
        // A tool with nothing required of its own still requires the machine.
        let placed = place(r#"{"type":"object","properties":{}}"#);
        let schema: Value = serde_json::from_str(&placed).unwrap();
        assert_eq!(schema["required"], json!(["machine"]));
    }

    #[test]
    fn a_schema_that_is_not_an_object_is_left_as_it_came() {
        for schema in ["not json", "\"string\"", "[]", "{\"properties\":\"none\"}"] {
            assert_eq!(place(schema), schema);
        }
    }

    #[test]
    fn a_machine_is_listed_by_its_address_and_leaves_with_its_link() {
        joined(MINE, &identity("/where"));
        let listed = list();
        let mine: Vec<&Value> = listed
            .iter()
            .filter(|entry| entry["machine"] == json!(format!("{MINE}:/where")))
            .collect();
        assert_eq!(mine.len(), 1, "{listed:?}");
        assert_eq!(mine[0]["os"], "linux");
        assert_eq!(mine[0]["arch"], "x86_64");
        let addresses: Vec<&str> = listed
            .iter()
            .filter_map(|entry| entry["machine"].as_str())
            .collect();
        let mut sorted = addresses.clone();
        sorted.sort_unstable();
        assert_eq!(addresses, sorted, "the listing is by address");
        left(MINE);
        assert!(
            list()
                .iter()
                .all(|entry| entry["machine"] != json!(format!("{MINE}:/where"))),
            "the machine left with its link"
        );
    }

    #[test]
    fn a_join_frame_that_is_not_an_identity_adds_no_machine() {
        joined(MINE, b"{not json");
        joined(MINE, br#"{"machine_code":"test-code"}"#);
        assert!(
            list()
                .iter()
                .all(|entry| entry["machine"] != json!(format!("{MINE}:x"))),
            "a frame missing a field names no machine"
        );
    }
}
