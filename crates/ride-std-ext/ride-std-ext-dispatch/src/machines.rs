//! The machines this instance can name — itself, and every peer the kernel
//! announced on `ride-kernel::machine::join` and has not taken back on
//! `ride-kernel::machine::leave` — and what is said of them: the `machine`
//! parameter every tool here takes, and the `machines` listing.

use crate::ride::kernel::sys;
use crate::ride::std_provider::types::{I18nLabel, ToolDisplayMeta, ToolDisplayStyle, ToolSpec};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

/// The input field that names where a call runs.
pub const TARGET_FIELD: &str = "machine";
/// Zenoh liveliness pattern announcing connected machines.
pub const LIVELINESS_PATTERN: &str = "host/kernel#machines/*";

pub fn decode_liveliness_channel(channel: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let seg = channel.strip_prefix("host/kernel#machines/")?;
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(seg)
        .ok()
}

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
    pub seq: u64,
}

impl Machine {
    /// The address a call names: `<machine-code>:<directory>`.
    pub fn url(&self) -> String {
        format!("{}:{}", self.identity.machine_code, self.identity.cwd)
    }
}

/// Where a resolved call runs: on this node directly, or over `#wire` to a
/// connected peer uid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Local,
    Remote(String),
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

/// `ride-kernel::machine::join`: `peer` arrived, saying `frame` of itself.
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

/// `ride-kernel::machine::leave`: `peer` is gone from the listing.
pub fn left(peer: &str) {
    let is_own = OWN_UID.lock().unwrap_or_else(|p| p.into_inner()).as_deref() == Some(peer);
    if !is_own {
        lock().remove(peer);
    }
}

/// The `machines` listing: one entry per active `(machine_code, cwd)`, preferring
/// `own()` or the newest connection when multiple links share the same directory.
pub fn list() -> Vec<Value> {
    let own_uid = OWN_UID.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let snapshot: Vec<Machine> = lock().values().cloned().collect();
    let mut deduped: HashMap<(String, String), Machine> = HashMap::new();
    for machine in snapshot {
        let key = (
            machine.identity.machine_code.clone(),
            machine.identity.cwd.clone(),
        );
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
                "os": machine.identity.os,
                "arch": machine.identity.arch,
            })
        })
        .collect()
}

/// Resolves a physical `machine_code` (and preferred `cwd`) to either this
/// node directly or the best active remote peer uid.
pub fn resolve(machine_code: &str, cwd: &str) -> Result<Route, String> {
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
        .max_by_key(|m| (m.identity.cwd == cwd, m.seq))
        .map(|m| Route::Remote(m.uid.clone()))
        .ok_or_else(|| format!("machine `{machine_code}` is not online"))
}

