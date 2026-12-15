//! Which listeners a chain walks, using live runtime subscriptions (`is_subscribed`)
//! and draining isolation (`Request` vs `Callback` / `Continue`).

use super::bus::phase_rank;
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// New business: mounted subscribers only, never draining ones.
    Request,
    /// Fan-out event for active streams: mounted + draining subscribers, no reply.
    Callback,
    /// Continued request for an active conversation owned by a draining instance.
    Continue,
}

impl Route {
    pub fn reaches_draining(self) -> bool {
        matches!(self, Self::Callback | Self::Continue)
    }
}

impl Bus {
    /// The modules with a live runtime subscription to `channel`, in onion
    /// phase-then-mount order.
    pub(crate) fn network_steps_for(
        &self,
        channel: &str,
        callback: bool,
        target: Option<(&str, &str)>,
    ) -> Result<Vec<Arc<dyn BusModule>>, KernelError> {
        let matches_target = |module: &dyn BusModule, name: &str| -> bool {
            match target {
                Some((target_bundle, target_module)) => {
                    name == target_module
                        && module
                            .bundle_name()
                            .is_some_and(|bundle| bundle == target_bundle)
                }
                None => true,
            }
        };
        let table = self.table.read().expect("orchestrator lock");
        let mut steps: Vec<(u8, usize, Arc<dyn BusModule>)> = table
            .modules
            .iter()
            .filter(|entry| {
                entry.module.is_subscribed(channel)
                    && matches_target(entry.module.as_ref(), &entry.manifest.name)
            })
            .map(|entry| {
                (
                    phase_rank(entry.manifest.phase),
                    entry.order,
                    entry.module.clone(),
                )
            })
            .collect();
        if callback {
            let draining = self
                .draining
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            steps.extend(
                draining
                    .iter()
                    .filter(|module| {
                        let manifest = module.manifest();
                        module.is_subscribed(channel)
                            && matches_target(module.as_ref(), &manifest.name)
                    })
                    .map(|module| {
                        (
                            phase_rank(module.manifest().phase),
                            usize::MAX,
                            module.clone(),
                        )
                    }),
            );
        }
        steps.sort_by_key(|(rank, order, _)| (*rank, *order));
        Ok(steps.into_iter().map(|(_, _, module)| module).collect())
    }

    pub(crate) fn network_steps(
        &self,
        channel: &str,
        callback: bool,
    ) -> Result<Vec<Arc<dyn BusModule>>, KernelError> {
        self.network_steps_for(channel, callback, None)
    }

    pub fn route_of(&self, chain_id: u64) -> Route {
        let marked = |key: &str| {
            self.network
                .get(chain_id, key)
                .is_some_and(|mark| mark == b"1")
        };
        if marked(CHAIN_CALLBACK) {
            Route::Callback
        } else if marked(CHAIN_CONTINUE) {
            Route::Continue
        } else {
            Route::Request
        }
    }

    pub(crate) fn target_of(&self, chain_id: u64) -> Option<(String, String)> {
        let bundle = self
            .network
            .get(chain_id, CHAIN_TARGET_BUNDLE)
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .filter(|value| !value.is_empty())?;
        let module = self
            .network
            .get(chain_id, CHAIN_TARGET_MODULE)
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .filter(|value| !value.is_empty())?;
        Some((bundle, module))
    }

    /// Arm a chain frame over all active (and optionally draining) subscribers of `channel`.
    pub fn open_network_frame(
        &self,
        chain_id: u64,
        channel: &str,
        callback: bool,
    ) -> Result<u64, String> {
        let target = self.target_of(chain_id);
        let target_ref = target
            .as_ref()
            .map(|(bundle, module)| (bundle.as_str(), module.as_str()));
        let steps = self
            .network_steps_for(channel, callback, target_ref)
            .map_err(|err| err.reason())?;
        if steps.is_empty() {
            return match target_ref {
                Some((bundle, module)) => Err(format!(
                    "target module `{bundle}::{module}` does not listen on `{channel}`"
                )),
                None => Err(format!("no listener subscribes to channel `{channel}`")),
            };
        }
        self.network
            .begin(chain_id, channel, steps)
            .map_err(|err| err.reason())
    }
}
