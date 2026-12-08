//! Which listeners a chain walks, and whether the instances still draining
//! are among them.
//!
//! A retired instance is off the table, so new business is the replacement's.
//! But the turn it started before the swap is still speaking, and its packets
//! name the instance that owns them. The two kinds of traffic are told apart
//! by the chain, which is why this is one function with one flag and not two
//! tables: the difference between a request and a callback is the whole
//! reason draining has an isolation rule at all.
//!
//! Three kinds share that rule now: a request (never a retiring instance), an
//! event (`callback`: fanned out, nobody answers), and a continued request
//! (`continue`: a request whose answer only a retiring instance can give).

use super::bus::phase_rank;
use super::*;

/// Which of the three kinds of traffic a chain carries, read off the marks its
/// emitter wrote. See [`Bus::route_of`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// New business: the listeners mounted now, never a retiring one.
    Request,
    /// An event for a stream some instance owns: every listener that declared
    /// the channel, the draining ones included, and nobody answers it.
    Callback,
    /// A request that continues a conversation an instance now draining opened:
    /// the draining instances join the chain, and the answer comes back.
    Continue,
}

impl Route {
    /// Whether the instances still draining are part of this route's chain.
    pub fn reaches_draining(self) -> bool {
        matches!(self, Self::Callback | Self::Continue)
    }
}

impl Bus {
    /// The modules that declared `channel` in `listens`, in the onion's own
    /// phase-then-mount order.
    ///
    /// `callback` decides whether the instances still draining are in the
    /// list, and it is not a convenience: the two kinds of traffic a channel
    /// carries are not the same traffic. A request seeks an answer from the
    /// instances mounted *now*, and reaching a retired one would start work on
    /// an instance that is on its way out — a new business call into a drain
    /// is exactly what draining exists to refuse. A callback is the opposite:
    /// it is an event for a stream some instance already owns, and the one
    /// that owns it may be the instance that was just swapped out. So only a
    /// caller that knows it is continuing a stream — an emit marked `callback`
    /// on its chain — asks for the draining instances, and the ordinary route
    /// never sees them.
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
                entry.manifest.listens.iter().any(|name| name == channel)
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
                        manifest.listens.iter().any(|name| name == channel)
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

    /// Which way the traffic on `chain_id` goes, read off the marks its
    /// emitter wrote.
    ///
    /// The three kinds are the whole of the drain's routing rule, and they
    /// live here rather than inside `emit` so that the rule can be asserted
    /// without a guest on either end: `emit` is one caller, and a test is
    /// another.
    pub fn route_of(&self, chain_id: u64) -> Route {
        let marked = |key: &str| {
            self.network
                .get(chain_id, key)
                .is_some_and(|mark| mark == b"1")
        };
        if marked(CHAIN_CALLBACK) {
            // Fanned out to every listener that declared the channel, the
            // draining ones included; nobody owns the chain and no answer
            // comes back.
            Route::Callback
        } else if marked(CHAIN_CONTINUE) {
            // A request whose answer the replacement cannot give, because it
            // has not opened the conversation this frame belongs to. The
            // chain reaches the instances draining too, and the answer comes
            // back the ordinary way.
            Route::Continue
        } else {
            // New business: the instances mounted now, and only those.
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

    /// Arm `chain_id` over the listeners `callback` selects: see
    /// [`Bus::network_steps`] for what the flag is and why it is not a
    /// convenience.
    pub fn open_network_steps(
        &self,
        chain_id: u64,
        channel: &str,
        callback: bool,
    ) -> Result<(), String> {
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
                None => Err(format!("no listener declares channel `{channel}`")),
            };
        }
        self.network
            .begin(chain_id, channel, steps)
            .map_err(|err| err.reason())
    }
}
