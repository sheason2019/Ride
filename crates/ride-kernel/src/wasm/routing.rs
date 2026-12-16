//! Step selection for `call`, `gather`, and `publish` by URI specificity
//! (wildcard middleware before exact handlers) and listener-declared visibility.

use std::sync::Arc;

use crate::bundle::{channel_pattern_matches, is_wildcard_channel};

use super::bus::RoutingTable;
use super::manifest::{ChannelApproval, ChannelVisibility, ListenSpec};
use super::network::ModuleStep;
use super::topology::{ModuleKey, ResolvedChannel};
use super::{Bus, BusModule};

#[derive(Clone)]
pub(crate) struct BoundStep {
    pub(crate) key: ModuleKey,
    pub(crate) module: Arc<dyn BusModule>,
    pub(crate) subscription: String,
}

struct DrainingCandidate {
    exact: bool,
    len: usize,
    priority: i32,
    key: ModuleKey,
    module: Arc<dyn BusModule>,
    subscription: String,
}

fn matched_routes<'a>(
    table: &'a RoutingTable,
    channel: &str,
) -> Vec<(&'a String, &'a ResolvedChannel)> {
    let mut matched: Vec<(&String, &ResolvedChannel)> = table
        .resolved
        .iter()
        .filter(|(pat, _)| channel_pattern_matches(pat, channel))
        .collect();
    // Wildcards (outermost/shortest first) before exact pattern (innermost).
    matched.sort_by(|(pa, _), (pb, _)| {
        is_wildcard_channel(pb)
            .cmp(&is_wildcard_channel(pa))
            .then_with(|| pa.len().cmp(&pb.len()))
            .then_with(|| pa.cmp(pb))
    });
    matched
}

fn check_visibility(
    caller: &ModuleKey,
    caller_owns: bool,
    listener_key: &ModuleKey,
    spec: &ListenSpec,
    channel: &str,
    approved: &[ChannelApproval],
) -> Result<(), String> {
    if caller_owns || caller == listener_key {
        return Ok(());
    }
    match spec.visibility {
        ChannelVisibility::Public => Ok(()),
        ChannelVisibility::Protect => {
            if approved.iter().any(|a| a.matches(channel)) {
                Ok(())
            } else {
                Err(format!(
                    "module `{caller}` requires user approval to access protected channel `{channel}`"
                ))
            }
        }
        ChannelVisibility::Private => Err(format!(
            "channel `{channel}` is private to `{listener_key}`"
        )),
    }
}

impl Bus {
    fn caller_access(&self, caller: &ModuleKey, channel: &str) -> (Vec<ChannelApproval>, bool) {
        if caller.is_host() {
            return (Vec::new(), true);
        }
        let origin = crate::bundle::channel_origin(channel);
        let table = self.table.read().expect("orchestrator lock");
        let entry = table.modules.iter().find(|e| &e.key == caller);
        let approved = entry
            .map(|e| e.module.approved_channels())
            .unwrap_or_default();
        let owns = origin.is_some_and(|orig| {
            caller.0 == orig || entry.is_some_and(|e| e.manifest.owns_channel_origin(orig))
        });
        (approved, owns)
    }

    pub(crate) fn call_steps(
        &self,
        channel: &str,
        caller: &ModuleKey,
        allow_draining: bool,
        target: Option<&ModuleKey>,
    ) -> Result<Vec<ModuleStep>, String> {
        let (approved, caller_owns) = self.caller_access(caller, channel);
        let mut matched_target = false;
        let mut steps: Vec<ModuleStep> = Vec::new();
        {
            let table = self.table.read().expect("orchestrator lock");
            for (pattern, route) in matched_routes(&table, channel) {
                let is_wild = is_wildcard_channel(pattern);
                for sub in &route.ordered {
                    if !is_wild && target.is_some_and(|t| t != &sub.key) {
                        continue;
                    }
                    let Some(entry) = table.modules.iter().find(|e| e.key == sub.key) else {
                        continue;
                    };
                    if !entry.module.is_subscribed(pattern) {
                        continue;
                    }
                    check_visibility(caller, caller_owns, &sub.key, &sub.spec, channel, &approved)?;
                    if !is_wild && target.is_some_and(|t| t == &sub.key) {
                        matched_target = true;
                    }
                    steps.push(ModuleStep {
                        module: Arc::clone(&entry.module),
                        subscription: pattern.clone(),
                    });
                }
            }
        }

        if allow_draining {
            let mut draining_steps: Vec<DrainingCandidate> = Vec::new();
            let draining = self
                .draining
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for module in draining.iter() {
                let manifest = super::bus::effective_manifest(module.as_ref());
                let key = ModuleKey::new(&manifest.id);
                for spec in &manifest.listens {
                    if !channel_pattern_matches(&spec.channel, channel) {
                        continue;
                    }
                    if !module.is_subscribed(&spec.channel) {
                        continue;
                    }
                    let is_wild = is_wildcard_channel(&spec.channel);
                    if !is_wild && target.is_some_and(|t| t != &key) {
                        continue;
                    }
                    check_visibility(caller, caller_owns, &key, spec, channel, &approved)?;
                    if !is_wild && target.is_some_and(|t| t == &key) {
                        matched_target = true;
                    }
                    draining_steps.push(DrainingCandidate {
                        exact: !is_wild,
                        len: spec.channel.len(),
                        priority: spec.priority,
                        key: key.clone(),
                        module: Arc::clone(module),
                        subscription: spec.channel.clone(),
                    });
                }
            }
            draining_steps.sort_by(|a, b| {
                a.exact
                    .cmp(&b.exact)
                    .then(a.len.cmp(&b.len))
                    .then(a.priority.cmp(&b.priority))
                    .then(a.key.cmp(&b.key))
            });
            steps.extend(draining_steps.into_iter().map(|c| ModuleStep {
                module: c.module,
                subscription: c.subscription,
            }));
        }

        if target.is_some() && !matched_target {
            return Ok(Vec::new());
        }

        Ok(steps)
    }

