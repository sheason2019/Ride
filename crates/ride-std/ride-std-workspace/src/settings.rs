//! What a ride's config says, as last read: the providers its models resolve
//! against and the extension namespaces its bundles own.
//!
//! It is replaced whole on reload; a request in flight keeps the config it
//! started on. Nothing here reads or writes the file — `platform::config` does,
//! and this is the copy the gateway serves.

use crate::doc::config::RideConfig;
use std::sync::{Arc, RwLock};

pub struct Settings {
    config: RwLock<Arc<RideConfig>>,
}

impl Settings {
    pub fn load(config: RideConfig) -> Self {
        Self {
            config: RwLock::new(Arc::new(config)),
        }
    }

    pub fn reload(&self, config: RideConfig) {
        *self.config.write().expect("config lock poisoned") = Arc::new(config);
    }

    pub fn config(&self) -> Arc<RideConfig> {
        self.config.read().expect("config lock poisoned").clone()
    }
}
