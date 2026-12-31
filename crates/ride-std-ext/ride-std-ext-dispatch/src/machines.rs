//! The machines this instance can name — itself, and every peer whose
//! `ride-std-ext-dispatch` module declared `PRESENCE_CHANNEL` liveliness and
//! has not gone offline — and what is said of them: the `machine` parameter
//! every tool here takes, and the `machines` listing.

use crate::contract::{ToolDisplayMeta, ToolDisplayStyle, ToolSpec};
use crate::ride::kernel::sys;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

/// The input field that names where a call runs.
pub const TARGET_FIELD: &str = "machine";
/// Guest liveliness channel declared by each Peer instance of `ride-std-ext-dispatch`
/// that holds an active `machine_code`.
pub const PRESENCE_CHANNEL: &str = crate::contract::channels::DISPATCH_MACHINES_ONLINE;

/// What a machine says of itself: the frame of `machine::join`, and what
/// `sys::info` says of this one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub machine_code: String,
    pub home_dir: String,
    pub os: String,
    pub arch: String,
}

/// One machine: what it is, and the uid its link is known by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Machine {
    pub identity: Identity,
    pub uid: String,
    pub seq: u64,
}

impl Machine {
    /// The machine identifier: `<machine-code>`.
    pub fn url(&self) -> String {
        self.identity.machine_code.clone()
    }
}

/// Where a resolved call runs: on this node directly, or over `#wire` to a
/// connected peer uid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Local,
    Remote(String),
}

/// This machine, as `sys::info` knows it.
pub fn own() -> Machine {
    let info = sys::info();
    Machine {
        uid: format!("{}@{}", info.machine_code, info.connect_id),
        identity: Identity {
            machine_code: info.machine_code,
            home_dir: info.home_dir,
            os: info.os,
            arch: info.arch,
        },
        seq: 0,
    }
}

static NEXT_SEQ: AtomicU64 = AtomicU64::new(1);
static OWN_UID: LazyLock<Mutex<Option<String>>> = LazyLock::new(|| Mutex::new(None));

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
    if own.identity.machine_code.trim().is_empty() {
        return;
    }
    *OWN_UID.lock().unwrap_or_else(|p| p.into_inner()) = Some(own.uid.clone());
    lock().insert(own.uid.clone(), own);
}

/// A live peer replied to `wire::IDENTITY_CHANNEL` with `frame`.
pub fn joined(peer: &str, frame: &[u8]) {
    if let Ok(identity) = serde_json::from_slice::<Identity>(frame)
        && !identity.machine_code.trim().is_empty()
    {
        lock().insert(
            peer.to_string(),
            Machine {
                identity,
                uid: peer.to_string(),
                seq: NEXT_SEQ.fetch_add(1, Ordering::Relaxed),
            },
        );
    }
}

/// The peer's presence token dropped; remove it from the listing.
pub fn left(peer: &str) {
    let is_own = OWN_UID.lock().unwrap_or_else(|p| p.into_inner()).as_deref() == Some(peer);
    if !is_own {
        lock().remove(peer);
    }
}

/// The `machines` listing: one entry per active physical `machine_code`,
/// preferring `own()` or the newest connection when multiple links exist.
pub fn list() -> Vec<Value> {
    let own_uid = OWN_UID.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let snapshot: Vec<Machine> = lock().values().cloned().collect();
    let mut deduped: HashMap<String, Machine> = HashMap::new();
    for machine in snapshot {
        let key = machine.identity.machine_code.clone();
        let replace = match deduped.get(&key) {
            None => true,
            Some(prev) => {
                if own_uid.as_deref() == Some(machine.uid.as_str()) {
                    true
                } else if own_uid.as_deref() == Some(prev.uid.as_str()) {
                    false
                } else {
                    machine.seq >= prev.seq
                }
            }
        };
        if replace {
            deduped.insert(key, machine);
        }
    }
    let mut listed: Vec<Machine> = deduped.into_values().collect();
    listed.sort_by_key(Machine::url);
    listed
        .into_iter()
        .map(|machine| {
            json!({
                "machine": machine.url(),
                "home": machine.identity.home_dir,
                "os": machine.identity.os,
                "arch": machine.identity.arch,
            })
        })
        .collect()
}

