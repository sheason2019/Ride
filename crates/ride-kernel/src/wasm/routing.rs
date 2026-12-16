//! Step selection for `call`, `gather`, and `publish` from cached
//! deterministic channel topology, plus draining-instance inclusion.

use std::sync::Arc;

use super::topology::{ChannelMode, ModuleKey};
use super::{Bus, BusModule, ListenRole};

impl Bus {
    pub fn channel_mode(&self, channel: &str) -> Option<ChannelMode> {
        self.table
            .read()
            .expect("orchestrator lock")
            .resolved
            .get(channel)
            .map(|r| r.mode)
    }

    pub(crate) fn call_steps(
        &self,
        channel: &str,
        allow_draining: bool,
        target: Option<&ModuleKey>,
    ) -> Result<Vec<Arc<dyn BusModule>>, String> {
        let mut matched_target = false;
        let mut steps: Vec<Arc<dyn BusModule>> = {
            let table = self.table.read().expect("orchestrator lock");
            let mut active = Vec::new();
            if let Some(route) = table.resolved.get(channel) {
                match route.mode {
                    ChannelMode::Call => {}
                    ChannelMode::Gather => {
                        return Err(format!(
                            "channel `{channel}` is a `gather` hook and cannot be called with `call`"
                        ));
                    }
                    ChannelMode::Publish => {
                        return Err(format!(
                            "channel `{channel}` is a `publish` topic and cannot be invoked with `publish`"
                        ));
                    }
                }
                for sub in &route.ordered {
                    if target.is_some_and(|t| t != &sub.key && sub.spec.role != ListenRole::Aspect)
                    {
                        continue;
                    }
                    if let Some(entry) = table.modules.iter().find(|e| e.key == sub.key)
                        && entry.module.is_subscribed(channel)
                    {
                        if target.is_some_and(|t| t == &sub.key) {
                            matched_target = true;
                        }
                        active.push(Arc::clone(&entry.module));
                    }
                }
            }
            active
        };

        if allow_draining {
            let mut draining_steps: Vec<(u8, i32, ModuleKey, Arc<dyn BusModule>)> = Vec::new();
            let draining = self
                .draining
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for module in draining.iter() {
                if !module.is_subscribed(channel) {
                    continue;
                }
                let manifest = module.manifest();
                let key = ModuleKey::new(&manifest.id);
                let Some(spec) = manifest.listen_spec(channel) else {
                    continue;
                };
                if spec.role.is_publish() || spec.role == ListenRole::Contributor {
                    continue;
                }
                if target.is_some_and(|t| t != &key && spec.role != ListenRole::Aspect) {
                    continue;
                }
                if target.is_some_and(|t| t == &key) {
                    matched_target = true;
                }
                draining_steps.push((
                    spec.role.stage_rank(),
                    spec.priority,
                    key,
                    Arc::clone(module),
                ));
            }
            draining_steps.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
            steps.extend(draining_steps.into_iter().map(|(_, _, _, m)| m));
        }

        if target.is_some() && !matched_target {
            return Ok(Vec::new());
        }

        Ok(steps)
    }

    pub(crate) fn gather_steps(&self, channel: &str) -> Result<GatherSteps, String> {
        let table = self.table.read().expect("orchestrator lock");
        let Some(route) = table.resolved.get(channel) else {
            return Ok(GatherSteps::default());
        };
        if route.mode == ChannelMode::Publish {
            return Err(format!(
                "channel `{channel}` is a `publish` topic and cannot be invoked with `gather`"
            ));
        }
        if route.mode == ChannelMode::Call && route.has_default {
            return Err(format!(
                "channel `{channel}` is a `call` service (`default`) and cannot be invoked with `gather`"
            ));
        }

        let mut wrappers = Vec::new();
        let mut contributors = Vec::new();
        for sub in &route.ordered {
            let Some(entry) = table.modules.iter().find(|e| e.key == sub.key) else {
                continue;
            };
            if !entry.module.is_subscribed(channel) {
                continue;
            }
            match sub.spec.role {
                ListenRole::Aspect | ListenRole::Override => {
                    wrappers.push(Arc::clone(&entry.module));
                }
                ListenRole::Contributor => {
                    contributors.push((sub.key.clone(), Arc::clone(&entry.module)));
                }
                _ => {}
            }
        }
        Ok(GatherSteps {
            wrappers,
            contributors,
        })
    }

    pub(crate) fn publish_steps(&self, channel: &str) -> Result<PublishSteps, String> {
        let mut out = PublishSteps::default();
        {
            let table = self.table.read().expect("orchestrator lock");
            if let Some(route) = table.resolved.get(channel) {
                if route.mode != ChannelMode::Publish {
                    return Err(format!(
                        "channel `{channel}` is a `{}` channel and cannot be invoked with `publish`",
                        route.mode.as_str()
                    ));
                }
                for sub in &route.ordered {
                    let Some(entry) = table.modules.iter().find(|e| e.key == sub.key) else {
                        continue;
                    };
                    if !entry.module.is_subscribed(channel) {
                        continue;
                    }
                    match sub.spec.role {
                        ListenRole::Projector => {
                            out.projectors
                                .push((sub.key.clone(), Arc::clone(&entry.module)));
                        }
                        ListenRole::Observer => {
                            out.observers
                                .push((sub.key.clone(), Arc::clone(&entry.module)));
                        }
                        _ => {}
                    }
                }
            }
        }

        let draining = self
            .draining
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for module in draining.iter() {
            if !module.is_subscribed(channel) {
                continue;
            }
            let manifest = module.manifest();
            let key = ModuleKey::new(&manifest.id);
            let Some(spec) = manifest.listen_spec(channel) else {
                continue;
            };
            match spec.role {
                ListenRole::Projector => out.projectors.push((key, Arc::clone(module))),
                ListenRole::Observer => out.observers.push((key, Arc::clone(module))),
                _ => {}
            }
        }

        Ok(out)
    }
}

#[derive(Default)]
pub(crate) struct GatherSteps {
    pub(crate) wrappers: Vec<Arc<dyn BusModule>>,
    pub(crate) contributors: Vec<(ModuleKey, Arc<dyn BusModule>)>,
}

#[derive(Default)]
pub(crate) struct PublishSteps {
    pub(crate) projectors: Vec<(ModuleKey, Arc<dyn BusModule>)>,
    pub(crate) observers: Vec<(ModuleKey, Arc<dyn BusModule>)>,
}
