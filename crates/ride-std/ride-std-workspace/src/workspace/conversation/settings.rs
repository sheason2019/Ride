//! What agents run on, as last read: the config. It is replaced whole on
//! reload; a loop in flight keeps what it started on. System prompts are no
//! longer assembled here: the loop asks the instructions module for one when
//! it starts a run or a compaction.

use ride_std_conversation::config::RideConfig;
use ride_std_conversation::error::RideError;
use ride_std_conversation::wit::ride::std_protocol::types::Effort;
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

    /// Refuses a model the config does not have.
    pub fn check_model(&self, model: Option<&str>) -> Result<(), RideError> {
        match model {
            Some(model) if self.config().model(model).is_none() => Err(RideError::UnknownModel {
                model: model.to_string(),
            }),
            _ => Ok(()),
        }
    }

    /// The effort `effort` names, if the model `model` declares it. None is
    /// the model's own default and always allowed.
    pub fn check_effort(
        &self,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<Option<Effort>, RideError> {
        let Some(effort) = effort else {
            return Ok(None);
        };
        let effort = Effort::from_name(effort).ok_or_else(|| RideError::Usage {
            usage: format!("unknown effort `{effort}`; use low, medium, high, xhigh, or max"),
        })?;
        let config = self.config();
        let accepted = model
            .and_then(|name| config.model(name))
            .map(|(_, model)| model.effort.as_slice())
            .unwrap_or(&[]);
        if accepted.is_empty() {
            return Err(RideError::Usage {
                usage: format!(
                    "model `{}` has no thinking effort to set",
                    model.unwrap_or("none")
                ),
            });
        }
        if !accepted.contains(&effort) {
            let accepted = accepted
                .iter()
                .map(|effort| effort.name())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(RideError::Usage {
                usage: format!(
                    "model `{}` accepts effort {accepted}, not `{}`",
                    model.unwrap_or("none"),
                    effort.name()
                ),
            });
        }
        Ok(Some(effort))
    }
}