/// Resolves a physical `machine_code` to either this node directly or the
/// newest active remote peer uid on that machine.
pub fn resolve(machine_code: &str) -> Result<Route, String> {
    let own_uid = OWN_UID.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let table = lock();
    if let Some(uid) = own_uid.as_deref()
        && table
            .get(uid)
            .is_some_and(|m| m.identity.machine_code == machine_code)
    {
        return Ok(Route::Local);
    }
    table
        .values()
        .filter(|m| m.identity.machine_code == machine_code)
        .max_by_key(|m| m.seq)
        .map(|m| Route::Remote(m.uid.clone()))
        .ok_or_else(|| format!("machine `{machine_code}` is not online"))
}

/// Reads `<machine-code>` or `<machine-code>:<directory>` as the physical
/// machine code and optional directory (when omitted, defaults to the target
/// machine's Ride home directory, typically `~/.ride`). Everything after the
/// first `:` is the directory, so a Windows drive letter or a colon inside a
/// path is not a separator.
pub fn parse_machine_url(text: &str) -> Result<(String, Option<String>), String> {
    let text = text.trim();
    let (head, dir) = match text.split_once(':') {
        Some((head, rest)) => {
            if rest.trim().is_empty() {
                return Err(format!("`{text}` names no directory after `:`"));
            }
            (head, Some(rest.to_string()))
        }
        None => (text, None),
    };
    let code = head.trim();
    if code.is_empty() || code.contains('@') {
        return Err(format!(
            "`{text}` names no machine: `<machine-code>` or `<machine-code>:<directory>`"
        ));
    }
    Ok((code.to_string(), dir))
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
    if !object.contains_key("properties") && object.get("type") == Some(&json!("object")) {
        object.insert("properties".into(), json!({}));
    }
    let Some(properties) = object.get_mut("properties").and_then(Value::as_object_mut) else {
        return schema.to_string();
    };
    properties.insert(
        TARGET_FIELD.into(),
        json!({
            "type": "string",
            "description": "在哪里执行，写 `<machine-code>`（默认在该机的 ~/.ride 目录执行）\
                 或 `<machine-code>:<directory>`（如 `mq7f3a:/home/user/work`）。\
                 可用的机器由 `machines` 列出。"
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
        description: "列出当前已连接的机器及其默认目录（~/.ride）。".into(),
        input_schema_json: r#"{"type":"object","properties":{},"additionalProperties":false}"#
            .into(),
        display: Some(ToolDisplayMeta {
            icon: Some("monitor".into()),
            label: Some("Machines".into()),
            label_i18n: Some(BTreeMap::from([("zh".into(), "执行机".into())])),
            running_label: Some("Listing machines".into()),
            running_label_i18n: Some(BTreeMap::from([("zh".into(), "正在列出执行机".into())])),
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
        .filter(|spec| crate::tool_types::CLAIMED.contains(&spec.name.as_str()))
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

    fn identity(home_dir: &str) -> Vec<u8> {
        serde_json::to_vec(&Identity {
            machine_code: "test-code".into(),
            home_dir: home_dir.into(),
            os: "linux".into(),
            arch: "x86_64".into(),
        })
        .unwrap()
    }

    #[test]
    fn a_machine_url_supports_bare_code_or_code_with_directory() {
        let (bare, dir) = parse_machine_url(" mq7f3a ").unwrap();
        assert_eq!(bare, "mq7f3a");
        assert_eq!(dir, None);

        let (code, cwd) = parse_machine_url(" mq7f3a:/home/user/work ").unwrap();
        assert_eq!(code, "mq7f3a");
        assert_eq!(cwd.as_deref(), Some("/home/user/work"));
    }

    #[test]
    fn a_machine_url_keeps_everything_after_the_first_colon_whole() {
        // A drive letter, and a colon inside the directory, are not separators.
        let (code, cwd) = parse_machine_url("code:C:\\work: odd").unwrap();
        assert_eq!(code, "code");
        assert_eq!(cwd.as_deref(), Some("C:\\work: odd"));
    }

    #[test]
    fn a_machine_url_with_invalid_parts_names_what_is_missing() {
        for (text, missing) in [
            ("code:", "directory"),
            ("", "machine"),
            (":/dir", "machine"),
            ("@conn:/dir", "machine"),
            ("code@conn:/dir", "machine"),
            ("code@conn", "machine"),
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
                .contains("<machine-code>")
        );
        assert_eq!(schema["required"], json!(["path", "machine"]));
        // A tool with nothing required of its own still requires the machine.
        let placed = place(r#"{"type":"object","properties":{}}"#);
        let schema: Value = serde_json::from_str(&placed).unwrap();
        assert_eq!(schema["required"], json!(["machine"]));
        // Zero-field object schemas without `properties` also receive `machine`.
        let placed = place(r#"{"type":"object","additionalProperties":false}"#);
        let schema: Value = serde_json::from_str(&placed).unwrap();
        assert_eq!(schema["properties"][TARGET_FIELD]["type"], "string");
        assert_eq!(schema["required"], json!(["machine"]));
    }

    #[test]
    fn a_schema_that_is_not_an_object_is_left_as_it_came() {
        for schema in ["not json", "\"string\"", "[]", "{\"properties\":\"none\"}"] {
            assert_eq!(place(schema), schema);
        }
    }

    #[test]
    fn a_machine_is_listed_by_its_code_and_leaves_with_its_link() {
        joined(MINE, &identity("/home/user/.ride"));
        let listed = list();
        let mine: Vec<&Value> = listed
            .iter()
            .filter(|entry| entry["machine"] == json!("test-code"))
            .collect();
        assert_eq!(mine.len(), 1, "{listed:?}");
        assert_eq!(mine[0]["home"], "/home/user/.ride");
        assert_eq!(mine[0]["os"], "linux");
        assert_eq!(mine[0]["arch"], "x86_64");
        let addresses: Vec<&str> = listed
            .iter()
            .filter_map(|entry| entry["machine"].as_str())
            .collect();
        let mut sorted = addresses.clone();
        sorted.sort_unstable();
        assert_eq!(addresses, sorted, "the listing is by code");
        left(MINE);
        assert!(
            list()
                .iter()
                .all(|entry| entry["machine"] != json!("test-code")),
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
                .all(|entry| entry["machine"] != json!("test-code")),
            "a frame missing a field names no machine"
        );
    }

    #[test]
    fn duplicate_links_for_same_machine_collapse_and_resolve_picks_newest() {
        let old_uid = "dedup-code@oldconn";
        let new_uid = "dedup-code@newconn";
        let frame = serde_json::to_vec(&Identity {
            machine_code: "dedup-code".into(),
            home_dir: "/home/u/.ride".into(),
            os: "android".into(),
            arch: "aarch64".into(),
        })
        .unwrap();

        joined(old_uid, &frame);
        joined(new_uid, &frame);

        let listed = list();
        let count = listed
            .iter()
            .filter(|e| e["machine"] == json!("dedup-code"))
            .count();
        assert_eq!(count, 1, "{listed:?}");

        assert_eq!(resolve("dedup-code"), Ok(Route::Remote(new_uid.into())));

        left(new_uid);
        // Falls back to the remaining live connection on the same physical machine.
        assert_eq!(resolve("dedup-code"), Ok(Route::Remote(old_uid.into())));

        left(old_uid);
        assert_eq!(
            resolve("dedup-code"),
            Err("machine `dedup-code` is not online".into())
        );
    }
}