    pub(crate) fn gather_steps(
        &self,
        channel: &str,
        caller: &ModuleKey,
    ) -> Result<GatherSteps, String> {
        let (approved, caller_owns) = self.caller_access(caller, channel);
        let table = self.table.read().expect("orchestrator lock");
        let mut wrappers = Vec::new();
        let mut contributors = Vec::new();
        for (pattern, route) in matched_routes(&table, channel) {
            let is_wild = is_wildcard_channel(pattern);
            for sub in &route.ordered {
                let Some(entry) = table.modules.iter().find(|e| e.key == sub.key) else {
                    continue;
                };
                if !entry.module.is_subscribed(pattern) {
                    continue;
                }
                check_visibility(caller, caller_owns, &sub.key, &sub.spec, channel, &approved)?;
                if is_wild {
                    wrappers.push(ModuleStep {
                        module: Arc::clone(&entry.module),
                        subscription: pattern.clone(),
                    });
                } else {
                    contributors.push(BoundStep {
                        key: sub.key.clone(),
                        module: Arc::clone(&entry.module),
                        subscription: pattern.clone(),
                    });
                }
            }
        }
        Ok(GatherSteps {
            wrappers,
            contributors,
        })
    }

    pub(crate) fn publish_steps(
        &self,
        channel: &str,
        caller: &ModuleKey,
    ) -> Result<Vec<BoundStep>, String> {
        let (approved, caller_owns) = self.caller_access(caller, channel);
        let mut allowed = Vec::new();
        let mut denied_err: Option<String> = None;

        {
            let table = self.table.read().expect("orchestrator lock");
            for (pattern, route) in matched_routes(&table, channel) {
                for sub in &route.ordered {
                    let Some(entry) = table.modules.iter().find(|e| e.key == sub.key) else {
                        continue;
                    };
                    if !entry.module.is_subscribed(pattern) {
                        continue;
                    }
                    match check_visibility(
                        caller,
                        caller_owns,
                        &sub.key,
                        &sub.spec,
                        channel,
                        &approved,
                    ) {
                        Ok(()) => allowed.push(BoundStep {
                            key: sub.key.clone(),
                            module: Arc::clone(&entry.module),
                            subscription: pattern.clone(),
                        }),
                        Err(err) if denied_err.is_none() => denied_err = Some(err),
                        Err(_) => {}
                    }
                }
            }
        }

        let draining = self
            .draining
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for module in draining.iter() {
            let manifest = super::bus::effective_manifest(module.as_ref());
            let key = ModuleKey::new(&manifest.id);
            for spec in &manifest.listens {
                if !channel_pattern_matches(&spec.channel, channel)
                    || !module.is_subscribed(&spec.channel)
                {
                    continue;
                }
                match check_visibility(caller, caller_owns, &key, spec, channel, &approved) {
                    Ok(()) => allowed.push(BoundStep {
                        key: key.clone(),
                        module: Arc::clone(module),
                        subscription: spec.channel.clone(),
                    }),
                    Err(err) if denied_err.is_none() => denied_err = Some(err),
                    Err(_) => {}
                }
            }
        }

        if allowed.is_empty()
            && let Some(err) = denied_err
        {
            return Err(err);
        }
        Ok(allowed)
    }
}

#[derive(Default)]
pub(crate) struct GatherSteps {
    pub(crate) wrappers: Vec<ModuleStep>,
    pub(crate) contributors: Vec<BoundStep>,
}
