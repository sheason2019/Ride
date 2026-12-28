//! Built-in kernel and host authority channel policies.
//!
//! All reserved namespaces (`kernel/**`, `tauri/**`, `ratatui/**`, `host/**`)
//! are owned exclusively by the host runtime; guest modules can never claim
//! authority over them.

use std::sync::OnceLock;

use serde_json::{Map, json};

use super::{ChannelLocality, DefaultPermission, OperationMode, PayloadValidator, SchemaCompiler};
use crate::foundation::{
    KERNEL_CONFIG_CHANGED_CHANNEL, KERNEL_CONFIG_PREFIX, KERNEL_CONFIG_RELOAD_CHANNEL,
    KERNEL_EXT_LICENSES_CHANNEL, KERNEL_FLUSH_CHANNEL, KERNEL_MODULES_CHANNEL,
    KERNEL_MODULES_INSTALL_CHANNEL, KERNEL_ORIGIN, KERNEL_PERMISSIONS_CHANNEL,
    KERNEL_PERMISSIONS_PENDING_CHANNEL, KERNEL_STATE_CHANGED_CHANNEL, KERNEL_STATE_READ_CHANNEL,
    KERNEL_STATE_WRITE_PREFIX, LINK_UP_CHANNEL, VIRTUAL_CLIPBOARD_READ, VIRTUAL_CLIPBOARD_WRITE,
    VIRTUAL_HOST_ENV, VIRTUAL_HOST_EXEC, VIRTUAL_HOST_FS,
};
use crate::identity::channel_pattern_matches;
use crate::shared_config::is_reserved_section;

pub const RESERVED_HOST_NAMESPACES: &[&str] = &["kernel", "tauri", "ratatui", "host"];

/// Policy metadata for one built-in kernel/host channel.
#[derive(Debug, Clone)]
pub struct BuiltinChannelRule {
    pub pattern: String,
    pub mode: OperationMode,
    pub locality: ChannelLocality,
    pub default_permission: DefaultPermission,
    pub allow_list: Vec<String>,
    pub description: String,
    pub reply_validator: PayloadValidator,
}

impl BuiltinChannelRule {
    fn new(
        pattern: impl Into<String>,
        mode: OperationMode,
        locality: ChannelLocality,
        default_permission: DefaultPermission,
        allow_list: Vec<String>,
        description: impl Into<String>,
    ) -> Self {
        Self {
            pattern: pattern.into(),
            mode,
            locality,
            default_permission,
            allow_list,
            description: description.into(),
            reply_validator: PayloadValidator::Any,
        }
    }

    fn with_reply_validator(mut self, reply_validator: PayloadValidator) -> Self {
        self.reply_validator = reply_validator;
        self
    }
}

fn kernel_licenses_reply_validator() -> PayloadValidator {
    static VALIDATOR: OnceLock<PayloadValidator> = OnceLock::new();
    VALIDATOR
        .get_or_init(|| {
            let schema = json!({
                "type": "object",
                "required": ["dependencies"],
                "properties": {
                    "dependencies": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["name", "license"],
                            "properties": {
                                "name": { "type": "string", "minLength": 1 },
                                "version": { "type": ["string", "null"] },
                                "license": { "type": "string", "minLength": 1 },
                                "ecosystem": { "type": ["string", "null"] },
                                "repository": { "type": ["string", "null"] },
                                "authors": { "type": ["string", "null"] },
                                "notice": { "type": ["string", "null"] }
                            }
                        }
                    }
                }
            });
            let empty_schemas = Map::new();
            let mut compiler =
                SchemaCompiler::new(&empty_schemas).expect("empty schema table compiles");
            let root = compiler
                .compile_payload(&schema, KERNEL_EXT_LICENSES_CHANNEL)
                .expect("kernel/ext/licenses reply schema compiles");
            let (nodes, names) = compiler.finish();
            PayloadValidator::Json {
                root,
                nodes,
                names,
                max_bytes: None,
            }
        })
        .clone()
}