/// Reads `<machine-code>:<directory>` (also tolerating legacy
/// `<machine-code>@<connect-id>:<directory>`) as the physical machine code
/// and the directory it works in. Everything after the first `:` is the
/// directory, so a drive letter or a colon inside one is not a separator.
pub fn parse_machine_url(text: &str) -> Result<(String, String), String> {
    let text = text.trim();
    let (head, cwd) = text
        .split_once(':')
        .ok_or_else(|| format!("`{text}` names no directory: `<machine-code>:<directory>`"))?;
    let code = match head.split_once('@') {
        Some((code, connect)) => {
            if code.trim().is_empty() || connect.trim().is_empty() {
                return Err(format!(
                    "`{text}` names no machine: `<machine-code>:<directory>`"
                ));
            }
            code.trim()
        }
        None => {
            let trimmed = head.trim();
            if trimmed.is_empty() {
                return Err(format!(
                    "`{text}` names no machine: `<machine-code>:<directory>`"
                ));
            }
            trimmed
        }
    };
    if cwd.trim().is_empty() {
        return Err(format!("`{text}` names no directory after `:`"));
    }
    Ok((code.to_string(), cwd.to_string()))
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
            "description": "在哪里执行，写成一个机器 URL：`<machine-code>:<directory>`，\
                 例如 `mq7f3a:/home/user/work`。`machine-code` 是机器短码，\
                 `directory` 是执行的目录，两段都必填。可用的机器与目录由 `machines` 列出。"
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
            icon: Some("monitor".into()),
            label: Some("Machines".into()),
            label_i18n: Some(vec![I18nLabel {
                lang: "zh".into(),
                text: "执行机".into(),
            }]),
            running_label: Some("Listing machines".into()),
            running_label_i18n: Some(vec![I18nLabel {
                lang: "zh".into(),
                text: "正在列出执行机".into(),
            }]),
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
    fn a_machine_url_names_a_machine_code_and_a_directory() {
        let (code, cwd) = parse_machine_url(" mq7f3a:/home/user/work ").unwrap();
        assert_eq!(code, "mq7f3a");
        assert_eq!(cwd, "/home/user/work");
        let (legacy_code, legacy_cwd) = parse_machine_url("mq7f3a@a1b2:/home/user/work").unwrap();
        assert_eq!(legacy_code, "mq7f3a");
        assert_eq!(legacy_cwd, "/home/user/work");
    }

    #[test]
    fn a_machine_url_keeps_everything_after_the_first_colon_whole() {
        // A drive letter, and a colon inside the directory, are not separators.
        let (code, cwd) = parse_machine_url("code:C:\\work: odd").unwrap();
        assert_eq!(code, "code");
        assert_eq!(cwd, "C:\\work: odd");
        let (legacy_code, legacy_cwd) = parse_machine_url("code@conn:C:\\work: odd").unwrap();
        assert_eq!(legacy_code, "code");
        assert_eq!(legacy_cwd, "C:\\work: odd");
    }

    #[test]
    fn a_machine_url_with_a_part_missing_names_what_is_missing() {
        for (text, missing) in [
            ("code", "directory"),
            ("code:", "directory"),
            ("code@conn:", "directory"),
            (":/dir", "machine"),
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
                .contains("<machine-code>:<directory>")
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
    fn a_machine_is_listed_by_its_address_and_leaves_with_its_link() {
        joined(MINE, &identity("/where"));
        let listed = list();
        let mine: Vec<&Value> = listed
            .iter()
            .filter(|entry| entry["machine"] == json!("test-code:/where"))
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
                .all(|entry| entry["machine"] != json!("test-code:/where")),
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
                .all(|entry| entry["machine"] != json!("test-code:x")),
            "a frame missing a field names no machine"
        );
    }

    #[test]
    fn duplicate_links_for_same_machine_and_cwd_collapse_and_resolve_prefers_matching_cwd() {
        let old_uid = "dedup-code@oldconn";
        let new_uid = "dedup-code@newconn";
        let other_uid = "dedup-code@otherconn";
        let frame_a = serde_json::to_vec(&Identity {
            machine_code: "dedup-code".into(),
            cwd: "/dir-a".into(),
            os: "android".into(),
            arch: "aarch64".into(),
        })
        .unwrap();
        let frame_b = serde_json::to_vec(&Identity {
            machine_code: "dedup-code".into(),
            cwd: "/dir-b".into(),
            os: "android".into(),
            arch: "aarch64".into(),
        })
        .unwrap();

        joined(old_uid, &frame_a);
        joined(new_uid, &frame_a);
        joined(other_uid, &frame_b);

        let listed = list();
        let dir_a_count = listed
            .iter()
            .filter(|e| e["machine"] == json!("dedup-code:/dir-a"))
            .count();
        assert_eq!(dir_a_count, 1, "{listed:?}");
        assert!(
            listed
                .iter()
                .any(|e| e["machine"] == json!("dedup-code:/dir-b"))
        );

        assert_eq!(
            resolve("dedup-code", "/dir-a"),
            Ok(Route::Remote(new_uid.into()))
        );
        assert_eq!(
            resolve("dedup-code", "/dir-b"),
            Ok(Route::Remote(other_uid.into()))
        );

        left(old_uid);
        assert_eq!(
            resolve("dedup-code", "/dir-a"),
            Ok(Route::Remote(new_uid.into()))
        );

        left(new_uid);
        // Falls back to the remaining live connection on the same physical machine.
        assert_eq!(
            resolve("dedup-code", "/dir-a"),
            Ok(Route::Remote(other_uid.into()))
        );

        left(other_uid);
        assert_eq!(
            resolve("dedup-code", "/dir-a"),
            Err("machine `dedup-code` is not online".into())
        );
    }
}
