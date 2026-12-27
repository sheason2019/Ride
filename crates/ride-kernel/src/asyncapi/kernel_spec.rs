//! Built-in kernel and host authority channel policies.
//!
//! All reserved namespaces (`kernel/**`, `tauri/**`, `ratatui/**`, `host/**`)
//! are owned exclusively by the host runtime; guest modules can never claim
//! authority over them.

use super::{ChannelLocality, DefaultPermission, OperationMode};
use crate::foundation::{
    KERNEL_CONFIG_CHANGED_CHANNEL, KERNEL_CONFIG_PREFIX, KERNEL_CONFIG_RELOAD_CHANNEL,
    KERNEL_FLUSH_CHANNEL, KERNEL_MODULES_CHANNEL, KERNEL_MODULES_INSTALL_CHANNEL, KERNEL_ORIGIN,
    KERNEL_PERMISSIONS_CHANNEL, KERNEL_PERMISSIONS_PENDING_CHANNEL, KERNEL_STATE_CHANGED_CHANNEL,
    KERNEL_STATE_READ_CHANNEL, KERNEL_STATE_WRITE_PREFIX, LINK_UP_CHANNEL, VIRTUAL_CLIPBOARD_READ,
    VIRTUAL_CLIPBOARD_WRITE, VIRTUAL_HOST_ENV, VIRTUAL_HOST_EXEC, VIRTUAL_HOST_FS,
};
use crate::identity::channel_pattern_matches;
use crate::shared_config::is_reserved_section;

pub const RESERVED_HOST_NAMESPACES: &[&str] = &["kernel", "tauri", "ratatui", "host"];