pub fn is_reserved_namespace(channel_or_pattern: &str) -> bool {
    let ns = channel_or_pattern
        .split('/')
        .next()
        .unwrap_or(channel_or_pattern);
    RESERVED_HOST_NAMESPACES.contains(&ns)
}

pub fn is_local_only_builtin(channel: &str) -> bool {
    matches!(
        channel,
        KERNEL_FLUSH_CHANNEL
            | KERNEL_STATE_READ_CHANNEL
            | KERNEL_STATE_CHANGED_CHANNEL
            | KERNEL_CONFIG_CHANGED_CHANNEL
            | LINK_UP_CHANNEL
    ) || channel.starts_with("kernel/state/")
}

pub fn builtin_kernel_rules() -> Vec<BuiltinChannelRule> {
    let std_chat = "ghcr.io/sheason2019/ride-std-chat".to_string();
    let std_provider = "ghcr.io/sheason2019/ride-std-provider".to_string();
    vec![
        BuiltinChannelRule::new(
            VIRTUAL_HOST_FS,
            OperationMode::Virtual,
            ChannelLocality::Local,
            DefaultPermission::Approve,
            Vec::new(),
            "Read and write the host filesystem (mounted at /host)",
        ),
        BuiltinChannelRule::new(
            VIRTUAL_HOST_EXEC,
            OperationMode::Virtual,
            ChannelLocality::Local,
            DefaultPermission::Approve,
            Vec::new(),
            "Run host processes (process.spawn)",
        ),
        BuiltinChannelRule::new(
            VIRTUAL_HOST_ENV,
            OperationMode::Virtual,
            ChannelLocality::Local,
            DefaultPermission::Approve,
            Vec::new(),
            "Read host environment variables and working directory",
        ),
        BuiltinChannelRule::new(
            VIRTUAL_CLIPBOARD_READ,
            OperationMode::Virtual,
            ChannelLocality::Local,
            DefaultPermission::Approve,
            vec![std_chat.clone()],
            "Read text or images from the system clipboard",
        ),
        BuiltinChannelRule::new(
            VIRTUAL_CLIPBOARD_WRITE,
            OperationMode::Virtual,
            ChannelLocality::Local,
            DefaultPermission::Approve,
            vec![std_chat.clone()],
            "Write text to the system clipboard",
        ),
        BuiltinChannelRule::new(
            KERNEL_CONFIG_RELOAD_CHANNEL,
            OperationMode::Request,
            ChannelLocality::Central,
            DefaultPermission::Approve,
            vec![std_chat.clone(), std_provider.clone()],
            "Reload shared central configuration from disk",
        ),
        BuiltinChannelRule::new(
            KERNEL_CONFIG_CHANGED_CHANNEL,
            OperationMode::Publish,
            ChannelLocality::Local,
            DefaultPermission::Allow,
            Vec::new(),
            "Shared configuration section change notification",
        ),
        BuiltinChannelRule::new(
            format!("{KERNEL_CONFIG_PREFIX}/providers"),
            OperationMode::Request,
            ChannelLocality::Central,
            DefaultPermission::Approve,
            vec![std_provider],
            "Read and update shared config section `providers`",
        ),
        BuiltinChannelRule::new(
            format!("{KERNEL_CONFIG_PREFIX}/*"),
            OperationMode::Request,
            ChannelLocality::Central,
            DefaultPermission::Approve,
            Vec::new(),
            "Read and update a shared configuration section",
        ),
        BuiltinChannelRule::new(
            KERNEL_STATE_READ_CHANNEL,
            OperationMode::Request,
            ChannelLocality::Local,
            DefaultPermission::Allow,
            Vec::new(),
            "Read peer shared application state",
        ),
        BuiltinChannelRule::new(
            format!("{KERNEL_STATE_WRITE_PREFIX}/ride-std.active-agent"),
            OperationMode::Request,
            ChannelLocality::Local,
            DefaultPermission::Approve,
            vec![std_chat],
            "Write peer shared state key `ride-std.active-agent`",
        ),
        BuiltinChannelRule::new(
            format!("{KERNEL_STATE_WRITE_PREFIX}/*"),
            OperationMode::Request,
            ChannelLocality::Local,
            DefaultPermission::Approve,
            Vec::new(),
            "Write peer shared application state key",
        ),
        BuiltinChannelRule::new(
            KERNEL_STATE_CHANGED_CHANNEL,
            OperationMode::Publish,
            ChannelLocality::Local,
            DefaultPermission::Allow,
            Vec::new(),
            "Peer shared application state change notification",
        ),
        BuiltinChannelRule::new(
            KERNEL_FLUSH_CHANNEL,
            OperationMode::Publish,
            ChannelLocality::Local,
            DefaultPermission::Allow,
            Vec::new(),
            "Flush module pending writes before shutdown",
        ),
        BuiltinChannelRule::new(
            LINK_UP_CHANNEL,
            OperationMode::Publish,
            ChannelLocality::Local,
            DefaultPermission::Allow,
            Vec::new(),
            "Local notification when central link becomes connected",
        ),
        BuiltinChannelRule::new(
            KERNEL_MODULES_CHANNEL,
            OperationMode::Request,
            ChannelLocality::Central,
            DefaultPermission::Approve,
            Vec::new(),
            "Approval-gated module management RPC",
        ),
        BuiltinChannelRule::new(
            KERNEL_MODULES_INSTALL_CHANNEL,
            OperationMode::Request,
            ChannelLocality::Central,
            DefaultPermission::Approve,
            Vec::new(),
            "Approval-gated module installation RPC",
        ),
        BuiltinChannelRule::new(
            KERNEL_PERMISSIONS_CHANNEL,
            OperationMode::Request,
            ChannelLocality::Central,
            DefaultPermission::Reject,
            Vec::new(),
            "Host-only permission approval control RPC",
        ),
        BuiltinChannelRule::new(
            KERNEL_PERMISSIONS_PENDING_CHANNEL,
            OperationMode::Publish,
            ChannelLocality::Any,
            DefaultPermission::Reject,
            Vec::new(),
            "Host-only pending approval broadcast",
        ),
        BuiltinChannelRule::new(
            KERNEL_EXT_LICENSES_CHANNEL,
            OperationMode::Gather,
            ChannelLocality::Any,
            DefaultPermission::Allow,
            Vec::new(),
            "Gather third-party open-source license declarations from modules",
        )
        .with_reply_validator(kernel_licenses_reply_validator()),
        BuiltinChannelRule::new(
            "tauri/ext/entries",
            OperationMode::Gather,
            ChannelLocality::Any,
            DefaultPermission::Allow,
            Vec::new(),
            "Gather top-level Tauri shell entry descriptors",
        ),
    ]
}

/// Looks up the most specific built-in kernel/host rule for `channel`.
/// Reserved `kernel/config/<reserved>` sections are always hard-rejected.
pub fn lookup_builtin_rule(channel: &str) -> Option<BuiltinChannelRule> {
    if let Some(section) = channel.strip_prefix("kernel/config/")
        && section != "reload"
        && section != "changed"
        && is_reserved_section(section)
    {
        return Some(BuiltinChannelRule::new(
            channel,
            OperationMode::Request,
            ChannelLocality::Central,
            DefaultPermission::Reject,
            Vec::new(),
            format!("Config section `{section}` is reserved for the kernel host"),
        ));
    }
    let rules = builtin_kernel_rules();
    let mut best: Option<BuiltinChannelRule> = None;
    for rule in rules {
        if !channel_pattern_matches(&rule.pattern, channel) {
            continue;
        }
        match &best {
            None => best = Some(rule),
            Some(prev) => {
                if crate::identity::pattern_specificity_key(&rule.pattern)
                    < crate::identity::pattern_specificity_key(&prev.pattern)
                {
                    best = Some(rule);
                }
            }
        }
    }
    best
}

pub fn builtin_provider_name() -> &'static str {
    KERNEL_ORIGIN
}