/// Policy metadata for one built-in kernel/host channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltinChannelRule {
    pub pattern: String,
    pub mode: OperationMode,
    pub locality: ChannelLocality,
    pub default_permission: DefaultPermission,
    pub allow_list: Vec<String>,
    pub description: String,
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
        BuiltinChannelRule {
            pattern: VIRTUAL_HOST_FS.to_string(),
            mode: OperationMode::Virtual,
            locality: ChannelLocality::Local,
            default_permission: DefaultPermission::Approve,
            allow_list: Vec::new(),
            description: "Read and write the host filesystem (mounted at /host)".to_string(),
        },
        BuiltinChannelRule {
            pattern: VIRTUAL_HOST_EXEC.to_string(),
            mode: OperationMode::Virtual,
            locality: ChannelLocality::Local,
            default_permission: DefaultPermission::Approve,
            allow_list: Vec::new(),
            description: "Run host processes (process.spawn)".to_string(),
        },
        BuiltinChannelRule {
            pattern: VIRTUAL_HOST_ENV.to_string(),
            mode: OperationMode::Virtual,
            locality: ChannelLocality::Local,
            default_permission: DefaultPermission::Approve,
            allow_list: Vec::new(),
            description: "Read host environment variables and working directory".to_string(),
        },
        BuiltinChannelRule {
            pattern: VIRTUAL_CLIPBOARD_READ.to_string(),
            mode: OperationMode::Virtual,
            locality: ChannelLocality::Local,
            default_permission: DefaultPermission::Approve,
            allow_list: vec![std_chat.clone()],
            description: "Read text or images from the system clipboard".to_string(),
        },
        BuiltinChannelRule {
            pattern: VIRTUAL_CLIPBOARD_WRITE.to_string(),
            mode: OperationMode::Virtual,
            locality: ChannelLocality::Local,
            default_permission: DefaultPermission::Approve,
            allow_list: vec![std_chat.clone()],
            description: "Write text to the system clipboard".to_string(),
        },
        BuiltinChannelRule {
            pattern: KERNEL_CONFIG_RELOAD_CHANNEL.to_string(),
            mode: OperationMode::Request,
            locality: ChannelLocality::Central,
            default_permission: DefaultPermission::Approve,
            allow_list: vec![std_chat.clone(), std_provider.clone()],
            description: "Reload shared central configuration from disk".to_string(),
        },
        BuiltinChannelRule {
            pattern: KERNEL_CONFIG_CHANGED_CHANNEL.to_string(),
            mode: OperationMode::Publish,
            locality: ChannelLocality::Local,
            default_permission: DefaultPermission::Allow,
            allow_list: Vec::new(),
            description: "Shared configuration section change notification".to_string(),
        },
        BuiltinChannelRule {
            pattern: format!("{KERNEL_CONFIG_PREFIX}/providers"),
            mode: OperationMode::Request,
            locality: ChannelLocality::Central,
            default_permission: DefaultPermission::Approve,
            allow_list: vec![std_provider],
            description: "Read and update shared config section `providers`".to_string(),
        },
        BuiltinChannelRule {
            pattern: format!("{KERNEL_CONFIG_PREFIX}/*"),
            mode: OperationMode::Request,
            locality: ChannelLocality::Central,
            default_permission: DefaultPermission::Approve,
            allow_list: Vec::new(),
            description: "Read and update a shared configuration section".to_string(),
        },
        BuiltinChannelRule {
            pattern: KERNEL_STATE_READ_CHANNEL.to_string(),
            mode: OperationMode::Request,
            locality: ChannelLocality::Local,
            default_permission: DefaultPermission::Allow,
            allow_list: Vec::new(),
            description: "Read peer shared application state".to_string(),
        },
        BuiltinChannelRule {
            pattern: format!("{KERNEL_STATE_WRITE_PREFIX}/ride-std.active-agent"),
            mode: OperationMode::Request,
            locality: ChannelLocality::Local,
            default_permission: DefaultPermission::Approve,
            allow_list: vec![std_chat],
            description: "Write peer shared state key `ride-std.active-agent`".to_string(),
        },
        BuiltinChannelRule {
            pattern: format!("{KERNEL_STATE_WRITE_PREFIX}/*"),
            mode: OperationMode::Request,
            locality: ChannelLocality::Local,
            default_permission: DefaultPermission::Approve,
            allow_list: Vec::new(),
            description: "Write peer shared application state key".to_string(),
        },
        BuiltinChannelRule {
            pattern: KERNEL_STATE_CHANGED_CHANNEL.to_string(),
            mode: OperationMode::Publish,
            locality: ChannelLocality::Local,
            default_permission: DefaultPermission::Allow,
            allow_list: Vec::new(),
            description: "Peer shared application state change notification".to_string(),
        },
        BuiltinChannelRule {
            pattern: KERNEL_FLUSH_CHANNEL.to_string(),
            mode: OperationMode::Publish,
            locality: ChannelLocality::Local,
            default_permission: DefaultPermission::Allow,
            allow_list: Vec::new(),
            description: "Flush module pending writes before shutdown".to_string(),
        },
        BuiltinChannelRule {
            pattern: LINK_UP_CHANNEL.to_string(),
            mode: OperationMode::Publish,
            locality: ChannelLocality::Local,
            default_permission: DefaultPermission::Allow,
            allow_list: Vec::new(),
            description: "Local notification when central link becomes connected".to_string(),
        },
        BuiltinChannelRule {
            pattern: KERNEL_MODULES_CHANNEL.to_string(),
            mode: OperationMode::Request,
            locality: ChannelLocality::Central,
            default_permission: DefaultPermission::Approve,
            allow_list: Vec::new(),
            description: "Approval-gated module management RPC".to_string(),
        },
        BuiltinChannelRule {
            pattern: KERNEL_MODULES_INSTALL_CHANNEL.to_string(),
            mode: OperationMode::Request,
            locality: ChannelLocality::Central,
            default_permission: DefaultPermission::Approve,
            allow_list: Vec::new(),
            description: "Approval-gated module installation RPC".to_string(),
        },
        BuiltinChannelRule {
            pattern: KERNEL_PERMISSIONS_CHANNEL.to_string(),
            mode: OperationMode::Request,
            locality: ChannelLocality::Central,
            default_permission: DefaultPermission::Reject,
            allow_list: Vec::new(),
            description: "Host-only permission approval control RPC".to_string(),
        },
        BuiltinChannelRule {
            pattern: KERNEL_PERMISSIONS_PENDING_CHANNEL.to_string(),
            mode: OperationMode::Publish,
            locality: ChannelLocality::Any,
            default_permission: DefaultPermission::Reject,
            allow_list: Vec::new(),
            description: "Host-only pending approval broadcast".to_string(),
        },
        BuiltinChannelRule {
            pattern: "tauri/ext/entries".to_string(),
            mode: OperationMode::Gather,
            locality: ChannelLocality::Any,
            default_permission: DefaultPermission::Allow,
            allow_list: Vec::new(),
            description: "Gather top-level Tauri shell entry descriptors".to_string(),
        },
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
        return Some(BuiltinChannelRule {
            pattern: channel.to_string(),
            mode: OperationMode::Request,
            locality: ChannelLocality::Central,
            default_permission: DefaultPermission::Reject,
            allow_list: Vec::new(),
            description: format!("Config section `{section}` is reserved for the kernel host"),
        });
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
